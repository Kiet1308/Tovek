//! End-of-body transport after a conditional update, reduction or effects.
use super::{
    Atom, Evidence, Function, Instruction, Invocation, Summary, body_pair, opcode, result,
    same_operands,
};
use crate::op_code::OpCode::*;

/// A caller computing into a reserved result can finish by moving a
/// local of the expansion below its working registers. A simple move is
/// insufficient. Require a loop, a branch replacing a local, or multiple
/// effectful invocations before the final transport.
pub(super) fn copy_out(f: &Function) -> Option<u8> {
    let [
        prefix @ ..,
        Instruction::BC {
            op_code: LOP_MOVE,
            a,
            b,
            ..
        },
        _,
    ] = &f.instructions[..]
    else {
        return None;
    };
    if *a != f.num_parameters || *b == *a || result(f)? != *a || prefix.len() < 3 {
        return None;
    }
    let mut calls = 0;
    let mut writes = 0;
    let mut branch = false;
    for &op in prefix {
        match op {
            Instruction::BC {
                op_code: LOP_CALL,
                c: 1,
                ..
            } => calls += 1,
            Instruction::BC {
                op_code: LOP_MOVE,
                a,
                ..
            } if a == *b => writes += 1,
            Instruction::AD {
                op_code: LOP_FORNLOOP,
                ..
            } => return Some(*b),
            Instruction::AD {
                op_code:
                    LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFLE | LOP_JUMPIFNOTLE | LOP_JUMPIFLT
                    | LOP_JUMPIFNOTLT,
                ..
            } => branch = true,
            _ => {}
        }
    }
    (calls >= 2 || branch && writes >= 2).then_some(*b)
}

pub(super) fn result_copy(
    h: &Function,
    c: &Function,
    helper: &Summary,
    site: &Summary,
    owner: usize,
    returned: u8,
) -> Option<Invocation> {
    if h.instructions.len() + 1 != c.instructions.len() || !helper.prefix(site)?.is_empty() {
        return None;
    }
    let args = helper.solve(site, |_| None)?;
    let slot = |reg: u8| -> Option<u8> {
        if reg >= h.num_parameters {
            return c
                .num_parameters
                .checked_add(1)?
                .checked_add(reg - h.num_parameters);
        }
        let Atom::Argument(actual) = *args.get(reg as usize)? else {
            return None;
        };
        Some(actual)
    };
    if slot(result(h)?)? != returned {
        return None;
    }
    let end = h.instructions.len() - 1;
    let mut pc = 0;
    while pc < end {
        let a = h.instructions[pc];
        let b = c.instructions[pc];
        if opcode(a) != opcode(b) {
            return None;
        }
        match (a, b) {
            (
                Instruction::BC {
                    op_code: LOP_CALL,
                    b: x,
                    c: 1,
                    ..
                },
                Instruction::BC { b: y, c: 1, .. },
            ) if x == y && x > 0 => {}
            (
                Instruction::AD {
                    op_code:
                        LOP_FORNPREP | LOP_FORNLOOP | LOP_JUMPIFLE | LOP_JUMPIFNOTLE | LOP_JUMPIFLT
                        | LOP_JUMPIFNOTLT,
                    d: x,
                    ..
                },
                Instruction::AD { d: y, .. },
            ) if x == y => {}
            _ if opcode(a) != LOP_RETURN && body_pair(a, b) => {}
            _ => return None,
        }
        same_operands(h, pc, c, pc, slot)?;
        pc += 1 + usize::from(opcode(a).has_aux());
    }
    (pc == end && helper.certifies(&args, site)).then_some(Invocation {
        owner,
        args,
        eager: 0,
        evidence: Evidence::ResultCopy,
    })
}
