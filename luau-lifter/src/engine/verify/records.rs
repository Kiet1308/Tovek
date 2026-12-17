//! A DUPTABLE can be part of a computed store's RHS only if no code
//! can observe it while it is being filled. Keep the allocation, each
//! lookup and each store in the original effect stream.

use super::{Action, Definition, FunctionIr, Issue, OpId, Refusal, RegionPlan, ValueId, opcode};
use crate::{deserializer::constant::Constant, instruction::Instruction, op_code::OpCode::*};

/// Loader order and the fields that still need a store. This mask is
/// reconstructed here independently of the planner's proposed mask.
pub(super) struct Template<'a> {
    data: &'a Constant,
    slots: u32,
}

impl<'a> Template<'a> {
    pub fn read(ir: &FunctionIr<'a>, index: usize) -> Option<Self> {
        let data = ir.constants.get(index)?;
        let len = match data {
            Constant::Table(keys) => keys.len(),
            Constant::TableWithConstants(pairs) => pairs.len(),
            _ => return None,
        };
        if !(1..=32).contains(&len) {
            return None;
        }
        let mut slots = 0;
        for i in 0..len {
            let (key, value) = match data {
                Constant::Table(keys) => (keys[i], -1),
                Constant::TableWithConstants(pairs) => pairs[i],
                _ => unreachable!(),
            };
            if key >= index || !matches!(ir.constants[key], Constant::String(_)) {
                return None;
            }
            if value == -1 {
                slots |= 1 << i;
            } else if value as usize >= index
                || !matches!(
                    ir.constants[value as usize],
                    Constant::Boolean(_) | Constant::Number(_) | Constant::String(_)
                )
            {
                return None;
            }
        }
        Some(Self { data, slots })
    }

    pub fn mask(&self) -> u32 {
        self.slots
    }

    pub fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        let (plain, mixed): (&[usize], &[(usize, i32)]) = match self.data {
            Constant::Table(keys) => (keys, &[]),
            Constant::TableWithConstants(pairs) => (&[], pairs),
            _ => unreachable!(),
        };
        plain.iter().copied().chain(mixed.iter().map(|pair| pair.0))
    }

    pub fn next_store(&mut self) -> Option<(usize, usize)> {
        let i = self.slots.trailing_zeros() as usize;
        self.slots &= self.slots.checked_sub(1)?;
        let key = match self.data {
            Constant::Table(keys) => keys[i],
            Constant::TableWithConstants(pairs) => pairs[i].0,
            _ => unreachable!(),
        };
        Some((i, key))
    }
}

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

    let mut template = Template::read(ir, d as usize).ok_or_else(unsupported)?;
    if template.mask() != slots {
        return Err(unsupported());
    }

    for k in 0..count {
        let read = OpId(build.0 + 1 + 2 * k as u32);
        let store = OpId(read.0 + 1);
        let (_, key) = template.next_store().ok_or_else(unsupported)?;
        if !matches!(
            ir.instruction(store),
            Instruction::BC { op_code: LOP_SETTABLEKS, aux, .. } if aux as usize == key
        ) {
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
