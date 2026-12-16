//! Storage constraints that must be known before forwarding MOVE chains.

use super::super::ir::*;
use super::{Action, Recurrence};
use crate::op_code::OpCode::*;

#[derive(Default)]
pub(super) struct Storage(Vec<Option<Action>>);

impl Storage {
    pub fn action(&self, index: usize) -> Option<Action> {
        self.0.get(index).copied().flatten()
    }

    /// A pre-update MOVE read on the far side of an update is a real
    /// snapshot. Forwarding it would turn visit(old, current) into two
    /// reads of current. No extra scan is needed outside loop recurrences.
    pub fn preserve_loop_snapshots(&mut self, ir: &FunctionIr<'_>, carried: &[Recurrence]) {
        if carried.is_empty() {
            return;
        }
        for cycle in carried {
            if let Definition::Result(seed) = ir.value(cycle.initial).definition
                && opcode(ir.instruction(seed)) == LOP_MOVE
            {
                if self.0.is_empty() {
                    self.0.resize(ir.ops.len(), None);
                }
                self.0[seed.index()] = Some(Action::Bind);
            }
        }
        for (index, consumer) in ir.ops.iter().enumerate() {
            for &input in &ir.reads[consumer.reads.indices()] {
                let Definition::Result(source) = ir.value(input).definition else {
                    continue;
                };
                if opcode(ir.instruction(source)) != LOP_MOVE {
                    continue;
                }
                let [before] = ir.operands(source) else {
                    continue;
                };
                if carried.iter().any(|c| {
                    c.entry == Some(*before) && source < c.update && c.update.index() < index
                }) {
                    if self.0.is_empty() {
                        self.0.resize(ir.ops.len(), None);
                    }
                    self.0[source.index()] = Some(Action::Bind);
                }
            }
        }
    }

    pub fn for_closures(ir: &FunctionIr<'_>) -> Self {
        let mut slots = Self::default();
        if ir.closures.is_empty() {
            return slots;
        }
        let mut mark = |id: OpId, action| {
            if slots.0.is_empty() {
                slots.0.resize(ir.ops.len(), None);
            }
            slots.0[id.index()] = Some(action);
        };
        for site in &ir.closures {
            let mut reads = ir.operands(site.op).iter();
            for capture in &ir.captures[site.captures.indices()] {
                if matches!(capture, Capture::Parent(_)) {
                    continue;
                }
                let &source = reads.next().unwrap();
                if matches!(capture, Capture::Reference(_))
                    && let Definition::Result(op) = ir.value(source).definition
                    && opcode(ir.instruction(op)) == LOP_MOVE
                {
                    // Never forward a copied-from binding into a new
                    // mutable cell. It would make the two values alias.
                    let dest = ValueId(u32::from(ir.value(source).reg.0));
                    let action = if ir
                        .values
                        .get(dest.index())
                        .is_some_and(|v| v.definition == Definition::Parameter && v.uses == 0)
                    {
                        Action::Update(dest)
                    } else {
                        Action::Bind
                    };
                    mark(op, action);
                }
            }
        }

        // Preserve "local f; ...; f = ..." before a closure construction.
        // Only the next definition of the register in this straight-line
        // prefix may initialize the slot. No use can observe the initial nil.
        let mut pending = Vec::new();
        for index in ir.blocks[0].ops.indices() {
            let id = OpId(index as u32);
            let writes = ir.op(id).writes;
            for slot in writes.indices() {
                let value = &ir.values[slot];
                let reg = usize::from(value.reg.0);
                if let Some(Some(initial)) = pending.get_mut(reg).map(Option::take)
                    && writes.len() == 1
                    && value.uses != 0
                {
                    mark(initial, Action::Bind);
                    mark(id, Action::Update(ValueId(ir.op(initial).writes.start)));
                }
                if value.uses == 0 && opcode(ir.instruction(id)) == LOP_LOADNIL {
                    if pending.len() <= reg {
                        pending.resize(reg + 1, None);
                    }
                    pending[reg] = Some(id);
                }
            }
        }
        slots
    }
}
