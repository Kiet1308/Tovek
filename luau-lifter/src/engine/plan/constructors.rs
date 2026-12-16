//! Dependencies spanning a constructor. Record exactly the tables whose
//! fields take values from joins, and the most recent emitted statement.
//! The forward checker separately verifies operand order and all snapshots.

use super::{Action, FunctionIr, Merge, OpId, Step, ValueId};
use crate::engine::ir::{Definition, Effect, opcode};
use crate::instruction::Instruction;
use crate::op_code::OpCode::{self, *};

#[derive(Default)]
pub(super) struct Constructors {
    guarded: Vec<ValueId>,
    previous: Option<OpId>,
}

impl Constructors {
    pub fn observe(
        &mut self,
        ir: &FunctionIr<'_>,
        id: OpId,
        op: OpCode,
        args: &[ValueId],
        merges: &[Merge],
        action: Action,
    ) {
        if !merges.is_empty()
            && matches!(op, LOP_SETTABLEKS | LOP_SETTABLE)
            && let [table, .., stored] = args
            && merges.iter().any(|m| m.output == *stored)
            && let Definition::Result(builder) = ir.value(*table).definition
            && opcode(ir.instruction(builder)) == LOP_DUPTABLE
            && !self.guarded.contains(table)
        {
            self.guarded.push(*table);
        }
        if !matches!(
            action,
            Action::Omit | Action::Forward | Action::Inline | Action::Iterator
        ) {
            self.previous = Some(id);
        }
    }

    /// Return the unique temporary that should be printed at its own
    /// definition before this call. No ordering proof is inferred here.
    pub fn snapshot(
        &self,
        ir: &FunctionIr<'_>,
        steps: &[Step],
        marker: Option<OpId>,
        inputs: &[ValueId],
    ) -> Option<(OpId, ValueId)> {
        match marker {
            None => {
                // An ordinary call fetches its callee before constructing
                // its arguments. Keep an early import ahead of the stores.
                let previous = self.previous?;
                let &callee = inputs.first()?;
                let Definition::Result(source) = ir.value(callee).definition else {
                    return None;
                };
                (source < previous
                    && steps.get(source.index())?.action == Action::Inline
                    && opcode(ir.instruction(source)) == LOP_GETIMPORT)
                    .then_some((source, callee))
            }
            Some(marker) => {
                // setmetatable constructs its first argument, reads the
                // metatable cell, then performs a delayed fallback lookup.
                // Retain that order even under a replaceable environment.
                if self.guarded.is_empty()
                    || !matches!(ir.instruction(marker), Instruction::BC { a: 61, .. })
                {
                    return None;
                }
                let &[_, table, meta] = inputs else {
                    return None;
                };
                let Definition::Result(cell) = ir.value(meta).definition else {
                    return None;
                };
                (self.guarded.contains(&table)
                    && steps.get(cell.index())?.action == Action::Inline
                    && matches!(ir.op(cell).effect, Effect::ReadCell(_)))
                .then_some((cell, meta))
            }
        }
    }
}
