//! One variable for the versions a register holds where paths meet. A
//! register keeps one value at a time, so versions that a join brings
//! together share storage without any copy at an edge. Only a value moved out
//! of that register before it changes needs a local of its own.

use super::{DecisionKind, Site, flow::Flow, storage::Storage};
use crate::{engine::ir::*, instruction::Instruction, op_code::OpCode::*};

#[derive(Default)]
pub(super) struct Webs {
    /// Union-find over values. Empty where every value has storage of its own.
    parent: Vec<u32>,
    size: Vec<u32>,
    /// (variable, operation) of each store, in that order.
    stores: Vec<(u32, OpId)>,
    /// MOVEs that read a variable a later store changes.
    pub snapshots: Vec<OpId>,
    /// The variables closures share.
    shared: Vec<ValueId>,
    /// MOVEs of a result its call already stores in place.
    pub placed: Vec<OpId>,
    /// Where each variable is declared.
    pub sites: Vec<(u32, Site)>,
    /// LOADNILs nothing reads that declare a variable.
    declarations: Vec<(OpId, u32)>,
}

impl Webs {
    pub fn root(&self, value: ValueId) -> Option<u32> {
        if self.parent.is_empty() {
            return None;
        }
        let root = self.find_root(value);
        (self.size[root as usize] > 1).then_some(root)
    }

    fn find_root(&self, value: ValueId) -> u32 {
        let mut at = value.0;
        while self.parent[at as usize] != at {
            at = self.parent[at as usize];
        }
        at
    }

    fn join(&mut self, values: usize, a: ValueId, b: ValueId) {
        if self.parent.is_empty() {
            self.parent = (0..values as u32).collect();
            self.size = vec![1; values];
        }
        let find = |parent: &mut Vec<u32>, mut at: u32| {
            while parent[at as usize] != at {
                let up = parent[at as usize];
                parent[at as usize] = parent[up as usize];
                at = up;
            }
            at
        };
        let (a, b) = (find(&mut self.parent, a.0), find(&mut self.parent, b.0));
        // A parameter keeps the number of its register.
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        if a != b {
            self.parent[b as usize] = a;
            self.size[a as usize] += self.size[b as usize];
        }
    }

    pub fn find(
        ir: &FunctionIr<'_>,
        flow: &Flow,
        storage: &Storage,
        parameters: usize,
        copied: &dyn Fn(&Op) -> bool,
        built: &dyn Fn(OpId) -> bool,
        reused: bool,
    ) -> Self {
        let mut webs = Self::default();
        let n = ir.values.len();
        let inner = |value: ValueId| flow.inner.get(value.index()).copied().unwrap_or(false);
        let decided = |output: ValueId| {
            flow.decisions
                .iter()
                .filter(move |decision| decision.output == output)
        };
        if ir.blocks.len() > 1 {
            for (i, value) in ir.values.iter().enumerate() {
                let Definition::Join { inputs, .. } = value.definition else {
                    continue;
                };
                let output = ValueId(i as u32);
                if decided(output).any(|decision| decision.kind == DecisionKind::Whole) {
                    continue;
                }
                for input in &ir.incoming[inputs.indices()] {
                    let source = ir.edges[input.edge.index()].source;
                    if decided(output).any(|decision| {
                        ir.op(decision.head).block <= source && source <= decision.last
                    }) {
                        continue;
                    }
                    webs.join(n, output, input.value);
                }
                // Several statements store into it even if each is a decision.
                if decided(output).next().is_some() {
                    webs.join(n, output, output);
                    let root = webs.find_root(output);
                    webs.size[root as usize] += 1;
                }
            }
        }
        for (value, old) in storage.updates() {
            webs.join(n, old, value);
        }
        // A parameter's register holds nothing else.
        if parameters != 0 {
            for (i, value) in ir.values.iter().enumerate().skip(parameters) {
                let id = ValueId(i as u32);
                if usize::from(value.reg.0) < parameters
                    && !inner(id)
                    && match value.definition {
                        // In a copy of the function the argument is a value of
                        // the caller: the update has a local of its own there.
                        Definition::Result(op) => {
                            !copied(ir.op(op))
                                && (value.uses != 0
                                    || opcode(ir.instruction(op)) != LOP_LOADNIL)
                        }
                        Definition::Join { block, .. } => {
                            !copied(&ir.ops[ir.blocks[block.index()].ops.start as usize])
                        }
                        _ => false,
                    }
                {
                    webs.join(n, ValueId(u32::from(value.reg.0)), id);
                }
            }
        }
        webs.declared(ir, flow, parameters, copied, &inner);
        webs.captured(ir, flow, &inner);
        webs.results(ir, flow, copied, &inner);
        webs.updates(ir, flow, parameters, copied, &inner, reused);
        // A result goes down to its variable in steps, the last one first.
        for _ in 0..2 {
            let placed = webs.placed.len();
            webs.settled(ir, flow, parameters, copied, built, &inner);
            if webs.placed.len() == placed {
                break;
            }
        }
        webs.placed.sort_unstable();
        webs.outlive(ir, flow, &inner);
        if webs.parent.is_empty() && webs.shared.is_empty() {
            return webs;
        }
        webs.index(ir, flow, &inner);
        webs.snapshots(ir, flow, &inner);
        webs
    }

