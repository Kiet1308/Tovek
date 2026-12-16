//! Check a proposed source binding against the actual SSA arguments on
//! all incoming edges. The planner cannot invent a writer, drop an arm,
//! initialize from the other branch or place a declaration out of scope.

use super::super::{
    ir::*,
    plan::{Action, RegionPlan},
};
use super::control::Scopes;
use crate::op_code::OpCode::*;

/// True for a fresh binding. A one-armed branch reuses its initial
/// binding, whose current version is checked during the replay.
pub(super) fn binding(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    scopes: &Scopes,
    output: ValueId,
    block: BlockId,
    inputs: Span,
) -> Result<bool, Issue> {
    let join = &ir.blocks[block.index()];
    let pc = ir.ops[join.ops.start as usize].pc;
    let bad = || pc.issue(Refusal::Unsafe("join_transport"));
    let merge = plan.merge(output).ok_or_else(bad)?;
    let head = ir.ops.get(merge.guard.index()).ok_or_else(bad)?.block;
    let Action::Guard { split, after, .. } = plan.steps[merge.guard.index()].action else {
        return Err(bad());
    };
    if join.incoming.len() != 2
        || inputs.len() != 2
        || after != block
        || !scopes.visible(head, block)
        || split.0 != head.0 + 2
        || after.0 != split.0 + u32::from(merge.initial.is_none())
        || !ir.closures.is_empty()
    {
        return Err(bad());
    }
    if let Some(declaration) = merge.declaration {
        let op = ir.ops.get(declaration.index()).ok_or_else(bad)?;
        if merge.initial.is_some()
            || op.block != head
            || declaration >= merge.guard
            || opcode(ir.instruction(declaration)) != LOP_LOADNIL
            || op.writes.len() != 1
            || ir.values[op.writes.start as usize].reg != ir.value(output).reg
            || ir.values[op.writes.start as usize].uses != 0
            || plan.steps[declaration.index()].action != Action::DeclareJoin(output)
        {
            return Err(bad());
        }
    }
    for &edge in &join.incoming {
        let source = ir.edges[edge.index()].source;
        let arg = ir.incoming[inputs.indices()]
            .iter()
            .find(|v| v.edge == edge)
            .ok_or_else(bad)?;
        let value = ir.value(arg.value);
        if value.reg != ir.value(output).reg {
            return Err(bad());
        }
        if source == head {
            if merge.initial != Some(arg.value)
                || plan.bindings[output.index()].is_none()
                || plan.bindings[output.index()] != plan.bindings[arg.value.index()]
            {
                return Err(bad());
            }
            match value.definition {
                Definition::Parameter => {}
                Definition::Result(id)
                    if id < merge.guard && scopes.visible(ir.op(id).block, head) => {}
                _ => return Err(bad()),
            }
        } else {
            let Definition::Result(id) = value.definition else {
                return Err(bad());
            };
            if !(source > head && source < block)
                || value.uses != 1
                || ir.op(id).block != source
                || ir.op(id).writes.len() != 1
                || ir.op(id).writes.start != arg.value.0
                || plan.steps[id.index()].action != Action::StoreJoin(output)
            {
                return Err(bad());
            }
        }
    }
    Ok(merge.initial.is_none())
}

/// The reverse check rejects a surplus store even if all required
/// incoming arguments and declarations are present.
pub(super) fn site(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    id: OpId,
    action: Action,
) -> Result<(), Issue> {
    let op = ir.op(id);
    let bad = || op.pc.issue(Refusal::Unsafe("unowned_join_write"));
    match action {
        Action::DeclareJoin(output)
            if plan
                .merge(output)
                .is_some_and(|m| m.declaration == Some(id)) =>
        {
            Ok(())
        }
        Action::StoreJoin(output) => {
            let Definition::Join { inputs, .. } =
                ir.values.get(output.index()).ok_or_else(bad)?.definition
            else {
                return Err(bad());
            };
            if op.writes.len() == 1
                && ir.incoming[inputs.indices()].iter().any(|arg| {
                    arg.value.0 == op.writes.start
                        && ir.edges[arg.edge.index()].source == op.block
                        && plan
                            .merge(output)
                            .is_some_and(|m| m.initial != Some(arg.value))
                })
            {
                Ok(())
            } else {
                Err(bad())
            }
        }
        _ => Err(bad()),
    }
}
