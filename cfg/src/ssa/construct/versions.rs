//! SSA versions as numbers: renaming, copy propagation and the removal of
//! block parameters with one value decide everything on them, and a version
//! gets its local only where something will name it. Ids follow the order of
//! creation, named or not.
use std::ops::Range;

use ast::{FxIndexMap as IndexMap, LocalRw, RcLocal};
use petgraph::{
    stable_graph::{EdgeIndex, NodeIndex},
    visit::{Dfs, EdgeRef, NodeIndexable, Walker},
    Direction,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{apply_local_map, mark_upvalues, remove_unnecessary_params, RegisterGroups, SealSchedule};
use crate::{function::Function, ssa::inline::{Reads, Usages}};

mod reaching;

const NONE: u32 = u32::MAX;

/// More (block, register) pairs than this are hashed.
const DENSE_DEFINITIONS: usize = 1 << 20;

/// The version each block last gave each register.
struct Definitions {
    registers: usize,
    dense: Vec<u32>,
    others: FxHashMap<(usize, usize), u32>,
}

impl Definitions {
    fn new(blocks: usize, registers: usize) -> Self {
        let registers = if blocks.saturating_mul(registers) <= DENSE_DEFINITIONS { registers } else { 0 };
        Self { registers, dense: vec![NONE; blocks * registers], others: FxHashMap::default() }
    }

    fn get(&self, block: usize, register: usize) -> Option<u32> {
        if register < self.registers {
            Some(self.dense[block * self.registers + register]).filter(|&version| version != NONE)
        } else {
            self.others.get(&(block, register)).copied()
        }
    }

    fn set(&mut self, block: usize, register: usize, version: u32) {
        if register < self.registers {
            self.dense[block * self.registers + register] = version;
        } else {
            self.others.insert((block, register), version);
        }
    }
}

struct Version {
    register: usize,
    local: Option<RcLocal>,
    /// Loads nil.
    nil: bool,
    reads: u32,
    /// Flows into a parameter.
    joined: bool,
    /// Decides a branch.
    tested: bool,
    /// Defined in an inlined copy of a function.
    copied: bool,
    /// Assigned a copy the output keeps.
    assigned: bool,
    /// Where it is defined and last read in the bytecode, and how many
    /// statements read it.
    defined: u64,
    last_read: u64,
    readers: u32,
    /// Starts as a table a constructor fills.
    table: bool,
    /// The line of the statement defining it, and whether that loads a constant
    /// or copies the version given.
    line: u32,
    /// The line breaks in a string it loads: a long string may end that far
    /// below the line it starts on.
    breaks: u32,
    constant: bool,
    copy_of: u32,
    /// Written by a `for` loop: its control.
    loop_control: bool,
    /// The first value of its variable: a `for` loop starts from it, in registers
    /// Luau took for the loop, or a closure captures it by value, which Luau does
    /// only for a variable nothing assigns again.
    declares: bool,
    /// The version it stands for; itself unless it copies another.
    value: u32,
}

/// `left = right` between two locals.
struct Copy {
    block: usize,
    statement: usize,
    from: u32,
    to: u32,
}

// based on "Simple and Efficient Construction of Static Single Assignment Form" (https://pp.info.uni-karlsruhe.de/uploads/publikationen/braun13cc.pdf)
pub(super) struct Constructor<'a> {
    pub function: &'a mut Function,
    pub dfs: Vec<NodeIndex>,
    /// The incoming edges of every block of `dfs`, and their sources in it.
    incoming: Vec<(EdgeIndex, usize)>,
    incoming_of: Vec<Range<usize>>,
    /// Where every block of `dfs` starts in the bytecode, one past it; 0 for
    /// one that is not of it.
    starts: Vec<u64>,
    sealed: Vec<bool>,
    /// The unsealed entry has no predecessors. Other blocks use their
    /// final parameter rows for both pending and completed joins.
    entry_reads: Vec<u32>,
    /// Of every block: its parameters, and where their arguments start in
    /// `arguments`, one per incoming edge.
    parameters: Vec<Vec<(u32, usize)>>,
    arguments: Vec<u32>,
    pending: Vec<reaching::Pending>,
    /// Locals minted while lifting, numbered by id; any other follows them.
    lifted: Range<u64>,
    other_registers: FxHashMap<u64, usize>,
    registers: Vec<Option<RcLocal>>,
    /// Which incoming upvalue a register is.
    upvalues: Vec<Option<usize>>,
    upvalues_in: IndexMap<RcLocal, FxHashSet<RcLocal>>,
    definitions: Definitions,
    first_id: u64,
    versions: Vec<Version>,
    /// The versions every statement reads, then those it writes.
    operands: Vec<u32>,
    copies: Vec<Copy>,
    /// Some closure captures by reference: an incoming upvalue, or a register.
    captures_upvalue: bool,
    captures_register: bool,
    closes: bool,
    original_parameters: Vec<RcLocal>,
    /// Registers some statement loads nil into.
    nil_loads: Vec<bool>,
    assigned: Vec<Assigned>,
    /// What closures capture by value.
    captured_values: Vec<u32>,
    /// Versions with the one of their register their value reads, and the
    /// temporary that holds it first, if one does.
    updates: Vec<(u32, u32, Option<u32>)>,
    assignments: Vec<(RcLocal, RcLocal)>,
    /// The variable that starts with the value of a version, in a block that
    /// writes none before ([`Function::started_source_bindings`]).
    started: FxHashMap<u32, ast::SourceBinding>,
    /// Entry-live-in non-parameter, non-upvalue versions that must be
    /// initialized to `nil` in the entry block so SSA destruction always
    /// sees a defining site.
    entry_nils: Vec<u32>,
}

/// A version an assignment defines that may replace the value of a variable:
/// its block, and the version of the register before it there if one is known.
struct Assigned {
    block: usize,
    before: Option<u32>,
    version: u32,
}

/// Facts shared by register reuse and copy propagation. Initial cells
/// may have several predecessors. An ordinary update has just one.
#[derive(Default)]
struct AssignmentFacts {
    initial: Vec<(u32, Vec<u32>)>,
    again: Vec<(u32, u32)>,
    stored: Vec<u32>,
    parameter_registers: FxHashSet<usize>,
    alike: crate::ssa::trivial::Aliases,
}

pub(super) type Constructed = (usize, RegisterGroups, Vec<(RcLocal, FxHashSet<RcLocal>)>, Vec<FxHashSet<RcLocal>>);

