//! Independently evaluated callback operands in a reserved frame.
use super::{
    Atom, Evidence, Function, Instruction, Snapshot, body_pair, mapped, result, same_operands,
};
use crate::op_code::OpCode::*;

pub(super) fn potential_caller(f: &Function) -> bool {
    let reserved = f.num_parameters + 1;
    result(f) == Some(f.num_parameters)
        && matches!(f.instructions.first(),
            Some(Instruction::BC { op_code: LOP_MOVE, a, b, .. })
                if *a == reserved && *b < f.num_parameters)
        && f.instructions.iter().any(|insn| {
            matches!(insn, Instruction::BC { op_code: LOP_CALL, a, b: 1.., c: 2, .. } if *a == reserved)
        })
}

pub(super) fn schedule(
    h: &Function,
    c: &Function,
    args: &[Atom],
    eager: &[Snapshot],
) -> Option<Evidence> {
    if eager.is_empty()
        || eager.len() > usize::from(h.num_parameters)
        || result(h)? != h.num_parameters
        || result(c)? != c.num_parameters
    {
        return None;
    }
    let start = c.instructions.len().checked_sub(h.instructions.len())?;
    if eager.last()?.after.index() != start {
        return None;
    }
    let mut end = 0;
    for (index, snapshot) in eager.iter().enumerate() {
        let first = c.num_parameters + 1 + index as u8;
        let call = snapshot.after.index().checked_sub(1)?;
        let inputs = c.instructions.get(end..call)?;
        if snapshot.register != first
            || inputs.is_empty()
            || !inputs.iter().enumerate().all(|(i, insn)| {
                matches!(*insn, Instruction::BC { op_code: LOP_MOVE, a, b, .. }
                    if usize::from(a) == usize::from(first) + i && b < c.num_parameters)
            })
            || !matches!(c.instructions[call], Instruction::BC { op_code: LOP_CALL, a, b, c: 2, .. }
                if a == first && usize::from(b) == inputs.len())
        {
            return None;
        }
        end = snapshot.after.index();
    }
    // An ordinary expression can also leave room for its result. Require
    // the input order or multiplicity to differ from its evaluation, or a
    // jump capable of skipping a read of a value evaluated unconditionally.
    let mut next = 0;
    let mut skip_until = 0;
    let mut distinct = false;
    for (pc, &op) in h.instructions.iter().enumerate() {
        if !body_pair(op, c.instructions[start + pc]) {
            return None;
        }
        same_operands(h, pc, c, start + pc, |reg| {
            if reg < h.num_parameters
                && let Atom::Snapshot(index) = args[reg as usize]
            {
                distinct |= usize::from(index) != next || pc < skip_until;
                next += 1;
            }
            mapped(h, c, args, eager, reg)
        })?;
        if let Instruction::AD {
            op_code: LOP_JUMPIF | LOP_JUMPIFNOT,
            d,
            ..
        } = op
        {
            skip_until = skip_until.max(pc + 1 + usize::try_from(d).ok()?);
        }
    }
    if distinct {
        Some(Evidence::ArgumentSchedule)
    } else if next == 0 && eager.len() == 1 && args.len() > 1 && args.contains(&Atom::Snapshot(0)) {
        // No read appears in the helper. Keep its effect exactly once.
        // The following replay rejects any other unbound parameter.
        Some(Evidence::UnreadSchedule)
    } else {
        None
    }
}
