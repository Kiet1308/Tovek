//! A retained field value or intermediate computed in the reserved frame.
use super::{
    Evidence, Function, Instruction, Invocation, Summary, mapped, opcode, result, same_operands,
    summary,
};
use crate::op_code::OpCode::*;

/// A first computation above the reserved result survives into an
/// operation writing a still higher temporary. Ordinary nested arithmetic
/// writes inward towards the result instead. Only consider straight-line
/// scalar bodies, with no call, control transfer or write to a parameter.
pub(super) fn prefix_words(f: &Function) -> Option<usize> {
    let result_slot = f.num_parameters;
    if result(f)? != result_slot {
        return None;
    }
    let private = result_slot + 1;
    let first = *f.instructions.first()?;
    let Instruction::BC { a, b, .. } = first else {
        return None;
    };
    if a != private || b >= result_slot {
        return None;
    }
    let begin = match opcode(first) {
        LOP_GETTABLEKS => 2,
        op if summary::Operator::arithmetic(op).is_some() => 0,
        _ => return None,
    };
    let second = 1 + usize::from(opcode(first).has_aux());
    let Instruction::BC { a, b, .. } = *f.instructions.get(second)? else {
        return None;
    };
    if a <= private
        || b != private
        || matches!(opcode(f.instructions[second]), LOP_SUBRK | LOP_DIVRK)
    {
        return None;
    }
    let last = f.instructions.len().checked_sub(2)?;
    if second >= last {
        return None;
    }
    for (i, &op) in f.instructions[begin..=last].iter().enumerate() {
        if !matches!(opcode(op), LOP_MOVE | LOP_LOADK | LOP_LOADN | LOP_CONCAT)
            && summary::Operator::arithmetic(opcode(op)).is_none()
        {
            return None;
        }
        let dest = match op {
            Instruction::BC { a, .. } | Instruction::AD { a, .. } => a,
            _ => return None,
        };
        match (i + begin, dest) {
            (0, reg) if reg == private => {}
            (pc, reg) if pc == last && reg == result_slot => {}
            (pc, reg) if pc < last && reg > private => {}
            _ => return None,
        }
    }
    Some(begin)
}

pub(super) fn retained_value(
    h: &Function,
    c: &Function,
    helper: &Summary,
    site: &Summary,
    owner: usize,
    start: usize,
) -> Option<Invocation> {
    let input = match start {
        0 => h.num_parameters + 1,
        2 => h.num_parameters,
        _ => return None,
    };
    if result(h)? != input {
        return None;
    }
    let eager = helper.prefix(site)?;
    match (start, eager) {
        (0, []) => {}
        (2, [op]) if op.register == c.num_parameters + 1 && op.after.index() == 2 => {}
        _ => return None,
    }
    let args = helper.solve(site, |_| None)?;
    for (pc, &op) in h.instructions.iter().enumerate() {
        if opcode(op) != opcode(c.instructions[pc + start]) {
            return None;
        }
        same_operands(h, pc, c, start + pc, |reg| {
            if reg == input {
                return Some(c.num_parameters);
            }
            if reg >= h.num_parameters && reg < input {
                return Some(c.num_parameters + 1);
            }
            mapped(h, c, &args, eager, reg)
        })?;
    }
    helper.certifies(&args, site).then_some(Invocation {
        owner,
        args,
        eager: eager.len(),
        evidence: Evidence::Intermediate,
    })
}
