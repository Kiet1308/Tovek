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
        if plan.carried[..i]
            .iter()
            .any(|c| c.update == cycle.update || c.initial == cycle.initial)
        {
            return Err(bad());
        }
        if let Action::While { latch, .. } = plan.steps[cycle.head.index()].action {
            while_cycle(ir, plan, scopes, cycle, latch)?;
            continue;
        }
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
            || !(head.block < store.block && store.block < step)
            || store.writes.len() != 1
            || seed.reg >= pair.base
            || plan.steps[cycle.update.index()].action != Action::Carry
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
        // A conditional update must be a one-arm diamond with two exact
        // transfers. Every normal trip then passes through the merge.
        let outgoing = if let Some(id) = cycle.merge {
            let entry = cycle.entry.ok_or_else(bad)?;
            let value = ir.values.get(id.index()).ok_or_else(bad)?;
            let Definition::Join { block, inputs } = value.definition else {
                return Err(bad());
            };
            let [bypass, assigned] = &ir.incoming[inputs.indices()] else {
                return Err(bad());
            };
            let guard = ir.edges[bypass.edge.index()].source;
            let guard_id = ir.blocks[guard.index()].ops.end as usize - 1;
            let Action::Guard { split, after, .. } = plan.steps[guard_id].action else {
                return Err(bad());
            };
            if value.reg != seed.reg
                || plan.bindings[id.index()] != Some(binding)
                || guard <= head.block
                || guard.0 + 1 != store.block.0
                || store.block.0 + 1 != block.0
                || split != block
                || after != block
                || block > step
                || bypass.value != entry
                || assigned.value != written
                || ir.edges[bypass.edge.index()].kind != EdgeKind::Taken
                || ir.edges[assigned.edge.index()].source != store.block
                || block != step && !scopes.visible(block, BlockId(step.0 - 1))
            {
                return Err(bad());
            }
            id
        } else {
            if !scopes.visible(store.block, BlockId(step.0 - 1)) {
                return Err(bad());
            }
            written
        };
        for (version, dest) in [
            (cycle.entry, BlockId(head.block.0 + 1)),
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
            for (source, expected) in [(head.block, cycle.initial), (step, outgoing)] {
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

/// For a pre-test loop the guard itself observes the merge, including
/// the first failed test and the test after the last successful trip.
fn while_cycle(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    scopes: &Scopes,
    cycle: &Recurrence,
    latch: BlockId,
) -> Result<(), Issue> {
    let header = ir.op(cycle.head);
    let bad = || header.pc.issue(Refusal::Unsafe("while_transport"));
    let seed = ir.value(cycle.initial);
    let entry = cycle.entry.ok_or_else(bad)?;
    let parameter = ir.values.get(entry.index()).ok_or_else(bad)?;
    let Definition::Join { block, inputs } = parameter.definition else {
        return Err(bad());
    };
    let [first, again] = &ir.incoming[inputs.indices()] else {
        return Err(bad());
    };
    let store = ir.op(cycle.update);
    let written = ValueId(store.writes.start);
    let binding = plan.bindings[cycle.initial.index()].ok_or_else(bad)?;
    if cycle.exit.is_some()
        || cycle.merge.is_some()
        || block != header.block
        || !ir.closures.is_empty()
        || ir.op(cycle.advance).block != latch
        || plan.steps[cycle.advance.index()].action != Action::Back
        || ir.edges[first.edge.index()].kind != EdgeKind::Next
        || first.value != cycle.initial
        || ir.edges[again.edge.index()].source != latch
        || again.value != written
        || parameter.reg != seed.reg
        || plan.bindings[entry.index()] != Some(binding)
        || store.block <= block
        || !scopes.visible(store.block, latch)
        || store.writes.len() != 1
        || ir.value(written).reg != seed.reg
        || plan.bindings[written.index()] != Some(binding)
        || plan.steps[cycle.update.index()].action != Action::Carry
    {
        return Err(bad());
    }
    match seed.definition {
        Definition::Parameter => Ok(()),
        Definition::Result(op)
            if ir.op(op).block < block && scopes.visible(ir.op(op).block, block) =>
        {
            Ok(())
        }
        _ => Err(bad()),
    }
}

pub(super) fn owner(plan: &RegionPlan, id: ValueId, definition: Definition) -> bool {
    !plan.carried.is_empty()
        && match definition {
            Definition::Join { .. } => plan
                .carried
                .iter()
                .any(|r| r.entry == Some(id) || r.exit == Some(id) || r.merge == Some(id)),
            Definition::Result(op) => {
                plan.steps[op.index()].action == Action::Carry
                    && plan.carried.iter().any(|r| r.update == op)
            }
            _ => false,
        }
}

/// The lexical walk visited the write on the taken arm. Validate its
/// destination before advancing to the value shared with the skipped arm.
pub(super) fn enter(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    storage: &mut [Option<ValueId>],
    block: BlockId,
) -> Result<(), Issue> {
    for cycle in &plan.carried {
        if ir.op(cycle.head).block == block
            && matches!(plan.steps[cycle.head.index()].action, Action::While { .. })
        {
            let slot = plan.bindings[cycle.initial.index()].unwrap();
            if std::mem::replace(&mut storage[slot.index()], cycle.entry) != Some(cycle.initial) {
                return Err(ir
                    .op(cycle.head)
                    .pc
                    .issue(Refusal::Unsafe("while_entry_snapshot")));
            }
        }
        let Some(merge) = cycle.merge else { continue };
        if matches!(ir.value(merge).definition,Definition::Join{block:b,..} if b==block) {
            let slot = plan.bindings[cycle.initial.index()].unwrap();
            let store = ir.op(cycle.update);
            if storage[slot.index()].replace(merge) != Some(ValueId(store.writes.start)) {
                return Err(store.pc.issue(Refusal::Unsafe("loop_merge_snapshot")));
            }
        }
    }
    Ok(())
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
        merge,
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
            (
                Some(merge.unwrap_or(ValueId(ir.op(update).writes.start))),
                if matches!(plan.steps[head.index()].action, Action::While { .. }) {
                    entry
                } else {
                    exit
                },
            )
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
