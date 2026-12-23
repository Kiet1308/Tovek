use std::sync::LazyLock;

use crate::op_code::OpCode;

/*

registers in () are not used
f prefix means no registers are used but its parsed as said type

LOP_NOP, f abc
LOP_BREAK, f abc
LOP_LOADNIL, a (bc)
LOP_LOADB, abc
LOP_LOADN, ad
LOP_LOADK, ad
LOP_MOVE, ab (c)
LOP_GETGLOBAL, a (b) c aux
LOP_SETGLOBAL, a (b) c aux
LOP_GETUPVAL, ab (c)
LOP_SETUPVAL, ab (c)
LOP_CLOSEUPVALS, a (bc)
LOP_GETIMPORT, ad aux
LOP_GETTABLE, abc
LOP_SETTABLE, abc
LOP_GETTABLEKS, abc aux
LOP_SETTABLEKS, abc aux
LOP_GETTABLEN, abc
LOP_SETTABLEN, abc
LOP_NEWCLOSURE, ad
LOP_NAMECALL, abc aux
LOP_CALL, abc
LOP_RETURN, ab (c)
LOP_JUMP, (a) d
LOP_JUMPBACK, (a) d
LOP_JUMPIF, ad
LOP_JUMPIFNOT, ad
LOP_JUMPIFEQ, ad aux
LOP_JUMPIFLE, ad aux
LOP_JUMPIFLT, ad aux
LOP_JUMPIFNOTEQ, ad aux
LOP_JUMPIFNOTLE, ad aux
LOP_JUMPIFNOTLT, ad aux
LOP_ADD, abc
LOP_SUB, abc
LOP_MUL, abc
LOP_DIV, abc
LOP_MOD, abc
LOP_POW, abc
LOP_ADDK, abc
LOP_SUBK, abc
LOP_MULK, abc
LOP_DIVK, abc
LOP_MODK, abc
LOP_POWK, abc
LOP_AND, abc
LOP_OR, abc
LOP_ANDK, abc
LOP_ORK, abc
LOP_CONCAT, abc
LOP_NOT, ab (c)
LOP_MINUS, ab (c)
LOP_LENGTH, ab (c)
LOP_NEWTABLE, ab (c) aux
LOP_DUPTABLE, ad
LOP_SETLIST, abc aux
LOP_FORNPREP, ad
LOP_FORNLOOP, ad
LOP_FORGLOOP, ad aux
LOP_FORGPREP_INEXT, ad
LOP_FORGLOOP_INEXT, ad
LOP_FORGPREP_NEXT, ad
LOP_FORGLOOP_NEXT, ad
LOP_GETVARARGS, ab (c)
LOP_DUPCLOSURE, ad
LOP_PREPVARARGS, a (bc)
LOP_LOADKX, a (bc) aux
LOP_JUMPX, e
LOP_FASTCALL, a (b) c
LOP_COVERAGE, e
LOP_CAPTURE, ab (c)
LOP_JUMPIFEQK, ad aux
LOP_JUMPIFNOTEQK, ad aux
LOP_FASTCALL1, abc
LOP_FASTCALL2, abc aux
LOP_FASTCALL2K, abc aux
LOP_FORGPREP, ad

LOP_IDIV, abc

store aud mh

*/

#[derive(Debug, Clone, Copy)]
pub enum Instruction {
    BC {
        op_code: OpCode,
        a: u8,
        b: u8,
        c: u8,
        aux: u32,
    },
    AD {
        op_code: OpCode,
        a: u8,
        d: i16,
        aux: u32,
    },
    E {
        op_code: OpCode,
        e: i32,
    },
}

/// How the fields lie in a word.
#[derive(Clone, Copy)]
enum Layout {
    Bc,
    Ad,
    E,
}

/// By operation, as the bytes have it once decoded.
static OPERATIONS: LazyLock<[Option<(OpCode, Layout)>; 256]> = LazyLock::new(|| {
    std::array::from_fn(|code| {
        let layout = match code {
            // 88 = CMPPROTO (AD-form: A register + D jump offset + AUX proto id).
            4 | 5 | 12 | 19 | 23..=32 | 54 | 56..=59 | 61 | 64 | 76..=80 | 88 => Layout::Ad,
            67 | 69 => Layout::E,
            // v9/v10/v11 ABC opcodes: GETUDATAKS(83) SETUDATAKS(84) NAMECALLUDATA(85)
            // NEWCLASSMEMBER(86) CALLFB(87).
            // NATIVECALL(62) is an ABC-form call (it mirrors CALL: A=func, B=nargs,
            // C=nresults), NOT AD-form. Decoding it as AD scrambled A/B/C (L5). It is
            // a runtime/JIT pseudo-op and does not appear in serialized v9 bytecode,
            // so this is correctness hardening (the v9 corpus is byte-identical).
            // FASTPCALL(89, v14): ABC-form like FASTCALL (A=pcall/xpcall id,
            // B=explicit argument count, C=skip to the following CALL).
            // 90..=94, v100: NEWCLASS CONSTRUCT FINCONSTRUCT GETPRIVATEFIELD SETPRIVATEFIELD.
            0..=94 => Layout::Bc,
            97 => return Some((OpCode::LOP_NOP, Layout::Bc)),
            _ => return None,
        };
        Some((OpCode::try_from(code as u8).ok()?, layout))
    })
});

impl Instruction {
    /// What stands for the second word of an operation.
    pub const NOP: Self = Self::BC { op_code: OpCode::LOP_NOP, a: 0, b: 0, c: 0, aux: 0 };

    /// None: no operation has that code.
    pub fn parse(insn: u32, encode_key: u8) -> Option<Self> {
        let [code, a, b, c] = insn.to_le_bytes();
        let (op_code, layout) = OPERATIONS[usize::from(code.wrapping_mul(encode_key))]?;
        if op_code == OpCode::LOP_NOP && code.wrapping_mul(encode_key) != 0 {
            return Some(Self::NOP);
        }
        Some(match layout {
            Layout::Bc => Self::BC { op_code, a, b, c, aux: 0 },
            Layout::Ad => Self::AD { op_code, a, d: i16::from_le_bytes([b, c]), aux: 0 },
            Layout::E => Self::E { op_code, e: insn as i32 >> 8 },
        })
    }

    pub fn op_code(self) -> OpCode {
        match self {
            Self::BC { op_code, .. } | Self::AD { op_code, .. } | Self::E { op_code, .. } => op_code,
        }
    }

    /// With its second word. No operation of the third layout has one.
    pub fn with_aux(self, aux: u32) -> Self {
        match self {
            Self::BC { op_code, a, b, c, .. } => Self::BC { op_code, a, b, c, aux },
            Self::AD { op_code, a, d, .. } => Self::AD { op_code, a, d, aux },
            Self::E { .. } => self,
        }
    }
}

/// The fields of a word, whatever its layout.
#[derive(Clone, Copy)]
pub(crate) struct Word {
    pub code: OpCode,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    /// The offset of a jump, or a small number.
    pub d: i32,
    pub aux: u32,
}

impl From<Instruction> for Word {
    #[inline(always)]
    fn from(instruction: Instruction) -> Self {
        match instruction {
            Instruction::BC { op_code, a, b, c, aux } => Self { code: op_code, a, b, c, d: 0, aux },
            Instruction::AD { op_code, a, d, aux } => Self { code: op_code, a, b: 0, c: 0, d: i32::from(d), aux },
            Instruction::E { op_code, e } => Self { code: op_code, a: 0, b: 0, c: 0, d: e, aux: 0 },
        }
    }
}