impl<'a> Constructor<'a> {
    pub fn new(function: &'a mut Function, upvalues_in: &[RcLocal]) -> Self {
        let entry = function.entry().unwrap();
        let count = function.graph().node_count();
        let mut dfs = Vec::with_capacity(count);
        dfs.extend(Dfs::new(function.graph(), entry).iter(function.graph()));
        let mut rank = vec![usize::MAX; function.graph().node_bound()];
        for (index, node) in dfs.iter().enumerate() { rank[node.index()] = index; }
        if dfs.len() < count {
            let unreachable = function.blocks().map(|(node, _)| node)
                .filter(|node| rank[node.index()] == usize::MAX).collect::<Vec<_>>();
            for node in unreachable { function.remove_block(node); }
        }
        let mut incoming = Vec::with_capacity(function.graph().edge_count());
        let incoming_of = dfs.iter().map(|&node| {
            let start = incoming.len();
            incoming.extend(function.graph().edges_directed(node, Direction::Incoming)
                .map(|edge| (edge.id(), rank[edge.source().index()])));
            start..incoming.len()
        }).collect();
        let mut statements = 0usize;
        let starts = dfs.iter().map(|&node| {
            statements += function.block(node).unwrap().len();
            function.block_pc_range(node).map_or(0, |range| range.start as u64 + 1)
        }).collect();
        // Keep speculative reservations bounded. Very wide input can
        // have many statements with no local destinations.
        let reserve = statements.min((256 * 1024) / std::mem::size_of::<Version>());
        let lifted = function.lifted_ids.clone();
        let registers = (lifted.end - lifted.start) as usize;
        let mut this = Self {
            sealed: vec![false; dfs.len()],
            entry_reads: Vec::new(),
            parameters: vec![Vec::new(); dfs.len()],
            arguments: Vec::new(),
            pending: Vec::new(),
            lifted,
            other_registers: FxHashMap::default(),
            registers: vec![None; registers],
            upvalues: vec![None; registers],
            upvalues_in: IndexMap::with_capacity_and_hasher(upvalues_in.len(), Default::default()),
            definitions: Definitions::new(dfs.len(), registers),
            first_id: ast::current_local_id(),
            versions: Vec::with_capacity(reserve),
            operands: Vec::with_capacity(2 * reserve),
            copies: Vec::new(),
            captures_upvalue: false,
            captures_register: false,
            closes: false,
            original_parameters: function.parameters.clone(),
            nil_loads: vec![false; registers],
            assigned: Vec::new(),
            captured_values: Vec::new(),
            updates: Vec::new(),
            assignments: Vec::new(),
            started: FxHashMap::default(),
            entry_nils: Vec::new(),
            function, dfs, incoming, incoming_of, starts,
        };
        for upvalue in upvalues_in {
            let register = this.register(upvalue);
            this.upvalues[register] = Some(this.upvalues_in.insert_full(upvalue.clone(), FxHashSet::default()).0);
        }
        this
    }

    fn register(&mut self, local: &RcLocal) -> usize {
        let id = local.stable_id();
        let register = if self.lifted.contains(&id) {
            (id - self.lifted.start) as usize
        } else {
            let next = self.registers.len();
            *self.other_registers.entry(id).or_insert(next)
        };
        if register >= self.registers.len() {
            self.registers.resize(register + 1, None);
            self.upvalues.resize(register + 1, None);
            self.nil_loads.resize(register + 1, false);
        }
        self.registers[register].get_or_insert_with(|| local.clone());
        register
    }

    fn register_of(&self, local: &RcLocal) -> Option<usize> {
        let id = local.stable_id();
        if self.lifted.contains(&id) { Some((id - self.lifted.start) as usize) } else { self.other_registers.get(&id).copied() }
    }

    fn mint(&mut self, register: usize) -> u32 {
        let version = self.versions.len() as u32;
        self.versions.push(Version { register, local: None, nil: false, reads: 0, joined: false, tested: false, copied: false, assigned: false, defined: 0, last_read: 0, readers: 0, table: false, line: 0, breaks: 0, constant: false, copy_of: NONE, loop_control: false, declares: false, value: version });
        version
    }

    /// Reads of a statement are at 1, writes at 2.
    fn place(&self, block: usize, statement: usize, at: u64) -> u64 {
        if self.starts[block] == 0 { 0 } else { self.starts[block] << 32 | statement as u64 * 2 + at }
    }

    /// The statement of `block` that defines `version`.
    fn computed_at(&self, block: usize, version: u32) -> Option<usize> {
        let defined = self.versions[version as usize].defined;
        (defined != 0 && defined >> 32 == self.starts[block]).then_some((defined as u32 / 2).checked_sub(1)? as usize)
    }

    fn local(&mut self, version: u32) -> &RcLocal {
        let id = self.first_id + u64::from(version);
        self.versions[version as usize].local.get_or_insert_with(|| RcLocal::with_id(id))
    }

    /// The version of a local [`Self::local`] returned.
    fn version(&self, local: &RcLocal) -> u32 {
        (local.stable_id() - self.first_id) as u32
    }

    fn join_upvalue(&mut self, version: u32, register: usize) {
        if let Some(upvalue) = self.upvalues[register] {
            let local = self.local(version).clone();
            self.upvalues_in[upvalue].insert(local);
        }
    }

    fn phi(&mut self, block: usize, register: usize) -> u32 {
        let version = self.mint(register);
        self.versions[version as usize].defined = self.starts[block] << 32;
        if self.function.provenance.is_some() || !self.function.entry_source_bindings.is_empty()
            || !self.function.started_source_bindings.is_empty()
            || block == 0 || self.upvalues[register].is_some()
        {
            let local = self.local(version).clone();
            let register_local = self.registers[register].clone().unwrap();
            let node = self.dfs[block];
            if block == 0 || self.upvalues[register].is_some() {
                local.inherit_source_bindings(&register_local);
            }
            if let Some(binding) = self.function.entry_source_bindings.get(&(node, register_local.clone())) {
                local.0.lock().add_source_binding(binding.clone());
            } else if let Some(binding) = self.function.started_source_bindings.get(&(node, register_local.clone())) {
                self.started.insert(version, binding.clone());
            }
            if let Some(trace) = &mut self.function.provenance {
                trace.definition(&local, &register_local, node, None, Vec::new());
            }
            self.join_upvalue(version, register);
        }
        version
    }

    fn definition(&mut self, block: usize, statement: usize, written: usize, register: usize) -> u32 {
        let version = self.mint(register);
        self.versions[version as usize].defined = self.place(block, statement, 2);
        let site = (self.dfs[block], statement, written);
        if !self.function.local_type_hints.is_empty()
            && let Some(hint) = self.function.local_type_hints.remove(&site)
        {
            self.local(version).0.lock().1 = Some(hint);
        }
        if !self.function.local_source_bindings.is_empty()
            && let Some(bindings) = self.function.local_source_bindings.remove(&site)
        {
            for binding in bindings { self.local(version).0.lock().add_source_binding(binding); }
        }
        if self.function.provenance.is_some() {
            let local = self.local(version).clone();
            let register = self.registers[register].clone().unwrap();
            self.function.provenance.as_mut().unwrap()
                .definition(&local, &register, site.0, Some((statement, written)), Vec::new());
        }
        self.join_upvalue(version, register);
        self.definitions.set(block, register, version);
        version
    }

