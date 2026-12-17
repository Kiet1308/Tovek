//! Expression spellings of already verified branch writes. Both arms
//! must contain just their result expression. The only store we suppress
//! outside the arms is a private boolean sentinel that only the join reads.

use super::super::{
    ir::*,
    plan::{Action, Merge, RegionPlan},
    verify::Checked,
};
use crate::{instruction::Instruction, op_code::OpCode::*};

#[derive(Clone, Copy)]
pub(super) enum Alternative {
    Value(OpId),
    Flag { init: OpId, value: bool },
}

#[derive(Clone, Copy)]
pub(super) struct Selection {
    pub guard: OpId,
    pub output: ValueId,
    pub negate: bool,
    pub then_value: OpId,
    pub other: Alternative,
    pub inline_at: Option<OpId>,
}

pub(super) fn choices(checked: &Checked<'_, '_>, lines: &[Option<u32>]) -> Vec<Selection> {
    let (ir, plan) = checked.parts();
    plan.merges
        .iter()
        .filter_map(|m| choose(ir, plan, m, lines))
        .collect()
}

fn choose(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    merge: &Merge,
    lines: &[Option<u32>],
) -> Option<Selection> {
    if merge.declaration.is_some() {
        return None;
    }
    let Merge { output, guard, .. } = *merge;
    let Action::Guard {
        negate,
        split,
        after,
    } = plan.steps[guard.index()].action
    else {
        return None;
    };
    let line = |id| lines.get(ir.op(id).pc.index()).copied().flatten();
    let arm = |block: usize| {
        let mut writer = None;
        for i in ir.blocks[block].ops.indices() {
            match plan.steps[i].action {
                Action::Omit | Action::Forward | Action::Inline => {}
                Action::StoreJoin(v) if v == output && writer.is_none() => {
                    writer = Some(OpId(i as u32))
                }
                _ => return None,
            }
        }
        writer
    };
    let then_value = arm(split.index() - 1)?;
    let other = if let Some(initial) = merge.initial {
        let value = ir.value(initial);
        let Definition::Result(init) = value.definition else {
            return None;
        };
        let Instruction::BC {
            op_code: LOP_LOADB,
            b,
            c: 0,
            ..
        } = ir.instruction(init)
        else {
            return None;
        };
        if value.uses != 1 || ir.op(init).block != ir.op(guard).block
            || plan.steps[init.index()].action != Action::Bind || line(init) != line(guard)
            // Only a comparison gives a boolean on the short circuit.
            || matches!(opcode(ir.instruction(guard)), LOP_JUMPIF | LOP_JUMPIFNOT)
        {
            return None;
        }
        Alternative::Flag {
            init,
            value: b != 0,
        }
    } else {
        let other = arm(split.index())?;
        if line(guard) != line(then_value) || line(other) != line(guard) {
            return None;
        }
        Alternative::Value(other)
    };
    // An immediate, unique consumer evaluates the expression at this
    // very point. Forwarding MOVEs and literals are the only operations
    // allowed between the selection and its use. Never move into another
    // conditional level or past a lookup. A dynamic expression is also
    // an anchor: replay proved its position among all observations.
    let inline_at = (|| {
        if ir.value(output).uses != 1 || plan.inputs.iter().filter(|&&v| v == output).count() != 1 {
            return None;
        }
        for i in ir.blocks[after.index()].ops.indices() {
            let op = &ir.ops[i];
            let id = OpId(i as u32);
            match plan.steps[i].action {
                Action::Forward | Action::Omit => continue,
                // A builtin call fetches its own import after the arguments.
                Action::Inline
                    if plan.steps.get(i + 1).is_some_and(|call| call.fastcall.is_some())
                        && opcode(ir.instruction(id)) == LOP_GETIMPORT =>
                {
                    continue;
                }
                Action::Inline
                    if op.effect == Effect::Pure && !plan.inputs(op).contains(&output) =>
                {
                    continue;
                }
                Action::Return | Action::Bind | Action::Statement
                    if plan.inputs(op).contains(&output) && line(id) == line(guard) =>
                {
                    return Some(id);
                }
                Action::Inline
                    if op.effect == Effect::Dynamic
                        && plan.inputs(op).contains(&output)
                        && line(id) == line(guard) =>
                {
                    return Some(id);
                }
                _ => return None,
            }
        }
        None
    })();
    // A standalone if-expression can be reconstructed with line and
    // width information by the regular readability pass. Keep that
    // option for returns, multi-use bindings and non-adjacent consumers.
    if matches!(other, Alternative::Value(_))
        && inline_at.is_none_or(|id| plan.steps[id.index()].action == Action::Return)
    {
        return None;
    }
    Some(Selection {
        guard,
        output,
        negate,
        then_value,
        other,
        inline_at,
    })
}
