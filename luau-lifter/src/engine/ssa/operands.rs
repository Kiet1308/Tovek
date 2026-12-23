//! Which registers an operation reads, then which it writes, in the order of
//! [`Op::reads`] and [`Op::writes`].

use super::{decode::Word, *};
use crate::classes::{NO_BASE, methods};

pub(super) trait Frame {
    fn read(&mut self, reg: u8);
    fn write(&mut self, reg: u8);
    /// Something the source does not show is written there.
    fn lose(&mut self, reg: u8);
}

/// What most operations are: up to three registers read and one written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    /// None, or more than these.
    Other,
    /// Writes `a`.
    Load,
    /// Reads `b`, writes `a`.
    Unary,
    /// Reads `b` and `c`, writes `a`.
    Binary,
    /// Reads `c`, writes `a`.
    Reversed,
    /// Reads `b` and `a`.
    Store,
    /// Reads `b`, `c` and `a`.
    StoreAt,
    /// Reads `a`.
    Test,
}

impl Shape {
    pub const fn of(code: OpCode) -> Self {
        match code {
            LOP_LOADNIL | LOP_LOADB | LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_GETGLOBAL | LOP_GETUPVAL | LOP_GETIMPORT
            | LOP_NEWTABLE | LOP_DUPTABLE => Self::Load,
            LOP_MOVE | LOP_GETTABLEKS | LOP_GETUDATAKS | LOP_GETTABLEN | LOP_NOT | LOP_MINUS | LOP_LENGTH | LOP_ADDK
            | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK => Self::Unary,
            LOP_GETTABLE | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_AND | LOP_OR => {
                Self::Binary
            }
            LOP_SUBRK | LOP_DIVRK => Self::Reversed,
            LOP_SETTABLEKS | LOP_SETUDATAKS | LOP_SETTABLEN => Self::Store,
            LOP_SETTABLE => Self::StoreAt,
            LOP_SETGLOBAL | LOP_SETUPVAL | LOP_JUMPIF | LOP_JUMPIFNOT => Self::Test,
            _ => Self::Other,
        }
    }

    /// The reads of an operation that has one of these; whether it writes `a`.
    #[inline(always)]
    pub fn read(self, word: Word, frame: &mut impl Frame) -> bool {
        match self {
            Self::Other => return false,
            Self::Load => {}
            Self::Unary => frame.read(word.b),
            Self::Binary => {
                frame.read(word.b);
                frame.read(word.c);
            }
            Self::Reversed => frame.read(word.c),
            Self::Store => {
                frame.read(word.b);
                frame.read(word.a);
                return false;
            }
            Self::StoreAt => {
                frame.read(word.b);
                frame.read(word.c);
                frame.read(word.a);
                return false;
            }
            Self::Test => {
                frame.read(word.a);
                return false;
            }
        }
        true
    }
}

/// Registers from `first`; an operand counts one more than it has.
fn run(first: u8, count: u8) -> std::ops::Range<u8> {
    first..first.saturating_add(count.saturating_sub(1))
}

