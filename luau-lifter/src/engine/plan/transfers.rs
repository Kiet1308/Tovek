//! Select break/continue at the innermost active loop only. An early
//! continue instead of a nested if is useful when the rest of the body
//! also contains an exit. The verifier reconstructs enclosing targets and
//! polarity independently of this stack.

use super::{Action, Recurrence, Transfer};
use crate::engine::ir::*;

#[derive(Clone, Copy)]
struct Loop {
    step: BlockId,
    skippable: bool,
    carried: bool,
}

#[derive(Default)]
pub(super) struct Active(Vec<Loop>);

impl Active {
    pub fn enter(&mut self, ir: &FunctionIr<'_>, id: OpId, carried: &[Recurrence], step: BlockId) {
        let head = ir.op(id).block;
        self.expire(head);
        let skippable = ir.blocks[step.index()].ops.len() == 1
            && ir.blocks.get(step.index() + 1).is_some_and(|after| {
                after.incoming.iter().any(|&id| {
                    let edge = ir.edges[id.index()];
                    edge.kind == EdgeKind::Taken && head < edge.source && edge.source < step
                })
            });
        self.0.push(Loop {
            step,
            skippable,
            carried: carried.iter().any(|c| c.head == id),
        });
    }

    fn expire(&mut self, block: BlockId) {
        while self.0.last().is_some_and(|f| f.step <= block) {
            self.0.pop();
        }
    }

    pub fn jump(
        &mut self,
        ir: &FunctionIr<'_>,
        block: BlockId,
        negate: Option<bool>,
    ) -> Option<Action> {
        self.expire(block);
        let owner = *self.0.last()?;
        if owner.carried {
            return None;
        }
        let edge = ir.successors(block).first()?;
        let kind = if edge.target.0 == owner.step.0 + 1 {
            Transfer::Break
        } else if edge.target == owner.step
            && owner.skippable
            && negate.is_some()
            && !ir.blocks[block.index()]
                .incoming
                .iter()
                // The first test in a for body has an ordinary incoming
                // trip from its own step. Only a distinct back edge can
                // make that test the header of another while loop.
                .any(|e| {
                    let source = ir.edges[e.index()].source;
                    source >= block && source != owner.step
                })
        {
            Transfer::Continue
        } else {
            return None;
        };
        Some(Action::Transfer { kind, negate })
    }
}
