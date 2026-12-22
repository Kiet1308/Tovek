//! Where the source had its labels. Luau sends a jump to a jump straight to
//! the end of the chain, and writes a `return` where it would jump to one. So
//! the exit of an inner loop may land behind the outer one, and the end of an
//! arm looks like a `return` in the middle of the function.
//!
//! A target changes only to a place from where empty jumps or an equal `return`
//! lead to the old one, so every choice made here is right for the program. The
//! lines and the shape of the code only decide which one the source had.

use super::{decode::*, operands::{Frame, operands}, *};

/// The words from the first of the body to the jump back.
#[derive(Clone, Copy)]
pub(super) struct Loop {
    pub head: u32,
    pub latch: u32,
    /// Behind the jump back: where a `break` goes.
    pub end: u32,
}

/// A jump forwards that is still in the air.
#[derive(Clone, Copy)]
pub(super) struct Over {
    op: OpId,
    target: u32,
}

/// A test that jumps to a `return`, or a `return` that may stand for a jump:
/// both wait for the next one that gives the same registers.
#[derive(Clone, Copy)]
pub(super) struct Waiting {
    op: OpId,
    /// As [`Block::lands`].
    given: u32,
    /// A `return`: how many operations before it act, and the jump that passes
    /// it closest above, the test of its arm.
    acts: u32,
    test: OpId,
    /// Something was sent through it, so it was a jump.
    certain: bool,
}

/// How large the rest of a function can be for an `else` around it, where no
/// line tells: the sources write one around three statements, and return early
/// before four.
const SHORT: u32 = 3;

impl Builder<'_, '_> {
    /// What a `return` gives, as [`Block::lands`] has it.
    pub(super) fn given(&self, id: OpId) -> u32 {
        let word = Word::from(self.ir.word(id));
        if word.b == 1 { END } else { END | u32::from(word.a) << 8 | u32::from(word.b ^ 1) }
    }

    /// The first operation from a word on that does something.
    fn first(&self, pc: u32) -> OpId {
        let mut id = self.ir.by_pc[pc as usize];
        while self.ir.op(id).form == Form::Dead && id.index() + 1 < self.ir.ops.len() {
            id.0 += 1;
        }
        id
    }

    /// Where control goes on from a word: another one, or a kind of `return`.
    fn lands(&self, mut pc: u32) -> u32 {
        loop {
            // The last loop may never end.
            if pc as usize == self.ir.code.len() {
                return NOWHERE;
            }
            let id = self.first(pc);
            let target = self.work.exits[id.index()];
            match self.ir.op(id).code {
                LOP_JUMP if target > pc => pc = target,
                LOP_RETURN => return self.given(id),
                _ => return self.ir.op(id).pc.0,
            }
        }
    }

    fn same(&self, a: u32, b: u32) -> bool {
        a == b || self.lands(a) == self.lands(b)
    }

    /// Undo it all, then mark where blocks start.
    pub(super) fn unthread(&mut self) -> Result<(), Fault> {
        self.leave_loops()?;
        if self.program.threads && self.work.jumps.len() > 1 {
            self.join_returns();
        }
        let work = &mut *self.work;
        work.lead.fill(false);
        for jump in &work.jumps {
            let op = self.ir.op(jump.op);
            work.lead[op.end.index()] = true;
            if work.exits[jump.op.index()] != NOWHERE {
                work.lead[work.exits[jump.op.index()] as usize] = true;
            }
            if op.form == Form::Step {
                work.lead[op.pc.index()] = true;
            }
        }
        Ok(())
    }