    fn rename(&mut self) {
        let _timer = ast::prof::Timer::new(&ast::prof::C_RENAME);
        let _phase = ast::telemetry::Span::new("SSA_RENAME");
        let seals = SealSchedule::new(&self.incoming, &self.incoming_of);
        let mut moved_versions = std::mem::take(&mut self.function.moved_versions);
        for block in 0..self.dfs.len() {
            let node = self.dfs[block];
            let mut moved = moved_versions.get_mut(node.index()).map(std::mem::take).unwrap_or_default().into_iter().peekable();
            let statements = std::mem::take(&mut self.function.block_mut(node).unwrap().0);
            for index in 0..=statements.len() {
                while let Some((_, read)) = moved.next_if(|moved| moved.0 == index) {
                    match read {
                        Some(local) => {
                            let register = self.register(&local);
                            self.find(block, register);
                        }
                        None => { self.mint(usize::MAX); }
                    }
                }
                let Some(statement) = statements.get(index) else { continue };
                let target = statement.as_assign().and_then(|assign| match (&assign.left[..], &assign.right[..]) {
                    ([ast::LValue::Local(target)], [value]) => Some((self.register(target), value)),
                    _ => None,
                });
                let before = target.and_then(|(register, _)| self.definitions.get(block, register));
                if matches!(statement, ast::Statement::NumForInit(_) | ast::Statement::GenericForInit(_)) {
                    statement.visit_local_reads(&mut |read| {
                        let register = self.register(read);
                        if let Some(version) = self.definitions.get(block, register) { self.versions[version as usize].declares = true; }
                        true
                    });
                }
                // As the statement reads them, before it writes any.
                let mut kept = Vec::new();
                if !self.function.inlined_elsewhere {
                    for closure in statement.as_assign().into_iter().flat_map(|assign| &assign.right).filter_map(|value| value.as_closure()) {
                        for upvalue in &closure.upvalues {
                            let ast::Upvalue::Copy(local) = upvalue else { continue };
                            let register = self.register(local);
                            if self.upvalues[register].is_none() { kept.push((register, self.definitions.get(block, register))); }
                        }
                    }
                }
                self.rename_statement(block, index, statement);
                for (register, version) in kept {
                    let written = target.is_some_and(|(target, _)| target == register);
                    if let Some(version) = version.or_else(|| (!written).then(|| self.find(block, register))) { self.captured_values.push(version); }
                }
                if matches!(statement, ast::Statement::NumForInit(_) | ast::Statement::NumForNext(_)
                    | ast::Statement::GenericForInit(_) | ast::Statement::GenericForNext(_))
                {
                    statement.visit_local_writes(&mut |written| {
                        let register = self.register(written);
                        if let Some(version) = self.definitions.get(block, register) { self.versions[version as usize].loop_control = true; }
                        true
                    });
                }
                if let Some((register, value)) = target {
                    let copied = statement.as_assign().is_some_and(|assign| self.function.globals.is_copied(assign.node_origin.1));
                    let version = self.definitions.get(block, register).unwrap();
                    let nil = matches!(value, ast::RValue::Literal(ast::Literal::Nil));
                    self.versions[version as usize].copied = copied;
                    self.versions[version as usize].table = matches!(value, ast::RValue::Table(_));
                    if let Some(assign) = statement.as_assign() {
                        self.versions[version as usize].line = assign.node_origin.1.first().unwrap_or(0);
                    }
                    self.versions[version as usize].constant = matches!(value, ast::RValue::Literal(_));
                    if let ast::RValue::Literal(ast::Literal::String(text)) = value {
                        self.versions[version as usize].breaks = text.iter().filter(|&&byte| byte == b'\n').count() as _;
                    }
                    if let (Some(before), Some(&Copy { from, to, .. })) = (before, self.copies.last())
                        && from == version
                        && let Some(source) = self.computed_at(block, to)
                        && self.versions[before as usize].defined < self.versions[to as usize].defined
                        && let (ast::Statement::Assign(value), ast::Statement::Assign(copy)) = (&statements[source], statement)
                        && value.node_origin.1.last().is_some_and(|line| copy.node_origin.1.first() == Some(line))
                        && !value.visit_local_reads(&mut |read| self.register_of(read) != Some(register))
                    {
                        self.updates.push((version, before, Some(to)));
                    }
                    if !copied && (self.nil_loads[register] && !nil || !self.function.reassigned_captures.is_empty()) {
                        self.assigned.push(Assigned { block, before, version });
                    }
                    self.nil_loads[register] |= nil;
                    self.versions[version as usize].nil = nil;
                }
            }
            self.function.block_mut(node).unwrap().0 = statements;

            let mut seal = seals.heads[block];
            while seal != usize::MAX {
                self.seal_arguments(seal);
                self.sealed[seal] = true;
                seal = seals.next[seal];
            }
        }
        let incomplete = std::mem::take(&mut self.entry_reads);
        let mut param_registers = Vec::new();
        // A captured parameter's cell holds its entry value, read or not.
        if !incomplete.is_empty() || self.captures_register {
            param_registers.reserve_exact(self.function.parameters.len());
            for index in 0..self.function.parameters.len() {
                let parameter = self.function.parameters[index].clone();
                let register = self.register(&parameter);
                param_registers.push(register);
                let version = incomplete.iter().copied().find(|&version| self.versions[version as usize].register == register)
                    .unwrap_or_else(|| self.mint(usize::MAX));
                let new = self.local(version).clone();
                new.inherit_source_bindings(&parameter);
                self.function.parameters[index] = new;
            }
        }
        // Any remaining entry-live-in version belongs to a non-parameter,
        // non-upvalue register read before being written on some path. In Luau
        // every frame slot starts as `nil` at function entry; materialize an
        // explicit entry `nil` definition so SSA destruction never encounters
        // an undefined local.
        for &version in &incomplete {
            let register = self.versions[version as usize].register;
            if self.upvalues[register].is_none() && !param_registers.contains(&register) {
                self.versions[version as usize].nil = true;
                self.versions[version as usize].constant = true;
                self.entry_nils.push(version);
            }
        }
        debug_assert!(self.arguments.iter().all(|&argument| argument != NONE));
        ast::set_local_id_base(self.first_id + self.versions.len() as u64);
    }

    fn rename_statement(&mut self, block: usize, index: usize, statement: &ast::Statement) {
        let mut closure = false;
        match statement {
            ast::Statement::Assign(assign) => {
                for value in &assign.right {
                    if let ast::RValue::Closure(value) = value {
                        closure = assign.left.len() == 1 && assign.right.len() == 1 && assign.left[0].as_local().is_some();
                        for upvalue in &value.upvalues {
                            let ast::Upvalue::Ref(local) = upvalue else { continue };
                            let register = self.register(local);
                            *(if self.upvalues[register].is_some() { &mut self.captures_upvalue } else { &mut self.captures_register }) = true;
                        }
                    }
                }
            }
            ast::Statement::Close(_) => self.closes = true,
            _ => {}
        }
        // A closure may capture the variable it is assigned to.
        let closure = if closure {
            let mut version = NONE;
            statement.visit_local_writes(&mut |local| {
                let register = self.register(local);
                version = self.definition(block, index, 0, register);
                true
            });
            Some(version)
        } else {
            None
        };
        let first = self.operands.len();
        let place = self.place(block, index, 1);
        statement.visit_local_reads(&mut |local| {
            let register = self.register(local);
            let version = self.find(block, register);
            self.versions[version as usize].reads += 1;
            if self.versions[version as usize].last_read != place { self.versions[version as usize].readers += 1; }
            self.versions[version as usize].last_read = self.versions[version as usize].last_read.max(place);
            self.versions[version as usize].tested |= matches!(statement, ast::Statement::If(_));
            self.operands.push(version);
            true
        });
        if let Some(version) = closure {
            self.operands.push(version);
            return;
        }
        let mut written = 0;
        statement.visit_local_writes(&mut |local| {
            let register = self.register(local);
            let version = self.definition(block, index, written, register);
            written += 1;
            self.operands.push(version);
            true
        });
        if let ast::Statement::Assign(assign) = statement
            && let ([ast::LValue::Local(_)], [ast::RValue::Local(_)]) = (&assign.left[..], &assign.right[..])
        {
            let (to, from) = (self.operands[first], self.operands[first + 1]);
            self.copies.push(Copy { block, statement: index, from, to });
            self.versions[from as usize].copy_of = to;
        }
        if let ast::Statement::Assign(assign) = statement
            && let [ast::LValue::Local(_)] = &assign.left[..]
            && let Some((&version, reads)) = self.operands[first..].split_last()
        {
            let register = self.versions[version as usize].register;
            let line = assign.node_origin.1.first().unwrap_or(0);
            // An interpolation formats the string it loaded on its first line.
            let formats = matches!(&assign.right[..], [ast::RValue::MethodCall(call) | ast::RValue::Select(ast::Select::MethodCall(call))]
                if call.method == "format" && matches!(*call.value, ast::RValue::Local(_)));
            let before = reads.iter().find(|&&read| self.versions[read as usize].register == register).map(|&before| {
                // A constant loaded on a line above was a variable's, unless
                // it is a string that may reach this line (`[[two
                // lines]]:sub(1)` starts a line above its call).
                let constant = &self.versions[before as usize];
                (before, (constant.constant && !formats && (1..line).contains(&constant.line)
                    && constant.line + constant.breaks < line).then_some(NONE))
            }).or_else(|| reads.iter().find_map(|&read| {
                // So is one copied for the value, on its line: a temporary is
                // computed where it goes.
                let copy = &self.versions[read as usize];
                (copy.copy_of != NONE && copy.line != 0 && copy.line == line
                    && self.versions[copy.copy_of as usize].register == register).then_some((copy.copy_of, Some(NONE)))
            }));
            self.updates.extend(before.map(|(before, proven)| (version, before, proven)));
        }
    }

