//! A join in a one- or two-arm diamond needs one source binding. Write it
//! at each source definition, never by appending sequential copies at an
//! edge. The latter can corrupt a swap, an argument snapshot or an open
//! return pack. The general SSA destructor handles other shapes.

use super::super::ir::*;
use super::{Action, Merge};
use crate::op_code::OpCode::*;

#[derive(Default)]
pub(super) struct Joins {
    pub merges: Vec<Merge>,
    actions: Vec<Option<Action>>,
}

impl Joins {
    pub fn action(&self, op: usize) -> Option<Action> {
        self.actions.get(op).copied().flatten()
    }

    pub fn propose(
        &mut self,
        ir: &FunctionIr<'_>,
        output: ValueId,
        block: BlockId,
        inputs: Span,
    ) -> Result<(), Issue> {
        let pc = ir.ops[ir.blocks[block.index()].ops.start as usize].pc;
        let unsupported = || pc.issue(Refusal::Unsupported("join_shape"));
        let [first, second] = &ir.incoming[inputs.indices()] else {
            return Err(unsupported());
        };
        // Edges are numbered in source block order.
        let left = ir.edges[first.edge.index()].source;
        let right = ir.edges[second.edge.index()].source;
        if self.merges.len() >= 8
            || !ir.closures.is_empty()
            || left.0 + 1 != right.0
            || right.0 + 1 != block.0
        {
            return Err(unsupported());
        }
        let single = ir.successors(left).len() == 2;
        let head = if single {
            left
        } else {
            BlockId(left.0.checked_sub(1).ok_or_else(unsupported)?)
        };
        let guard = OpId(
            ir.blocks[head.index()]
                .ops
                .end
                .checked_sub(1)
                .ok_or_else(unsupported)?,
        );
        if self.merges.iter().any(|m| m.guard == guard) {
            return Err(unsupported());
        }
        let initial = single.then_some(first.value);
        if let Some(value) = initial {
            match ir.value(value).definition {
                Definition::Parameter => {}
                Definition::Result(source)
                    if source < guard && opcode(ir.instruction(source)) != LOP_MOVE => {}
                _ => return Err(unsupported()),
            }
        }
        if self.actions.is_empty() {
            self.actions.resize(ir.ops.len(), None);
        }
        for arg in &ir.incoming[inputs.indices()] {
            if single && arg.edge == first.edge {
                continue;
            }
            let value = ir.value(arg.value);
            let Definition::Result(op) = value.definition else {
                return Err(unsupported());
            };
            if ir.op(op).block != ir.edges[arg.edge.index()].source
                || value.uses != 1
                || ir.op(op).writes.len() != 1
                || self.actions[op.index()]
                    .replace(Action::StoreJoin(output))
                    .is_some()
            {
                return Err(unsupported());
            }
        }
        let reg = ir.value(output).reg;
        // An update such as x += step / x -= step in both arms should
        // keep the original storage. The general destructor can coalesce
        // those three versions, including any later updates of x.
        if !single
            && ir.incoming[inputs.indices()].iter().all(|arg| {
                let Definition::Result(writer) = ir.value(arg.value).definition else {
                    return false;
                };
                ir.operands(writer)
                    .iter()
                    .any(|&input| ir.value(input).reg == reg)
            })
        {
            return Err(pc.issue(Refusal::Unsupported("join_update")));
        }
        let declaration = if single {
            None
        } else {
            ir.blocks[head.index()]
                .ops
                .indices()
                .rev()
                .find_map(|index| {
                    let op = &ir.ops[index];
                    if op.writes.len() != 1 {
                        return None;
                    }
                    let value = &ir.values[op.writes.start as usize];
                    (value.reg == reg
                        && value.uses == 0
                        && opcode(ir.instruction(OpId(index as u32))) == LOP_LOADNIL)
                        .then_some(OpId(index as u32))
                })
        };
        if let Some(id) = declaration
            && self.actions[id.index()]
                .replace(Action::DeclareJoin(output))
                .is_some()
        {
            return Err(unsupported());
        }
        self.merges.push(Merge {
            output,
            guard,
            initial,
            declaration,
        });
        Ok(())
    }
}
