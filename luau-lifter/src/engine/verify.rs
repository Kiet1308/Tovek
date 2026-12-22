//! Independent replay of the source evaluation order. Verification consumes a
//! plan. The materializer accepts only the checked result, tied to this IR.

mod cells;
mod closures;
mod control;
mod decisions;
pub(super) mod fastcall;
mod loops;
pub(super) mod records;
pub(super) mod returned;
mod variables;

use super::{
    ir::*,
    plan::{Action, Node, NodeId, RegionPlan},
};
use crate::{instruction::Instruction, op_code::OpCode::*};

pub(super) struct Checked<'ir, 'code> {
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
}

impl<'ir, 'code> Checked<'ir, 'code> {
    pub fn parts(&self) -> (&'ir FunctionIr<'code>, &RegionPlan) {
        (self.ir, &self.plan)
    }

    /// Consuming the checked value revokes the right to emit it.
    pub fn recycle(self, planner: &mut super::plan::Workspace) {
        planner.recycle(self.plan);
    }
}

#[cfg(test)]
pub(super) fn check<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
) -> Result<Checked<'ir, 'code>, Issue> {
    check_evaluation(ir, plan, Evaluation::default())
}

pub(super) fn check_evaluation<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
    evaluation: Evaluation<'_>,
) -> Result<Checked<'ir, 'code>, Issue> {
    check_in(ir, plan, evaluation, &mut Workspace::default())
}

/// The replay derives its own source and storage maps. No memory is
/// shared with the builder's version map or the planner's use counts.
#[derive(Default)]
pub(super) struct Workspace {
    spent: Vec<u32>,
    sources: Vec<ValueId>,
    seen: Vec<bool>,
}

pub(super) fn check_in<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
    evaluation: Evaluation<'_>,
    scratch: &mut Workspace,
) -> Result<Checked<'ir, 'code>, Issue> {
    let result = replay(ir, plan, evaluation, scratch);
    super::scratch::empty(&mut scratch.spent);
    super::scratch::empty(&mut scratch.sources);
    super::scratch::empty(&mut scratch.seen);
    result
}

