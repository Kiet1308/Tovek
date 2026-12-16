//! Validate both halves of loop-carried storage independently. The
//! value before the first trip must also reach the zero-trip exit. The
//! update must reach both the next trip and normal loop completion.

use super::super::{
    ir::*,
    plan::{Action, Recurrence, RegionPlan},
};
use super::control::Scopes;

pub(super) fn check(ir: &FunctionIr<'_>, plan: &RegionPlan, scopes: &Scopes) -> Result<(), Issue> {
    for (i, cycle) in plan.carried.iter().enumerate() {
        let bad = || Pc(0).issue(Refusal::Unsafe("loop_transport"));
        let head = ir.ops.get(cycle.head.index()).ok_or_else(bad)?;
        let advance = ir.ops.get(cycle.advance.index()).ok_or_else(bad)?;
        let store = ir.ops.get(cycle.update.index()).ok_or_else(bad)?;
        let seed = ir.values.get(cycle.initial.index()).ok_or_else(bad)?;
        let Form::For(pair) = head.form else {
            return Err(bad());
        };
        let Action::For { step, .. } = plan.steps[cycle.head.index()].action else {
            return Err(bad());
        };
        if cycle.entry.is_none() && cycle.exit.is_none()
            || !ir.closures.is_empty()
            || step != advance.block
            || !matches!(advance.form, Form::Advance)
            || step.0 != head.block.0 + 2
            || store.block.0 != head.block.0 + 1
            || store.writes.len() != 1
            || seed.reg >= pair.base
            || plan.steps[cycle.update.index()].action != Action::Carry
            || plan.carried[..i]
                .iter()
                .any(|c| c.update == cycle.update || c.initial == cycle.initial)
        {
            return Err(bad());
        }
        let binding = plan.bindings[cycle.initial.index()].ok_or_else(bad)?;
        match seed.definition {
            Definition::Parameter => {}
            Definition::Result(op)
                if op < cycle.head && scopes.visible(ir.op(op).block, head.block) => {}
            _ => return Err(bad()),
        }
        let written = ValueId(store.writes.start);
        if ir.value(written).reg != seed.reg || plan.bindings[written.index()] != Some(binding) {
            return Err(bad());
        }
        for (version, dest) in [
            (cycle.entry, store.block),
            (cycle.exit, BlockId(step.0 + 1)),
        ] {
            let Some(v) = version else { continue };
            let parameter = ir.values.get(v.index()).ok_or_else(bad)?;
            let Definition::Join { block, inputs } = parameter.definition else {
                return Err(bad());
            };
            if block != dest
                || inputs.len() != 2
                || parameter.reg != seed.reg
                || plan.bindings[v.index()] != Some(binding)
                || ir.blocks[block.index()].incoming.len() != 2
            {
                return Err(bad());
            }
            for (source, expected) in [(head.block, cycle.initial), (step, written)] {
                if !ir.incoming[inputs.indices()].iter().any(|arg| {
                    let edge = ir.edges[arg.edge.index()];
                    edge.source == source && edge.target == block && arg.value == expected
                }) {
                    return Err(bad());
                }
            }
        }
    }
    Ok(())
}

pub(super) fn owner(plan: &RegionPlan, id: ValueId, definition: Definition) -> bool {
    !plan.carried.is_empty()
        && match definition {
            Definition::Join { .. } => plan
                .carried
                .iter()
                .any(|r| r.entry == Some(id) || r.exit == Some(id)),
            Definition::Result(op) => {
                plan.steps[op.index()].action == Action::Carry
                    && plan.carried.iter().any(|r| r.update == op)
            }
            _ => false,
        }
}

pub(super) fn transition(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    storage: &mut [Option<ValueId>],
    id: OpId,
) -> Result<(), Issue> {
    for &Recurrence {
        head,
        advance,
        update,
        initial,
        entry,
        exit,
    } in &plan.carried
    {
        let (before, after) = if id == head {
            (Some(initial), entry)
        } else if id == update {
            (entry, Some(ValueId(ir.op(update).writes.start)))
        } else if id == advance {
            (Some(ValueId(ir.op(update).writes.start)), exit)
        } else {
            continue;
        };
        let slot = plan.bindings[initial.index()].unwrap();
        if std::mem::replace(&mut storage[slot.index()], after) != before {
            return Err(ir.op(id).pc.issue(Refusal::Unsafe("loop_snapshot")));
        }
    }
    Ok(())
}
