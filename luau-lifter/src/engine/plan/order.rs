//! Choose operand order before the forward replay walks the expression tree.
//! A greater-than comparison uses the same VM operation as a less-than
//! comparison with exchanged registers. Their evaluation order can differ.

use super::{Action, RegionPlan};
use crate::engine::ir::*;
use crate::op_code::OpCode::*;

impl RegionPlan {
    pub fn arrange(
        &mut self,
        ir: &FunctionIr<'_>,
        evaluation: Evaluation<'_>,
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
        Ok(())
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