    /// `a, b = f()` moves each result of the call down to its variable. The
    /// statement stores them there at once.
    fn results(
        &mut self,
        ir: &FunctionIr<'_>,
        flow: &Flow,
        copied: &dyn Fn(&Op) -> bool,
        inner: &dyn Fn(ValueId) -> bool,
    ) {
        let n = ir.values.len();
        for (i, op) in ir.ops.iter().enumerate() {
            let count = op.writes.len();
            if count < 2 || op.effect != Effect::Call || copied(op) {
                continue;
            }
            let moved = |k: usize| {
                let copy = OpId((i + 1 + k) as u32);
                let next = ir.ops.get(copy.index())?;
                if next.block != op.block || opcode(ir.instruction(copy)) != LOP_MOVE {
                    return None;
                }
                let source = ir.operands(copy)[0];
                let value = ValueId(next.writes.start);
                (op.writes.indices().contains(&source.index())
                    && ir.value(source).uses == 1
                    && ir.value(value).uses != 0
                    && !inner(value)
                    && !self.operand(ir, flow, value)
                    && ir.value(value).reg < ir.values[op.writes.start as usize].reg)
                    .then_some((copy, source, value))
            };
            let Some(pairs) = (0..count).map(moved).collect::<Option<Vec<_>>>() else {
                continue;
            };
            for (copy, source, value) in pairs {
                self.join(n, source, value);
                self.placed.push(copy);
            }
        }
    }

    /// A nil nothing reads is a local without a value. Its register belongs to
    /// it for the rest of the block that declares it.
    fn declared(
        &mut self,
        ir: &FunctionIr<'_>,
        flow: &Flow,
        parameters: usize,
        copied: &dyn Fn(&Op) -> bool,
        inner: &dyn Fn(ValueId) -> bool,
    ) {
        if ir.blocks.len() == 1 {
            return;
        }
        let n = ir.values.len();
        // (register, range, first version stored after the nil, the nil)
        let mut open: Vec<(Reg, u32, Option<ValueId>, OpId)> = Vec::new();
        for (i, op) in ir.ops.iter().enumerate() {
            let range = flow.lexical[op.block.index()];
            for slot in op.writes.indices() {
                let value = ValueId(slot as u32);
                let reg = ir.value(value).reg;
                if inner(value) || usize::from(reg.0) < parameters {
                    continue;
                }
                let at = open.iter().position(|&(held, outer, ..)| held == reg && flow.encloses(outer, range));
                // An operand in the frame of what reads it: Luau gives a
                // register to a temporary only once the local in it is out
                // of scope, as at the end of a `do` block. `return a, b`
                // reads locals where they are.
                if let Some(at) = at
                    && (self.operand(ir, flow, value)
                        && opcode(ir.instruction(flow.reads[value.index()].1)) != LOP_RETURN
                        || super::constructors::field_operand(ir, &flow.reads, value, open[at].3))
                {
                    open.remove(at);
                    continue;
                }
                if let Some(at) = at {
                    if ir.value(value).uses != 0 {
                        match open[at].2 {
                            Some(first) => self.join(n, first, value),
                            None => open[at].2 = Some(value),
                        }
                    }
                } else if ir.value(value).uses == 0
                    && op.writes.len() == 1
                    && opcode(ir.instruction(OpId(i as u32))) == LOP_LOADNIL
                    && !copied(op)
                {
                    open.retain(|&(held, ..)| held != reg);
                    open.push((reg, range, None, OpId(i as u32)));
                }
            }
        }
    }

    /// A value a closure made outside the branch that makes it shares, the
    /// other branch leaving the function: `local x if c then x = f() else
    /// return end g(function() x() end)`. Stored once, it still needs a
    /// declaration above.
    fn outlive(&mut self, ir: &FunctionIr<'_>, flow: &Flow, inner: &dyn Fn(ValueId) -> bool) {
        if ir.blocks.len() == 1 {
            return;
        }
        for op in ir.closures.iter().map(|site| ir.op(site.op)) {
            for &value in &ir.reads[op.reads.indices()] {
                let Definition::Result(made) = ir.value(value).definition else {
                    continue;
                };
                let (made, read) = (ir.op(made).block, op.block);
                if made != read
                    && !flow.encloses(flow.lexical[made.index()], flow.lexical[read.index()])
                    && !inner(value)
                    && self.root(value).is_none()
                {
                    self.join(ir.values.len(), value, value);
                    let root = self.find_root(value);
                    self.size[root as usize] += 1;
                }
            }
        }
    }