fn replay<'ir, 'code>(
    ir: &'ir FunctionIr<'code>,
    plan: RegionPlan,
    evaluation: Evaluation<'_>,
    scratch: &mut Workspace,
) -> Result<Checked<'ir, 'code>, Issue> {
    if ir.proto != plan.proto
        || plan.steps.len() != ir.ops.len()
        || plan.inputs.len() != ir.reads.len()
        || plan.bindings.len() != ir.values.len()
    {
        return Err(Pc(0).issue(Refusal::Unsafe("plan_identity")));
    }
    let scopes = control::check(ir, &plan)?;
    let shared = cells::check(ir, &plan)?;
    let sources = &mut scratch.sources;
    sources.extend((0..ir.values.len()).map(|v| ValueId(v as u32)));
    for (i, op) in ir.ops.iter().enumerate() {
        for index in op.reads.indices() {
            if sources[ir.reads[index].index()] != plan.inputs[index] {
                return Err(op.pc.issue(Refusal::Unsafe("operand_identity")));
            }
        }
        if plan.steps[i].action == Action::Forward && op.reads.len() == 1 && op.writes.len() == 1 {
            sources[op.writes.start as usize] = plan.inputs[op.reads.start as usize];
        }
    }
    let variables = variables::Variables::check(ir, &plan, &scopes, sources)?;
    scopes.check_pressure(ir, &plan)?;
    let spent = &mut scratch.spent;
    spent.resize(ir.values.len(), 0);
    for decision in &plan.decisions {
        decisions::check(ir, &plan, decision, sources, spent)?;
    }
    let mut dispatch = None;
    scratch.seen.resize(ir.ops.len(), false);
    let mut replay = Replay {
        ir,
        plan: &plan,
        seen: &mut scratch.seen,
        last: 0,
        acted: 0,
        shared,
        evaluation,
        scopes,
        variables,
    };
    for (i, op) in ir.ops.iter().enumerate() {
        let id = OpId(i as u32);
        let step = plan.steps[i];
        if ir.blocks[op.block.index()].ops.start == id.0 {
            replay.variables.enter(op.block, ir.blocks.len());
        }
        if ir.unreachable(op.block) {
            // Nothing runs it, and nothing it would leave behind is read.
            if !matches!(step.action, Action::Omit | Action::ImplicitReturn)
                || op.writes.len() != 0
            {
                return Err(op.pc.issue(Refusal::Unsafe("statement_kind")));
            }
            replay.seen[i] = true;
            continue;
        }
        let instruction = ir.instruction(id);
        let code = opcode(instruction);
        if step.reversed_relation
            && (op.reads.len() != 2
                || !matches!(
                    code,
                    LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE
                ))
        {
            return Err(op.pc.issue(Refusal::Unsafe("relation_operands")));
        }
        let marker = dispatch
            .take_if(|(call, _)| *call == id)
            .map(|(_, marker)| marker);
        if marker != step.fastcall {
            return Err(op.pc.issue(Refusal::Unsafe("builtin_owner")));
        }
        let required = match code {
            LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT
                if matches!(step.action, Action::For { .. }) =>
            {
                Some(step.action)
            }
            LOP_FORNLOOP | LOP_FORGLOOP if matches!(op.form, Form::Advance) => {
                Some(Action::Advance)
            }
            LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_GETVARARGS
                if step.action == Action::Iterator
                    && matches!(
                        plan.steps.get(i + 1).map(|s| s.action),
                        Some(Action::For { packed: true, .. })
                    ) =>
            {
                Some(Action::Iterator)
            }
            LOP_NEWTABLE | LOP_DUPTABLE if let Action::Build(last) = step.action => {
                records::check(ir, &plan, id, last, spent)?;
                Some(step.action)
            }
            LOP_NEWTABLE | LOP_DUPTABLE
                if op.writes.len() == 1
                    && matches!(
                        step.action,
                        Action::Inline | Action::Bind
                    ) =>
            {
                Some(step.action)
            }
            LOP_SETLIST | LOP_SETTABLE | LOP_SETTABLEN if step.action == Action::Field => Some(Action::Field),
            LOP_SETLIST => {
                let Some(&table) = plan.inputs(op).first() else {
                    return Err(op.pc.issue(Refusal::Unsafe("list_receiver")));
                };
                if !matches!(ir.value(table).definition, Definition::Result(writer)
                    if replay.scopes.straight(ir.op(writer).block, op.block) && matches!(opcode(ir.instruction(writer)), LOP_NEWTABLE | LOP_DUPTABLE))
                    || plan.bindings[table.index()].is_none()
                {
                    return Err(op.pc.issue(Refusal::Unsupported("indirect_list_store")));
                }
                Some(Action::Statement)
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                closures::check(ir, &plan, &replay.variables, &replay.shared, &replay.scopes, id)?;
                Some(step.action)
            }
            _ if let Form::Boolean(comparison) = op.form => {
                decisions::comparison(ir, id, comparison)?;
                None
            }
            LOP_JUMP | LOP_JUMPX
                if matches!(step.action, Action::Transfer { test: None, .. }) =>
            {
                Some(step.action)
            }
            LOP_NOP | LOP_PREPVARARGS | LOP_JUMP | LOP_JUMPX | LOP_CLOSEUPVALS => {
                Some(Action::Omit)
            }
            LOP_JUMPBACK => Some(Action::Back),
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                dispatch = Some((fastcall::target(ir, &plan, id)?, id));
                Some(Action::Omit)
            }
            LOP_LOADNIL
                if matches!(step.action, Action::Declare(_))
                    && op.writes.len() == 1
                    && ir.values[op.writes.start as usize].uses == 0 =>
            {
                Some(step.action)
            }
            LOP_LOADB
                if step.action == Action::Omit
                    && op.writes.len() == 1
                    && ir.values[op.writes.start as usize].uses
                        == spent[op.writes.start as usize] =>
            {
                // Every join reads it off a comparison instead.
                Some(Action::Omit)
            }
            LOP_LOADNIL
                if step.action == Action::Omit
                    && op.writes.len() == 1
                    && ir.values[op.writes.start as usize].uses == 0
                    && op.effect == Effect::Pure =>
            {
                // The independent lifetime pass above has also excluded
                // a write into a live, reference-captured frame slot.
                Some(Action::Omit)
            }
            // Reading a variable does nothing else.
            LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_GETUPVAL
                if step.action == Action::Omit
                    && matches!(op.effect, Effect::Pure | Effect::ReadCell(_))
                    && ir.values[op.writes.start as usize].uses == 0 =>
            {
                Some(Action::Omit)
            }
            LOP_MOVE if step.action == Action::Bind => None,
            LOP_MOVE => Some(Action::Forward),
            LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
            | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL
            | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                if !matches!(
                    step.action,
                    Action::Guard { .. }
                        | Action::Header(_)
                        | Action::Until(_)
                        | Action::Member
                        | Action::Choose(_)
                        | Action::Transfer { test: Some(_), .. }
                ) {
                    return Err(op.pc.issue(Refusal::Unsafe("missing_condition")));
                }
                // Both edges and the sign were followed in control::check.
                Some(step.action)
            }
            LOP_RETURN if step.action == Action::ImplicitReturn => Some(Action::ImplicitReturn),
            LOP_RETURN => Some(Action::Return),
            LOP_SETTABLEKS if step.action == Action::Field => Some(Action::Field),
            LOP_SETUPVAL | LOP_SETGLOBAL | LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN
            | LOP_SETUDATAKS => Some(Action::Statement),
            _ if op.effect == Effect::Call && step.demand == Some(Demand::Discard) => {
                Some(Action::Statement)
            }
            _ => None,
        };
        if let Some(expected) = required {
            if step.action != expected {
                return Err(op.pc.issue(Refusal::Unsafe("statement_kind")));
            }
        } else if !matches!(step.action, Action::Bind | Action::Inline) || matches!(
            op.effect,
            Effect::Allocate
                | Effect::Close(_)
                | Effect::Control
                | Effect::FastPath
                | Effect::Store
                | Effect::WriteCell(_)
        ) {
            return Err(op.pc.issue(Refusal::Unsafe("expression_kind")));
        }
        let end = if matches!(code, LOP_NAMECALL | LOP_NAMECALLUDATA) {
            ir.code[op.pc.index() + 2]
        } else {
            instruction
        };
        let (demand, consumes) = match end {
            Instruction::BC {
                op_code: LOP_SETLIST,
                c,
                ..
            } => (None, c == 0),
            Instruction::BC {
                op_code: LOP_CALL | LOP_CALLFB,
                b,
                c,
                ..
            } => (Some(Demand::decode(c)), b == 0),
            Instruction::BC {
                op_code: LOP_GETVARARGS,
                b,
                ..
            } => (Some(Demand::decode(b)), false),
            Instruction::BC {
                op_code: LOP_RETURN,
                b,
                ..
            } => (None, b == 0),
            _ => (None, false),
        };
        if demand != step.demand
            || consumes != step.tail.is_some()
            || step.tail != op.consumes
            || matches!(demand, Some(Demand::Fixed(_)))
                && !matches!(step.action, Action::Bind | Action::Iterator)
            || step.action == Action::Iterator && demand != Some(Demand::Fixed(3))
            || demand == Some(Demand::Open) && step.action != Action::Inline
        {
            return Err(op.pc.issue(Refusal::Unsafe("result_adjustment")));
        }
        if let Some(pack) = step.tail {
            let source = &ir.packs[pack.index()];
            if source.demand != Demand::Open
                || source.open_consumer != Some(id)
                || ir.op(source.producer).block != op.block
                || source.producer >= id
            {
                return Err(op.pc.issue(Refusal::Unsafe("pack_owner")));
            }
        }
        if matches!(step.action, Action::Omit | Action::Forward) {
            replay.seen[i] = true;
        } else if !plan.deferred(id) {
            let condition = matches!(step.action, Action::Header(_));
            if replay.scopes.within(op.block) && !condition {
                return Err(op.pc.issue(Refusal::Unsafe("statement_in_condition")));
            }
            match plan.tree(id) {
                Some(tree) => replay.tree(tree, 0)?,
                None => replay.visit(id, 0)?,
            }
            match step.action {
                Action::Bind => {
                    for slot in op.writes.indices() {
                        let binding = plan.bindings[slot].unwrap();
                        replay.variables.store(binding, Some(ValueId(slot as u32)));
                        replay.share(binding, 2 * id.0 + 1, op.pc)?;
                    }
                }
                Action::Declare(binding) => replay.variables.store(binding, None),
                _ => {}
            }
        }
    }
    if let Some(missing) = replay.seen.iter().position(|&seen| !seen) {
        return Err(ir.ops[missing]
            .pc
            .issue(Refusal::Unsafe("missing_evaluation")));
    }
    Ok(Checked { ir, plan })
}

