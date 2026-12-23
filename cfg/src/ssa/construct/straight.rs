//! SSA construction of code without branches while it is lifted: a register
//! has one value to read, so every statement is written in versions, in one
//! walk, as soon as it stands.
use ast::{LocalRw, RcLocal, Statement};
use petgraph::stable_graph::NodeIndex;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{versions::Constructed, RegisterGroups};
use crate::{function::Function, ssa::inline::{Reads, Usages}};

/// The versions of a function whose register locals are minted from `lifted`
/// on, its upvalues first. No closure captures one of its registers by
/// reference.
#[derive(Debug, Clone)]
pub struct Straight {
    node: NodeIndex,
    lifted: u64,
    first_id: u64,
    /// The version each register holds.
    current: Vec<Option<RcLocal>>,
    /// The register of every version, and its reads.
    registers: Vec<usize>,
    reads: Vec<Reads>,
    /// The versions of every incoming upvalue.
    cells: Vec<(RcLocal, FxHashSet<RcLocal>)>,
    /// The registers read before they are written, and their versions.
    entry: Vec<(usize, RcLocal)>,
    statements: usize,
    captures_cell: bool,
}

/// The name a closure gives the local it is assigned to.
pub fn function_binding(closure: &ast::Closure) -> Option<ast::SourceBinding> {
    let function = closure.function.lock();
    let name = function.name.as_ref().filter(|name| ast::valid_source_name(name))?;
    Some(ast::SourceBinding {
        origin: ast::BindingOrigin::Function { prototype: function.bytecode_proto_id? }, name: name.clone(),
    })
}

impl Straight {
    pub fn new(node: NodeIndex, lifted: u64, first_id: u64, upvalues: &[RcLocal], parameters: &[RcLocal]) -> Self {
        for parameter in parameters { parameter.0.lock().4.parameter = true; }
        Self {
            node, lifted, first_id,
            current: Vec::new(), registers: Vec::new(), reads: Vec::new(),
            cells: upvalues.iter().map(|upvalue| (upvalue.clone(), FxHashSet::default())).collect(),
            entry: Vec::new(), statements: 0, captures_cell: false,
        }
    }

    fn register(&mut self, local: &RcLocal) -> usize {
        let register = local.stable_id().checked_sub(self.lifted).unwrap() as usize;
        if register >= self.current.len() { self.current.resize(register + 1, None); }
        register
    }

    /// The id of the next version, of `register` if it is one's.
    fn number(&mut self, register: usize) -> u64 {
        self.registers.push(register);
        self.reads.push(Reads::default());
        self.first_id + self.registers.len() as u64 - 1
    }

    fn mint(&mut self, register: usize) -> RcLocal {
        let version = RcLocal::with_id(self.number(register));
        if let Some((_, versions)) = self.cells.get_mut(register) { versions.insert(version.clone()); }
        self.current[register] = Some(version.clone());
        version
    }

    fn find(&mut self, local: &RcLocal) -> RcLocal {
        let register = self.register(local);
        if let Some(version) = &self.current[register] { return version.clone(); }
        let version = self.mint(register);
        version.inherit_source_bindings(local);
        if register >= self.cells.len() { self.entry.push((register, version.clone())); }
        version
    }

    /// Number what SSA construction would for a moved value (see
    /// [`Function::moved_versions`]).
    pub fn moved(&mut self, read: Option<&RcLocal>) {
        match read {
            Some(local) => { self.find(local); }
            None => { self.number(usize::MAX); }
        }
    }

    pub fn statement(&mut self, statement: &mut Statement) {
        // A closure may capture the variable it is assigned to.
        let mut closure = None;
        match statement {
            Statement::Assign(assign) => match (&assign.left[..], &assign.right[..]) {
                ([ast::LValue::Local(to)], [ast::RValue::Local(from)]) => {
                    let value = self.find(from);
                    let (to, from) = (self.register(to), self.register(from));
                    if to >= self.cells.len() && from >= self.cells.len() {
                        self.number(to);
                        self.current[to] = Some(value);
                        *statement = ast::Empty {}.into();
                        return;
                    }
                }
                (left, right) => for value in right {
                    let ast::RValue::Closure(value) = value else { continue };
                    self.captures_cell |= value.upvalues.iter().any(|upvalue| matches!(upvalue, ast::Upvalue::Ref(_)));
                    if let ([ast::LValue::Local(local)], [_]) = (left, right) {
                        let register = self.register(local);
                        let version = self.mint(register);
                        if let Some(binding) = function_binding(value) { version.0.lock().add_source_binding(binding); }
                        closure = Some(version);
                    }
                },
            },
            Statement::Close(_) => {
                *statement = ast::Empty {}.into();
                return;
            }
            _ => {}
        }
        statement.visit_local_reads_mut(&mut |local| {
            *local = self.find(local);
            let reads = &mut self.reads[(local.stable_id() - self.first_id) as usize];
            reads.add(self.node, self.statements);
            true
        });
        statement.visit_local_writes_mut(&mut |local| {
            *local = closure.take().unwrap_or_else(|| {
                let register = self.register(local);
                self.mint(register)
            });
            true
        });
        self.statements += 1;
    }

    /// Give `function` its parameters, and construction the rest.
    pub fn finish(mut self, function: &mut Function) {
        if !self.entry.is_empty() {
            for parameter in &mut function.parameters {
                let register = self.register(parameter);
                let version = match self.entry.iter().find(|entry| entry.0 == register) {
                    Some((_, version)) => version.clone(),
                    None => RcLocal::with_id(self.number(usize::MAX)),
                };
                version.inherit_source_bindings(parameter);
                *parameter = version;
            }
        }
        function.straight = Some(Box::new(self));
    }

    pub(super) fn constructed(self, function: &mut Function) -> Constructed {
        assert_eq!(function.minted_ids, self.first_id);
        ast::set_local_id_base(self.first_id + self.registers.len() as u64);
        function.usages = Some(Usages::of(function, self.reads));
        if self.captures_cell { crate::ssa::close_provenance::record(function, &FxHashMap::default()); }
        let cells = self.cells.into_iter().map(|(upvalue, mut versions)| {
            // As often as the general construction: their order reaches coalescing.
            if versions.len() > 1 {
                for _ in 0..3 { versions = versions.into_iter().collect(); }
            }
            (upvalue, versions)
        }).collect();
        (self.registers.len(), RegisterGroups { first_id: self.first_id, groups: self.registers, ..Default::default() }, cells, Vec::new())
    }
}