    /// What a closure captures by reference is a local of the source, and its
    /// register holds nothing else until that local goes out of scope.
    fn captured(
        &mut self,
        ir: &FunctionIr<'_>,
        flow: &Flow,
        inner: &dyn Fn(ValueId) -> bool,
    ) {
        let n = ir.values.len();
        for site in &ir.closures {
            let mut reads = ir.operands(site.op).iter();
            for capture in &ir.captures[site.captures.indices()] {
                if matches!(capture, Capture::Parent(_)) {
                    continue;
                }
                let &value = reads.next().unwrap();
                if !matches!(capture, Capture::Reference(_)) || self.shared.contains(&value) {
                    continue;
                }
                self.shared.push(value);
                let web = self.root(value);
                let reg = ir.value(value).reg;
                let of = |other: ValueId| {
                    other == value || web.is_some() && self.root(other) == web
                };
                // Where the variable is declared: above all it holds so far.
                let mut range = None;
                let mut first = 0;
                for (slot, other) in ir.values.iter().enumerate() {
                    if !of(ValueId(slot as u32)) {
                        continue;
                    }
                    let (at, stored) = match other.definition {
                        Definition::Parameter => (0, 0),
                        Definition::Result(id) => {
                            (id.index(), flow.lexical[ir.op(id).block.index()])
                        }
                        _ => continue,
                    };
                    let found = range.get_or_insert(stored);
                    first = if *found == stored && first == 0 { at } else { first.min(at) };
                    *found = flow.common(*found, stored);
                }
                let Some(range) = range else { continue };
                let mut stores = Vec::new();
                for op in &ir.ops[first + 1..] {
                    let here = flow.lexical[op.block.index()];
                    if !flow.encloses(range, here) {
                        continue;
                    }
                    if matches!(op.effect, Effect::Close(low) if low <= reg) && here == range {
                        break;
                    }
                    stores.extend(op.writes.indices().map(|slot| ValueId(slot as u32)).filter(
                        |&stored| ir.value(stored).reg == reg && !inner(stored) && !of(stored),
                    ));
                }
                for stored in stores {
                    self.join(n, value, stored);
                }
            }
        }
    }

    /// Whether a closure may change the variable a value is in.
    fn is_shared(&self, value: ValueId) -> bool {
        self.shared.iter().any(|&shared| {
            shared == value || self.root(shared).is_some() && self.root(shared) == self.root(value)
        })
    }