/// `top`: behind the last register of an open list. The step of a loop and a
/// call put back have operands of their own.
pub(super) fn operands(code: &[Instruction], op: &Op, top: u8, frame: &mut impl Frame) {
    let word = Word::from(code[op.pc.index()]);
    let Word { a, b, c, aux, .. } = word;
    match op.form {
        Form::Plain | Form::Boolean(_) => {}
        Form::For { numeric: true, .. } => {
            // The source evaluates the first value, the limit and the step.
            for reg in [a + 2, a, a + 1] {
                frame.read(reg);
            }
            return frame.write(a + 2);
        }
        Form::For { count, .. } => {
            (a..a + 3).for_each(|reg| frame.read(reg));
            return (a + 3..=a + 2 + count).for_each(|reg| frame.write(reg));
        }
        Form::Step | Form::Restored(_) | Form::Dead => return,
    }
    let shape = Shape::of(word.code);
    if shape != Shape::Other {
        if shape.read(word, frame) {
            frame.write(a);
        }
        return;
    }
    match word.code {
        LOP_CONSTRUCT => frame.write(a),
        LOP_NEWCLASS => {
            if b != NO_BASE {
                frame.read(b);
            }
            // Its methods can take it.
            frame.write(a);
            for method in methods(code, op.pc.index()) {
                frame.lose(Word::from(code[method.closure]).a);
                taken(&code[method.closure + 1..method.member], frame);
            }
        }
        LOP_CALL | LOP_CALLFB => {
            frame.read(a);
            let end = if b == 0 { top } else { a.saturating_add(b) };
            (a + 1..end).for_each(|reg| frame.read(reg));
            run(a, c).for_each(|reg| frame.write(reg));
        }
        LOP_NAMECALL | LOP_NAMECALLUDATA => {
            let Word { b: arguments, c, .. } = Word::from(code[op.pc.index() + 2]);
            frame.read(b);
            let end = if arguments == 0 { top } else { a.saturating_add(arguments) };
            (a.saturating_add(2)..end).for_each(|reg| frame.read(reg));
            run(a, c).for_each(|reg| frame.write(reg));
        }
        LOP_CONCAT => {
            (b..=c).for_each(|reg| frame.read(reg));
            frame.write(a);
        }
        // One the compiler wrote for a jump reads nothing.
        LOP_RETURN if op.code != LOP_RETURN => {}
        LOP_RETURN if b == 0 => (a..top).for_each(|reg| frame.read(reg)),
        LOP_RETURN => run(a, b).for_each(|reg| frame.read(reg)),
        LOP_SETLIST => {
            frame.read(a);
            if c == 0 {
                (b..top).for_each(|reg| frame.read(reg));
            } else {
                run(b, c).for_each(|reg| frame.read(reg));
            }
        }
        LOP_GETVARARGS => run(a, b).for_each(|reg| frame.write(reg)),
        LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
            // It has itself before it takes what it captures.
            frame.write(a);
            taken(&code[op.pc.index() + 1..op.end.index()], frame);
        }
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => frame.read(a),
        LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => {
            frame.read(a);
            frame.read(aux as u8);
        }
        LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK | LOP_CLOSEUPVALS => {}
        _ => unreachable!("no operation of its own"),
    }
    if let Form::Boolean(comparison) = op.form {
        frame.write(comparison.result.0);
    }
}

/// The registers CAPTUREs read.
fn taken(captures: &[Instruction], frame: &mut impl Frame) {
    for capture in captures {
        if let Instruction::BC { a: 0 | 1, b, .. } = *capture {
            frame.read(b);
        }
    }
}

/// The registers a word leaves changed, as a first one and how many.
pub(super) fn clobbered(word: Word) -> (u8, u8) {
    match word.code {
        LOP_CALL | LOP_CALLFB => (word.a, word.c.saturating_sub(1)),
        LOP_GETVARARGS => (word.a, word.b.saturating_sub(1)),
        LOP_NAMECALL | LOP_NAMECALLUDATA => (word.a, 2),
        LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => (word.a, 3),
        LOP_FORGLOOP => (word.a, 3 + word.aux as u8),
        code => (word.a, u8::from(WRITES.has(code))),
    }
}

/// Operations that write the register they name first, and no other.
const WRITES: Ops = Ops::of(&[
    LOP_LOADNIL, LOP_LOADB, LOP_LOADN, LOP_LOADK, LOP_LOADKX, LOP_MOVE, LOP_GETGLOBAL, LOP_GETUPVAL, LOP_GETIMPORT,
    LOP_GETTABLE, LOP_GETTABLEKS, LOP_GETUDATAKS, LOP_GETTABLEN, LOP_NEWCLOSURE, LOP_DUPCLOSURE, LOP_NEWTABLE,
    LOP_DUPTABLE, LOP_NEWCLASS, LOP_CONSTRUCT, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_IDIV, LOP_ADDK, LOP_SUBK, LOP_MULK,
    LOP_DIVK, LOP_MODK, LOP_POWK, LOP_IDIVK, LOP_SUBRK, LOP_DIVRK, LOP_AND, LOP_OR, LOP_ANDK, LOP_ORK, LOP_CONCAT,
    LOP_NOT, LOP_MINUS, LOP_LENGTH,
]);
