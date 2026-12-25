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

/// What the first byte of a word says.
#[derive(Clone, Copy)]
struct Said {
    code: OpCode,
    known: bool,
    /// All bits if the next word belongs to it.
    second: u32,
}

/// A debugger put it over another one: read as a NOP.
const PATCHED: usize = 97;

const SAID: [Said; 256] = {
    let mut all = [Said { code: LOP_NOP, known: false, second: 0 }; 256];
    let mut at = 0;
    while at < ALL.len() {
        all[at] = Said { code: ALL[at], known: true, second: if ALL[at].has_aux() { u32::MAX } else { 0 } };
        at += 1;
    }
    all[PATCHED].known = true;
    all
};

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

    /// The words of a function, each opcode multiplied with `key`. Nobody can guess
    /// which operation comes next, so all words are treated alike: each may be
    /// the second one of what was read before it. What it says as an operation is
    /// looked up in any case: then the look at one word waits for no other. And its
    /// code is looked up again, not chosen: a choice may become a branch.
    pub fn read_all(words: &[[u8; 4]], key: u8) -> Result<Vec<Self>, &'static &'static str> {
        let Some((&first, rest)) = words.split_first() else { return Ok(Vec::new()) };
        // All bits if the next word is a second one.
        let mut second = 0;
        let mut known = true;
        let mut read = |[code, a, b, c]: [u8; 4]| {
            let code = code.wrapping_mul(key);
            let said = SAID[usize::from(code)];
            let own = !second;
            second = said.second & own;
            known &= said.known | (own == 0);
            // As a word of its own a second one is all zeros, which is a NOP.
            let [code, a, b, c] = (u32::from_le_bytes([code, a, b, c]) & own).to_le_bytes();
            (Self::bc(SAID[usize::from(code)].code, a, b, c), second)
        };
        let mut all = Vec::with_capacity(words.len());
        let (mut before, mut takes) = read(first);
        all.extend(rest.iter().map(|&word| {
            let done = Self { aux: u32::from_le_bytes(word) & takes, ..before };
            (before, takes) = read(word);
            done
        }));
        all.push(before);
        match (known, takes) {
            (false, _) => Err(&"an unknown operation"),
            (_, 0) => Ok(all),
            _ => Err(&"the second word of an operation is missing"),
        }
    }
}

#[test]
fn offsets_have_all_the_bits_of_their_layout() {
    for d in [0, 1, -1, 0x7fff, -0x8000] {
        assert_eq!(Word::ad(LOP_LOADN, 7, d).d(), d);
        assert_eq!(Word::ad(LOP_JUMPX, 0, d << 8).d(), d << 8);
    }
}
