//! Check the two ways of invoking a builtin. Input validation already
//! checked the imported name against the builtin id. Here we also require
//! the skip to land on the same CALL, the same argument values on both
//! paths, and no fallback scratch register escaping the call.

use super::super::ir::*;
use super::{Action, Instruction, RegionPlan};
use crate::op_code::OpCode::*;

#[derive(Clone, Copy, PartialEq)]
enum Argument {
    Register(u8),
    Constant(u32),
}

pub(super) fn target(ir: &FunctionIr<'_>, plan: &RegionPlan, marker: OpId) -> Result<OpId, Issue> {
    let call = checked_target(ir, marker)?;
    if plan.steps[call.index() - 1].action != Action::Inline {
        return Err(ir
            .op(marker)
            .pc
            .issue(Refusal::Unsupported("builtin_fallback")));
    }
    Ok(call)
}

/// Validate the operand protocol independently of a particular source
/// spelling. The region emitter also needs to inline the import. A helper
/// comparison retains an explicit lookup event instead.
pub(in crate::engine) fn checked_target(ir: &FunctionIr<'_>, marker: OpId) -> Result<OpId, Issue> {
    use Argument::{Constant, Register};
    let op = ir.op(marker);
    let pc = op.pc;
    let Instruction::BC {
        op_code,
        a: builtin,
        b,
        c,
        aux,
    } = ir.instruction(marker)
    else {
        return Err(pc.issue(Refusal::Unsafe("builtin_form")));
    };
    let unsupported = || pc.issue(Refusal::Unsupported("builtin_fallback"));
    let invalid = || pc.issue(Refusal::Unsafe("builtin_operands"));
    if builtin != 54 && crate::builtins::builtin_paths(builtin).is_none() {
        return Err(unsupported());
    }
    let call_pc = pc.index() + 1 + usize::from(c);
    let &call = ir.by_pc.get(call_pc).ok_or_else(invalid)?;
    if ir.op(call).pc.index() != call_pc || ir.op(call).block != op.block || call.0 < marker.0 + 2 {
        return Err(invalid());
    }
    let Instruction::BC {
        op_code: LOP_CALL | LOP_CALLFB,
        a: base,
        b: count,
        ..
    } = ir.instruction(call)
    else {
        return Err(invalid());
    };
    let expected: &[Argument] = match op_code {
        LOP_FASTCALL1 => &[Register(b)],
        LOP_FASTCALL2 => &[Register(b), Register(aux as u8)],
        LOP_FASTCALL2K => &[Register(b), Constant(aux)],
        LOP_FASTCALL3 => &[Register(b), Register(aux as u8), Register((aux >> 8) as u8)],
        // The generic marker takes the arguments directly from CALL.
        LOP_FASTCALL if call.0 == marker.0 + 2 => &[],
        _ => return Err(unsupported()),
    };
    if !expected.is_empty() && usize::from(count) != 1 + expected.len() {
        // select(index, ...) uses a different open-pack protocol.
        return Err(unsupported());
    }
    let load = OpId(call.0 - 1);
    if !matches!(ir.instruction(load), Instruction::AD { op_code: LOP_GETIMPORT, a, .. } if a == base)
    {
        return Err(unsupported());
    }
    // Each argument is already in the call frame or is loaded once by
    // the fallback. No writes outside those slots may disappear on a hit.
    let mut written = 0u8;
    for i in marker.index() + 1..call.index() {
        let id = OpId(i as u32);
        let writes = ir.op(id).writes;
        if writes.len() != 1 || ir.values[writes.start as usize].uses != 1 {
            return Err(unsupported());
        }
        if id == load {
            continue;
        }
        let (dst, actual) = match ir.instruction(id) {
            Instruction::BC {
                op_code: LOP_MOVE,
                a,
                b,
                ..
            } => {
                let &[value] = ir.operands(id) else {
                    return Err(invalid());
                };
                if matches!(ir.value(value).definition, Definition::Result(source) if source >= marker)
                {
                    return Err(unsupported());
                }
                (a, Register(b))
            }
            Instruction::AD {
                op_code: LOP_LOADK,
                a,
                d,
                ..
            } if d >= 0 => (a, Constant(d as u32)),
            _ => return Err(unsupported()),
        };
        let slot = usize::from(dst)
            .checked_sub(usize::from(base) + 1)
            .ok_or_else(invalid)?;
        if expected.get(slot) != Some(&actual) || written & (1 << slot) != 0 {
            return Err(invalid());
        }
        written |= 1 << slot;
    }
    for (index, &arg) in expected.iter().enumerate() {
        if written & (1 << index) == 0
            && base.checked_add(index as u8 + 1).map(Register) != Some(arg)
        {
            return Err(invalid());
        }
    }
    Ok(call)
}