    /// A copy of a helper moves its local into the result of the call where the
    /// helper returns it, and takes its argument over where the helper copies
    /// its parameter. Nothing of it stores into the first of the two any more:
    /// both forms keep one variable.
    fn settled(
        &mut self,
        ir: &FunctionIr<'_>,
        flow: &Flow,
        parameters: usize,
        copied: &dyn Fn(&Op) -> bool,
        built: &dyn Fn(OpId) -> bool,
        inner: &dyn Fn(ValueId) -> bool,
    ) {
        let n = ir.values.len();
        // The operations each loop runs again.
        let mut rounds: Option<Vec<std::ops::Range<usize>>> = None;
        for (i, op) in ir.ops.iter().enumerate() {
            let id = OpId(i as u32);
            if opcode(ir.instruction(id)) != LOP_MOVE || !copied(op) || ir.unreachable(op.block) {
                continue;
            }
            let value = ValueId(op.writes.start);
            let source = ir.operands(id)[0];
            if inner(value)
                || self.operand(ir, flow, value)
                || self.root(value).is_none() && ir.value(value).uses < 2
                || self.root(value) == self.root(source) && self.root(value).is_some()
            {
                continue;
            }
            let given = match ir.value(source).definition {
                Definition::Parameter => source.index() < parameters,
                Definition::Result(made) => {
                    copied(ir.op(made)) && !matches!(ir.op(made).form, Form::For(_)) && !built(made)
                }
                Definition::Join { .. } => self.root(source).is_some(),
                Definition::Alias(_) => false,
            };
            // A closure keeps the variable it shares, whatever the copy of it
            // goes on to hold.
            if !given || self.is_shared(source) || self.is_shared(value) {
                continue;
            }
            let (from, into) = (self.root(source), self.root(value));
            let of = |web: Option<u32>, one: ValueId, value: ValueId| {
                value == one || web.is_some() && self.root(value) == web
            };
            // Every operation that has to do with the source, and with the
            // variable it goes to.
            let (mut old, mut new) = (Vec::new(), Vec::new());
            let (mut stored, mut stores) = (false, Vec::new());
            // A copy of what the variable held before reads it as well.
            let mut copies = Vec::new();
            for (j, other) in ir.ops.iter().enumerate() {
                if j == i || ir.unreachable(other.block) {
                    continue;
                }
                if opcode(ir.instruction(OpId(j as u32))) == LOP_MOVE {
                    let read = ir.operands(OpId(j as u32))[0];
                    if of(into, value, read) || copies.contains(&read) {
                        copies.push(ValueId(other.writes.start));
                    }
                }
                let touched = || {
                    other
                        .writes
                        .indices()
                        .map(|slot| ValueId(slot as u32))
                        .chain(ir.operands(OpId(j as u32)).iter().copied())
                };
                let range = flow.lexical[other.block.index()];
                if touched().any(|value| of(from, source, value)) {
                    old.push((j, range));
                    if j > i && !touched().all(|value| value == source || !of(from, source, value)) {
                        stored = true;
                    }
                }
                if touched().any(|touched| of(into, value, touched) || copies.contains(&touched)) {
                    new.push((j, range));
                    if other.writes.indices().any(|slot| of(into, value, ValueId(slot as u32))) {
                        stores.push((j, range));
                    }
                }
            }
            let here = (i, flow.lexical[op.block.index()]);
            let follows = |a: (usize, u32), b: (usize, u32)| a.0 < b.0 && !flow.exclusive(a.1, b.1);
            let first = old.first().map_or(i, |&(j, _)| j);
            // With other results beside it the copy reads its local on.
            let (reads, reader) = flow.reads[value.index()];
            let last = if reads == 1 && self.placed.contains(&reader) { reader.index() } else { i };
            let beside = [last.wrapping_sub(1), last + 1].into_iter().any(|beside| {
                ir.ops.get(beside).is_some_and(|other| {
                    opcode(ir.instruction(OpId(beside as u32))) == LOP_MOVE
                        && copied(other)
                        && self.root(ValueId(other.writes.start)).is_some()
                })
            });
            let overwritten = |&used: &(usize, u32)| {
                follows(here, used)
                    && (stored
                        || !beside
                        || stores.iter().any(|&store| follows(here, store) && follows(store, used)))
            };
            // The next round reads the source again, from before the loop.
            let made = match ir.value(source).definition {
                Definition::Result(made) => made.index(),
                Definition::Join { block, .. } => ir.blocks[block.index()].ops.start as usize,
                _ => 0,
            };
            let rounds = rounds.get_or_insert_with(|| {
                let first = |block: BlockId| ir.blocks[block.index()].ops.indices();
                let loops = flow.loops.iter().map(|l| first(l.head).start..first(l.latch).end);
                let steps = ir.ops.iter().enumerate().filter_map(|(i, op)| match op.form {
                    Form::For(pair) => Some(i + 1..ir.by_pc[pair.step.index()].index() + 1),
                    _ => None,
                });
                loops.chain(steps).collect()
            });
            let again = rounds.iter().any(|round| {
                round.contains(&i)
                    && made < round.start
                    && stores.iter().any(|(store, _)| round.contains(store))
            });
            let apart = !again
                && !old.iter().any(overwritten)
                && !new.iter().filter(|&&(j, _)| j > first).any(|&stored| {
                    follows(stored, here) || old.iter().any(|&used| follows(stored, used))
                });
            if apart {
                self.join(n, source, value);
                self.placed.push(id);
            }
        }
    }

