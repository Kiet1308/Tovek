//! Which registers an operation reads, then which it writes, in the order of
//! [`Op::reads`] and [`Op::writes`].

use super::{decode::Word, *};

pub(super) trait Frame {
    fn read(&mut self, reg: u8);
    fn write(&mut self, reg: u8);
}

/// What most operations are: up to two registers read and one written.
#[derive(Clone, Copy)]
enum Shape {
    Other,
    /// Writes `a`.
    Load,
    /// Reads `b`, writes `a`.
    Unary,
    /// Reads `b` and `c`, writes `a`.
    Binary,
    /// Reads `b` and `a`.
    Store,
}

const SHAPES: [Shape; 256] = {
    const fn fill(mut shapes: [Shape; 256], codes: &[OpCode], shape: Shape) -> [Shape; 256] {
        let mut at = 0;
        while at < codes.len() {
            shapes[codes[at] as usize] = shape;
            at += 1;
        }
        shapes
    }
    let shapes = fill([Shape::Other; 256], &[
        LOP_LOADNIL, LOP_LOADB, LOP_LOADN, LOP_LOADK, LOP_LOADKX, LOP_GETGLOBAL, LOP_GETUPVAL, LOP_GETIMPORT, LOP_NEWTABLE,
        LOP_DUPTABLE,
    ], Shape::Load);
    let shapes = fill(shapes, &[
        LOP_MOVE, LOP_GETTABLEKS, LOP_GETUDATAKS, LOP_GETTABLEN, LOP_NOT, LOP_MINUS, LOP_LENGTH, LOP_ADDK, LOP_SUBK,
        LOP_MULK, LOP_DIVK, LOP_MODK, LOP_POWK, LOP_IDIVK, LOP_ANDK, LOP_ORK,
    ], Shape::Unary);
    let shapes = fill(shapes, &[
        LOP_GETTABLE, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_IDIV, LOP_AND, LOP_OR,
    ], Shape::Binary);
    fill(shapes, &[LOP_SETTABLEKS, LOP_SETUDATAKS, LOP_SETTABLEN], Shape::Store)
};

/// Registers from `first`; an operand counts one more than it has.
fn run(first: u8, count: u8) -> std::ops::Range<u8> {
    first..first.saturating_add(count.saturating_sub(1))
}

/// Do it if the operation is as most are.
#[inline(always)]
pub(super) fn simple(Word { code, a, b, c, .. }: Word, frame: &mut impl Frame) -> bool {
    let shape = SHAPES[code as usize];
    if matches!(shape, Shape::Unary | Shape::Binary | Shape::Store) {
        frame.read(b);
    }
    match shape {
        Shape::Other => return false,
        Shape::Binary => frame.read(c),
        Shape::Store => {
            frame.read(a);
            return true;
        }
        Shape::Load | Shape::Unary => {}
    }
    frame.write(a);
    true
}

/// `top`: where the pack starts that an operation takes all of.
#[inline(always)]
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
    if simple(word, frame) {
        return;
    }
    match word.code {
        LOP_SUBRK | LOP_DIVRK => {
            frame.read(c);
            frame.write(a);
        }
        LOP_SETGLOBAL | LOP_SETUPVAL | LOP_JUMPIF | LOP_JUMPIFNOT => frame.read(a),
        LOP_SETTABLE => {
            frame.read(b);
            frame.read(c);
            frame.read(a);
        }
        LOP_NEWCLASSMEMBER => {
            frame.read(a);
            frame.read(c);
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
            for capture in &code[op.pc.index() + 1..op.end.index()] {
                if let Instruction::BC { a: 0 | 1, b, .. } = *capture {
                    frame.read(b);
                }
            }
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

/// The registers it leaves changed, as a first one and how many.
pub(super) fn changed(code: &[Instruction], op: &Op) -> (u8, u8) {
    let word = Word::from(code[op.pc.index()]);
    match op.form {
        Form::Boolean(comparison) => (comparison.result.0, 1),
        // The registers of the protocol count too: nothing reads them behind it.
        Form::For { count, .. } => (word.a, 3 + count),
        Form::Dead => (word.a, u8::from(op.code == LOP_MOVE)),
        Form::Step | Form::Restored(_) => (0, 0),
        Form::Plain if op.code == LOP_NAMECALL => clobbered(Word::from(code[op.pc.index() + 2])),
        Form::Plain => clobbered(word),
    }
}

/// The same for a word alone.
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
    LOP_DUPTABLE, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_IDIV, LOP_ADDK, LOP_SUBK, LOP_MULK,
    LOP_DIVK, LOP_MODK, LOP_POWK, LOP_IDIVK, LOP_SUBRK, LOP_DIVRK, LOP_AND, LOP_OR, LOP_ANDK, LOP_ORK, LOP_CONCAT,
    LOP_NOT, LOP_MINUS, LOP_LENGTH,
]);
