//! A region plan refers to immutable SSA operations. No syntax is built
//! until its ordering, result demands and bindings have been checked.

use super::ir::*;
use crate::op_code::OpCode::*;

mod carried;
mod constructors;
mod joins;
mod order;
mod storage;
mod transfers;
pub(super) use carried::Recurrence;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transfer {
    Break,
    Continue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Omit,
    Forward,
    Inline,
    /// A private template and its ordered lookup/store pairs. Field
    /// stores are replayed inside this expression at its only use.
    /// Each set bit is a dynamic field's position in the original
    /// template. Unset positions retain their preloaded constants.
    Record(u32),
    Field,
    Bind,
    /// A result immediately copied over a live local in the entry block.
    Update(ValueId),
    Carry,
    DeclareJoin(ValueId),
    StoreJoin(ValueId),
    /// A fixed triple used exclusively as a generic iterator.
    Iterator,
    For {
        step: BlockId,
        packed: bool,
    },
    Advance,
    /// A pre-test loop. The last block of the body jumps to the header.
    While {
        negate: bool,
        latch: BlockId,
    },
    Back,
    Transfer {
        kind: Transfer,
        negate: Option<bool>,
    },
    Statement,
    /// Fallthrough is the then arm, [block + 1, split). The else arm
    /// occupies [split, after). Both can end in a return.
    Guard {
        negate: bool,
        split: BlockId,
        after: BlockId,
    },
    Return,
    ImplicitReturn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Step {
    pub action: Action,
    /// A FASTCALL and its fallback are one source call.
    pub fastcall: Option<OpId>,
    pub tail: Option<PackId>,
    pub demand: Option<Demand>,
    pub declared: bool,
    /// Luau encodes > and >= by exchanging the operands of < and <=.
    pub reversed_relation: bool,
}

#[derive(Debug)]
pub(super) struct RegionPlan {
    pub proto: ProtoId,
    pub steps: Vec<Step>,
    /// One canonical source per read. A MOVE no longer needs storage.
    pub inputs: Vec<ValueId>,
    pub bindings: Vec<Option<BindingId>>,
    pub binding_count: usize,
    pub merges: Vec<Merge>,
    pub carried: Vec<Recurrence>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Merge {
    pub output: ValueId,
    pub guard: OpId,
    /// One arm only. The skipped edge carries the initial value.
    pub initial: Option<ValueId>,
    /// A LOADNIL that corresponds to a standalone source declaration.
    pub declaration: Option<OpId>,
}

impl RegionPlan {
    /// Named definitions survive as locals unless their one use installs
    /// the function directly on a table or global of the same name.
    pub fn preserve_closures(
        &mut self,
        ir: &FunctionIr<'_>,
        facts: &super::facts::Facts<'_>,
        retained_calls: Option<&super::recover::calls::RetainedCalls>,
    ) -> Result<(), Issue> {
        for site in &ir.closures {
            let op = ir.op(site.op);
            let child = &facts.chunk.functions[site.child.index()];
            if site.captures.len() != child.num_upvalues as usize {
                return Err(op.pc.issue(Refusal::Unsafe("capture_count")));
            }
            if facts.inlined[site.child.index()] {
                return Err(op.pc.issue(Refusal::Unsupported("inlined_child")));
            }
            if retained_calls.is_some_and(|index| index.keeps(site.child.index()))
                && self.steps[site.op.index()].action == Action::Inline
            {
                self.bind(op, site.op);
                continue;
            }
            if self.steps[site.op.index()].action != Action::Inline || child.function_name == 0 {
                continue;
            }
            let direct = ir.ops.iter().enumerate().find_map(|(i, reader)| {
                if self.inputs(reader).last() != Some(&ValueId(op.writes.start)) {
                    return None;
                }
                // `function M.f() end` looks `M` up and stores at once. Another
                // function or a table made before the store is the sign of
                // `local function f() end; return { f = f }`.
                if ir.ops[site.op.index() + 1..i].iter().any(|between| matches!(between.effect, Effect::Allocate | Effect::Store | Effect::Call)) {
                    return None;
                }
                match ir.instruction(OpId(i as u32)) {
                    // At low optimization the key has its own LOADK.
                    crate::instruction::Instruction::BC {
                        op_code: LOP_SETTABLE,
                        ..
                    } => {
                        let &key = self.inputs(reader).get(1)?;
                        let Definition::Result(load) = ir.value(key).definition else {
                            return None;
                        };
                        let index = match ir.instruction(load) {
                            crate::instruction::Instruction::AD {
                                op_code: LOP_LOADK,
                                d,
                                ..
                            } => d as usize,
                            crate::instruction::Instruction::BC {
                                op_code: LOP_LOADKX,
                                aux,
                                ..
                            } => aux as usize,
                            _ => return None,
                        };
                        facts.chunk.functions[ir.proto.index()].constants.get(index)
                    }
                    crate::instruction::Instruction::BC {
                        op_code: LOP_SETTABLEKS | LOP_SETGLOBAL,
                        aux,
                        ..
                    } => facts.chunk.functions[ir.proto.index()]
                        .constants
                        .get(aux as usize),
                    _ => None,
                }
            });
            if !matches!(direct, Some(crate::deserializer::constant::Constant::String(name)) if *name == child.function_name)
            {
                self.bind(op, site.op);
            }
        }
        Ok(())
    }

    pub fn merge(&self, id: ValueId) -> Option<&Merge> {
        self.merges.iter().find(|m| m.output == id)
    }

    pub fn inputs(&self, op: &Op) -> &[ValueId] {
        &self.inputs[op.reads.indices()]
    }

    /// A single expression can straddle a choice. This planner binds
    /// cross-block reads, so prefer general expression scheduling if that
    /// would turn same-line operands into artificial declarations.
    pub fn check_cost(&self, ir: &FunctionIr<'_>, lines: &[Option<u32>]) -> Result<(), Issue> {
        for merge in &self.merges {
            let guard = ir.op(merge.guard);
            let Some(line) = lines.get(guard.pc.index()).copied().flatten() else {
                continue;
            };
            let Definition::Join { block, .. } = ir.value(merge.output).definition else {
                unreachable!()
            };
            for j in ir.blocks[block.index()].ops.indices() {
                if lines.get(ir.ops[j].pc.index()) != Some(&Some(line)) {
                    continue;
                }
                for &input in self.inputs(&ir.ops[j]) {
                    let value = ir.value(input);
                    if value.uses == 1
                        && merge.initial != Some(input)
                        && let Definition::Result(id) = value.definition
                        && self.steps[id.index()].action == Action::Bind
                        && let producer = ir.op(id)
                        && producer.block == guard.block
                        && producer.writes.len() == 1
                        && lines.get(producer.pc.index()) == Some(&Some(line))
                    {
                        return Err(producer
                            .pc
                            .issue(Refusal::Unsupported("crossing_expression")));
                    }
                }
            }
        }
        Ok(())
    }

    fn bind(&mut self, op: &Op, id: OpId) {
        self.steps[id.index()].action = Action::Bind;
        self.bindings[op.writes.start as usize] = Some(BindingId(self.binding_count as u32));
        self.binding_count += 1;
    }

    /// Recover a declaration on a line of its own. A multiline argument
    /// preceding its call can have a *later* line; keep that inline.
    pub fn preserve_layout(&mut self, ir: &FunctionIr<'_>, lines: &[Option<u32>]) {
        if lines.is_empty() {
            return;
        }
        let line = |op: &Op| {
            lines
                .get(op.pc.index())
                .copied()
                .flatten()
                .filter(|&n| n > 0)
        };
        for (i, op) in ir.ops.iter().enumerate() {
            if self.steps[i].action == Action::Forward {
                continue;
            }
            let reader = ir.instruction(OpId(i as u32));
            let Some(use_line) = line(op) else { continue };
            for index in op.reads.indices() {
                let value = self.inputs[index];
                // A defaulted local can survive a branch as a join. A later
                // MOVE into a call frame still refers to its original binding.
                if ir.reads[index] != value
                    && let Definition::Join { .. } = ir.value(value).definition
                    && let Some(initial) = self.merge(value).and_then(|m| m.initial)
                    && let Definition::Result(start) = ir.value(initial).definition
                    && self.steps[start.index()].action == Action::Bind
                    && line(ir.op(start)).is_some_and(|n| n < use_line)
                {
                    self.steps[start.index()].declared = true;
                }
                let Definition::Result(id) = ir.value(value).definition else {
                    continue;
                };
                let producer = ir.op(id);
                // A list flush inherits the last element's line. An
                // earlier argument written directly into its list slot
                // is still inside the constructor, not a declaration.
                if opcode(reader) == LOP_SETLIST
                    && index > op.reads.start as usize
                    && ir.reads[index] == value
                {
                    continue;
                }
                // A table copied into a later call frame was constructed
                // before that frame. Retain its binding across cleanup.
                if ir.reads[index] != value
                    && matches!(opcode(reader), LOP_CALL | LOP_CALLFB)
                    && matches!(opcode(ir.instruction(id)), LOP_DUPTABLE | LOP_NEWTABLE)
                    && line(producer).is_some_and(|n| n < use_line)
                {
                    if self.steps[id.index()].action == Action::Inline {
                        self.bind(producer, id);
                    }
                    if self.steps[id.index()].action == Action::Bind {
                        self.steps[id.index()].declared = true;
                    }
                    continue;
                }
                // An in-place NAMECALL consumes the previous receiver,
                // even with a multiline callback between chained calls.
                if index == op.reads.start as usize
                    && matches!(reader, crate::instruction::Instruction::BC { op_code:LOP_NAMECALL | LOP_NAMECALLUDATA, a,b,.. } if a == b)
                    && producer.effect == Effect::Call
                {
                    continue;
                }
                let callee = index == op.reads.start as usize
                    && matches!(opcode(reader), LOP_CALL | LOP_CALLFB)
                    && producer.closure.is_some();
                if self.steps[id.index()].action == Action::Inline
                    && (callee
                        || matches!(
                            opcode(ir.instruction(id)),
                            LOP_CALL
                                | LOP_CALLFB
                                | LOP_NAMECALL
                                | LOP_NAMECALLUDATA
                                | LOP_GETTABLE
                                | LOP_GETTABLEKS
                                | LOP_GETUDATAKS
                                | LOP_GETTABLEN
                        )
                        // A preloaded path used as the base of a later lookup
                        // can precede the call's own import (e.g. a package
                        // root then require). Keep the earlier declaration.
                        || (opcode(ir.instruction(id)) == LOP_GETIMPORT
                            && matches!(opcode(reader), LOP_GETTABLEKS | LOP_GETTABLE | LOP_GETUDATAKS)
                            && id.index() + 1 < i)
                        || (producer.effect == Effect::Dynamic && (ir.reads[index] != value
                            || matches!(opcode(reader), LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE)
                            // A chained expression written over several lines
                            // holds its operands above the result it computes;
                            // a local is below it.
                            || (op.writes.len() == 1 && ir.value(value).reg < ir.values[op.writes.start as usize].reg))))
                    && line(producer).is_some_and(|n| n < use_line)
                {
                    self.bind(producer, id);
                    self.steps[id.index()].declared = true;
                }
            }
        }
        if ir.blocks.len() >= 3 {
            self.terminal_arms(ir, &line, ir.first_block(), ir.blocks.len(), true, 0);
        }
    }

    /// A same-line void return can be the compiler's jump out of an
    /// if/else in tail position. Include the rest of the lexical arm in
    /// the else only when it cannot fall through to more work. The replay
    /// checks the actual continuation of every suppressed return.
    fn terminal_arms(
        &mut self,
        ir: &FunctionIr<'_>,
        line: &impl Fn(&Op) -> Option<u32>,
        mut at: usize,
        end: usize,
        exits: bool,
        depth: u8,
    ) {
        if depth > 32 {
            return;
        }
        let empty = |id| {
            matches!(
                ir.instruction(id),
                crate::instruction::Instruction::BC {
                    op_code: LOP_RETURN,
                    b: 1,
                    ..
                }
            )
        };
        while at < end {
            let guard = ir.blocks[at].ops.end as usize - 1;
            if let Action::While { latch, .. } = self.steps[guard].action {
                at = latch.index() + 1;
                continue;
            }
            if let Action::For { step, .. } = self.steps[guard].action {
                // Falling off a for body advances the loop.
                at = step.index() + 1;
                continue;
            }
            let Action::Guard {
                negate,
                split,
                mut after,
            } = self.steps[guard].action
            else {
                at += 1;
                continue;
            };
            if split.index() <= at + 1 || split > after || after.index() > end {
                return;
            }
            let arm = &ir.blocks[split.index() - 1];
            let ret = OpId(arm.ops.end - 1);
            if exits
                && split == after
                && split.index() < end
                && (arm.ops.len() >= 2
                    || (ret.0 != 0 && matches!(ir.op(OpId(ret.0 - 1)).form, Form::Advance)))
                && empty(ret)
                && line(ir.op(ret)).is_some_and(|n| {
                    line(ir.op(OpId(ret.0 - 1))) == Some(n) && line(&ir.ops[guard]) != Some(n)
                })
            {
                self.steps[ret.index()].action = Action::ImplicitReturn;
                after = BlockId(end as u32);
                self.steps[guard].action = Action::Guard {
                    negate,
                    split,
                    after,
                };
            }
            let returns = if after.index() == end {
                exits
            } else {
                let next = &ir.blocks[after.index()];
                next.ops.len() == 1 && empty(OpId(next.ops.start))
            };
            self.terminal_arms(ir, line, at + 1, split.index(), returns, depth + 1);
            self.terminal_arms(ir, line, split.index(), after.index(), returns, depth + 1);
            at = after.index();
        }
    }
}

/// A jump over the alternative is a possible else delimiter. The verifier
/// reconstructs every edge implied by these source ranges, including the
/// continuation of nested arms. No block is duplicated.
fn guard(
    ir: &FunctionIr<'_>,
    op: &Op,
    id: OpId,
    limits: &mut Vec<BlockId>,
    loops: &mut transfers::Active,
) -> Result<Action, Issue> {
    let [taken, _] = ir.successors(op.block) else {
        return Err(op.pc.issue(Refusal::Unsupported("condition_edges")));
    };
    while limits.last().is_some_and(|&end| end <= op.block) {
        limits.pop();
    }
    let negate = match ir.instruction(id) {
        crate::instruction::Instruction::AD {
            op_code: LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS,
            aux,
            ..
        } => aux >> 31 == 0,
        instruction => matches!(
            opcode(instruction),
            LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
        ),
    };
    if let Some(transfer) = loops.jump(ir, op.block, Some(!negate)) {
        return Ok(transfer);
    }
    // The compiler can thread an inner arm's final jump directly to
    // the continuation of an outer arm. Its physical end is still in
    // the enclosing scope. Replay checks the actual destination.
    let end = limits
        .last()
        .copied()
        .unwrap_or(BlockId(ir.blocks.len() as u32));
    let split = taken.target.min(end);
    if split.index() <= op.block.index() + 1 {
        return Err(op.pc.issue(Refusal::Unsupported("non_forward_arm")));
    }
    let after = match ir.successors(BlockId(split.0 - 1)) {
        [jump] if jump.kind == EdgeKind::Jump && jump.target > split => jump.target.min(end),
        _ => split,
    };
    if after < end {
        limits.push(after);
    }
    if split < after {
        limits.push(split);
    }
    if after == split
        && split == taken.target
        && let [back] = ir.successors(BlockId(split.0 - 1))
        && back.kind == EdgeKind::Jump
        && back.target == op.block
        && opcode(ir.instruction(OpId(ir.blocks[back.source.index()].ops.end - 1))) == LOP_JUMPBACK
    {
        return Ok(Action::While {
            negate,
            latch: back.source,
        });
    }
    Ok(Action::Guard {
        negate,
        split,
        after,
    })
}

pub(super) fn propose(ir: &FunctionIr<'_>) -> Result<RegionPlan, Issue> {
    propose_in(ir, &mut Workspace::default())
}

/// Scratch for a single lifting job. Successful steps, bindings and
/// inputs leave this workspace and travel with the proposal.
#[derive(Default)]
pub(super) struct Workspace {
    steps: Vec<Step>,
    bindings: Vec<Option<BindingId>>,
    inputs: Vec<ValueId>,
    origin: Vec<ValueId>,
    uses: Vec<(usize, Option<BlockId>)>,
    limits: Vec<BlockId>,
}

impl Workspace {
    pub(super) fn recycle(&mut self, mut plan: RegionPlan) {
        use super::scratch::empty;
        empty(&mut plan.steps);
        empty(&mut plan.inputs);
        empty(&mut plan.bindings);
        self.steps = plan.steps;
        self.inputs = plan.inputs;
        self.bindings = plan.bindings;
    }
}

pub(super) fn propose_in(
    ir: &FunctionIr<'_>,
    scratch: &mut Workspace,
) -> Result<RegionPlan, Issue> {
    let result = build_plan(ir, scratch);
    super::scratch::empty(&mut scratch.origin);
    super::scratch::empty(&mut scratch.uses);
    super::scratch::empty(&mut scratch.limits);
    result
}

fn build_plan(ir: &FunctionIr<'_>, scratch: &mut Workspace) -> Result<RegionPlan, Issue> {
    let mut joins = joins::Joins::default();
    let mut carried = Vec::new();
    let mut bindings = std::mem::take(&mut scratch.bindings);
    bindings.resize(ir.values.len(), None);
    let mut binding_count = 0usize;
    let origin = &mut scratch.origin;
    origin.reserve(ir.values.len());
    for (i, value) in ir.values.iter().enumerate() {
        match value.definition {
            Definition::Parameter => {
                bindings[i] = Some(BindingId(binding_count as u32));
                binding_count += 1;
            }
            Definition::Join { block, inputs } => {
                let output = ValueId(i as u32);
                carried::collect(ir, &mut carried, output, block, inputs)?;
            }
            _ => {}
        }
        origin.push(ValueId(i as u32));
    }
    // A request for the value at an internal join can precede a request
    // for its loop header. Classify it only after all owners are known.
    if ir.blocks.len() > 1 {
        for (i, value) in ir.values.iter().enumerate() {
            if let Definition::Join { block, inputs } = value.definition {
                let id = ValueId(i as u32);
                if !carried
                    .iter()
                    .any(|c| c.entry == Some(id) || c.merge == Some(id) || c.exit == Some(id))
                {
                    joins.propose(ir, id, block, inputs)?;
                }
            }
        }
    }
    let mut inputs = std::mem::take(&mut scratch.inputs);
    inputs.reserve(ir.reads.len());
    let uses = &mut scratch.uses;
    uses.resize(ir.values.len(), (0, None));
    let mut storage = storage::Storage::for_closures(ir);
    storage.preserve_loop_snapshots(ir, &carried);
    for cycle in &carried {
        uses[cycle.initial.index()] = (1, None);
    }
    for merge in &joins.merges {
        if let Some(initial) = merge.initial {
            uses[initial.index()] = (1, None);
        }
    }
    for (i, op) in ir.ops.iter().enumerate() {
        let copied = opcode(ir.instruction(OpId(i as u32))) == LOP_MOVE
            && joins.action(i).is_none()
            && !carried.iter().any(|c| c.update.index() == i)
            && storage.action(i).is_none();
        for (operand, value) in ir.reads[op.reads.indices()].iter().enumerate() {
            let source = origin[value.index()];
            inputs.push(source);
            if copied {
                origin[op.writes.start as usize] = source;
            } else {
                let (count, block) = &mut uses[source.index()];
                *count += 1;
                // A capture needs a stable local even at a single use.
                let target = operand == 0
                    && op.effect == Effect::Store
                    && matches!(
                        opcode(ir.instruction(OpId(i as u32))),
                        LOP_SETLIST
                            | LOP_SETTABLE
                            | LOP_SETTABLEKS
                            | LOP_SETUDATAKS
                            | LOP_SETTABLEN
                    )
                    && matches!(ir.value(source).definition, Definition::Result(writer) if matches!(opcode(ir.instruction(writer)), LOP_NEWTABLE | LOP_DUPTABLE));
                // O0 keeps a constant key in a register across the two
                // arms computing its value. A single-use text key can
                // be emitted at the store. Replay checks the exact key
                // operand, and emission declines non-string constants.
                let key = if operand == 1
                    && opcode(ir.instruction(OpId(i as u32))) == LOP_SETTABLE
                    && let Definition::Result(load) = ir.value(source).definition
                    && opcode(ir.instruction(load)) == LOP_LOADK
                {
                    Some(ir.op(load).block)
                } else {
                    None
                };
                *block = (op.closure.is_none() && !target).then_some(key.unwrap_or(op.block));
            }
        }
    }
    let mut steps = std::mem::take(&mut scratch.steps);
    steps.reserve(ir.ops.len());
    let mut marker = None;
    let limits = &mut scratch.limits;
    let mut loops = transfers::Active::default();
    let mut constructors = constructors::Constructors::default();
    let mut record_end = 0;
    for (i, op) in ir.ops.iter().enumerate() {
        // A fused pair produces a regular single value.
        let code = if matches!(op.form, Form::Boolean(_)) {
            LOP_LOADB
        } else {
            opcode(ir.instruction(OpId(i as u32)))
        };
        let demand = op.produces.map(|id| ir.packs[id.index()].demand);
        let action = match code {
            _ if !carried.is_empty() && carried.iter().any(|c| c.update.index() == i) => {
                Action::Carry
            }
            _ if let Form::For(pair) = op.form => {
                let step = ir.op(ir.by_pc[pair.step.index()]).block;
                while limits.last().is_some_and(|&end| end <= op.block) {
                    limits.pop();
                }
                limits.push(step);
                for slot in op.writes.indices() {
                    bindings[slot] = Some(BindingId(binding_count as u32));
                    binding_count += 1;
                }
                let packed = steps.last().is_some_and(|s| s.action == Action::Iterator);
                // A generator saved below the protocol base was a local,
                // not an explicit "f(), nil, nil". This survives -g0.
                if !pair.numeric
                    && !packed
                    && let Some(&generator) = inputs[op.reads.indices()].first()
                    && ir.value(generator).reg < pair.base
                    && let Definition::Result(source) = ir.value(generator).definition
                    && source.index() < steps.len()
                    && steps[source.index()].demand == Some(Demand::One)
                    && steps[source.index()].action == Action::Inline
                {
                    steps[source.index()].action = Action::Bind;
                    steps[source.index()].declared = true;
                    bindings[generator.index()] = Some(BindingId(binding_count as u32));
                    binding_count += 1;
                }
                Action::For { step, packed }
            }
            _ if matches!(op.form, Form::Advance) => Action::Advance,
            _ if demand == Some(Demand::Fixed(3))
                && ir.ops.get(i + 1).is_some_and(|next| {
                    matches!(next.form, Form::For(ForPair { numeric: false, .. }))
                        && next.block == op.block
                        && next.reads.len() == 3
                        && op.writes.len() == 3
                        && inputs[next.reads.indices()]
                            .iter()
                            .zip(op.writes.indices())
                            .all(|(&v, slot)| v.index() == slot && ir.value(v).uses == 1)
                }) =>
            {
                Action::Iterator
            }
            _ if let Some(action) = joins.action(i) => action,
            LOP_NOP | LOP_PREPVARARGS | LOP_CLOSEUPVALS => Action::Omit,
            LOP_JUMP | LOP_JUMPX => loops.jump(ir, op.block, None).unwrap_or(Action::Omit),
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 => {
                marker = Some(OpId(i as u32));
                Action::Omit
            }
            _ if let Some(Action::Update(old)) = storage.action(i) => {
                bindings[op.writes.start as usize] = bindings[old.index()];
                Action::Update(old)
            }
            _ if storage.action(i) == Some(Action::Bind) => {
                bindings[op.writes.start as usize] = Some(BindingId(binding_count as u32));
                binding_count += 1;
                Action::Bind
            }
            // An unused nil can be a declaration whose only use was in
            // erased type information. It has no effect or result pack.
            // Closure storage, joins and loop writes already took priority.
            LOP_LOADNIL
                if op.writes.len() == 1 && ir.values[op.writes.start as usize].uses == 0 =>
            {
                Action::Omit
            }
            LOP_MOVE => Action::Forward,
            LOP_RETURN => Action::Return,
            LOP_DUPTABLE if let Some(slots) = constructors::record(ir, i) => {
                record_end = i + 1 + 2 * slots.count_ones() as usize;
                Action::Record(slots)
            }
            LOP_SETTABLEKS if i < record_end => Action::Field,
            LOP_JUMPBACK => Action::Back,
            LOP_JUMPIFNOT | LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
            | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL
            | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                guard(ir, op, OpId(i as u32), limits, &mut loops)?
            }
            LOP_SETUPVAL | LOP_SETGLOBAL | LOP_SETLIST | LOP_SETTABLE | LOP_SETTABLEKS
            | LOP_SETTABLEN | LOP_SETUDATAKS => Action::Statement,
            LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA
                if demand == Some(Demand::Discard) =>
            {
                Action::Statement
            }
            LOP_NEWTABLE | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE | LOP_LOADN
            | LOP_LOADNIL | LOP_LOADB | LOP_LOADK | LOP_LOADKX | LOP_GETGLOBAL | LOP_GETIMPORT
            | LOP_GETUPVAL | LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_ADD | LOP_SUB
            | LOP_MUL | LOP_DIV | LOP_MOD | LOP_IDIV | LOP_POW | LOP_ADDK | LOP_SUBK | LOP_MULK
            | LOP_DIVK | LOP_MODK | LOP_IDIVK | LOP_POWK | LOP_SUBRK | LOP_DIVRK | LOP_NOT
            | LOP_MINUS | LOP_LENGTH | LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA
            | LOP_GETUDATAKS | LOP_GETVARARGS | LOP_CONCAT => {
                if demand == Some(Demand::Open) {
                    Action::Inline
                } else if op.writes.len() == 0 {
                    return Err(op.pc.issue(Refusal::Unsupported("empty_definition")));
                } else if matches!(
                    code,
                    LOP_ADD
                        | LOP_SUB
                        | LOP_MUL
                        | LOP_DIV
                        | LOP_MOD
                        | LOP_IDIV
                        | LOP_POW
                        | LOP_ADDK
                        | LOP_SUBK
                        | LOP_MULK
                        | LOP_DIVK
                        | LOP_MODK
                        | LOP_IDIVK
                        | LOP_POWK
                ) && ir.closures.is_empty()
                    && let Some(&old) = inputs[op.reads.indices()].first()
                    && ir.value(old).definition == Definition::Parameter
                    && ir.value(old).reg == ir.values[op.writes.start as usize].reg
                {
                    bindings[op.writes.start as usize] = bindings[old.index()];
                    Action::Update(old)
                } else if demand == Some(Demand::One)
                    && op.block == BlockId(0)
                    && ir.closures.is_empty()
                    && let Some(crate::instruction::Instruction::BC {
                        op_code: LOP_MOVE,
                        a,
                        b,
                        ..
                    }) = ir.code.get(op.end.index()).copied()
                    // Registers above the result base belonged to the call
                    // frame. A MOVE there cannot update a pre-call local.
                    && a < b
                    && ir.values[op.writes.start as usize].reg == Reg(b)
                    && ir.values[op.writes.start as usize].uses == 1
                    && let Some(old) = ir.values[..op.writes.start as usize]
                        .iter()
                        .rposition(|v| v.reg == Reg(a))
                    && let previous = origin[old]
                    && bindings[previous.index()].is_some()
                    && (inputs[op.reads.indices()].contains(&previous)
                        || (ir.value(previous).definition == Definition::Parameter
                            && uses[op.writes.start as usize].0 > 1))
                {
                    bindings[op.writes.start as usize] = bindings[previous.index()];
                    Action::Update(previous)
                } else if op.writes.len() == 1
                    && uses[op.writes.start as usize] == (1, Some(op.block))
                {
                    Action::Inline
                } else {
                    for slot in op.writes.indices() {
                        // The source often declares a required module for
                        // type information alone. Keep its one-result call
                        // and binding even if there are no runtime reads.
                        if uses[slot].0 == 0
                            && op.writes.len() == 1
                            && !(op.effect == Effect::Call && demand == Some(Demand::One))
                        {
                            return Err(op.pc.issue(Refusal::Unsupported("unused_expression")));
                        }
                        bindings[slot] = Some(BindingId(binding_count as u32));
                        binding_count += 1;
                    }
                    Action::Bind
                }
            }
            _ => return Err(op.pc.issue(Refusal::Unsupported("general_operation"))),
        };
        match action {
            Action::While { latch: step, .. } | Action::For { step, .. } => {
                loops.enter(ir, OpId(i as u32), &carried, step)
            }
            _ => {}
        }
        let operands = &inputs[op.reads.indices()];
        let id = OpId(i as u32);
        if matches!(code, LOP_CALL | LOP_CALLFB)
            && let Some((source, value)) = constructors.snapshot(ir, &steps, marker, operands)
        {
            steps[source.index()].action = Action::Bind;
            bindings[value.index()] = Some(BindingId(binding_count as u32));
            binding_count += 1;
        }
        constructors.observe(ir, id, code, operands, &joins.merges, action);
        steps.push(Step {
            action,
            fastcall: if matches!(code, LOP_CALL | LOP_CALLFB) {
                marker.take()
            } else {
                None
            },
            demand,
            tail: op.consumes,
            declared: false,
            reversed_relation: false,
        });
    }
    for cycle in &carried {
        for version in cycle.versions(ir) {
            bindings[version.index()] = bindings[cycle.initial.index()];
        }
    }
    for merge in &joins.merges {
        bindings[merge.output.index()] = if let Some(initial) = merge.initial {
            bindings[initial.index()]
        } else {
            let binding = BindingId(binding_count as u32);
            binding_count += 1;
            Some(binding)
        };
    }
    Ok(RegionPlan {
        proto: ir.proto,
        steps,
        inputs,
        bindings,
        binding_count,
        merges: joins.merges,
        carried,
    })
}
