//! A DUPTABLE can be part of a computed store's RHS only if no code
//! can observe it while it is being filled. Keep the allocation, each
//! lookup and each store in the original effect stream.

use super::{Action, Definition, FunctionIr, Issue, OpId, Refusal, RegionPlan, ValueId, opcode};
use crate::{deserializer::constant::Constant, instruction::Instruction, op_code::OpCode::*};

pub(super) fn check(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    build: OpId,
    slots: u32,
) -> Result<(), Issue> {
    let op = ir.op(build);
    let invalid = || op.pc.issue(Refusal::Unsafe("record_ownership"));
    let unsupported = || op.pc.issue(Refusal::Unsupported("record_template"));
    let Instruction::AD {
        op_code: LOP_DUPTABLE,
        d,
        ..
    } = ir.instruction(build)
    else {
        return Err(invalid());
    };
    let table = ValueId(op.writes.start);
    let count = slots.count_ones() as usize;
    let end = build.index() + 1 + 2 * count;
    if count == 0
        || op.writes.len() != 1
        || end >= ir.ops.len()
        || ir.value(table).uses != count as u32 + 1
        || ir.op(OpId(end as u32)).block != op.block
    {
        return Err(invalid());
    }

    // Read keys in loader order independently of the plan's mask. Every
    // preloaded field must already exist and hold a non-nil scalar.
    let index = d as usize;
    let template = ir.constants.get(index).ok_or_else(unsupported)?;
    match template {
        Constant::Table(keys) if keys.len() == count && slots.trailing_ones() == count as u32 => {}
        Constant::TableWithConstants(pairs)
            if (count..=32).contains(&pairs.len())
                && (pairs.len() == 32 || slots >> pairs.len() == 0)
                && pairs.iter().enumerate().all(|(position, &(_, slot))| {
                    if slots & (1 << position) != 0 {
                        return slot == -1;
                    }
                    let slot = slot as usize;
                    slot < index
                        && matches!(
                            ir.constants[slot],
                            Constant::Boolean(_) | Constant::Number(_) | Constant::String(_)
                        )
                }) => {}
        _ => return Err(unsupported()),
    }

    for (k, position) in (0..32).filter(|i| slots & (1 << i) != 0).enumerate() {
        let read = OpId(build.0 + 1 + 2 * k as u32);
        let store = OpId(read.0 + 1);
        let key = match template {
            Constant::Table(keys) => keys[position],
            Constant::TableWithConstants(pairs) => pairs[position].0,
            _ => return Err(unsupported()),
        };
        if key >= index
            || !matches!(ir.constants[key], Constant::String(_))
            || !matches!(
                ir.instruction(store),
                Instruction::BC { op_code: LOP_SETTABLEKS, aux, .. } if aux as usize == key
            )
        {
            return Err(unsupported());
        }
        let [object, value] = ir.operands(store) else {
            return Err(invalid());
        };
        if *object != table
            || ir.value(*value).definition != Definition::Result(read)
            || ir.value(*value).uses != 1
            || !matches!(opcode(ir.instruction(read)), LOP_GETGLOBAL | LOP_GETIMPORT)
            || !ir.operands(read).is_empty()
            || plan.steps[read.index()].action != Action::Inline
            || plan.steps[store.index()].action != Action::Field
            || plan.inputs(ir.op(store)) != ir.operands(store)
        {
            return Err(invalid());
        }
    }
    let escape = OpId(end as u32);
    if !matches!(
        opcode(ir.instruction(escape)),
        LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN
    ) || ir.operands(escape).last() != Some(&table)
        || plan.steps[end].action != Action::Statement
    {
        return Err(invalid());
    }
    Ok(())
}