    /// Name every operand, parameter and argument after its value, and drop
    /// the copies that are `gone`, in order of block and statement.
    fn write(&mut self, gone: &[(usize, usize)], keep_closes: bool) {
        let _timer = ast::prof::Timer::new(&ast::prof::C_APPLY_MAP);
        let _phase = ast::telemetry::Span::new("SSA_CONSTRUCT_APPLY_MAP");
        let operands = std::mem::take(&mut self.operands);
        let mut next = operands.iter();
        let mut gone = gone.iter().copied().peekable();
        let mut reads = vec![Reads::default(); if keep_closes { 0 } else { self.versions.len() }];
        let has_block_params = self.parameters.iter().any(|params| !params.is_empty());
        for block in 0..self.dfs.len() {
            let node = self.dfs[block];
            let mut statements = std::mem::take(&mut self.function.block_mut(node).unwrap().0);
            let mut dropped = false;
            let entry_prefix: Vec<ast::Statement> = if block == 0 && !keep_closes && has_block_params && !self.entry_nils.is_empty() {
                let versions = self.entry_nils.clone();
                versions.into_iter().filter_map(|version| {
                    (self.versions[version as usize].value == version).then(|| {
                        let local = self.local(version).clone();
                        ast::Assign::new(vec![local.into()], vec![ast::Literal::Nil.into()]).into()
                    })
                }).collect()
            } else {
                Vec::new()
            };
            let mut at = entry_prefix.len();
            for (index, statement) in statements.iter_mut().enumerate() {
                if gone.next_if_eq(&(block, index)).is_some() {
                    next.nth(1);
                    *statement = ast::Empty {}.into();
                    dropped = true;
                    continue;
                }
                statement.visit_local_reads_mut(&mut |local| {
                    let version = *next.next().unwrap();
                    if let Some(reads) = reads.get_mut(version as usize) { reads.add(node, at); }
                    *local = self.local(version).clone();
                    true
                });
                at += usize::from(!matches!(statement, ast::Statement::Close(_)));
                statement.visit_local_writes_mut(&mut |local| {
                    *local = self.local(*next.next().unwrap()).clone();
                    true
                });
            }
            if dropped || (self.closes && !keep_closes) {
                statements.retain(|statement| !matches!(statement, ast::Statement::Empty(_))
                    && (keep_closes || !matches!(statement, ast::Statement::Close(_))));
            }
            if !entry_prefix.is_empty() {
                let mut combined = entry_prefix;
                combined.extend(statements);
                statements = combined;
            }
            self.function.block_mut(node).unwrap().0 = statements;

            let parameters = std::mem::take(&mut self.parameters[block]);
            for (index, edge) in self.incoming_of[block].clone().enumerate() {
                let arguments = parameters.iter().map(|&(parameter, first)| {
                    let argument = self.arguments[first + index];
                    (self.local(parameter).clone(), self.local(argument).clone().into())
                }).collect();
                let edge = self.incoming[edge].0;
                self.function.graph_mut().edge_weight_mut(edge).unwrap().arguments = arguments;
            }
            self.parameters[block] = parameters;
        }
        self.operands = operands;
        self.function.usages = (!keep_closes).then(|| Usages::of(self.function, reads));
    }

    fn value(&self, mut version: u32) -> u32 {
        while self.versions[version as usize].value != version { version = self.versions[version as usize].value; }
        version
    }

    /// What [`apply_local_map`] does to the source evidence of the versions in
    /// `renamed`, and to the sets of cell versions.
    fn inherit(&mut self, renamed: &[u32], passed: &mut FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>) {
        if let Some(trace) = &mut self.function.provenance {
            // Like apply_local_map, record each direct edge in stable ID
            // order, before chasing chains for the final source evidence.
            let mut ordered = renamed.to_vec();
            ordered.sort_unstable();
            for version in ordered {
                let to = self.versions[version as usize].value;
                trace.local_map_ids(trace.phase, self.first_id + u64::from(version), self.first_id + u64::from(to));
            }
        }
        for &version in renamed {
            if let Some(local) = self.versions[version as usize].local.clone() {
                let value = self.value(version);
                self.local(value).inherit_source_bindings(&local);
            }
        }
        let mut upvalues_in = std::mem::take(&mut self.upvalues_in);
        for group in upvalues_in.values_mut().chain(passed.values_mut().flat_map(|groups| groups.values_mut())) {
            // Rebuilding a group may change its order, which reaches coalescing.
            let stays = |local: &RcLocal| {
                let version = self.version(local);
                self.versions[version as usize].value == version
            };
            if group.len() <= 1 && group.iter().all(stays) { continue; }
            *group = group.iter().map(|local| {
                let value = self.value(self.version(local));
                self.versions[value as usize].local.clone().unwrap()
            }).collect();
        }
        self.upvalues_in = upvalues_in;
    }

    /// Names what a variable starts with where another block made it: a table
    /// filled across blocks, in the block of its last store. Every value that
    /// may come in has to be made in the register of the variable; a copy of
    /// another variable keeps that variable's name, here and where it is read.
    fn name_started(&mut self) {
        if self.started.is_empty() { return; }
        let arguments = self.parameters.iter().enumerate().flat_map(|(block, parameters)| {
            let edges = self.incoming_of[block].len();
            parameters.iter().map(move |&(parameter, first)| (parameter, first..first + edges))
        }).collect::<FxHashMap<_, _>>();
        let mut started = std::mem::take(&mut self.started).into_iter().collect::<Vec<_>>();
        started.sort_unstable_by_key(|&(version, _)| version);
        for (version, binding) in started {
            let register = self.versions[version as usize].register;
            let (mut pending, mut seen, mut made) = (vec![version], FxHashSet::default(), Vec::new());
            let mut own = true;
            while let Some(version) = pending.pop() {
                if !seen.insert(version) { continue; }
                match arguments.get(&version) {
                    Some(taken) => pending.extend(&self.arguments[taken.clone()]),
                    None => {
                        let value = &self.versions[version as usize];
                        own &= value.register == register && value.copy_of == NONE && value.defined != 0;
                        made.push(version);
                    }
                }
            }
            if own {
                for version in made { self.local(version).0.lock().add_source_binding(binding.clone()); }
            }
        }
    }