struct Replay<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
    seen: &'a mut [bool],
    /// Twice the last ordered operation and one, or twice the one that read a
    /// variable a closure shares.
    last: u32,
    /// How many operations visited so far a script could miss.
    acted: u32,
    shared: Vec<bool>,
    evaluation: Evaluation<'a>,
    scopes: control::Scopes,
    variables: variables::Variables,
}

impl Replay<'_, '_> {
    /// The operands of a decision, in the order the source tests them. The
    /// edges between them were checked with its tree.
    fn tree(&mut self, node: NodeId, depth: usize) -> Result<(), Issue> {
        match self.plan.nodes[node.index()] {
            Node::Test(id) => self.visit(id, depth),
            Node::Not(a) => self.tree(a, depth),
            Node::And(a, b) | Node::Or(a, b) => {
                self.tree(a, depth)?;
                self.tree(b, depth)
            }
            Node::Select(a, b, c) => {
                self.tree(a, depth)?;
                self.tree(b, depth)?;
                self.tree(c, depth)
            }
            Node::Value { value, edge } => {
                let block = self.ir.edges[edge.index()].source;
                let last = OpId(self.ir.blocks[block.index()].ops.end - 1);
                let raw = self.arriving(value, edge);
                self.read(value, raw, last, false, depth)
            }
        }
    }