    /// `x = x + 1` writes the register it reads while `x` is in scope, and
    /// `x = f(x)` moves the result of the call down to it.
    fn updates(
        &mut self,
        ir: &FunctionIr<'_>,
        flow: &Flow,
        parameters: usize,
        copied: &dyn Fn(&Op) -> bool,
        inner: &dyn Fn(ValueId) -> bool,
        reused: bool,
    ) {
        let n = ir.values.len();
        // `x = a or x` tests and stores in the register of `x`.
        for decision in &flow.decisions {
            if decision.kind != DecisionKind::Whole || copied(ir.op(decision.head)) {
                continue;
            }
            let reg = ir.value(decision.output).reg;
            let region = &ir.ops[decision.head.index()..ir.blocks[decision.last.index()].ops.end as usize];
            let old = region.iter().find_map(|op| {
                ir.reads[op.reads.indices()].iter().copied().find(|&read| {
                    let made = match ir.value(read).definition {
                        Definition::Result(made) => made < decision.head && !inner(read),
                        Definition::Parameter => true,
                        Definition::Join { block, .. } => block <= ir.op(decision.head).block,
                        Definition::Alias(_) => false,
                    };
                    made && ir.value(read).reg == reg
                })
            });
            if let Some(old) = old
                && self.variable(ir, flow, old, parameters)
                && !matches!(ir.value(old).definition, Definition::Result(op) if matches!(ir.op(op).form, Form::For(_)))
            {
                self.join(n, old, decision.output);
            }
        }
        // The versions of each register, with the range each was stored in.
        let mut versions: Vec<Vec<(ValueId, u32)>> = Vec::new();
        let note = |versions: &mut Vec<Vec<(ValueId, u32)>>, value: ValueId, range: u32| {
            let reg = usize::from(ir.value(value).reg.0);
            if versions.len() <= reg {
                versions.resize(reg + 1, Vec::new());
            }
            versions[reg].push((value, range));
        };
        for parameter in 0..parameters {
            note(&mut versions, ValueId(parameter as u32), 0);
        }
        for (i, op) in ir.ops.iter().enumerate() {
            let id = OpId(i as u32);
            let range = flow.lexical[op.block.index()];
            let value = ValueId(op.writes.start);
            if op.writes.len() == 1 && op.closure.is_none() && !copied(op) && !inner(value) {
                let reg = ir.value(value).reg;
                let old = if opcode(ir.instruction(id)) == LOP_MOVE {
                    let source = ir.value(ir.operands(id)[0]);
                    // A call builds its frame on top and leaves a result for a
                    // new local in place. One moved down goes to an old local,
                    // or to its place in a list of operands.
                    let moved = ir.value(value).uses != 0
                        && reg < source.reg
                        && !self.operand(ir, flow, value)
                        && source.uses == 1
                        && matches!(source.definition, Definition::Result(call)
                            if !copied(ir.op(call)) && ir.op(call).produces.is_some_and(|pack| {
                                ir.packs[pack.index()].demand == Demand::One
                            }));
                    if moved {
                        versions.get(usize::from(reg.0)).and_then(|versions| {
                            versions
                                .iter()
                                .rev()
                                .find(|&&(_, outer)| flow.encloses(outer, range))
                                .map(|&(old, _)| old)
                                .filter(|&old| {
                                    self.variable(ir, flow, old, parameters) || self.named(ir, flow, old)
                                })
                                // Roblox's compiler gives the register of a
                                // dead local to the next one: only a value
                                // of the same making is the old local again.
                                .filter(|&old| !reused || {
                                    let made = Self::producer(ir, value);
                                    made.is_some() && made == Self::producer(ir, old)
                                        || Self::computed_from(ir, ir.operands(id)[0], reg, source.reg, &mut 64)
                                })
                        })
                    } else if self.placed.contains(&id)
                        && let Definition::Result(call) = source.definition
                    {
                        // `a, b = step(a, b)`: each result goes down to the
                        // local it was computed from, where all of them do. A
                        // result some other call left there by a copy is that
                        // call's still.
                        let held = |reg: Reg| {
                            versions.get(usize::from(reg.0)).and_then(|versions| {
                                versions
                                    .iter()
                                    .rev()
                                    .find(|&&(_, outer)| flow.encloses(outer, range))
                                    .map(|&(old, _)| old)
                                    .filter(|&old| {
                                        self.variable(ir, flow, old, parameters) || self.named(ir, flow, old)
                                    })
                                    .filter(|&old| !matches!(ir.value(old).definition, Definition::Result(made)
                                        if opcode(ir.instruction(made)) == LOP_MOVE
                                            && (copied(ir.op(made)) || self.placed.contains(&made))))
                            })
                        };
                        let all = Self::updates_all(ir, call)
                            && (0..ir.op(call).writes.len()).all(|k| {
                                let copy = &ir.ops[call.index() + 1 + k];
                                held(ir.values[copy.writes.start as usize].reg).is_some()
                            });
                        if all { held(reg) } else { None }
                    } else {
                        None
                    }
                } else {
                    let text = opcode(ir.instruction(id)) == LOP_CONCAT;
                    ir.operands(id)
                        .iter()
                        .copied()
                        // `..` takes its operands in registers of its own.
                        .map(|read| match ir.value(read).definition {
                            Definition::Result(copy)
                                if text && opcode(ir.instruction(copy)) == LOP_MOVE =>
                            {
                                ir.operands(copy)[0]
                            }
                            _ => read,
                        })
                        .find(|&read| ir.value(read).reg == reg)
                        .filter(|&old| {
                            if text {
                                return true;
                            }
                            // The right side of `a or b` is a local there.
                            matches!(opcode(ir.instruction(id)), LOP_AND | LOP_OR)
                                && ir.operands(id).get(1) == Some(&old)
                                || self.variable(ir, flow, old, parameters)
                                    && !self.returned(ir, copied, old)
                        })
                };
                if let Some(old) = old
                    && !matches!(ir.value(old).definition, Definition::Result(op)
                        if matches!(ir.op(op).form, Form::For(_)) || copied(ir.op(op)))
                {
                    self.join(n, old, value);
                }
            }
            for slot in op.writes.indices() {
                let value = ValueId(slot as u32);
                if !inner(value) {
                    note(&mut versions, value, range);
                }
            }
        }
    }