    pub fn construct(mut self) -> Constructed {
        let in_place = !self.function.local_type_hints.is_empty();
        self.rename();
        self.name_started();
        let local_count = self.versions.len();
        // defaults() reads register identities. The optional trace writes SSA
        // locals into those same statements before copy propagation.
        let defaults = if in_place || self.copies.is_empty() { Vec::new() } else { self.defaults() };
        if self.captures_register || in_place || self.function.provenance.is_some() { self.write(&[], true); }
        if self.function.provenance.is_some() { super::record_provenance(self.function); }

        let mut passed = FxHashMap::default();
        // As before the first copy is propagated.
        self.inherit(&[], &mut passed);
        self.function.iteration_capture_proofs.clear();
        self.function.iteration_capture_obligations.clear();
        let mut old_locals = FxHashMap::default();
        if self.captures_register {
            old_locals = self.versions.iter().filter(|version| version.register != usize::MAX)
                .map(|version| (version.local.clone().unwrap(), self.registers[version.register].clone().unwrap()))
                .collect();
            passed = mark_upvalues(self.function, &self.dfs, &old_locals, &self.upvalues_in, &self.original_parameters);
            if !self.function.inlined_elsewhere { self.join_parameter_cells(&mut passed); }
        }
        if self.function.inlined_elsewhere { self.assigned.clear(); }
        let joins = if passed.is_empty() { FxHashSet::default() } else {
            self.parameters.iter().flatten().map(|parameter| parameter.0).collect()
        };
        let held = if self.assigned.is_empty() { FxHashSet::default() } else { self.loop_held() };
        if !self.assigned.is_empty() && !self.captured_values.is_empty() {
            let alike = {
                let joins = self.joins().collect::<Vec<_>>();
                crate::ssa::trivial::Aliases::solve(self.versions.len(), joins.iter().map(|&(id, args)| (id, args.iter().copied())))
            };
            for version in std::mem::take(&mut self.captured_values) { self.versions[alike.value(version) as usize].declares = true; }
        }
        let assigned = std::mem::take(&mut self.assigned);
        let reads = std::cell::OnceCell::new();
        let once = |version: u32| {
            let (alike, reads, joined) = reads.get_or_init(|| self.read_once());
            let value = alike.value(version) as usize;
            reads[value] == 1 && !joined[value]
        };
        let replaced = assigned.into_iter()
            .filter_map(|assigned| Some((assigned.version, self.replaced(&assigned, &passed, &joins, &held, &once)?)))
            .collect::<Vec<_>>();
        self.join_assigned_cells(&replaced, &mut passed);
        super::join_versions_before_capture(self.function, &old_locals, &mut passed);
        let assignments = self.assigned_again(&passed, replaced);
        if in_place {
            if !self.captures_register { self.record_captured_upvalues(); }
            self.record_assignments(assignments);
            return self.finish_in_place(local_count, passed);
        }

        let gone = self.propagate_copies(&passed, &assignments, defaults);
        let copies = gone.iter().map(|&(_, from)| from).collect::<Vec<_>>();
        self.inherit(&copies, &mut passed);
        for argument in 0..self.arguments.len() { self.arguments[argument] = self.value(self.arguments[argument]); }
        let removed = self.remove_parameters();
        self.inherit(&removed, &mut passed);
        for version in 0..self.versions.len() as u32 {
            self.versions[version as usize].value = self.value(version);
        }
        if self.captures_register { self.map_capture_proofs(); }
        for operand in &mut self.operands { *operand = self.versions[*operand as usize].value; }
        for argument in &mut self.arguments { *argument = self.versions[*argument as usize].value; }
        let gone = gone.into_iter().map(|(site, _)| site).collect::<Vec<_>>();
        self.write(&gone, false);
        for version in &self.versions {
            if version.assigned { version.local.as_ref().unwrap().0.lock().4.assigned = true; }
        }
        if !self.captures_register { self.record_captured_upvalues(); }
        self.record_assignments(assignments);
        self.finish(local_count, passed)
    }

    /// Resolve the assignment pairs after copy propagation and the last
    /// phi simplification. The earlier join answers no longer apply.
    fn record_assignments(&mut self, facts: AssignmentFacts) {
        for parameter in facts.stored { self.local(parameter).0.lock().4.assigned = true; }
        if facts.initial.is_empty() && facts.again.is_empty() { return; }
        let mut pairs = facts.initial.into_iter()
            .flat_map(|(version, replaced)| replaced.into_iter().map(move |before| (version, before)))
            .chain(facts.again)
            .filter_map(|(version, before)| {
                let value = &self.versions[version as usize];
                let before = self.versions[before as usize].value;
                (value.value == version && version != before && self.versions[before as usize].register == value.register)
                    .then_some((version, before, false))
            })
            .collect::<Vec<_>>();
        if pairs.is_empty() { return; }

        // A join is an expression when it does not carry back the value
        // being assigned. Borrow its operand slice, once, and reuse the
        // reachability worklist. No AST owners are added during this walk.
        let arguments = self.joins().collect::<FxHashMap<_, _>>();
        if !arguments.is_empty() {
            let mut pending = Vec::new();
            let mut seen = FxHashSet::default();
            for (version, before, expression) in &mut pairs {
                let Some(inputs) = arguments.get(before) else { continue };
                pending.clear();
                pending.extend_from_slice(inputs);
                seen.clear();
                seen.insert(*before);
                *expression = true;
                while let Some(next) = pending.pop() {
                    if next == *version {
                        *expression = false;
                        break;
                    }
                    if seen.insert(next) && let Some(more) = arguments.get(&next) {
                        pending.extend_from_slice(more);
                    }
                }
            }
        }
        drop(arguments);
        self.assignments = pairs.into_iter().map(|(version, before, expression)| {
            let pair = (self.local(version).clone(), self.local(before).clone());
            pair.0.0.lock().4.assigned = true;
            if !expression { pair.1.0.lock().4.assigned = true; }
            pair
        }).collect();
    }

    /// No loop variable is among the captures, so no certificate depends on
    /// the registers or the closes.
    fn record_captured_upvalues(&mut self) {
        if self.captures_upvalue { crate::ssa::close_provenance::record(self.function, &FxHashMap::default()); }
    }

    fn finish(
        self,
        local_count: usize,
        mut passed: FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
    ) -> Constructed {
        super::join_cells_of_one_version(&mut passed);
        (
            local_count,
            RegisterGroups {
                first_id: self.first_id,
                groups: self.versions.into_iter().map(|version| version.register).collect(),
                assignments: self.assignments,
                numbers: std::mem::take(&mut self.function.register_numbers),
            },
            self.upvalues_in.into_iter().collect(),
            passed.into_values().flat_map(|groups| groups.into_values()).collect(),
        )
    }

    /// The bytecode register behind `register`, where the lifter recorded one.
    fn number(&self, register: usize) -> Option<u8> {
        let local = self.registers.get(register)?.as_ref()?;
        let at = local.stable_id().checked_sub(self.function.lifted_ids.start)?;
        self.function.register_numbers.get(at as usize).copied().filter(|&number| number != u8::MAX)
    }

