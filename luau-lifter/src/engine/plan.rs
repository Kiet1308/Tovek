//! A region plan refers to immutable SSA operations. No syntax is built
//! until its ordering, result demands and bindings have been checked.

use super::ir::*;
use crate::op_code::OpCode::*;

mod constructors;
pub(super) mod flow;
mod order;
mod storage;
mod webs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transfer {
    Break,
    Continue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NodeId(pub u32);

impl NodeId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// An expression over the tests of a decision, in evaluation order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Node {
    /// What a conditional jump tests: an operand, or a comparison as it is
    /// when true.
    Test(OpId),
    /// The value joined over an edge that tests nothing more.
    Value { value: ValueId, edge: EdgeId },
    Not(NodeId),
    And(NodeId, NodeId),
    Or(NodeId, NodeId),
    Select(NodeId, NodeId, NodeId),
}

/// A joined value that one expression over several blocks computes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Decision {
    /// The first test. Control leaves the straight line here.
    pub head: OpId,
    pub tree: NodeId,
    pub last: BlockId,
    pub output: ValueId,
    pub kind: DecisionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DecisionKind {
    /// Nothing else reaches the join, so the straight line goes on there.
    Whole,
    /// Control goes on to a join that other values reach as well.
    Partial,
    /// `x = a and b` and a test of `x`: one outcome takes the value to its
    /// join, the other goes on to compute another.
    Kept,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoopKind {
    Forever,
    /// The blocks before the body compute the condition and nothing else.
    While { body: BlockId },
    Repeat,
}

/// The blocks between the target of a back edge and the jump itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Loop {
    pub head: BlockId,
    pub latch: BlockId,
    pub kind: LoopKind,
}