    /// A jump out of a loop goes behind it, if control gets from there to where
    /// it goes now.
    fn leave_loops(&mut self) -> Result<(), Fault> {
        if self.work.loops.is_empty() {
            return Ok(());
        }
        self.work.loops.sort_unstable_by_key(|lasting| (lasting.head, std::cmp::Reverse(lasting.latch)));
        let mut around = std::mem::take(&mut self.work.around);
        around.clear();
        let mut next = 0;
        for at in 0..self.work.jumps.len() {
            let id = self.work.jumps[at].op;
            let op = *self.ir.op(id);
            let target = self.work.exits[id.index()];
            while let Some(lasting) = self.work.loops.get(next).filter(|lasting| lasting.head <= op.pc.0) {
                around.push(*lasting);
                next += 1;
            }
            while around.last().is_some_and(|lasting| lasting.latch < op.pc.0) {
                around.pop();
            }
            match op.form {
                Form::For { step, numeric, .. } => {
                    let end = self.ir.op(step).end.0;
                    if numeric && !self.same(target, end) {
                        return Err(op.pc.fault("a loop that is skipped to another place"));
                    }
                    self.work.exits[id.index()] = end;
                }
                Form::Step if op.code != LOP_JUMPBACK => {
                    // Its body is behind the header, which closed it.
                    let head = around.last().expect("its own loop").head;
                    if !self.same(target, head) {
                        return Err(op.pc.fault("a loop that goes on at another place"));
                    }
                    self.work.exits[id.index()] = head;
                }
                Form::Plain if target != NOWHERE => {
                    for lasting in around.iter().rev() {
                        if (lasting.head..=lasting.latch).contains(&target) {
                            break;
                        }
                        if self.same(target, lasting.end) {
                            self.work.exits[id.index()] = lasting.end;
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        self.work.around = around;
        Ok(())
    }

    /// One walk over the jumps. A test at the end of an arm jumps to the
    /// `return` the arm ends with, and that `return` was a jump if the source
    /// did not write it.
    fn join_returns(&mut self) {
        // Nothing to do unless two give the same.
        let mut given = std::mem::take(&mut self.work.todo);
        given.clear();
        given.extend(self.work.jumps.iter().filter(|jump| self.ir.op(jump.op).code == LOP_RETURN).map(|jump| self.given(jump.op)));
        given.sort_unstable();
        let mut twice = given.windows(2).filter(|pair| pair[0] == pair[1]).map(|pair| pair[0]);
        let (some, values) = (twice.next(), twice.any(|given| given != END));
        self.work.todo = given;
        let Some(some) = some else { return };
        self.work.variable.clear();
        if values || some != END {
            self.find_variables();
        }
        let (mut over, mut waiting) = (std::mem::take(&mut self.work.over), std::mem::take(&mut self.work.waiting));
        over.clear();
        waiting.clear();
        for at in 0..self.work.jumps.len() {
            let Jump { op: id, acts } = self.work.jumps[at];
            let op = *self.ir.op(id);
            let target = self.work.exits[id.index()];
            while over.last().is_some_and(|jump: &Over| jump.target <= op.pc.0) {
                over.pop();
            }
            if op.code != LOP_RETURN {
                if op.form == Form::Step || target == NOWHERE || target <= op.pc.0 {
                    continue;
                }
                let landed = self.first(target);
                if self.ir.op(landed).code == LOP_RETURN {
                    // Behind a loop it was sent to on purpose.
                    if op.code != LOP_JUMP && !self.ends_loop(target) {
                        let given = self.given(landed);
                        waiting.push(Waiting { op: id, given, acts, test: OpId::NONE, certain: false });
                    }
                } else {
                    over.push(Over { op: id, target });
                }
                continue;
            }
            let given = self.given(id);
            if given & 0xff == 1 && given != END {
                // All values of a pack: no jump gets here with them.
                continue;
            }
            // Those no jump passes from between.
            let passing = over.last().map_or(OpId::NONE, |jump| jump.op);
            let closed = |waiting: &[Waiting], index: usize| {
                index > 0 && (!passing.known() || waiting[index - 1].op > passing)
            };
            // The first test that hands on the value it tests: from there on
            // it is one expression.
            let mut chained = OpId::NONE;
            let mut index = waiting.len();
            while given != END && closed(&waiting, index) {
                index -= 1;
                if waiting[index].given == given && self.hands_on(waiting[index].op, id) {
                    chained = waiting[index].op;
                }
            }
            let mut certain = false;
            let mut index = waiting.len();
            while closed(&waiting, index) {
                index -= 1;
                if waiting[index].given != given {
                    continue;
                }
                let earlier = waiting.remove(index);
                if self.ir.op(earlier.op).code != LOP_RETURN {
                    // One above is the whole `else` of the test.
                    let landed = self.first(self.work.exits[earlier.op.index()]);
                    if landed > id && landed != self.first(op.end.0) {
                        self.work.exits[earlier.op.index()] = op.pc.0;
                        certain = true;
                    }
                } else if chained < earlier.op || self.stood_for_jump(earlier, id, acts) {
                    self.ir.ops[earlier.op.index()].code = LOP_JUMP;
                    self.work.exits[earlier.op.index()] = op.pc.0;
                }
            }
            if op.end.index() < self.ir.code.len() {
                waiting.push(Waiting { op: id, given, acts, test: passing, certain });
            }
        }
        (self.work.over, self.work.waiting) = (over, waiting);
    }

    /// Whether a test jumps right to a `return` of the value it tests, or of
    /// the boolean loaded above it.
    fn hands_on(&self, test: OpId, last: OpId) -> bool {
        let ir = &self.ir;
        let given = Word::from(ir.word(last));
        let op = ir.op(test);
        given.b == 2
            && op.code != LOP_RETURN
            && self.work.exits[test.index()] == ir.op(last).pc.0
            && match op.code {
                LOP_JUMPIF | LOP_JUMPIFNOT => Word::from(ir.word(test)).a == given.a,
                _ => test.0 > 0 && matches!(ir.word(OpId(test.0 - 1)),
                    Instruction::BC { op_code: LOP_LOADB, a, c: 0, .. } if a == given.a),
            }
    }

    fn ends_loop(&self, pc: u32) -> bool {
        pc != 0 && self.ir.op(self.ir.by_pc[pc as usize - 1]).form == Form::Step
    }

    /// Whether the compiler wrote the `return` instead of a jump to `last`, the
    /// next one that gives the same and that nothing between them passes.
    fn stood_for_jump(&self, Waiting { op: id, given, acts, test, certain }: Waiting, last: OpId, reached: u32) -> bool {
        if certain {
            return true;
        }
        // Behind a `return` at the end of its block nothing is left to skip.
        if !test.known() {
            return false;
        }
        let ir = &self.ir;
        let line = |id: OpId| ir.line(id);
        let mut before = OpId(id.0 - 1);
        while ir.op(before).form == Form::Dead && before.0 > 0 {
            before.0 -= 1;
        }
        // Alone in its arm: `if c then return end`.
        let alone = self.work.exits[before.index()] != NOWHERE && ir.op(before).form != Form::Step;
        let after = self.first(ir.op(id).end.0);
        if given != END {
            // `return a and x or b`: the operands meet at the `return`.
            let together = line(id) != 0 && line(id) == line(last) && line(test) == line(id);
            if together && !alone {
                return true;
            }
            // Else it takes a variable that was there before.
            if !self.work.variable[id.index()] {
                return false;
            }
        }
        if alone || ir.op(before).code == LOP_CLOSEUPVALS {
            return false;
        }
        if line(id) != 0 {
            // A jump has the line of the statement before it.
            line(id) == line(before) && (line(test) != line(id) || line(after) == line(id))
        } else {
            reached - acts <= SHORT
        }
    }

    /// Which operations return variables that were there before the block they
    /// end: the register held something nobody had read yet, or something reads
    /// it behind the `return` before it is written again. The register of a
    /// value only computed to be returned is new.
    fn find_variables(&mut self) {
        let mut touch = Touch { registers: std::mem::take(&mut self.work.touched), block: 1, at: OpId(0), found: std::mem::take(&mut self.work.variable) };
        touch.registers.clear();
        touch.registers.resize(256, Touched::default());
        touch.registers[..usize::from(self.function.num_parameters)].fill(Touched { block: 0, written: true, ..Touched::default() });
        touch.found.resize(self.ir.ops.len(), false);
        for (at, op) in self.ir.ops.iter().enumerate() {
            if self.work.lead[op.pc.index()] {
                touch.block += 1;
            }
            touch.at = OpId(at as u32);
            let word = Word::from(self.ir.word(touch.at));
            operands(self.ir.code, op, word.a, &mut touch);
            if op.code == LOP_RETURN && word.b > 1 {
                touch.leave(word.a, word.b - 1);
            }
            if self.work.exits[at] != NOWHERE || op.code == LOP_RETURN {
                touch.block += 1;
            }
        }
        (self.work.touched, self.work.variable) = (touch.registers, touch.found);
    }
}

/// How a register was used last.
#[derive(Clone, Copy, Default)]
pub(super) struct Touched {
    /// The straight line that did it.
    block: u32,
    written: bool,
    /// Whether this line began with a value in it that was still to be read, or
    /// read one.
    variable: bool,
    /// The `return` that waits to hear what comes next.
    waits: Option<OpId>,
}

struct Touch {
    registers: Vec<Touched>,
    block: u32,
    at: OpId,
    found: Vec<bool>,
}

impl Touch {
    fn touch(&mut self, reg: u8, written: bool) {
        let register = &mut self.registers[usize::from(reg)];
        if register.block != self.block {
            register.variable = !written || register.written;
            register.block = self.block;
        }
        register.written = written;
        if let Some(waits) = register.waits.take() {
            self.found[waits.index()] = !written;
        }
    }

    fn leave(&mut self, first: u8, count: u8) {
        let mut new = (first..first + count).filter(|&reg| !self.registers[usize::from(reg)].variable);
        match (new.next(), new.next()) {
            (None, _) => self.found[self.at.index()] = true,
            (Some(reg), None) => self.registers[usize::from(reg)].waits = Some(self.at),
            _ => {}
        }
    }
}

impl Frame for Touch {
    fn read(&mut self, reg: u8) {
        self.touch(reg, false);
    }

    fn write(&mut self, reg: u8) {
        self.touch(reg, true);
    }
}