    /// How many statements read each value, also through the joins that take
    /// nothing else (`{ a == b, c }` reads `c` past the join of the test), and
    /// whether a join of several values takes it: one read once that no such
    /// join takes is a temporary.
    fn read_once(&self) -> (crate::ssa::trivial::Aliases, Vec<u32>, Vec<bool>) {
        let joins = self.joins().collect::<Vec<_>>();
        let alike = crate::ssa::trivial::Aliases::solve(
            self.versions.len(), joins.iter().map(|&(id, args)| (id, args.iter().copied())));
        let mut reads = self.versions.iter().map(|version| version.reads).collect::<Vec<_>>();
        let mut joined = vec![false; self.versions.len()];
        for &(parameter, arguments) in &joins {
            let value = alike.value(parameter);
            if alike.removed(parameter) {
                if value != parameter { reads[value as usize] += self.versions[parameter as usize].reads; }
            } else {
                for &argument in arguments { joined[alike.value(argument) as usize] = true; }
            }
        }
        (alike, reads, joined)
    }

    /// The versions `assigned` replaces, where it surely assigns the variable
    /// that held them: one declared nil that nothing has read yet, or one a
    /// closure holds by reference, which Luau does for a variable assigned
    /// again, that nothing else assigns.
    fn replaced(
        &self,
        assigned: &Assigned,
        passed: &FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
        joins: &FxHashSet<u32>,
        // [`Self::loop_held`].
        held: &FxHashSet<u32>,
        // [`Self::read_once`].
        once: &dyn Fn(u32) -> bool,
    ) -> Option<Vec<u32>> {
        let version = &self.versions[assigned.version as usize];
        if version.declares { return None; }
        let found = self.before(assigned)?;
        // `for i = 1, 10 do ... end; local n = 0.5`: a new variable in a
        // register the loop held, no earlier value of it.
        if found.iter().any(|before| held.contains(before)) { return None; }
        let declared = matches!(&found[..], &[before] if self.versions[before as usize].nil && self.versions[before as usize].reads == 0 && !self.versions[before as usize].joined)
            // A table made since in a register below: the variable the nil
            // declared is out of scope, or the table would stand above it,
            // and what is read once there is a temporary (`do local a, b =
            // f() end`, then the key of `{ [1] = x }`).
            && !(once(assigned.version) && self.number(version.register).is_some_and(|own| self.versions.iter().any(|table| {
                table.table && self.number(table.register).is_some_and(|below| below < own)
                    && table.defined > self.versions[found[0] as usize].defined && table.defined < version.defined
            })));
        let alone = || {
            let (local, register) = (version.local.as_ref()?, self.registers[version.register].as_ref()?);
            let cell = passed.get(register).filter(|_| self.function.reassigned_captures.contains(register))?
                .values().find(|cell| cell.contains(local))?;
            cell.iter().all(|member| member == local || joins.contains(&self.version(member))).then_some(())
        };
        (declared || alone().is_some()).then_some(found)
    }

    /// Luau keeps the register of a variable for it throughout its scope: what
    /// is written to it before its last read further down is assigned to it, as
    /// is what is computed from it: a temporary is read once, and a new
    /// variable takes the register of none its value still reads.
    fn assigned_again(
        &self,
        passed: &FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
        initial: Vec<(u32, Vec<u32>)>,
    ) -> AssignmentFacts {
        if self.function.inlined_elsewhere {
            debug_assert!(initial.is_empty());
            return AssignmentFacts::default();
        }
        let parameter_registers = self.original_parameters.iter().filter_map(|parameter| self.register_of(parameter)).collect::<FxHashSet<_>>();
        let joins = self.joins().collect::<Vec<_>>();
        let alike = crate::ssa::trivial::Aliases::solve(
            self.versions.len(), joins.iter().map(|&(id, args)| (id, args.iter().copied())));
        let value = |version| alike.value(version);
        let mut last_reads = self.versions.iter().map(|version| version.last_read).collect::<Vec<_>>();
        let mut readers = self.versions.iter().map(|version| version.readers).collect::<Vec<_>>();
        for &(parameter, _) in &joins {
            if !alike.removed(parameter) { continue; }
            let value = value(parameter) as usize;
            last_reads[value] = last_reads[value].max(last_reads[parameter as usize]);
            readers[value] += readers[parameter as usize];
        }
        let kept = |version: u32| {
            let number = self.versions[version as usize].register;
            self.upvalues[number].is_some() || parameter_registers.contains(&number)
                || self.registers[number].as_ref().is_some_and(|register| passed.contains_key(register))
        };
        let mut versions = (0..self.versions.len() as u32)
            .filter(|version| self.versions[*version as usize].defined != 0 && !alike.removed(*version))
            .map(|version| (self.versions[version as usize].register, self.versions[version as usize].defined, version))
            .collect::<Vec<_>>();
        versions.sort_unstable();
        let mut found = Vec::new();
        for register in versions.chunk_by(|left, right| left.0 == right.0) {
            if register.len() == 1 || kept(register[0].2) { continue; }
            let mut last = register[0].2;
            for &(_, defined, version) in &register[1..] {
                if last_reads[last as usize] > defined && !self.versions[version as usize].copied { found.push((version, last)); }
                if last_reads[version as usize] > last_reads[last as usize] { last = version; }
            }
        }
        let mut variables = found.iter().flat_map(|&(version, before)| [before, version]).collect::<FxHashSet<_>>();
        let mut updates = self.updates.iter()
            .filter(|(_, _, temporary)| temporary.is_none_or(|temporary| temporary == NONE || readers[temporary as usize] == 1))
            .map(|&(version, before, temporary)| (version, value(before), temporary.is_some()))
            .filter(|&(version, before, _)| ![version, before].iter().any(|&version| self.versions[version as usize].copied) && !kept(version))
            .collect::<Vec<_>>();
        loop {
            let known = variables.len();
            for (parameter, arguments) in &joins {
                if variables.contains(&value(*parameter)) || arguments.iter().any(|&argument| variables.contains(&value(argument))) {
                    variables.extend(arguments.iter().chain([parameter]).map(|&version| value(version)));
                }
            }
            updates.retain(|&(version, before, copied)| {
                let variable = copied || variables.contains(&before)
                    || readers[before as usize] > 1 && !self.versions[before as usize].table && self.versions[before as usize].defined != 0;
                if variable {
                    variables.extend([version, before]);
                    found.push((version, before));
                }
                !variable
            });
            if variables.len() == known { break; }
        }
        let stores = found.iter().map(|&(v, _)| v)
            .filter(|&v| !self.versions[v as usize].tested).collect::<FxHashSet<_>>();
        let stored = joins.into_iter()
            .filter(|(_, args)| args.iter().all(|v| stores.contains(v)))
            .map(|(parameter, _)| parameter).collect();
        AssignmentFacts { initial, again: found, stored, parameter_registers, alike }
    }

    /// The versions a `for` loop holds in its register: its control, and the
    /// joins of those.
    fn loop_held(&self) -> FxHashSet<u32> {
        let mut held: FxHashSet<u32> = (0..self.versions.len() as u32).filter(|&version| self.versions[version as usize].loop_control).collect();
        while !held.is_empty() {
            let count = held.len();
            for (block, parameters) in self.parameters.iter().enumerate() {
                for &(parameter, first) in parameters {
                    if !held.contains(&parameter) && self.arguments[first..first + self.incoming_of[block].len()].iter().any(|argument| held.contains(argument)) {
                        held.insert(parameter);
                    }
                }
            }
            if held.len() == count { break; }
        }
        held
    }

