//! Normalize an intact VM for protocol to a lexical loop header. The
//! preparation still owns its original PC and the back edge remains in
//! the graph. Visible bindings are fresh on each trip. The hidden control
//! registers are private to the protocol and checked again during replay.

use super::super::ir::*;
use crate::{instruction::Instruction, op_code::OpCode::*, temporaries::Access};

pub(super) fn decode(code: &[Instruction], pc: Pc) -> Result<Form, Issue> {
    let Instruction::AD { op_code, a: base, d, .. } = code[pc.index()] else {
        return Ok(Form::Plain);
    };
    let numeric = match op_code {
        LOP_FORNPREP => true,
        LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => false,
        LOP_FORNLOOP | LOP_FORGLOOP => return Ok(Form::Advance),
        _ => return Ok(Form::Plain),
    };
    let bad = || pc.issue(Refusal::Unsupported("threaded_for"));
    let step = (pc.index() + usize::from(!numeric)).wrapping_add_signed(d as isize);
    let closes = |at: usize| {
        matches!(code.get(at), Some(&Instruction::AD { op_code: next, a, d: back, .. })
            if a == base
                && next == if numeric { LOP_FORNLOOP } else { LOP_FORGLOOP }
                && (at + 1).checked_add_signed(back as isize) == Some(pc.index() + 1))
    };
    // The jump past a loop follows the one that stands after it.
    let step = if step > pc.index() && closes(step) {
        step
    } else if numeric {
        (pc.index() + 1..code.len()).find(|&at| closes(at)).ok_or_else(bad)?
    } else {
        return Err(bad());
    };
    let Instruction::AD { aux, .. } = code[step] else {
        return Err(bad());
    };
    if step + 1 + usize::from(!numeric) >= code.len() {
        return Err(bad());
    }
    let count = if numeric { 1 } else { aux as u8 };
    if count == 0
        || base
            .checked_add(2)
            .and_then(|last| last.checked_add(if numeric { 0 } else { count }))
            .is_none()
    {
        return Err(bad());
    }
    Ok(Form::For(ForPair {
        base: Reg(base),
        step: Pc(step as u32),
        numeric,
        count,
    }))
}

/// The next trip of a generic loop makes its variables again, whatever the body
/// stored in them.
pub(super) fn renew(
    ir: &FunctionIr<'_>,
    step: OpId,
    mut hold: impl FnMut(Reg, ValueId) -> Result<(), Issue>,
) -> Result<(), Issue> {
    let Instruction::AD { d, .. } = ir.instruction(step) else {
        return Ok(());
    };
    // `decode` found the body right behind the preparation.
    let before = ir.op(step).pc.index().checked_add_signed(d as isize);
    let Some(&head) = before.and_then(|pc| ir.by_pc.get(pc)) else {
        return Ok(());
    };
    if matches!(ir.op(head).form, Form::For(pair) if !pair.numeric) {
        for value in ir.op(head).writes.indices() {
            hold(ir.values[value].reg, ValueId(value as u32))?;
        }
    }
    Ok(())
}

pub(super) fn operands(pair: ForPair, mut visit: impl FnMut(Access, u8)) {
    let base = pair.base.0;
    if pair.numeric {
        // The source evaluates initial, limit, step in this order.
        for r in [base + 2, base, base + 1] {
            visit(Access::Read, r);
        }
        visit(Access::Write, base + 2);
    } else {
        for r in base..=base + 2 {
            visit(Access::Read, r);
        }
        for offset in 1..=pair.count {
            visit(Access::Write, base + 2 + offset);
        }
    }
}
