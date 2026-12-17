//! Group a complete, unescaped constructor after the ordinary effect replay.
//! No operation is rescheduled. A field consumes either the next expression
//! or the child just completed on the stack. Every builder has precisely one
//! use beyond its stores, checked against the original SSA before emission.

use super::super::ir::*;
use super::{Action, Checked, Instruction, records::Template};
use crate::{deserializer::constant::Constant, op_code::OpCode::*};
use rustc_hash::FxHashSet;

pub(in crate::engine) enum Part {
    Begin(OpId),
    Field {
        store: OpId,
        slot: Option<usize>,
        child: bool,
    },
}

struct Frame<'a> {
    object: ValueId,
    remaining: u32,
    template: Option<Template<'a>>,
}

fn string<'a>(ir: &FunctionIr<'_>, strings: &[&'a [u8]], key: usize) -> Option<&'a [u8]> {
    let &Constant::String(i) = ir.constants.get(key)? else {
        return None;
    };
    let bytes = *strings.get(i.checked_sub(1)?)?;
    ast::valid_source_name(std::str::from_utf8(bytes).ok()?).then_some(bytes)
}

impl<'a> Frame<'a> {
    fn begin(ir: &FunctionIr<'a>, id: OpId, strings: &[&[u8]]) -> Option<Self> {
        let op = ir.op(id);
        if op.writes.len() != 1 {
            return None;
        }
        let object = ValueId(op.writes.start);
        let remaining = ir.value(object).uses.checked_sub(1)?;
        let mut frame = Self {
            object,
            remaining,
            template: None,
        };
        match ir.instruction(id) {
            // More than 32 named fields preserve NEWTABLE rather than
            // becoming a DUPTABLE template. Do not rely on hash padding.
            Instruction::BC {
                op_code: LOP_NEWTABLE,
                b: b @ 1..=31,
                aux: 0,
                ..
            } if remaining > 32 => {
                (remaining.checked_next_power_of_two()? == 1 << (b - 1)).then_some(frame)
            }
            Instruction::AD {
                op_code: LOP_DUPTABLE,
                d,
                ..
            } => {
                let template = Template::read(ir, d as usize)?;
                let mut keys = [None; 32];
                for (i, key) in template.keys().enumerate() {
                    let name = string(ir, strings, key)?;
                    if keys[..i].contains(&Some(name)) {
                        return None;
                    }
                    keys[i] = Some(name);
                }
                if template.mask().count_ones() != remaining {
                    return None;
                }
                frame.template = Some(template);
                Some(frame)
            }
            _ => None,
        }
    }
}

/// A single-block return with no live locals other than its fresh tables.
pub(in crate::engine) fn fields(checked: &Checked<'_, '_>, strings: &[&[u8]]) -> Option<Vec<Part>> {
    let (ir, plan) = checked.parts();
    if ir.blocks.len() != 1 || plan.binding_count == 0 || !ir.closures.is_empty() {
        return None;
    }
    let last = ir.ops.last()?;
    if plan.steps.last()?.action != Action::Return || last.consumes.is_some() {
        return None;
    }
    let &[result] = plan.inputs(last) else {
        return None;
    };
    let Definition::Result(root) = ir.value(result).definition else {
        return None;
    };
    if plan.steps[root.index()].action != Action::Bind
        || !matches!(opcode(ir.instruction(root)), LOP_NEWTABLE | LOP_DUPTABLE)
        || ir.reads[last.reads.indices()] != [result]
    {
        return None;
    }
    let mut stack = Vec::new();
    let mut parts = Vec::new();
    let mut inserted = FxHashSet::default();
    for (i, step) in plan.steps[..plan.steps.len() - 1].iter().enumerate() {
        let id = OpId(i as u32);
        match step.action {
            Action::Inline | Action::Record(_) | Action::Field | Action::Forward | Action::Omit => {
            }
            Action::Bind => {
                if stack.len() >= 32 || (stack.is_empty() && id != root) {
                    return None;
                }
                stack.push(Frame::begin(ir, id, strings)?);
                parts.push(Part::Begin(id));
            }
            Action::Statement => {
                let Instruction::BC {
                    op_code: LOP_SETTABLEKS,
                    aux,
                    ..
                } = ir.instruction(id)
                else {
                    return None;
                };
                let &[table, value] = ir.operands(id) else {
                    return None;
                };
                let child = stack.last()?.object != table;
                if child {
                    let inner = stack.pop()?;
                    if inner.remaining != 0 || inner.object != value {
                        return None;
                    }
                }
                let frame = stack.last_mut()?;
                if frame.object != table || plan.inputs(ir.op(id)) != [table, value] {
                    return None;
                }
                frame.remaining = frame.remaining.checked_sub(1)?;
                let slot = if let Some(template) = &mut frame.template {
                    let (index, key) = template.next_store()?;
                    if key != aux as usize {
                        return None;
                    }
                    Some(index)
                } else {
                    let name = string(ir, strings, aux as usize)?;
                    if !inserted.insert((table.index(), name)) {
                        return None;
                    }
                    None
                };
                parts.push(Part::Field {
                    store: id,
                    slot,
                    child,
                });
            }
            _ => return None,
        }
    }
    let [outer] = stack.as_slice() else {
        return None;
    };
    (outer.object == result && outer.remaining == 0).then_some(parts)
}
