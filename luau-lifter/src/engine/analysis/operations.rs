//! Local instruction semantics shared by the straight and branching paths.

use super::super::ir::*;
use crate::{
    instruction::Instruction,
    op_code::OpCode::*,
    temporaries::{self, Access},
};

pub(super) fn effect(instruction: Instruction) -> Effect {
    use Effect::*;
    match instruction {
        Instruction::BC {
            op_code: LOP_CLOSEUPVALS,
            a,
            ..
        } => Close(Reg(a)),
        Instruction::BC {
            op_code: LOP_GETUPVAL,
            b,
            ..
        } => ReadCell(CellId(u32::from(b))),
        Instruction::BC {
            op_code: LOP_SETUPVAL,
            b,
            ..
        } => WriteCell(CellId(u32::from(b))),
        Instruction::BC {
            op_code: LOP_LOADB,
            c,
            ..
        } if c != 0 => Control,
        _ => match opcode(instruction) {
            LOP_NOP | LOP_MOVE | LOP_PREPVARARGS | LOP_LOADK | LOP_LOADKX | LOP_LOADB
            | LOP_LOADNIL | LOP_LOADN | LOP_GETVARARGS | LOP_AND | LOP_OR | LOP_ANDK | LOP_ORK
            | LOP_NOT => Pure,
            LOP_GETIMPORT | LOP_GETGLOBAL | LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN
            | LOP_GETUDATAKS => Lookup,
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS | LOP_SETGLOBAL
            | LOP_SETLIST | LOP_NEWCLASSMEMBER => Store,
            LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA => Call,
            LOP_DUPCLOSURE | LOP_NEWCLOSURE | LOP_DUPTABLE | LOP_NEWTABLE => Allocate,
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                FastPath
            }
            LOP_RETURN | LOP_JUMP | LOP_JUMPBACK | LOP_JUMPX | LOP_JUMPIF | LOP_JUMPIFNOT
            | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => Control,
            // Includes dynamic comparisons, generic iteration and arithmetic.
            _ => Dynamic,
        },
    }
}

pub(super) fn operands(
    code: &[Instruction],
    pc: usize,
    open: Option<u8>,
    mut visit: impl FnMut(Access, u8),
) -> bool {
    match code[pc] {
        Instruction::AD {
            op_code: LOP_FORNLOOP,
            a,
            ..
        } => {
            for r in a..=a + 2 {
                visit(Access::Read, r);
            }
            visit(Access::Write, a + 2);
            true
        }
        Instruction::AD {
            op_code: LOP_FORGLOOP,
            a,
            aux,
            ..
        } => {
            let Some(last) = (a + 2).checked_add(aux as u8) else {
                return false;
            };
            for r in a..=a + 2 {
                visit(Access::Read, r);
            }
            // Iterator state, then the visible loop bindings. Preserve the
            // opaque iterator protocol, including the terminating iteration.
            for r in a + 2..=last {
                visit(Access::Write, r);
            }
            true
        }
        _ => temporaries::accesses(code, pc, open, &mut visit),
    }
}

pub(super) struct Arity {
    pub open_input: Option<usize>,
    pub result: Option<(Reg, Demand)>,
}

pub(super) fn arity(ir: &FunctionIr<'_>, id: OpId) -> Arity {
    let mut call = ir.instruction(id);
    let method = matches!(opcode(call), LOP_NAMECALL | LOP_NAMECALLUDATA);
    if method {
        call = ir.code[ir.op(id).pc.index() + 2];
    }
    let mut arity = Arity {
        open_input: None,
        result: None,
    };
    match call {
        Instruction::BC {
            op_code: LOP_CALL | LOP_CALLFB,
            a,
            b,
            c,
            ..
        } => {
            if b == 0 {
                arity.open_input = Some(usize::from(a) + if method { 2 } else { 1 });
            }
            arity.result = Some((Reg(a), Demand::decode(c)));
        }
        Instruction::BC {
            op_code: LOP_GETVARARGS,
            a,
            b,
            ..
        } => {
            arity.result = Some((Reg(a), Demand::decode(b)));
        }
        Instruction::BC {
            op_code: LOP_RETURN,
            a,
            b: 0,
            ..
        } => arity.open_input = Some(usize::from(a)),
        Instruction::BC {
            op_code: LOP_SETLIST,
            b,
            c: 0,
            ..
        } => arity.open_input = Some(usize::from(b)),
        _ => {}
    }
    arity
}

pub(super) fn open_operand(
    ir: &mut FunctionIr<'_>,
    id: OpId,
    first: Option<usize>,
    open: &mut Option<PackId>,
) -> Result<Option<u8>, Issue> {
    let op = ir.op(id);
    let pc = op.pc;
    let Some(first) = first else {
        // A gap may clobber the dynamic top or change the time of a lookup.
        // Only the callee a FASTCALL falls back to loads below the pack.
        if let Some(pack) = *open
            // A return closes the shared locals once its results are there.
            && !matches!(op.effect, Effect::FastPath | Effect::Close(_))
            && !(ir.op(OpId(id.0 - 1)).effect == Effect::FastPath
                && matches!(ir.instruction(id),
                    Instruction::AD { op_code: LOP_GETIMPORT, a, .. }
                    | Instruction::BC { op_code: LOP_GETUPVAL | LOP_MOVE, a, .. }
                        if a < ir.packs[pack.index()].base.0))
        {
            return Err(pc.issue(Refusal::Unsupported("open_pack_gap")));
        }
        return Ok(None);
    };
    let Some(pack) = open.take() else {
        return Err(pc.issue(Refusal::Unsafe("open_without_producer")));
    };
    let producer = ir.packs[pack.index()];
    if first > usize::from(producer.base.0) || ir.op(producer.producer).block != op.block {
        return Err(pc.issue(Refusal::Unsafe("open_pack_boundary")));
    }
    ir.packs[pack.index()].open_consumer = Some(id);
    ir.ops[id.index()].consumes = Some(pack);
    Ok(Some(producer.base.0))
}