/// Where a binding is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Site {
    Parameter,
    /// With the value of the operation that stores it first.
    At(OpId),
    /// Without one, above the statement this jump ends or the loop opens.
    Before(OpId),
    Loop(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Omit,
    Forward,
    Inline,
    /// A table with the stores of its fields up to this one, at its only use.
    Build(OpId),
    Field,
    /// Store the results into their bindings, declaring those whose site
    /// is this operation.
    Bind,
    /// `local x` from a nil nothing reads.
    Declare(BindingId),
    /// A fixed triple used exclusively as a generic iterator.
    Iterator,
    For {
        step: BlockId,
        packed: bool,
    },
    Advance,
    Back,
    /// The test of a decision below its first one.
    Member,
    /// The first test of a decision with a value. Without a binding the
    /// value stands at its only use.
    Choose(u32),
    /// The first test of a `while` condition.
    Header(NodeId),
    /// The first test after `until`.
    Until(NodeId),
    Transfer {
        kind: Transfer,
        test: Option<NodeId>,
    },
    Statement,
    /// The then arm is [arm, split). The else arm occupies [split, after).
    /// Both can end in a return.
    Guard {
        test: NodeId,
        arm: BlockId,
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
    pub sites: Vec<Site>,
    pub nodes: Vec<Node>,
    /// In the order of their first tests.
    pub decisions: Vec<Decision>,
    /// In the order they open.
    pub loops: Vec<Loop>,
    /// The block whose straight line each block continues.
    pub home: Vec<BlockId>,
    /// Functions a later pass may move into the store of their own name.
    pub folds: Vec<OpId>,
    /// Function literals nothing reads, as Luau inlined every call of them.
    pub aside: Vec<OpId>,
    /// The table each field store fills, of a table built in place.
    pub receivers: Vec<Option<OpId>>,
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
            if retained_calls.is_some_and(|index| index.keeps(site.child.index()))
                && self.steps[site.op.index()].action == Action::Inline
            {
                self.bind(op, site.op);
                continue;
            }
            if child.function_name == 0 {
                let unread = ir.value(ValueId(op.writes.start)).uses == 0;
                if unread && facts.inlined[site.child.index()] {
                    self.aside.push(site.op);
                }
                continue;
            }
            if self.steps[site.op.index()].action != Action::Inline {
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
            let own = matches!(direct, Some(crate::deserializer::constant::Constant::String(name)) if *name == child.function_name);
            // Calls of a function Luau inlined may still be rebuilt, so its
            // local and the store of its own name both stay until then.
            let inlined = facts.inlined[site.child.index()];
            if own && inlined {
                self.folds.push(site.op);
            }
            if !own || inlined {
                self.bind(op, site.op);
            }
        }
        Ok(())
    }

    pub fn inputs(&self, op: &Op) -> &[ValueId] {
        &self.inputs[op.reads.indices()]
    }

    /// The decision that computes all of a joined value.
    pub fn decision(&self, output: ValueId) -> Option<&Decision> {
        self.decisions
            .iter()
            .find(|d| d.output == output && d.kind == DecisionKind::Whole)
    }

    /// Whether a decision hands its value to the join over this edge.
    pub fn decides(&self, ir: &FunctionIr<'_>, output: ValueId, source: BlockId) -> bool {
        self.decisions.iter().any(|d| {
            d.output == output && ir.op(d.head).block <= source && source <= d.last
        })
    }

    /// The value a guard stores before it tests it.
    pub fn kept(&self, id: OpId) -> Option<&Decision> {
        let at = self
            .decisions
            .binary_search_by_key(&id, |decision| decision.head)
            .ok()?;
        Some(&self.decisions[at]).filter(|d| d.kind == DecisionKind::Kept)
    }

    /// What a statement that ends in a jump evaluates there.
    pub fn tree(&self, id: OpId) -> Option<NodeId> {
        match self.steps[id.index()].action {
            Action::Guard { test, .. } | Action::Header(test) | Action::Until(test) => Some(test),
            Action::Transfer { test, .. } => test,
            Action::Choose(index) => Some(self.decisions[index as usize].tree),
            _ => None,
        }
    }

    /// An operation another statement evaluates, or one that says nothing.
    pub fn deferred(&self, id: OpId) -> bool {
        match self.steps[id.index()].action {
            Action::Omit
            | Action::Forward
            | Action::Inline
            | Action::Iterator
            | Action::Field
            | Action::Build(_)
            | Action::Member => true,
            Action::Choose(index) => {
                self.bindings[self.decisions[index as usize].output.index()].is_none()
            }
            _ => false,
        }
    }

    /// Both blocks run whenever either does, one straight after the other.
    pub fn straight(&self, a: BlockId, b: BlockId) -> bool {
        self.home[a.index()] == self.home[b.index()]
    }

    fn bind(&mut self, op: &Op, id: OpId) {
        if let Action::Build(last) = self.steps[id.index()].action {
            // The fields are statements again.
            for field in id.index() + 1..=last.index() {
                if self.steps[field].action == Action::Field
                    && self.receivers[field] == Some(id)
                {
                    self.steps[field].action = Action::Statement;
                }
            }
        }
        self.steps[id.index()].action = Action::Bind;
        self.store(ValueId(op.writes.start), id);
    }

    fn store(&mut self, value: ValueId, id: OpId) {
        self.bindings[value.index()] = Some(BindingId(self.binding_count as u32));
        self.binding_count += 1;
        self.sites.push(Site::At(id));
    }

    /// Recover a declaration on a line of its own. A multiline argument
    /// preceding its call can have a *later* line; keep that inline.
    /// A copy of a helper keeps its canonical form: its lines are the
    /// helper's, and its calls are matched against that one body.
    pub fn preserve_layout(
        &mut self,
        ir: &FunctionIr<'_>,
        lines: &[Option<u32>],
        globals: &ast::ChunkGlobals,
    ) {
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
        let copied = |op: &Op| {
            line(op).is_some_and(|line| globals.is_copied(ast::source_lines::SourceLines::at(line)))
        };
        for (i, op) in ir.ops.iter().enumerate() {
            if self.steps[i].action == Action::Forward {
                continue;
            }
            let reader = ir.instruction(OpId(i as u32));
            let Some(use_line) = line(op) else { continue };
            // A RETURN has the line its last result starts on. Results made in
            // place are no locals, unless the list is nothing but locals.
            let listed = opcode(reader) == LOP_RETURN
                && op.reads.len() + usize::from(op.consumes.is_some()) > 1
                && (op.consumes.is_some()
                    || ir.operands(OpId(i as u32)).last().is_some_and(|&last| match ir.value(last).definition {
                        Definition::Result(id) => line(ir.op(id)) == Some(use_line),
                        _ => false,
                    }));
            for index in op.reads.indices() {
                let value = self.inputs[index];
                if listed && ir.reads[index] == value {
                    continue;
                }
                // A defaulted local can survive a branch as a join. A later
                // MOVE into a call frame still refers to its original binding.
                if ir.reads[index] != value
                    && let Definition::Join { .. } = ir.value(value).definition
                    && let Some(binding) = self.bindings[value.index()]
                    && let Site::At(start) = self.sites[binding.index()]
                    && self.steps[start.index()].action == Action::Bind
                    && line(ir.op(start)).is_some_and(|n| n < use_line)
                {
                    self.steps[start.index()].declared = true;
                }
                let Definition::Result(id) = ir.value(value).definition else {
                    continue;
                };
                let producer = ir.op(id);
                if copied(producer) {
                    continue;
                }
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
    }
}

/// Without line info or copies of helpers to keep apart.
pub(super) fn propose(ir: &FunctionIr<'_>) -> Result<RegionPlan, Issue> {
    propose_in(ir, &[], &Default::default(), &mut Workspace::default())
}

/// Scratch for a single lifting job. Successful steps, bindings and
/// inputs leave this workspace and travel with the proposal.
#[derive(Default)]
pub(super) struct Workspace {
    steps: Vec<Step>,
    bindings: Vec<Option<BindingId>>,
    inputs: Vec<ValueId>,
    origin: Vec<ValueId>,
    uses: Vec<(u32, Option<BlockId>)>,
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
    lines: &[Option<u32>],
    globals: &ast::ChunkGlobals,
    scratch: &mut Workspace,
) -> Result<RegionPlan, Issue> {
    let result = build_plan(ir, lines, globals, scratch);
    super::scratch::empty(&mut scratch.origin);
    super::scratch::empty(&mut scratch.uses);
    result
}

fn build_plan(
    ir: &FunctionIr<'_>,
    lines: &[Option<u32>],
    globals: &ast::ChunkGlobals,
    scratch: &mut Workspace,
) -> Result<RegionPlan, Issue> {
    let parameters = ir
        .values
        .iter()
        .take_while(|value| value.definition == Definition::Parameter)
        .count();
    let line = |id: OpId| lines.get(ir.op(id).pc.index()).copied().flatten();
    let copied_line = |line| globals.is_copied(ast::source_lines::SourceLines::at(line));
    let copied = |op: &Op| {
        lines
            .get(op.pc.index())
            .copied()
            .flatten()
            .is_some_and(copied_line)
    };
    let reads = flow::reads(ir);
    let builds = constructors::Builds::find(ir, &reads, &copied);
    let mut flow = flow::find(ir, reads, &builds, lines, &copied_line)?;
    let storage = storage::Storage::for_closures(ir);
    let mut webs = webs::Webs::find(ir, &flow, &storage, parameters, &copied);
    let private = std::mem::take(&mut flow.inner);
    let inner = |value: ValueId| private.get(value.index()).copied().unwrap_or(false);

    // One canonical source per read.
    let origin = &mut scratch.origin;
    origin.extend((0..ir.values.len()).map(|value| ValueId(value as u32)));
    let mut inputs = std::mem::take(&mut scratch.inputs);
    inputs.reserve(ir.reads.len());
    let uses = &mut scratch.uses;
    uses.resize(ir.values.len(), (0, None));
    let kept = |webs: &webs::Webs, id: OpId, value: ValueId| {
        (webs.root(value).is_some() && !inner(value) && webs.placed.binary_search(&id).is_err())
            || storage.keeps(id)
            || webs.snapshots.binary_search(&id).is_ok()
    };
    for (i, op) in ir.ops.iter().enumerate() {
        let id = OpId(i as u32);
        let code = opcode(ir.instruction(id));
        let forwarded = code == LOP_MOVE && !kept(&webs, id, ValueId(op.writes.start));
        for (operand, value) in ir.reads[op.reads.indices()].iter().enumerate() {
            let source = origin[value.index()];
            inputs.push(source);
            if forwarded {
                origin[op.writes.start as usize] = source;
                continue;
            }
            // The stores of a constructor are part of it.
            if operand == 0 && builds.field(ir, id).is_some() {
                continue;
            }
            let (count, block) = &mut uses[source.index()];
            *count += 1;
            // A capture needs a stable local even at a single use.
            let target = operand == 0
                && op.effect == Effect::Store
                && matches!(
                    code,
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
                && code == LOP_SETTABLE
                && let Definition::Result(load) = ir.value(source).definition
                && opcode(ir.instruction(load)) == LOP_LOADK
            {
                Some(flow.home[ir.op(load).block.index()])
            } else {
                None
            };
            *block = (op.closure.is_none() && !target)
                .then_some(key.unwrap_or(flow.home[op.block.index()]));
        }
    }
    webs.declare(ir, &flow, parameters, &inputs);
    for node in &mut flow.nodes {
        if let Node::Value { value, edge } = node {
            let block = match ir.value(*value).definition {
                Definition::Result(id) if private[value.index()] => ir.op(id).block,
                _ => ir.edges[edge.index()].source,
            };
            *value = origin[value.index()];
            let (count, used) = &mut uses[value.index()];
            *count += 1;
            *used = Some(flow.home[block.index()]);
        }
    }

    let mut bindings = std::mem::take(&mut scratch.bindings);
    bindings.resize(ir.values.len(), None);
    let mut plan = RegionPlan {
        proto: ir.proto,
        steps: std::mem::take(&mut scratch.steps),
        inputs,
        bindings,
        binding_count: 0,
        sites: Vec::new(),
        nodes: Vec::new(),
        decisions: Vec::new(),
        loops: Vec::new(),
        home: Vec::new(),
        folds: Vec::new(),
        aside: Vec::new(),
        receivers: Vec::new(),
    };
    plan.steps.reserve(ir.ops.len());
    for parameter in 0..parameters {
        plan.bindings[parameter] = Some(BindingId(parameter as u32));
        plan.sites.push(Site::Parameter);
    }
    plan.binding_count = parameters;
    // Every version of a variable takes the binding of its first one.
    let shared = |plan: &mut RegionPlan, root: u32| {
        if plan.bindings[root as usize].is_none() {
            let site = webs.sites.iter().find(|&&(web, _)| web == root);
            plan.bindings[root as usize] = Some(BindingId(plan.binding_count as u32));
            plan.binding_count += 1;
            plan.sites
                .push(site.map_or(Site::At(OpId(0)), |&(_, site)| site));
        }
        plan.bindings[root as usize].unwrap()
    };
    // A table is allocated before its fields are computed: a value that was
    // there already is a local of the source.
    let store = |id: OpId| {
        matches!(
            opcode(ir.instruction(id)),
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETLIST
        )
    };
    let above_its_table = |id: OpId| {
        // A local function takes calls that code like it may stand for. Only
        // lines tell those apart from code the source repeats.
        if ir.op(id).closure.is_some() && line(id).is_none() {
            return false;
        }
        let first = ValueId(ir.op(id).writes.start);
        let (mut value, mut own) = (first, 0);
        loop {
            let (count, reader) = flow.reads[value.index()];
            if count > 1 && value == first && store(reader) {
                // Its own fields do not read it.
                own = (id.index() + 1..reader.index())
                    .map(|other| OpId(other as u32))
                    .filter(|&other| store(other) && ir.operands(other)[0] == value)
                    .count() as u32;
            }
            if count != own + 1 {
                return false;
            }
            own = 0;
            if opcode(ir.instruction(reader)) == LOP_MOVE {
                value = ValueId(ir.op(reader).writes.start);
                if kept(&webs, reader, value) {
                    return false;
                }
                continue;
            }
            return store(reader)
                && matches!(ir.value(ir.operands(reader)[0]).definition, Definition::Result(table)
                    if id < table
                        && matches!(opcode(ir.instruction(table)), LOP_NEWTABLE | LOP_DUPTABLE)
                        && !copied(ir.op(id))
                        && !copied(ir.op(table)));
        }
    };
    let mut marker = None;
    let mut next_decision = 0;
    for (i, op) in ir.ops.iter().enumerate() {
        let id = OpId(i as u32);
        // A fused pair produces a regular single value.
        let code = if matches!(op.form, Form::Boolean(_)) {
            LOP_LOADB
        } else {
            opcode(ir.instruction(id))
        };
        let demand = op.produces.map(|id| ir.packs[id.index()].demand);
        let mut declared = false;
        let stored = op
            .writes
            .indices()
            .any(|slot| !inner(ValueId(slot as u32)) && webs.root(ValueId(slot as u32)).is_some())
            && webs.placed.binary_search(&id).is_err();
        let decided = flow
            .decisions
            .get(next_decision)
            .is_some_and(|decision| decision.head == id);
        let kept_value = decided && flow.decisions[next_decision].kind == DecisionKind::Kept;
        if kept_value && let Some(root) = webs.root(flow.decisions[next_decision].output) {
            shared(&mut plan, root);
            next_decision += 1;
        }
        let decided = decided && !kept_value;
        let action = match code {
            _ if ir.unreachable(op.block) => Action::Omit,
            _ if decided => {
                let decision = flow.decisions[next_decision];
                next_decision += 1;
                let output = decision.output;
                if let Some(root) = webs.root(output) {
                    shared(&mut plan, root);
                } else {
                    let (mut count, mut reader) = flow.reads[output.index()];
                    while count == 1
                        && opcode(ir.instruction(reader)) == LOP_MOVE
                        && !kept(&webs, reader, ValueId(ir.op(reader).writes.start))
                    {
                        (count, reader) =
                            flow.reads[ir.op(reader).writes.start as usize];
                    }
                    let join = flow.home[decision.last.index() + 1];
                    let alone = uses[output.index()] == (1, Some(join));
                    let later = count == 1 && line(reader) > line(id) && !copied(op);
                    let spelled = matches!(flow.nodes[decision.tree.index()], Node::Select(..))
                        && count == 1
                        && !copied(op)
                        && code_returns(ir, reader);
                    if !alone || later || spelled {
                        plan.store(output, id);
                        declared = count != 0 && line(reader) > line(id);
                    }
                }
                Action::Choose(next_decision as u32 - 1)
            }
            _ if let Form::For(pair) = op.form => {
                let step = ir.op(ir.by_pc[pair.step.index()]).block;
                for slot in op.writes.indices() {
                    plan.store(ValueId(slot as u32), id);
                }
                let packed = plan.steps.last().is_some_and(|s| s.action == Action::Iterator);
                // A generator saved below the protocol base was a local,
                // not an explicit "f(), nil, nil". This survives -g0.
                if !pair.numeric
                    && !packed
                    && let Some(&generator) = plan.inputs[op.reads.indices()].first()
                    && ir.value(generator).reg < pair.base
                    && let Definition::Result(source) = ir.value(generator).definition
                    && source.index() < plan.steps.len()
                    && plan.steps[source.index()].demand == Some(Demand::One)
                    && plan.steps[source.index()].action == Action::Inline
                {
                    plan.bind(ir.op(source), source);
                    plan.steps[source.index()].declared = true;
                }
                Action::For { step, packed }
            }
            _ if matches!(op.form, Form::Advance) => Action::Advance,
            _ if let Some(action) = flow.actions.get(i).copied().flatten() => action,
            _ if demand == Some(Demand::Fixed(3))
                && !stored
                && ir.ops.get(i + 1).is_some_and(|next| {
                    matches!(next.form, Form::For(ForPair { numeric: false, .. }))
                        && next.block == op.block
                        && next.reads.len() == 3
                        && op.writes.len() == 3
                        && plan.inputs[next.reads.indices()]
                            .iter()
                            .zip(op.writes.indices())
                            .all(|(&v, slot)| v.index() == slot && ir.value(v).uses == 1)
                }) =>
            {
                Action::Iterator
            }
            LOP_NOP | LOP_PREPVARARGS | LOP_CLOSEUPVALS | LOP_JUMP | LOP_JUMPX => Action::Omit,
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 => {
                marker = Some(id);
                Action::Omit
            }
            LOP_LOADNIL if let Some(root) = webs.declares(id) => {
                Action::Declare(shared(&mut plan, root))
            }
            _ if stored => {
                for slot in op.writes.indices() {
                    let value = ValueId(slot as u32);
                    if let Some(root) = webs.root(value) {
                        shared(&mut plan, root);
                    } else {
                        plan.store(value, id);
                    }
                }
                Action::Bind
            }
            LOP_MOVE if kept(&webs, id, ValueId(op.writes.start)) => {
                plan.store(ValueId(op.writes.start), id);
                Action::Bind
            }
            LOP_MOVE => Action::Forward,
            // A decision reads the boolean off its own comparison.
            LOP_LOADB if op.writes.len() == 1
                && inner(ValueId(op.writes.start))
                && uses[op.writes.start as usize].0 == 0 =>
            {
                Action::Omit
            }
            // An unused nil can be a declaration whose only use was in
            // erased type information. It has no effect or result pack.
            LOP_LOADNIL
                if op.writes.len() == 1 && ir.values[op.writes.start as usize].uses == 0 =>
            {
                Action::Omit
            }
            // So is what a copy of a helper computes for a result its call drops.
            LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_LOADB | LOP_GETUPVAL
                if matches!(op.effect, Effect::Pure | Effect::ReadCell(_))
                    && copied(op)
                    && ir.values[op.writes.start as usize].uses == 0 =>
            {
                Action::Omit
            }
            LOP_RETURN => Action::Return,
            LOP_NEWTABLE | LOP_DUPTABLE
                if let Some(build) = builds.of(id)
                    && uses[op.writes.start as usize]
                        == (1, Some(flow.home[op.block.index()]))
                    && !above_its_table(id) =>
            {
                Action::Build(build.last)
            }
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETLIST
                if let Some(build) = builds.field(ir, id)
                    && matches!(plan.steps[build.table.index()].action, Action::Build(_)) =>
            {
                if plan.receivers.is_empty() {
                    plan.receivers.resize(ir.ops.len(), None);
                }
                plan.receivers[i] = Some(build.table);
                Action::Field
            }
            LOP_JUMPIFNOT | LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
            | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL
            | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => Action::Member,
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
            | LOP_GETUDATAKS | LOP_GETVARARGS | LOP_CONCAT | LOP_AND | LOP_OR | LOP_ANDK
            | LOP_ORK => {
                if demand == Some(Demand::Open) {
                    Action::Inline
                } else if op.writes.len() == 0 {
                    return Err(op.pc.issue(Refusal::Unsupported("empty_definition")));
                } else if op.writes.len() == 1
                    && uses[op.writes.start as usize]
                        == (1, Some(flow.home[op.block.index()]))
                    && !above_its_table(id)
                {
                    Action::Inline
                } else {
                    for slot in op.writes.indices() {
                        // A value nothing reads is still a local of the source.
                        plan.store(ValueId(slot as u32), id);
                    }
                    declared = op.writes.len() == 1 && above_its_table(id);
                    Action::Bind
                }
            }
            _ => return Err(op.pc.issue(Refusal::Unsupported("general_operation"))),
        };
        plan.steps.push(Step {
            action,
            fastcall: if matches!(code, LOP_CALL | LOP_CALLFB) {
                marker.take()
            } else {
                None
            },
            demand,
            tail: op.consumes,
            declared,
            reversed_relation: false,
        });
    }
    for value in 0..ir.values.len() {
        if let Some(root) = webs.root(ValueId(value as u32))
            && root != value as u32
        {
            plan.bindings[value] = plan.bindings[root as usize];
        }
    }
    for &copy in &webs.placed {
        plan.bindings[ir.op(copy).writes.start as usize] = None;
    }
    plan.nodes = flow.nodes;
    plan.decisions = flow.decisions;
    plan.loops = flow.loops;
    plan.home = flow.home;
    Ok(plan)
}

fn code_returns(ir: &FunctionIr<'_>, id: OpId) -> bool {
    opcode(ir.instruction(id)) == LOP_RETURN
}
