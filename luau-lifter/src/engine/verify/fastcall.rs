//! Check the two ways of invoking a builtin. Input validation already
//! checked the imported name against the builtin id. Here we also require
//! the skip to land on the same CALL, the same argument values on both
//! paths, and no fallback scratch register escaping the call.

use super::super::ir::*;
use super::{Action, Instruction, RegionPlan};
use crate::{deserializer::constant::Constant, op_code::OpCode::*};

#[derive(Clone, Copy, PartialEq)]
enum Argument {
    Register(u8),
    Constant(u32),
    /// A position or width `bit32.extract` takes packed into one constant.
    Packed,
}

/// Whether a marker is of a builtin the language names, or of the vector
/// constructor of the host.
pub(in crate::engine) fn known(marker: Instruction) -> bool {
    match marker {
        Instruction::BC { op_code: LOP_FASTPCALL, a, .. } => a < 2,
        Instruction::BC { a, .. } => a == 54 || crate::builtins::builtin_paths(a).is_some(),
        _ => false,
    }
}

pub(super) fn target(ir: &FunctionIr<'_>, plan: &RegionPlan, marker: OpId) -> Result<OpId, Issue> {
    let (call, load) = resolve(ir, marker, true)?;
    // An import stands at the call. An alias the source made of the builtin
    // may as well be a local.
    if !matches!(
        plan.steps[load.index()].action,
        Action::Inline | Action::Forward
    ) {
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
    resolve(ir, marker, false).map(|(call, _)| call)
}

/// The call a marker stands for and the operation that loads its callee.
/// `named` also takes a callee from a local or an upvalue, and `select` with
/// the arguments of the function.
fn resolve(ir: &FunctionIr<'_>, marker: OpId, named: bool) -> Result<(OpId, OpId), Issue> {
    use Argument::{Constant as Literal, Packed, Register};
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
    const EXTRACT: u8 = 59;
    let packed = named && builtin == EXTRACT && op_code == LOP_FASTCALL2K;
    if !packed && !known(ir.instruction(marker)) {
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
        LOP_FASTCALL2K if packed => &[Register(b), Packed, Packed],
        LOP_FASTCALL2K => &[Register(b), Literal(aux)],
        LOP_FASTCALL3 => &[Register(b), Register(aux as u8), Register((aux >> 8) as u8)],
        // The generic marker takes the arguments directly from CALL.
        LOP_FASTCALL if call.0 == marker.0 + 2 => &[],
        // So does that of `pcall`, whose count leaves an open run out.
        LOP_FASTPCALL if call.0 == marker.0 + 2 && (count == 0 || usize::from(count) == usize::from(b) + 1) => &[],
        _ => return Err(unsupported()),
    };
    const SELECT: u8 = 57;
    let protected = op_code == LOP_FASTPCALL;
    let spread = named
        && builtin == SELECT
        && op_code == LOP_FASTCALL1
        && count == 0
        && opcode(ir.instruction(OpId(call.0 - 1))) == LOP_GETVARARGS;
    if !expected.is_empty() && usize::from(count) != 1 + expected.len() && !spread {
        // select(index, ...) uses a different open-pack protocol.
        return Err(unsupported());
    }
    // The fallback of `select` loads its callee before the arguments.
    let load = OpId(if spread { marker.0 + 1 } else { call.0 - 1 });
    let end = if spread { call.index() - 1 } else { call.index() };
    let loads = match ir.instruction(load) {
        Instruction::AD {
            op_code: LOP_GETIMPORT,
            a,
            ..
        } => a == base,
        Instruction::BC {
            op_code: LOP_GETUPVAL | LOP_MOVE,
            a,
            ..
        } => named && !protected && a == base,
        _ => false,
    };
    if !loads {
        return Err(unsupported());
    }
    // Each argument is already in the call frame or is loaded once by
    // the fallback. No writes outside those slots may disappear on a hit.
    let mut written = 0u8;
    let mut fields = [None; 2];
    for i in marker.index() + 1..end {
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
            } if d >= 0 => (a, Literal(d as u32)),
            Instruction::AD { a, .. } if packed => (a, Packed),
            _ => return Err(unsupported()),
        };
        let slot = usize::from(dst)
            .checked_sub(usize::from(base) + 1)
            .ok_or_else(invalid)?;
        let actual = if packed && slot != 0 {
            let number = match ir.instruction(id) {
                Instruction::AD {
                    op_code: LOP_LOADN,
                    d,
                    ..
                } => Some(f64::from(d)),
                Instruction::AD {
                    op_code: LOP_LOADK,
                    d,
                    ..
                } => match ir.constants.get(d as usize) {
                    Some(Constant::Number(number)) => Some(*number),
                    _ => None,
                },
                _ => None,
            };
            *fields.get_mut(slot - 1).ok_or_else(invalid)? = number;
            Packed
        } else {
            actual
        };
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
    if packed {
        let [Some(position), Some(width)] = fields else {
            return Err(unsupported());
        };
        if !matches!(ir.constants.get(aux as usize), Some(Constant::Number(both))
            if *both == position + (width - 1.0) * 32.0)
        {
            return Err(invalid());
        }
    }
    Ok((call, load))
}
