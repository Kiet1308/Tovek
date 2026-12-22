//! A DUPTABLE can be part of a computed store's RHS only if no code
//! can observe it while it is being filled. Keep the allocation, each
//! lookup and each store in the original effect stream.

use super::{Action, Definition, FunctionIr, Issue, OpId, Refusal, RegionPlan, ValueId};
use crate::{deserializer::constant::Constant, instruction::Instruction, op_code::OpCode::*};

/// Loader order and the fields that still need a store. This mask is
/// reconstructed here independently of the planner's proposed mask.
pub(in crate::engine) struct Template<'a> {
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

/// The stores from a table to the last of its fields, as the one expression
/// that reads the table sees them: nothing else can observe it before.
pub(super) fn check(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    build: OpId,
    last: OpId,
    spent: &[u32],
) -> Result<(), Issue> {
    let op = ir.op(build);
    let invalid = || op.pc.issue(Refusal::Unsafe("record_ownership"));
    let unsupported = || op.pc.issue(Refusal::Unsupported("record_template"));
    if op.writes.len() != 1 || last <= build || last.index() >= ir.ops.len() {
        return Err(invalid());
    }
    let table = ValueId(op.writes.start);
    if plan.bindings[table.index()].is_some() {
        return Err(invalid());
    }
    let mut template = match ir.instruction(build) {
        Instruction::AD {
            op_code: LOP_DUPTABLE,
            d,
            ..
        } => Some(Template::read(ir, d as usize).ok_or_else(unsupported)?),
        Instruction::BC {
            op_code: LOP_NEWTABLE,
            ..
        } => None,
        _ => return Err(invalid()),
    };
    let mut items = 0;
    let mut keyed = false;
    let mut stores = 0;
    for i in build.index() + 1..=last.index() {
        let id = OpId(i as u32);
        let store = ir.op(id);
        let owned = plan.steps[i].action == Action::Field
            && plan.receivers.get(i) == Some(&Some(build));
        let uses = plan.inputs(store).iter().filter(|&&v| v == table).count();
        if uses != usize::from(owned) || owned && ir.operands(id).first() != Some(&table) {
            return Err(invalid());
        }
        if !owned {
            continue;
        }
        stores += 1;
        match (&mut template, ir.instruction(id)) {
            (Some(template), store) => {
                let key = match store {
                    Instruction::BC {
                        op_code: LOP_SETTABLEKS,
                        aux,
                        ..
                    } => Some(aux as usize),
                    Instruction::BC {
                        op_code: LOP_SETTABLE,
                        ..
                    } => match ir.value(ir.operands(id)[1]).definition {
                        Definition::Result(load) => match ir.instruction(load) {
                            Instruction::AD {
                                op_code: LOP_LOADK,
                                d,
                                ..
                            } => Some(d as usize),
                            Instruction::BC {
                                op_code: LOP_LOADKX,
                                aux,
                                ..
                            } => Some(aux as usize),
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                };
                if template.mask() == 0
                    || key.is_none()
                    || template.next_store().map(|(_, key)| key) != key
                {
                    return Err(unsupported());
                }
            }
            (
                None,
                Instruction::BC {
                    op_code: LOP_SETLIST,
                    aux,
                    ..
                },
            ) if aux as usize == items + 1 && !keyed => {
                items += store.reads.len() - 1;
                if store.consumes.is_some() && id != last {
                    return Err(unsupported());
                }
            }
            (
                None,
                Instruction::BC {
                    op_code: LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN,
                    ..
                },
            ) if items == 0 => keyed = true,
            _ => return Err(unsupported()),
        }
    }
    if plan.receivers.get(last.index()) != Some(&Some(build))
        || template.is_some_and(|template| template.mask() != 0)
        // The test of `x and { ... } or y` hands the join what it reads.
        || ir.value(table).uses - spent[table.index()] != stores + 1
    {
        return Err(invalid());
    }
    Ok(())
}