    /// The versions the register held before `assigned`. `None` where some
    /// path gives it no value, or ends the scope of what it held: no variable
    /// lived there.
    fn before(&self, assigned: &Assigned) -> Option<Vec<u32>> {
        let register = self.versions[assigned.version as usize].register;
        // `for ... do local j = i * 2; t[i] = function() return j end end` closes
        // `j` before the loop comes back to it.
        if self.closed(assigned.block, Some(assigned.version), register) { return None; }
        if let Some(before) = assigned.before { return Some(vec![before]); }
        let mut seen = FxHashSet::default();
        let mut pending = vec![assigned.block];
        let mut found = Vec::new();
        while let Some(block) = pending.pop() {
            let edges = &self.incoming[self.incoming_of[block].clone()];
            // shortcut: 64 blocks, look further if a variable assigned far from its declaration matters.
            if edges.is_empty() || seen.len() == 64 { return None; }
            for &(_, from) in edges {
                if !seen.insert(from) { continue; }
                if self.closed(from, None, register) { return None; }
                match self.definitions.get(from, register) {
                    Some(version) => found.push(version),
                    None => pending.push(from),
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        // A loop brings the version itself back.
        found.retain(|&version| version != assigned.version);
        Some(found)
    }

    /// Whether a CLOSEUPVALS of `register` is the last thing that happens to it
    /// in `block`, before the statement that writes `version` if one is given.
    fn closed(&self, block: usize, version: Option<u32>, register: usize) -> bool {
        // Without a capture nothing is closed.
        if !self.captures_register { return false; }
        let name = self.registers[register].as_ref();
        let block = self.function.block(self.dfs[block]).unwrap();
        let mut past = version.is_none();
        for statement in block.iter().rev() {
            if let ast::Statement::Close(close) = statement {
                if past && name.is_some_and(|name| close.locals.contains(name)) { return true; }
                continue;
            }
            let mut writes = None;
            statement.visit_local_writes(&mut |written| {
                let id = self.version(written);
                if self.versions[id as usize].register == register { writes = Some(id); }
                writes.is_none()
            });
            if past && writes.is_some() { return false; }
            past |= writes.is_some() && writes == version;
        }
        false
    }

    /// Luau never reuses the register of a parameter: a closure that captures
    /// one holds every value assigned to it.
    fn join_parameter_cells(&self, passed: &mut FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>) {
        for (parameter, entry) in self.original_parameters.iter().zip(&self.function.parameters) {
            let Some(cells) = passed.get_mut(parameter) else { continue };
            let Some(&opened) = cells.keys().min() else { continue };
            let register = self.register_of(parameter);
            // The entry value has no register of its own where nothing reads it.
            *cells = FxHashMap::from_iter([(opened, self.versions.iter().filter(|version| Some(version.register) == register)
                .filter_map(|version| version.local.clone()).chain([entry.clone()]).collect())]);
        }
    }

    /// A closure that captures a variable holds every value assigned to it.
    fn join_assigned_cells(
        &self,
        replaced: &[(u32, Vec<u32>)],
        passed: &mut FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
    ) {
        if passed.is_empty() { return; }
        let arguments = self.parameters.iter().enumerate().flat_map(|(block, parameters)| {
            let edges = self.incoming_of[block].len();
            parameters.iter().map(move |&(parameter, first)| (parameter, first..first + edges))
        }).collect::<FxHashMap<_, _>>();
        // A cell nothing but a join gives its value was assigned before it.
        let joined = passed.iter().filter(|(register, _)| !self.function.inlined_elsewhere && self.function.reassigned_captures.contains(*register))
            .flat_map(|(_, cells)| cells.values())
            .filter(|cell| cell.iter().all(|member| arguments.contains_key(&self.version(member))))
            .flatten()
            .map(|member| { let version = self.version(member); (version, vec![version]) })
            .collect::<Vec<_>>();
        for (version, replaced) in replaced.iter().chain(&joined) {
            let register = self.versions[*version as usize].register;
            let Some(cells) = passed.get_mut(self.registers[register].as_ref().unwrap()) else { continue };
            let holder = |cells: &FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>, version: u32| {
                let local = self.versions[version as usize].local.as_ref()?;
                cells.iter().filter(|(_, cell)| cell.contains(local)).map(|(&opened, _)| opened).min()
            };
            let Some(opened) = holder(cells, *version) else { continue };
            let mut pending = replaced.clone();
            let mut seen = FxHashSet::default();
            while let Some(before) = pending.pop() {
                if !seen.insert(before) { continue; }
                match holder(cells, before) {
                    Some(holder) if holder == opened => {}
                    Some(holder) => {
                        let cell = cells.remove(&holder).unwrap();
                        cells.get_mut(&opened).unwrap().extend(cell);
                    }
                    None => {}
                }
                cells.get_mut(&opened).unwrap().extend(self.versions[before as usize].local.clone());
                if let Some(arguments) = arguments.get(&before) {
                    pending.extend(&self.arguments[arguments.clone()]);
                }
            }
        }
    }

    /// The values `if x == K then x = y end` gives a variable: the one kept,
    /// and where both meet.
    fn defaults(&self) -> Vec<u32> {
        let mut found = Vec::new();
        for (parameters, edges) in self.parameters.iter().zip(&self.incoming_of) {
            if parameters.is_empty() { continue; }
            let edges = &self.incoming[edges.clone()];
            for (stored, &(_, arm)) in edges.iter().enumerate() {
                let &[(_, branch)] = &self.incoming[self.incoming_of[arm].clone()] else { continue };
                let Some(kept) = edges.iter().position(|&(_, from)| from == branch) else { continue };
                let Some(ast::Statement::If(test)) = self.function.block(self.dfs[branch]).and_then(|block| block.last()) else { continue };
                let ast::RValue::Binary(ast::Binary {
                    left: box ast::RValue::Local(tested), right: box ast::RValue::Literal(_),
                    operation: ast::BinaryOperation::Equal | ast::BinaryOperation::NotEqual, ..
                }) = &test.condition else { continue };
                let register = self.register_of(tested);
                found.extend(parameters.iter()
                    .filter(|&&(parameter, first)| Some(self.versions[parameter as usize].register) == register
                        && self.arguments[first + kept] != self.arguments[first + stored])
                    .flat_map(|&(parameter, first)| [parameter, self.arguments[first + kept]]));
            }
        }
        found
    }

    /// Every parameter and its arguments.
    fn joins(&self) -> impl Iterator<Item = (u32, &[u32])> {
        self.parameters.iter().zip(&self.incoming_of).flat_map(move |(parameters, edges)| {
            parameters.iter().map(move |&(parameter, first)| (parameter, &self.arguments[first..first + edges.len()]))
        })
    }

    /// The versions that join a different one of their register in a parameter.
    fn joined_versions(&self, alike: &crate::ssa::trivial::Aliases) -> FxHashSet<u32> {
        self.joins().filter(|(parameter, _)| !alike.removed(*parameter))
            .flat_map(|(_, arguments)| arguments.iter().copied()).collect()
    }

    /// The copies that became another name of their value: where they stand,
    /// in order of block and statement, and what they define.
    fn propagate_copies(
        &mut self,
        passed: &FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
        assignments: &AssignmentFacts,
        defaults: Vec<u32>,
    ) -> Vec<((usize, usize), u32)> {
        let _timer = ast::prof::Timer::new(&ast::prof::C_PROPAGATE);
        let _phase = ast::telemetry::Span::new("SSA_PROPAGATE_COPIES");
        if self.copies.is_empty() { return Vec::new(); }
        let cells = self.registers.iter().zip(&self.upvalues)
            .map(|(register, upvalue)| upvalue.is_some()
                || register.as_ref().is_some_and(|register| !passed.is_empty() && passed.contains_key(register)))
            .collect::<Vec<_>>();
        let mut copies = std::mem::take(&mut self.copies);
        // An assignment retains its register. Only the original joins
        // are consulted here, before any operands have been rewritten.
        let variables = assignments.initial.iter()
            .flat_map(|(version, earlier)| earlier.iter().chain([version])).copied()
            .chain(assignments.again.iter().flat_map(|&(version, earlier)| [earlier, version]))
            .chain(defaults).collect::<FxHashSet<_>>();
        let cell = |version: u32| cells[self.versions[version as usize].register];
        // `a or b` tests a copy of `a`.
        let takes_over = |copy: &Copy| !self.function.inlined_elsewhere && self.versions[copy.from as usize].joined && !self.versions[copy.from as usize].tested
            && self.versions[copy.to as usize].reads > 1 && !self.versions[copy.from as usize].copied
            && !cell(copy.from) && !cell(copy.to);
        let joined = if copies.iter().any(takes_over) { self.joined_versions(&assignments.alike) } else { FxHashSet::default() };
        let mut assigned = Vec::new();
        copies.retain(|copy| {
            let assigns = assignments.parameter_registers.contains(&self.versions[copy.from as usize].register) || variables.contains(&copy.from)
                || takes_over(copy) && joined.contains(&copy.from);
            if assigns { assigned.push(copy.from); }
            !assigns && !variables.contains(&copy.to)
        });
        for version in assigned { self.versions[version as usize].assigned = true; }
        copies.sort_unstable_by_key(|copy| (self.dfs[copy.block], copy.statement));
        let mut gone = Vec::new();
        for copy in copies {
            let to = self.value(copy.to);
            if !cells[self.versions[copy.from as usize].register] && !cells[self.versions[to as usize].register]
                && self.compatible(copy.from, to)
            {
                self.versions[copy.from as usize].value = to;
                gone.push(((copy.block, copy.statement), copy.from));
            }
        }
        gone.sort_unstable();
        gone
    }

    /// A version without a local has no source evidence.
    fn compatible(&self, left: u32, right: u32) -> bool {
        match (&self.versions[left as usize].local, &self.versions[right as usize].local) {
            (Some(left), Some(right)) => left.source_bindings_compatible(right),
            _ => true,
        }
    }

    /// [`remove_unnecessary_params`] without cells: every argument is a local
    /// and the edges of a block agree. A block is reached without passing it
    /// first, so a parameter with one value never takes it from its own block.
    fn remove_parameters(&mut self) -> Vec<u32> {
        let _timer = ast::prof::Timer::new(&ast::prof::C_REMOVE_PARAMS);
        let _phase = ast::telemetry::Span::new("SSA_CONSTRUCT_REMOVE_PARAMS");
        let mut blocks = (0..self.dfs.len()).filter(|&block| !self.parameters[block].is_empty()).collect::<Vec<_>>();
        blocks.sort_unstable_by_key(|&block| self.dfs[block]);
        let mut removed = Vec::new();
        let mut value_of = Vec::new();
        for block in blocks {
            let edges = self.incoming_of[block].len();
            let mut parameters = std::mem::take(&mut self.parameters[block]);
            let values = removed.len();
            value_of.clear();
            parameters.retain(|&(parameter, first)| {
                let arguments = &self.arguments[first..first + edges];
                if arguments.iter().any(|argument| *argument != arguments[0]) { return true; }
                let value = self.value(arguments[0]);
                if value != parameter {
                    if !self.compatible(parameter, value) { return true; }
                    removed.push(parameter);
                    value_of.push(value);
                }
                false
            });
            for (&parameter, value) in removed[values..].iter().zip(value_of.iter().copied()) {
                self.versions[parameter as usize].value = value;
            }
            self.parameters[block] = parameters;
        }
        removed
    }

    fn map_capture_proofs(&mut self) {
        let map = self.function.iteration_capture_proofs.keys().chain(self.function.iteration_capture_obligations.keys())
            .filter_map(|local| {
                let version = self.version(local);
                let value = self.versions[version as usize].value;
                (value != version).then(|| (local.clone(), self.versions[value as usize].local.clone().unwrap()))
            }).collect::<FxHashMap<_, _>>();
        crate::ssa::close_provenance::apply_local_map(self.function, &map);
    }

    /// Diagnostics record the maps, and which of two type hints a version
    /// keeps depends on their order: rewrite the function after each step.
    fn finish_in_place(
        mut self,
        local_count: usize,
        mut passed: FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
    ) -> Constructed {
        for block in self.function.blocks_mut() {
            block.retain(|statement| !matches!(statement, ast::Statement::Close(_)));
        }
        let mut map = FxHashMap::default();
        for node in self.function.graph().node_indices().collect::<Vec<_>>() {
            let mut statements = std::mem::take(&mut self.function.block_mut(node).unwrap().0);
            statements.retain(|statement| {
                let Some((from, mut to)) = statement.as_assign()
                    .filter(|assign| assign.left.len() == 1 && assign.right.len() == 1)
                    .and_then(|assign| Some((assign.left[0].as_local()?, assign.right[0].as_local()?)))
                else {
                    return true;
                };
                while let Some(next) = map.get(to) { to = next; }
                let cell = |local: &RcLocal| {
                    let register = self.versions[self.version(local) as usize].register;
                    self.upvalues[register].is_some() || passed.contains_key(self.registers[register].as_ref().unwrap())
                };
                if cell(from) || cell(to) || !from.source_bindings_compatible(to) { return true; }
                map.insert(from.clone(), to.clone());
                false
            });
            self.function.block_mut(node).unwrap().0 = statements;
        }
        self.apply(map, &mut passed);
        let mut map = FxHashMap::default();
        remove_unnecessary_params(self.function, &mut map, None, None);
        self.apply(map, &mut passed);
        if !self.entry_nils.is_empty()
            && self.function.graph().edge_weights().any(|edge| !edge.arguments.is_empty())
        {
            let entry = self.dfs[0];
            let versions = self.entry_nils.clone();
            let mut prefix: Vec<ast::Statement> = versions.into_iter().filter_map(|version| {
                (self.versions[version as usize].value == version).then(|| {
                    let local = self.local(version).clone();
                    ast::Assign::new(vec![local.into()], vec![ast::Literal::Nil.into()]).into()
                })
            }).collect();
            if !prefix.is_empty() {
                let block = self.function.block_mut(entry).unwrap();
                prefix.extend(std::mem::take(&mut block.0));
                block.0 = prefix;
            }
        }
        self.finish(local_count, passed)
    }

    fn apply(
        &mut self,
        map: FxHashMap<RcLocal, RcLocal>,
        passed: &mut FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
    ) {
        for (from, to) in &map {
            let (from, to) = (self.version(from), self.version(to));
            self.versions[from as usize].value = to;
        }
        self.inherit(&[], passed);
        apply_local_map(self.function, map);
    }
}