    /// Whether `value` is computed from what register `reg` holds: `state =
    /// step(state, 13)` stores the local of `reg` again. The walk goes
    /// through the operands a call sets up at `frame` and above, not into
    /// other locals; `budget` bounds it.
    fn computed_from(ir: &FunctionIr<'_>, value: ValueId, reg: Reg, frame: Reg, budget: &mut u32) -> bool {
        let Definition::Result(made) = ir.value(value).definition else {
            return false;
        };
        ir.operands(made).iter().any(|&read| {
            let held = ir.value(read).reg;
            if held == reg {
                return true;
            }
            if held < frame || *budget == 0 {
                return false;
            }
            *budget -= 1;
            Self::computed_from(ir, read, reg, frame, budget)
        })
    }

    /// Whether each result of `call` is moved down to a register the call
    /// was computed from: `a, b = step(a, b)`. One result alone going back
    /// (`a, c = step(a, b)`) is a declaration of new locals.
    fn updates_all(ir: &FunctionIr<'_>, call: OpId) -> bool {
        let op = ir.op(call);
        let frame = ir.values[op.writes.start as usize].reg;
        (0..op.writes.len()).all(|k| {
            let copy = OpId((call.index() + 1 + k) as u32);
            ir.ops.get(copy.index()).is_some_and(|next| {
                opcode(ir.instruction(copy)) == LOP_MOVE
                    && Self::computed_from(ir, ir.operands(copy)[0], ir.values[next.writes.start as usize].reg, frame, &mut 64)
            })
        })
    }

    /// What made a value a call gives: the function it names, by import,
    /// method, field, global or upvalue, and every constant the expression
    /// of the call holds. `line = read()` twice is one local stored twice;
    /// `GetService(...)` then `setmetatable(...)` in one register are two
    /// locals, the second in the register the first no longer needs, and so
    /// are `FindFirstChild("SetPointer")` and `FindFirstChild("SetLook")`, or
    /// `require(a.Flags)` and `require(a.Sift)`. Locals among the operands do
    /// not tell two makings apart: no name comes from them.
    fn producer(ir: &FunctionIr<'_>, value: ValueId) -> Option<u64> {
        let Definition::Result(mut made) = ir.value(value).definition else {
            return None;
        };
        // A result moved to its place is that of its call.
        if opcode(ir.instruction(made)) == LOP_MOVE {
            let Definition::Result(call) = ir.value(ir.operands(made)[0]).definition else {
                return None;
            };
            made = call;
        }
        if !matches!(opcode(ir.instruction(made)), LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA) {
            return None;
        }
        // The call sets up its callee and arguments from its own register up.
        let frame = ir.values[ir.op(made).writes.start as usize].reg;
        let mut hash = 0xcbf29ce484222325;
        Self::mix(ir, made, frame, &mut hash, &mut 48);
        Some(hash)
    }

    /// Mixes into `hash` the operation `made` and those that fill its
    /// operands at `frame` and above: each one's opcode and constants.
    fn mix(ir: &FunctionIr<'_>, made: OpId, frame: Reg, hash: &mut u64, budget: &mut u32) {
        let mut add = |word: u64| *hash = (*hash ^ word).wrapping_mul(0x100000001b3);
        match ir.instruction(made) {
            Instruction::AD { op_code, d, aux, .. } => {
                add(op_code as u64);
                // The constant an import or a load names; a jump has none here.
                add(d as u16 as u64);
                add(u64::from(aux));
            }
            Instruction::BC { op_code, b, aux, .. } => {
                add(op_code as u64);
                add(u64::from(aux));
                if matches!(op_code, LOP_LOADB | LOP_GETUPVAL) {
                    add(u64::from(b));
                }
            }
            Instruction::E { op_code, .. } => add(op_code as u64),
        }
        for &read in ir.operands(made) {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            match ir.value(read).definition {
                Definition::Result(inner) if ir.value(read).reg >= frame => Self::mix(ir, inner, frame, hash, budget),
                // A local: which one says nothing about what is made.
                _ => *hash = (*hash ^ 0x9e37).wrapping_mul(0x100000001b3),
            }
        }
    }

    /// Whether a MOVE into an argument is all that reads a value. An operand
    /// stands in its place already, and the text of `a{b}` is moved down even
    /// for a new local.
    fn named(&self, ir: &FunctionIr<'_>, flow: &Flow, value: ValueId) -> bool {
        let (reads, reader) = flow.reads[value.index()];
        reads != 0
            && opcode(ir.instruction(reader)) == LOP_MOVE
            && ir.values[ir.op(reader).writes.start as usize].reg > ir.value(value).reg
    }

    /// Whether a value stands in its place in the operands of the one
    /// operation that reads it. Locals are copied there.
    fn operand(&self, ir: &FunctionIr<'_>, flow: &Flow, value: ValueId) -> bool {
        let (reads, reader) = flow.reads[value.index()];
        ir.value(value).uses == 1
            && reads == 1
            && super::constructors::in_frame(ir, reader)
    }