    /// The value as it stands in the register of the join.
    fn arriving(&self, value: ValueId, edge: EdgeId) -> ValueId {
        let target = self.ir.edges[edge.index()].target;
        self.plan
            .decisions
            .iter()
            .filter_map(|decision| match self.ir.value(decision.output).definition {
                Definition::Join { block, inputs } if block == target => self.ir.incoming
                    [inputs.indices()]
                .iter()
                .find(|input| input.edge == edge),
                _ => None,
            })
            .map(|input| input.value)
            .next()
            .unwrap_or(value)
    }

    /// A closure sees each store into a variable it shares, and changes what
    /// the next read finds: both keep their place among the calls.
    fn share(&mut self, binding: BindingId, at: u32, pc: Pc) -> Result<(), Issue> {
        if self.shared.get(binding.index()) != Some(&true) {
            return Ok(());
        }
        if at < self.last {
            return Err(pc.issue(Refusal::Unsafe("shared_order")));
        }
        self.last = at;
        Ok(())
    }

    /// The operation that takes a value out of its register.
    fn taken(&self, value: ValueId, mut raw: ValueId, mut reader: OpId) -> OpId {
        while raw != value
            && let Definition::Result(copy) = self.ir.value(raw).definition
            && let &[source] = self.ir.operands(copy)
        {
            reader = copy;
            raw = source;
        }
        reader
    }

    /// Check deferred expressions at the time the source reads them. A MOVE
    /// may still refer to an earlier value of a variable.
    fn read(
        &mut self,
        value: ValueId,
        raw: ValueId,
        reader: OpId,
        key: bool,
        depth: usize,
    ) -> Result<(), Issue> {
        let op = self.ir.op(reader);
        if let Some(binding) = self.plan.bindings[value.index()] {
            if !self.variables.holds(binding, value) {
                return Err(op.pc.issue(Refusal::Unsafe("overwritten_input")));
            }
            let site = self.plan.sites[binding.index()];
            if !self.scopes.declares(self.ir, self.plan, site, reader) {
                return Err(op.pc.issue(Refusal::Unsafe("binding_scope")));
            }
            // An operand in place is read once the others are there.
            let Some(index) = self.ir.operands(reader).iter().position(|&read| read == raw)
            else {
                // A value that reaches a join from this block.
                let taken = self.taken(value, raw, reader);
                return self.share(binding, 2 * taken.0, op.pc);
            };
            if !self.ir.copies_operand(reader, index) {
                return Ok(());
            }
            let taken = self.taken(value, raw, reader);
            return self.share(binding, 2 * taken.0, op.pc);
        }
        match self.ir.value(value).definition {
            Definition::Result(source) if source <= reader => {
                let parent = self.ir.op(source).block;
                let inline = matches!(
                    self.plan.steps[source.index()].action,
                    Action::Inline | Action::Build(_)
                );
                if !inline
                    || !(self.scopes.straight(parent, op.block)
                        || key
                            && self.scopes.visible(parent, op.block)
                            && self.ir.value(value).uses == 1
                            && opcode(self.ir.instruction(source)) == LOP_LOADK
                            && self.ir.op(source).effect == Effect::Pure)
                {
                    return Err(op.pc.issue(Refusal::Unsafe("binding_scope")));
                }
                self.visit(source, depth + 1)
            }
            Definition::Join { block, .. } => {
                let Some(decision) = self.plan.decision(value).copied() else {
                    return Err(op.pc.issue(Refusal::Unsafe("unowned_join")));
                };
                if !self.scopes.straight(block, op.block)
                    || op.block < block
                    || depth > 48
                {
                    return Err(op.pc.issue(Refusal::Unsafe("binding_scope")));
                }
                self.tree(decision.tree, depth + 1)
            }
            _ => Err(op.pc.issue(Refusal::Unsafe("definition_order"))),
        }
    }

