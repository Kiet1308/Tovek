//! Which source lines the arguments of a call and the items of a list start
//! on. An operand is evaluated once the one in the register before its own is,
//! so it starts at the word behind the one that wrote that register last.
//!
//! Most calls stand on one line, which a look at the lines of their words
//! tells. Only for the others the words are gone back to find who wrote what.

use super::*;
use crate::instruction::Word;

/// The registers a word writes, or whose table it stores into.
fn writes(word: Word) -> std::ops::Range<usize> {
    let Word { code, a, b, c, .. } = word;
    let (first, count) = match code {
        LOP_NOP | LOP_PREPVARARGS | LOP_COVERAGE | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K
        | LOP_FASTCALL3 | LOP_FASTPCALL | LOP_CLOSEUPVALS | LOP_CAPTURE | LOP_SETGLOBAL | LOP_SETUPVAL | LOP_NEWCLASSMEMBER
        | LOP_RETURN | LOP_JUMP | LOP_JUMPBACK | LOP_JUMPX | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE
        | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB
        | LOP_JUMPXEQKN | LOP_JUMPXEQKS | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_NEXT
        | LOP_FORGPREP_INEXT | LOP_FORGLOOP => (0, 0),
        LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS => (b, 1),
        LOP_CALL | LOP_CALLFB => (a, usize::from(c).max(2) - 1),
        LOP_GETVARARGS => (a, usize::from(b).max(2) - 1),
        LOP_NAMECALL | LOP_NAMECALLUDATA => (a, 2),
        _ => (a, 1),
    };
    usize::from(first)..usize::from(first) + count
}

/// The word behind what gives a value: zero for a parameter.
fn behind(ir: &Ir, value: ValueId) -> u32 {
    match ir.value(value).definition {
        Definition::Parameter => 0,
        Definition::Result(op) => ir.op(op).end.0,
        Definition::Join { block, .. } => ir.op(OpId(ir.block(block).ops.start)).pc.0,
    }
}

impl Builder<'_, '_> {
    /// The lines the `count` operands start on that `id` takes from the
    /// register `first` on, evaluated from the word `begin` on, if one of them
    /// starts below `top`. Zero for one above `start`. They go on
    /// [`Workspace::starts`].
    fn operands_on_lines(&mut self, id: OpId, begin: u32, first: usize, count: usize, start: u32, top: u32) -> bool {
        let ir = self.ir;
        let line = |mut pc: usize| {
            while matches!(ir.code.get(pc), Some(Word { code: LOP_NOP, .. })) {
                pc += 1;
            }
            ir.lines.get(pc).copied().filter(|&line| line >= start).unwrap_or(0)
        };
        let starts = &mut self.work.starts;
        starts.clear();
        starts.resize(count, 0);
        starts[0] = if begin == 0 { 0 } else { line(begin as usize) };
        let mut missing = count - 1;
        let mut at = id;
        while missing != 0 && at.0 != 0 {
            at.0 -= 1;
            let op = ir.op(at);
            let mut wrote = |register: usize, end: u32| {
                if let Some(start @ 0) = register.checked_sub(first).and_then(|index| starts[1..].get_mut(index)) {
                    *start = end;
                    missing -= 1;
                }
            };
            if let Form::Restored(call) = op.form {
                ir.restored[call as usize].results.iter().for_each(|reg| wrote(usize::from(reg.0), op.end.0));
            } else {
                for pc in (op.pc.0..op.end.0).rev() {
                    writes(ir.code[pc as usize]).for_each(|register| wrote(register, pc + 1));
                }
            }
        }
        for start in starts[1..].iter_mut().filter(|start| **start != 0) {
            *start = line(*start as usize);
        }
        starts.iter().any(|&line| line > top)
    }

    /// Whether anything from the word `begin` up to `end` stands below a line.
    /// Seldom does anything of the statement so far.
    fn goes_below(&self, begin: u32, end: usize, line: u32) -> bool {
        let known = begin >= self.since && self.ir.foreign.is_empty();
        !(known && self.more.last <= line) && Lines::of(self.ir.lines, begin as usize..end).last > line
    }

    /// The register behind the last one that open results start in.
    fn end_of_open(&self, id: OpId) -> usize {
        let producer = self.ir.packs[self.ir.op(id).consumes.index()].producer;
        usize::from(Word::from(self.ir.word(producer)).a) + 1
    }

    /// Notes the arguments of the call built last that start lines of their own.
    pub(super) fn argument_lines(&mut self, id: OpId) {
        let ir = self.ir;
        if ir.lines.is_empty() {
            return;
        }
        let op = ir.op(id);
        let method = op.code == LOP_NAMECALL;
        let pc = op.pc.index() + 2 * usize::from(method);
        let Word { a, b, .. } = ir.code[pc];
        let base = usize::from(a);
        // What is called stands in its register; an object may be a variable.
        let called = ir.operands(id)[0];
        let begin = if ir.value(called).reg == Reg(a) { behind(ir, called) } else { self.since };
        let end = if b == 0 { self.end_of_open(id) } else { base + usize::from(b) };
        let first = base + 1 + usize::from(method);
        let line = ir.lines[pc];
        // The function of a builtin is loaded behind the arguments.
        let before = ir.value(called).reg == Reg(a) && op.builtin.is_none();
        if end > first
            && (!before || self.goes_below(begin, pc, line))
            && self.operands_on_lines(id, begin, first, end - first, line, line)
        {
            for index in 0..end - first {
                match self.work.starts[index] {
                    0 => {}
                    line => self.tree.part(index as u32, line),
                }
            }
        }
        // The object of a chain is called in its own register.
        if method && before && begin != 0 && ir.lines[begin as usize - 1] < ir.lines[op.pc.index()] {
            self.tree.part(RECEIVER, ir.lines[op.pc.index()]);
        }
    }

    /// Whether the items a SETLIST takes start lines, not all of them that of
    /// the constructor `table`: then they are on [`Workspace::starts`]. `begin`:
    /// the word behind the constructor, or behind its SETLIST before this one.
    pub(super) fn item_lines(&mut self, id: OpId, table: OpId, begin: u32) -> bool {
        let ir = self.ir;
        if ir.lines.is_empty() {
            return false;
        }
        let Word { b: first, c: count, .. } = ir.word(id);
        let first = usize::from(first);
        let end = if count == 0 { self.end_of_open(id) } else { first + usize::from(count) - 1 };
        let top = ir.recorded(table);
        end > first
            && self.goes_below(begin, ir.op(id).pc.index(), top)
            && self.operands_on_lines(id, begin, first, end - first, ir.lines[begin as usize - 1], top)
    }
}