    /// Whether the branches of one copy of a helper give a value that a single
    /// operation of the caller takes: the result of a call in an expression.
    fn returned(&self, ir: &FunctionIr<'_>, copied: &dyn Fn(&Op) -> bool, value: ValueId) -> bool {
        let Definition::Join { inputs, .. } = ir.value(value).definition else {
            return false;
        };
        ir.value(value).uses == 1
            && ir.incoming[inputs.indices()].iter().all(|input| {
                matches!(ir.value(input.value).definition, Definition::Result(made) if copied(ir.op(made)))
            })
    }

    /// Whether a value is a local of the source rather than an operand.
    fn variable(&self, ir: &FunctionIr<'_>, flow: &Flow, value: ValueId, parameters: usize) -> bool {
        match ir.value(value).definition {
            Definition::Parameter => value.index() < parameters,
            Definition::Result(op) if matches!(ir.op(op).form, Form::For(_)) => false,
            _ => self.root(value).is_some() || flow.reads[value.index()].0 > 1,
        }
    }

    fn index(&mut self, ir: &FunctionIr<'_>, flow: &Flow, inner: &dyn Fn(ValueId) -> bool) {
        let mut stores = Vec::new();
        for (i, op) in ir.ops.iter().enumerate() {
            if self.placed.binary_search(&OpId(i as u32)).is_ok() {
                continue;
            }
            for slot in op.writes.indices() {
                let value = ValueId(slot as u32);
                if !inner(value)
                    && let Some(root) = self.root(value)
                {
                    stores.push((root, OpId(i as u32)));
                }
            }
        }
        for decision in &flow.decisions {
            if let Some(root) = self.root(decision.output) {
                stores.push((root, OpId(ir.blocks[decision.last.index()].ops.end - 1)));
            }
        }
        stores.sort_unstable();
        self.stores = stores;
    }

    fn stored_in(&self, root: u32, after: OpId, before: OpId) -> bool {
        let first = self
            .stores
            .partition_point(|&(web, op)| (web, op) <= (root, after));
        self.stores
            .get(first)
            .is_some_and(|&(web, op)| web == root && op < before)
    }

    /// Reading a copy after its source has changed needs the copy.
    fn snapshots(&mut self, ir: &FunctionIr<'_>, flow: &Flow, inner: &dyn Fn(ValueId) -> bool) {
        // The last operation that reads a value, through the MOVEs between.
        let mut last: Vec<OpId> = flow.reads.iter().map(|&(_, op)| op).collect();
        for decision in &flow.decisions {
            let Definition::Join { inputs, .. } = ir.value(decision.output).definition else {
                unreachable!()
            };
            for input in &ir.incoming[inputs.indices()] {
                let source = ir.edges[input.edge.index()].source;
                let end = OpId(ir.blocks[source.index()].ops.end - 1);
                let last = &mut last[input.value.index()];
                *last = (*last).max(end);
            }
        }
        // A closure reads what it copied whenever it runs.
        let mut held = vec![false; if ir.closures.is_empty() { 0 } else { ir.values.len() }];
        for site in &ir.closures {
            for capture in &ir.captures[site.captures.indices()] {
                if let Capture::Value(value) = capture {
                    held[value.index()] = true;
                }
            }
        }
        let mut found = Vec::new();
        for i in (0..ir.ops.len()).rev() {
            let id = OpId(i as u32);
            if opcode(ir.instruction(id)) != LOP_MOVE || ir.unreachable(ir.op(id).block) {
                continue;
            }
            let value = ValueId(ir.op(id).writes.start);
            if self.root(value).is_some() && !inner(value) {
                continue;
            }
            let source = ir.operands(id)[0];
            let end = last[value.index()];
            let keeps = held.get(value.index()) == Some(&true);
            // `local old = f` and then `f = function() old() end` in another
            // function: whatever runs by then, the two are not one.
            if keeps && self.is_shared(source) {
                found.push(id);
                continue;
            }
            // So does one after a call that may store into it.
            if !self.shared.is_empty()
                && self.is_shared(source)
                && !(self.operand(ir, flow, value)
                    && ir
                        .operands(flow.reads[value.index()].1)
                        .iter()
                        .position(|&read| read == value)
                        .is_some_and(|index| {
                            ir.copies_operand(flow.reads[value.index()].1, index)
                        }))
                && ir.ops[i + 1..=end.index().max(i)]
                    .iter()
                    .any(|op| matches!(op.effect, Effect::Call | Effect::Dynamic | Effect::Lookup | Effect::Store))
            {
                found.push(id);
                continue;
            }
            if let Some(root) = self.root(source)
                && (self.stored_in(root, id, end)
                    || keeps && self.stored_in(root, id, OpId(u32::MAX))
                    || flow.loops.iter().any(|around| {
                        let first = OpId(ir.blocks[around.head.index()].ops.start);
                        let after = OpId(ir.blocks[around.latch.index()].ops.end);
                        id < first && first <= end && end < after && self.stored_in(root, OpId(first.0 - 1), after)
                    })
                    || self.looped(ir, root, id, end))
            {
                found.push(id);
                continue;
            }
            last[source.index()] = last[source.index()].max(end);
            if keeps {
                held[source.index()] = true;
            }
        }
        found.reverse();
        self.snapshots = found;
    }