    /// Visit each expression exactly once in the order the source evaluates
    /// its children. No optimization may cross a call, lookup, dynamic
    /// operation, mutable read or allocation without independent evidence.
    fn visit(&mut self, id: OpId, depth: usize) -> Result<(), Issue> {
        let op = self.ir.op(id);
        if depth > 48 {
            return Err(op.pc.issue(Refusal::Budget("expression_depth")));
        }
        if std::mem::replace(&mut self.seen[id.index()], true) {
            return Err(op.pc.issue(Refusal::Unsafe("duplicate_evaluation")));
        }
        let plan = self.plan;
        let step = plan.steps[id.index()];
        let reads = op.reads.indices();
        let reads = match step.action {
            Action::For { packed: true, .. } => {
                // loops::check proved all three results come from this
                // single evaluation in the same block.
                self.visit(OpId(id.0 - 1), depth + 1)?;
                reads.end..reads.end
            }
            // The already allocated receiver was proved by records::check.
            // Evaluate the value at the field's exact position.
            Action::Field => reads.start + 1..reads.end,
            _ => reads,
        };
        // A confirmed FASTCALL fetches its fallback import *after* its
        // arguments, and only for a call the source writes on that path:
        // compiled again, `math.abs(f())` fetches it there again.
        // Only a known standard path, or the vector constructor of the host,
        // may cross an observable argument.
        let late = !reads.is_empty()
            && step.fastcall.is_some_and(|marker| fastcall::known(self.ir.instruction(marker)));
        // A greater-than comparison spells the second VM operand first.
        let split = reads.start + usize::from(late || step.reversed_relation);
        let key = (opcode(self.ir.instruction(id)) == LOP_SETTABLE)
            .then(|| plan.inputs(op).get(1).copied())
            .flatten();
        // A closure shares the cells it captures. It reads only copies, and not
        // the one of itself.
        let site = op.closure.map(|site| &self.ir.closures[site.index()]);
        let own = |index: usize| {
            site.is_some() && self.ir.reads[index].0 == op.writes.start
                || site.is_some_and(|site| {
                    self.ir.captures[site.captures.indices()]
                        .iter()
                        .filter(|capture| !matches!(capture, Capture::Parent(_)))
                        .nth(index - op.reads.start as usize)
                        .is_some_and(|capture| matches!(capture, Capture::Reference(_)))
                })
        };
        let skip: Vec<usize> = if site.is_some() {
            reads.clone().filter(|&index| own(index)).collect()
        } else {
            Vec::new()
        };
        // The VM has both operands of `AND` and `OR` before it looks at one.
        let eager = matches!(opcode(self.ir.instruction(id)), LOP_AND | LOP_OR);
        for index in split..reads.end {
            if !skip.contains(&index) {
                let input = plan.inputs[index];
                let acted = self.acted;
                self.read(input, self.ir.reads[index], id, key == Some(input), depth)?;
                if eager && index == reads.start + 1 && self.acted != acted {
                    return Err(op.pc.issue(Refusal::Unsafe("lazy_operand")));
                }
            }
        }
        if let Some(tail) = step.tail {
            self.visit(self.ir.packs[tail.index()].producer, depth + 1)?;
        }
        for index in reads.start..split {
            self.read(plan.inputs[index], self.ir.reads[index], id, false, depth)?;
        }
        for index in reads {
            let input = plan.inputs[index];
            if !self.ir.copies_operand(id, index - op.reads.start as usize)
                && !skip.contains(&index)
                && let Some(binding) = plan.bindings[input.index()]
            {
                let taken = self.taken(input, self.ir.reads[index], id);
                self.share(binding, 2 * taken.0, op.pc)?;
            }
        }
        self.acted += u32::from(op.effect.acts());
        if self.evaluation.ordered(op.effect) {
            let at = 2 * id.0 + 1;
            if at <= self.last {
                return Err(op.pc.issue(Refusal::Unsafe("effect_order")));
            }
            self.last = at;
        }
        if let Action::Build(last) = step.action {
            for field in (id.0 + 1..=last.0).map(OpId) {
                if plan.receivers[field.index()] == Some(id) {
                    self.visit(field, depth + 1)?;
                }
            }
        }
        Ok(())
    }
}
