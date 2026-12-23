//! The words of a function. An operation has its second word in it, and a NOP
//! stands where that was: the place of a word in the list is its place in the
//! bytecode.

#[cfg(test)]
use crate::op_code::OpCode::LOP_LOADN;
use crate::op_code::{
    ALL,
    OpCode::{self, LOP_COVERAGE, LOP_JUMPX, LOP_NOP},
};

/// A word with its opcode decoded, and the one behind it if that belongs to it.
/// Which of the fields mean something depends on the operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word {
    pub code: OpCode,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    /// The second word, or 0.
    pub aux: u32,
}

/// By the number of the operation: what it is, unless there is none.
const CODES: [Option<OpCode>; 256] = {
    let mut all = [None; 256];
    let mut at = 0;
    while at < ALL.len() {
        all[at] = Some(ALL[at]);
        at += 1;
    }
    all
};

/// A debugger put it over another one.
const PATCHED: usize = 97;

impl Word {
    /// What stands for the second word of an operation.
    pub const NOP: Self = Self::bc(LOP_NOP, 0, 0, 0);

    pub const fn bc(code: OpCode, a: u8, b: u8, c: u8) -> Self {
        Self { code, a, b, c, aux: 0 }
    }

    #[cfg(test)]
    pub fn ad(code: OpCode, a: u8, d: i32) -> Self {
        let [low, middle, high, _] = d.to_le_bytes();
        if matches!(code, LOP_JUMPX | LOP_COVERAGE) { Self::bc(code, low, middle, high) } else { Self::bc(code, a, low, middle) }
    }

    #[cfg(test)]
    pub const fn with_aux(self, aux: u32) -> Self {
        Self { aux, ..self }
    }

    /// The offset of a jump, a small number or an index: `b` and `c`, or all
    /// that an operation has in its word.
    #[inline(always)]
    pub fn d(self) -> i32 {
        if matches!(self.code, LOP_JUMPX | LOP_COVERAGE) {
            i32::from_le_bytes([0, self.a, self.b, self.c]) >> 8
        } else {
            i32::from(i16::from_le_bytes([self.b, self.c]))
        }
    }

    /// The words of a function, each opcode multiplied with `key`.
    pub fn read_all(words: &[[u8; 4]], key: u8) -> Result<Vec<Self>, &'static &'static str> {
        let mut all = Vec::with_capacity(words.len());
        let mut words = words.iter();
        while let Some(&[code, a, b, c]) = words.next() {
            let code = code.wrapping_mul(key);
            let Some(code) = CODES[usize::from(code)] else {
                if usize::from(code) != PATCHED {
                    return Err(&"an unknown operation");
                }
                all.push(Self::NOP);
                continue;
            };
            if code.has_aux() {
                let &aux = words.next().ok_or(&"the second word of an operation is missing")?;
                all.extend([Self { code, a, b, c, aux: u32::from_le_bytes(aux) }, Self::NOP]);
            } else {
                all.push(Self::bc(code, a, b, c));
            }
        }
        Ok(all)
    }
}

#[test]
fn offsets_have_all_the_bits_of_their_layout() {
    for d in [0, 1, -1, 0x7fff, -0x8000] {
        assert_eq!(Word::ad(LOP_LOADN, 7, d).d(), d);
        assert_eq!(Word::ad(LOP_JUMPX, 0, d << 8).d(), d << 8);
    }
}