    /// The same for the body of a `for` loop.
    fn looped(&self, ir: &FunctionIr<'_>, root: u32, copy: OpId, read: OpId) -> bool {
        ir.ops[copy.index() + 1..]
            .iter()
            .take_while(|op| op.pc <= ir.op(read).pc)
            .enumerate()
            .any(|(i, op)| {
                let Form::For(pair) = op.form else {
                    return false;
                };
                let step = ir.by_pc[pair.step.index()];
                read <= step && self.stored_in(root, OpId(copy.0 + 1 + i as u32), step)
            })
    }

    /// Declare each variable at its first store, or above the innermost
    /// statement that holds every store and read.
    pub fn declare(&mut self, ir: &FunctionIr<'_>, flow: &Flow, parameters: usize, inputs: &[ValueId]) {
        if self.parent.is_empty() {
            return;
        }
        let up = |mut a: u32, mut b: u32| {
            let depth = |range: u32| flow.ranges[range as usize].depth;
            while a != b {
                if depth(a) >= depth(b) {
                    a = flow.ranges[a as usize].parent;
                } else {
                    b = flow.ranges[b as usize].parent;
                }
            }
            a
        };
        // (variable, common range, first store)
        let mut found: Vec<(u32, u32, OpId)> = Vec::new();
        for &(root, op) in &self.stores {
            let range = flow.lexical[ir.op(op).block.index()];
            match found.last_mut() {
                Some((web, common, _)) if *web == root => *common = up(*common, range),
                _ => found.push((root, range, op)),
            }
        }
        found.retain(|&(root, ..)| root as usize >= parameters);
        if found.is_empty() {
            return;
        }
        for op in &ir.ops {
            for &input in &inputs[op.reads.indices()] {
                if let Some(root) = self.root(input)
                    && let Ok(at) = found.binary_search_by_key(&root, |&(web, ..)| web)
                {
                    found[at].1 = up(found[at].1, flow.lexical[op.block.index()]);
                }
            }
        }
        for decision in &flow.decisions {
            let mut leaves = vec![decision.tree];
            while let Some(node) = leaves.pop() {
                use super::Node::*;
                match flow.nodes[node.index()] {
                    Test(_) => {}
                    Not(a) => leaves.push(a),
                    And(a, b) | Or(a, b) => leaves.extend([a, b]),
                    Select(a, b, c) => leaves.extend([a, b, c]),
                    Value { value, .. } => {
                        if let Some(root) = self.root(value)
                            && let Ok(at) = found.binary_search_by_key(&root, |&(web, ..)| web)
                        {
                            let block = ir.op(decision.head).block.index();
                            found[at].1 = up(found[at].1, flow.lexical[block]);
                        }
                    }
                }
            }
        }
        for (root, common, first) in found {
            let op = ir.op(first);
            let reg = ir.values[root as usize].reg;
            if let Some(nil) = self.declaration(ir, flow, reg, common, first) {
                self.declarations.push((nil, root));
                self.sites.push((root, Site::At(nil)));
                continue;
            }
            let mut range = flow.lexical[op.block.index()];
            if range == common {
                // A decision stores at its last block; its statement starts above.
                let decided = flow.decisions.iter().find(|decision| {
                    decision.last == op.block && self.root(decision.output) == Some(root)
                });
                let at = decided.map_or(first, |decision| decision.head);
                self.sites.push((root, Site::At(at)));
                continue;
            }
            while flow.ranges[range as usize].parent != common {
                range = flow.ranges[range as usize].parent;
            }
            self.sites.push((root, flow.ranges[range as usize].site));
        }
        self.declarations.sort_unstable();
    }

    /// `local x` before the branches that store into it: a nil nothing reads
    /// in the same register, with no other use of the register between.
    fn declaration(
        &self,
        ir: &FunctionIr<'_>,
        flow: &Flow,
        reg: Reg,
        common: u32,
        first: OpId,
    ) -> Option<OpId> {
        for i in (0..first.index()).rev() {
            let op = &ir.ops[i];
            for slot in op.writes.indices() {
                if ir.values[slot].reg != reg {
                    continue;
                }
                let id = OpId(i as u32);
                return (op.writes.len() == 1
                    && ir.values[slot].uses == 0
                    && opcode(ir.instruction(id)) == LOP_LOADNIL
                    && flow.lexical[op.block.index()] == common)
                    .then_some(id);
            }
        }
        None
    }

    /// The variable a nil nothing reads declares.
    pub fn declares(&self, op: OpId) -> Option<u32> {
        let at = self
            .declarations
            .binary_search_by_key(&op, |&(id, _)| id)
            .ok()?;
        Some(self.declarations[at].1)
    }
}
