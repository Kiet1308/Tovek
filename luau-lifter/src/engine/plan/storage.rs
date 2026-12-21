//! Storage constraints that closures put on a frame, known before any MOVE is
//! forwarded.

use super::super::ir::*;
use crate::op_code::OpCode::*;

#[derive(Default)]
pub(super) struct Storage {
    /// Operations whose result is a local although nothing else says so.
    kept: Vec<OpId>,
    /// (value, the version of the same local before it)
    updates: Vec<(ValueId, ValueId)>,
}

impl Storage {
    pub fn keeps(&self, op: OpId) -> bool {
        self.kept.contains(&op)
    }

    pub fn updates(&self) -> impl Iterator<Item = (ValueId, ValueId)> + '_ {
        self.updates.iter().copied()
    }

    /// `reads`: how many operations read each value, and the last of them.
    pub fn for_closures(ir: &FunctionIr<'_>, reads: &[(u32, OpId)]) -> Self {
        let mut slots = Self::default();
        if ir.closures.is_empty() {
            return slots;
        }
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
                    slots.kept.push(op);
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
                // An operand in the frame of what reads it is a temporary: the
                // local is out of scope, as at the end of a `do` block.
                // `return a, b` reads locals where they are.
                let operand = value.uses == 1
                    && reads[slot].0 == 1
                    && super::constructors::in_frame(ir, reads[slot].1)
                    && opcode(ir.instruction(reads[slot].1)) != LOP_RETURN;
                if let Some(Some(initial)) = pending.get_mut(reg).map(Option::take)
                    && writes.len() == 1
                    && value.uses != 0
                    && !operand
                    && !matches!(ir.value(initial).definition, Definition::Result(declared)
                        if super::constructors::field_operand(ir, reads, ValueId(slot as u32), declared))
                {
                    slots.updates.push((ValueId(slot as u32), initial));
                }
                if value.uses == 0 && opcode(ir.instruction(id)) == LOP_LOADNIL {
                    if pending.len() <= reg {
                        pending.resize(reg + 1, None);
                    }
                    pending[reg] = Some(ValueId(slot as u32));
                }
            }
        }
        slots
    }
}
