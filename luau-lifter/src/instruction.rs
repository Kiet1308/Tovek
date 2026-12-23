//! The words of a function. An operation has its second word in it, and a NOP
//! stands where that was: the place of a word in the list is its place in the
//! bytecode.

use crate::op_code::{
    ALL,
    OpCode::{self, *},
};

/// The fields of a word, whatever its layout: those it has not are 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word {
    pub code: OpCode,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    /// The offset of a jump, a small number or an index.
    pub d: i32,
    /// The second word.
    pub aux: u32,
}

/// How the fields of an operation lie in its word.
#[derive(Clone, Copy)]
struct Layout {
    code: OpCode,
    known: bool,
    aux: bool,
    /// What there is of `a`, `b` and `c`, as a mask.
    fields: u32,
    /// `d` has all bits above so many.
    shift: u8,
    /// All of it or nothing.
    offset: i32,
}

/// By the number of the operation. Without the ones only a running program has
/// nothing is known of a number.
const LAYOUTS: [Layout; 256] = {
    let none = Layout { code: LOP_NOP, known: false, aux: false, fields: 0, shift: 0, offset: 0 };
    let mut all = [none; 256];
    let mut at = 0;
    while at < ALL.len() {
        let code = ALL[at];
        let (fields, shift, offset) = match code {
            LOP_LOADN | LOP_LOADK | LOP_GETIMPORT | LOP_NEWCLOSURE | LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT
            | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_DUPTABLE
            | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGLOOP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT | LOP_FORGPREP
            | LOP_DUPCLOSURE | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS | LOP_CMPPROTO => (0xff00, 16, -1),
            LOP_JUMPX | LOP_COVERAGE => (0, 8, -1),
            _ => (0xffff_ff00, 0, 0),
        };
        all[at] = Layout { code, known: true, aux: code.has_aux(), fields, shift, offset };
        at += 1;
    }
    // A debugger put it over another one.
    all[97] = Layout { known: true, ..none };
    all
};

impl Word {
    /// What stands for the second word of an operation.
    pub const NOP: Self = Self::bc(LOP_NOP, 0, 0, 0);

    pub const fn bc(code: OpCode, a: u8, b: u8, c: u8) -> Self {
        Self { code, a, b, c, d: 0, aux: 0 }
    }

    #[cfg(test)]
    pub const fn ad(code: OpCode, a: u8, d: i32) -> Self {
        Self { code, a, b: 0, c: 0, d, aux: 0 }
    }

    #[cfg(test)]
    pub const fn with_aux(self, aux: u32) -> Self {
        Self { aux, ..self }
    }

    /// The words of a function, each opcode multiplied with `key`.
    pub fn read_all(words: &[[u8; 4]], key: u8) -> Result<Vec<Self>, &'static &'static str> {
        // One more, so that every word has one behind it.
        let mut all = vec![Self::NOP; words.len() + 1];
        let mut known = true;
        let mut at = 0;
        while let Some(&word) = words.get(at) {
            let layout = LAYOUTS[usize::from(word[0].wrapping_mul(key))];
            known &= layout.known;
            let word = u32::from_le_bytes(word);
            let [_, a, b, c] = (word & layout.fields).to_le_bytes();
            let d = word as i32 >> layout.shift & layout.offset;
            let next = words.get(at + 1).map_or(0, |&next| u32::from_le_bytes(next));
            let aux = if layout.aux { next } else { 0 };
            all[at] = Self { code: layout.code, a, b, c, d, aux };
            at += 1 + usize::from(layout.aux);
        }
        if !known {
            return Err(&"an unknown operation");
        }
        if at != words.len() {
            return Err(&"the second word of an operation is missing");
        }
        all.pop();
        Ok(all)
    }
}
