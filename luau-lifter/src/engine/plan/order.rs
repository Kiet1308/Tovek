//! Choose operand order before the forward replay walks the expression tree.
//! A greater-than comparison uses the same VM operation as a less-than
//! comparison with exchanged registers. Their evaluation order can differ.

use super::{Action, RegionPlan};
use crate::engine::ir::*;
use crate::op_code::OpCode::*;

#[derive(Clone, Copy)]
struct Before {
    /// The last statement that ran.
    statement: Option<OpId>,
    /// Whether a function made before it is a local of its own. Without line
    /// info nothing would tell its inlined copies from code written alike.
    closures: bool,
}

impl RegionPlan {
    pub fn arrange(
        &mut self,
        ir: &FunctionIr<'_>,
        evaluation: Evaluation<'_>,
        lines: &[Option<u32>],
    ) -> Result<(), Issue> {
        for (i, op) in ir.ops.iter().enumerate() {
            let code = opcode(ir.instruction(OpId(i as u32)));
            let operands = &self.inputs[op.reads.indices()];
            if matches!(
                code,
                LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE
            ) && let &[left, right] = operands
                && let (Definition::Result(a), Definition::Result(b)) =
                    (ir.value(left).definition, ir.value(right).definition)
                && b < a
                && a.index() < i
                && self.steps[a.index()].action == Action::Inline
                && (self.steps[b.index()].action == Action::Inline
                    || self.steps[b.index()].declared)
                && ir.op(a).block == op.block
                && ir.op(b).block == op.block
                && ir.op(a).effect != Effect::Pure
                && ir.op(b).effect != Effect::Pure
            {
                self.steps[i].reversed_relation = true;
            }
            // The general table builder can keep a constructed argument in its
            // original call frame. Do not introduce an artificial declaration
            // just because an adjacent capture was proved stable.
            if self.steps[i].fastcall.is_some()
                && !evaluation.stable_builtins
                && self.constructor_alias(ir, op, evaluation)
            {
                return Err(op.pc.issue(Refusal::Unsupported("constructor_argument")));
            }
        }
        self.settle(ir, evaluation, lines.iter().any(Option::is_some));
        Ok(())
    }

    /// `local x = a.b; f(g(), x)` reads its first field before the call. Keep
    /// the local where placing its value at the one use would reorder two
    /// observable operations. The replay checks the result on its own, so an
    /// order left unsettled only refuses the plan.
    fn settle(&mut self, ir: &FunctionIr<'_>, evaluation: Evaluation<'_>, lines_known: bool) {
        let mut path = Vec::new();
        let mut at = 0;
        // The statement before the one at `at`.
        let mut statement = None;
        // Each repair turns one more operation into a statement of its own.
        while at < ir.ops.len() {
            let root = OpId(at as u32);
            let deferred = matches!(
                self.steps[at].action,
                Action::Omit | Action::Forward | Action::Inline | Action::Iterator | Action::Field | Action::Record(_)
            );
            let mut previous = None;
            path.clear();
            let before = Before { statement, closures: lines_known };
            match (!deferred).then(|| self.early(ir, evaluation, root, &mut path, &mut previous, before)).flatten() {
                Some(early) if self.steps[early.index()].action == Action::Inline && ir.op(early).writes.len() == 1 => {
                    self.bind(ir.op(early), early);
                    at = early.index();
                    statement = None;
                }
                _ => {
                    if !deferred {
                        statement = Some(root);
                    }
                    at += 1;
                }
            }
        }
    }

    /// The first operation the statement at `id` would evaluate after a later
    /// one: the largest expression around it that ended before that one.
    fn early(
        &self,
        ir: &FunctionIr<'_>,
        evaluation: Evaluation<'_>,
        id: OpId,
        path: &mut Vec<OpId>,
        previous: &mut Option<OpId>,
        before: Before,
    ) -> Option<OpId> {
        if path.len() > 48 {
            return None;
        }
        path.push(id);
        let op = ir.op(id);
        let step = self.steps[id.index()];
        let inputs = match step.action {
            Action::For { packed: true, .. } => {
                if let Some(found) = self.early(ir, evaluation, OpId(id.0 - 1), path, previous, before) {
                    return Some(found);
                }
                &[][..]
            }
            Action::Field => &self.inputs(op)[1..],
            _ => self.inputs(op),
        };
        // See the replay's `late`.
        let late = !inputs.is_empty()
            && step.fastcall.is_some_and(|marker| {
                matches!(ir.instruction(marker), crate::instruction::Instruction::BC { a, .. } if crate::builtins::builtin_paths(a).is_some())
            });
        let (last, rest) = inputs.split_at(usize::from(late || step.reversed_relation));
        for &input in rest.iter().chain(last) {
            if let Definition::Result(source) = ir.value(input).definition
                && source < id
                && matches!(self.steps[source.index()].action, Action::Inline | Action::Record(_))
                && let Some(found) = self.early(ir, evaluation, source, path, previous, before)
            {
                return Some(found);
            }
        }
        if let Some(tail) = step.tail
            && let Some(found) = self.early(ir, evaluation, ir.packs[tail.index()].producer, path, previous, before)
        {
            return Some(found);
        }
        // Made before another statement ran: no operand of this one, although
        // nothing could tell when it was made.
        if op.effect == Effect::Allocate
            && (op.closure.is_none() || before.closures)
            && let Some(statement) = before.statement.filter(|&statement| statement > id)
        {
            return path[1..].iter().copied().find(|&around| around < statement);
        }
        if evaluation.ordered(op.effect) {
            if let Some(later) = previous.filter(|&previous| previous >= id) {
                return path[1..].iter().copied().find(|&around| around < later);
            }
            *previous = Some(id);
        }
        if let Action::Record(fields) = step.action {
            for field in 1..=fields.count_ones() {
                if let Some(found) = self.early(ir, evaluation, OpId(id.0 + 2 * field), path, previous, before) {
                    return Some(found);
                }
            }
        }
        path.pop();
        None
    }

    fn constructor_alias(&self, ir: &FunctionIr<'_>, op: &Op, evaluation: Evaluation<'_>) -> bool {
        let &[_, a, b] = self.inputs(op) else {
            return false;
        };
        let inline_table = |table, capture| {
            let (Definition::Result(build), Definition::Result(read)) =
                (ir.value(table).definition, ir.value(capture).definition)
            else {
                return false;
            };
            self.steps[read.index()].action == Action::Inline
                && matches!(ir.op(read).effect, Effect::ReadCell(_))
                && !evaluation.ordered(ir.op(read).effect)
                && ir.op(build).block == op.block
                && self.steps[build.index()].action == Action::Bind
                && matches!(opcode(ir.instruction(build)), LOP_NEWTABLE | LOP_DUPTABLE)
        };
        inline_table(a, b) || inline_table(b, a)
    }
}
