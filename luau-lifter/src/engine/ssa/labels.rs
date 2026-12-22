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
    /// A `return`: how many operations before it act, the jump that passes it
    /// closest above, the test of its arm, and where a `break` would go.
    acts: u32,
    test: OpId,
    exit: u32,
    stood: Stood,
}

/// Whether a `return` stood for a jump.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stood {
    No,
    /// If another arm that goes to the same place did.
    Perhaps,
    /// It reads better so, which says nothing of the others.
    Alone,
    Yes,
}

/// How much may stand in an `else` where no line tells whether the source had
/// one. The sources write it around three statements more often than not, and
/// around more if several arms end alike. Before a long rest they return.
const SHORT: u32 = 3;
const LONG: u32 = 20;
const ARMS: u32 = 3;
/// So many operations are a statement or two.
const FEW: u32 = 12;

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

    pub(super) fn unthread(&mut self) -> Result<(), Fault> {
        let mut moved = !self.work.loops.is_empty() && self.leave_loops()?;
        if self.program.threads && self.work.jumps.len() > 1 {
            moved |= self.join_returns();
        }
        if moved {
            // Blocks start at other places than the jumps said.
            self.work.lead.fill(false);
            for at in 0..self.work.jumps.len() {
                let id = self.work.jumps[at].op;
                let op = *self.ir.op(id);
                self.work.lead[op.end.index()] = true;
                if op.form == Form::Step {
                    let start = self.step_start(id);
                    self.work.lead[start] = true;
                }
                if self.work.exits[id.index()] != NOWHERE {
                    self.work.lead[self.work.exits[id.index()] as usize] = true;
                }
            }
        }
        Ok(())
    }

    /// Send a jump to another place that comes to the same. Whether it moved.
    fn send(&mut self, id: OpId, target: u32) -> bool {
        std::mem::replace(&mut self.work.exits[id.index()], target) != target
    }

    /// A jump out of a loop goes behind it, if control gets from there to where
    /// it goes now.
    fn leave_loops(&mut self) -> Result<bool, Fault> {
        self.work.loops.sort_unstable_by_key(|lasting| (lasting.head, std::cmp::Reverse(lasting.latch)));
        let mut around = std::mem::take(&mut self.work.around);
        around.clear();
        let mut next = 0;
        let mut moved = false;
        for at in 0..self.work.jumps.len() {
            let id = self.work.jumps[at].op;
            let op = *self.ir.op(id);
            let target = self.work.exits[id.index()];
            self.go_on(&mut around, &mut next, op.pc.0);
            match op.form {
                Form::For { step, numeric, .. } => {
                    let end = self.ir.op(step).end.0;
                    if numeric && !self.same(target, end) {
                        return Err(op.pc.fault("a loop that is skipped to another place"));
                    }
                    // A generic one jumps to its step, where a block starts too.
                    moved |= self.send(id, end) && numeric;
                }
                Form::Step if op.code != LOP_JUMPBACK => {
                    // Its body is behind the header, which closed it.
                    let head = around.last().expect("its own loop").head;
                    if !self.same(target, head) {
                        return Err(op.pc.fault("a loop that goes on at another place"));
                    }
                    moved |= self.send(id, head);
                }
                Form::Plain if target != NOWHERE => {
                    for lasting in around.iter().rev() {
                        if (lasting.head..=lasting.latch).contains(&target) {
                            break;
                        }
                        if self.same(target, lasting.end) {
                            moved |= self.send(id, lasting.end);
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        self.work.around = around;
        Ok(moved)
    }

    /// Keep the loops around a word on a stack, going down the code.
    fn go_on(&self, around: &mut Vec<Loop>, next: &mut usize, pc: u32) {
        while let Some(lasting) = self.work.loops.get(*next).filter(|lasting| lasting.head <= pc) {
            around.push(*lasting);
            *next += 1;
        }
        while around.last().is_some_and(|lasting| lasting.latch < pc) {
            around.pop();
        }
    }

    /// One walk over the jumps. A test at the end of an arm jumps to the
    /// `return` the arm ends with, and that `return` was a jump if the source
    /// did not write it.
    fn join_returns(&mut self) -> bool {
        // Nothing to do unless two give the same.
        let mut given = std::mem::take(&mut self.work.todo);
        given.clear();
        let returns = self.work.jumps.iter().filter(|jump| self.ir.op(jump.op).code == LOP_RETURN);
        given.extend(returns.map(|jump| self.given(jump.op)));
        given.sort_unstable();
        let mut twice = given.windows(2).filter(|pair| pair[0] == pair[1]).map(|pair| pair[0]);
        let (some, values) = (twice.next(), twice.any(|given| given != END));
        self.work.todo = given;
        let Some(some) = some else { return false };
        self.work.variable.clear();
        if values || some != END {
            self.find_variables();
        }
        let (mut over, mut waiting) = (std::mem::take(&mut self.work.over), std::mem::take(&mut self.work.waiting));
        over.clear();
        waiting.clear();
        let mut around = std::mem::take(&mut self.work.around);
        around.clear();
        let mut next = 0;
        let mut moved = false;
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
                        waiting.push(Waiting { op: id, given, acts, test: OpId::NONE, exit: NOWHERE, stood: Stood::No });
                    }
                } else {
                    over.push(Over { op: id, target });
                }
                continue;
            }
            let given = self.given(id);
            if given & 0xff == 1 {
                // All values of a pack: no jump gets here with them.
                continue;
            }
            // Those no jump passes from between.
            let passing = over.last().map_or(OpId::NONE, |jump| jump.op);
            let start = if passing.known() { waiting.partition_point(|earlier| earlier.op <= passing) } else { 0 };
            // The first test that hands on the value it tests: from there on
            // it is one expression.
            let mut chained = OpId::NONE;
            let mut arms = 0;
            let mut sure = false;
            let mut written = false;
            // Nothing above a loop jumps into it.
            self.go_on(&mut around, &mut next, op.pc.0);
            let inside = around.last().map_or(OpId(0), |lasting| self.ir.by_pc[lasting.head as usize]);
            for earlier in waiting[start..].iter_mut().filter(|earlier| earlier.given == given && earlier.op >= inside) {
                if self.ir.op(earlier.op).code == LOP_RETURN {
                    if earlier.stood != Stood::Yes {
                        earlier.stood = self.stood_for_jump(earlier, id, acts);
                    }
                    arms += u32::from(earlier.stood != Stood::No);
                    sure |= earlier.stood == Stood::Yes;
                } else {
                    written |= self.raw_target(earlier.op) == op.pc.0;
                    if !chained.known() && self.hands_on(earlier.op, id) {
                        chained = earlier.op;
                    }
                }
            }
            sure |= arms >= ARMS;
            let mut stood = if written { Stood::No } else { Stood::Perhaps };
            let mut left = start;
            for index in start..waiting.len() {
                let earlier = waiting[index];
                if earlier.given != given || earlier.op < inside {
                    waiting[left] = earlier;
                    left += 1;
                    continue;
                }
                if self.ir.op(earlier.op).code != LOP_RETURN {
                    // One above is the whole `else` of the test.
                    let landed = self.first(self.work.exits[earlier.op.index()]);
                    if landed > id && landed != self.first(op.end.0) {
                        moved |= self.send(earlier.op, op.pc.0);
                        stood = Stood::Yes;
                    }
                } else if chained < earlier.op || matches!(earlier.stood, Stood::Yes | Stood::Alone) || sure && earlier.stood == Stood::Perhaps {
                    self.ir.ops[earlier.op.index()].code = LOP_JUMP;
                    moved |= self.send(earlier.op, op.pc.0);
                }
            }
            waiting.truncate(left);
            if op.end.index() < self.ir.code.len() {
                let exit = around.last().map_or(NOWHERE, |lasting| lasting.end);
                waiting.push(Waiting { op: id, given, acts, test: passing, exit, stood });
            }
        }
        (self.work.over, self.work.waiting, self.work.around) = (over, waiting, around);
        moved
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

    /// The word a test jumps to in the bytecode.
    fn raw_target(&self, id: OpId) -> u32 {
        let op = self.ir.op(id);
        let word = Word::from(self.ir.word(id));
        let offset = if op.code == LOP_LOADB { i32::from(word.c) } else { word.d };
        (op.pc.0 + 1).wrapping_add_signed(offset)
    }

    /// Whether the compiler wrote the `return` instead of a jump to `last`, the
    /// next one that gives the same and that nothing between them passes.
    fn stood_for_jump(&self, waiting: &Waiting, last: OpId, reached: u32) -> Stood {
        let Waiting { op: id, given, acts, test, exit, stood } = *waiting;
        // With a label at it, it was a `return` before jumps were sent on. And
        // at the end of the outermost block nothing is left to skip.
        if stood == Stood::No || !test.known() {
            return Stood::No;
        }
        let ir = &self.ir;
        let line = |id: OpId| ir.line(id);
        let above = |mut id: OpId| {
            id.0 -= 1;
            while ir.op(id).form == Form::Dead && id.0 > 0 {
                id.0 -= 1;
            }
            id
        };
        let before = above(id);
        let alone = self.work.exits[before.index()] != NOWHERE && ir.op(before).form != Form::Step;
        // Behind the loop around it nothing is left but `last`. Who stores a
        // variable and leaves says `break`, and who does nothing else in an
        // `else` too. For `if c then break end` the test itself would jump.
        let leaves = if given == END { alone && ir.op(before).code == LOP_JUMP } else { self.work.variable[id.index()] };
        if leaves && exit != NOWHERE && self.first(exit) == last {
            return Stood::Yes;
        }
        // Alone in its arm: `if c then return end`.
        if alone {
            return Stood::No;
        }
        if given != END {
            // `return a and x or b`: the operands meet at the `return`. So do
            // those of `local v = a and x or b` with the `return` below.
            let made = above(last);
            let one = line(id) == line(last) && Word::from(ir.word(id)).b == 2;
            let meets = one || line(id) != line(last) && made > id && line(id) == line(made);
            if line(id) != 0 && line(id) == line(test) && meets {
                return Stood::Yes;
            }
            // `return a, if c then x else y`: all but the last stands above.
            if line(id) != 0 && line(id) == line(test) && line(id) == line(last) && self.makes_last(test, id) {
                return Stood::Yes;
            }
            // Else it takes a variable that was there before, and `last` gives
            // no value it computes itself: such a `return` has the line of that.
            let computes = made > id
                && line(made) == line(last)
                && line(last) != 0
                && line(last) != line(id)
                && !self.work.variable[last.index()]
                && Word::from(ir.word(made)).a == Word::from(ir.word(last)).a;
            if !self.work.variable[id.index()] || computes {
                return Stood::No;
            }
        }
        // Without itself.
        let rest = reached - acts - 1;
        if ir.op(before).code == LOP_CLOSEUPVALS {
            Stood::No
        } else if line(id) != 0 && matches!(ir.op(before).form, Form::Restored(_)) {
            // Behind a copied function the line is one of that. An `elseif`
            // starts with its test, on one line.
            let next = self.first(ir.op(id).end.0);
            let test = (next.index()..last.index()).find(|&at| self.work.exits[at] != NOWHERE);
            if last.0 - id.0 <= FEW {
                Stood::Alone
            } else if test.is_some_and(|test| line(OpId(test as u32)) == line(next)) {
                Stood::Perhaps
            } else {
                Stood::No
            }
        } else if line(id) == 0 {
            match rest {
                ..=SHORT => Stood::Yes,
                ..=LONG => Stood::Perhaps,
                _ => Stood::No,
            }
        } else if line(id) != line(before) {
            // A jump has the line of the statement before it.
            Stood::No
        } else if line(test) == line(id) && line(self.first(ir.op(id).end.0)) != line(id) {
            // An arm on the line of its test may end in a `return`.
            Stood::Perhaps
        } else {
            Stood::Yes
        }
    }

    /// Whether an arm only computes the last of the values it returns.
    fn makes_last(&self, test: OpId, id: OpId) -> bool {
        let word = Word::from(self.ir.word(id));
        let from = test.index() + 1;
        let mut lowest = Lowest(u8::MAX);
        if id.index() - from > LONG as usize {
            return false;
        }
        for op in &self.ir.ops[from..id.index()] {
            operands(self.ir.code, op, word.a, &mut lowest);
        }
        word.b > 2 && lowest.0 == word.a + word.b - 2
    }

    /// Which operations return variables that were there before the block they
    /// end: the register held something nobody had read yet, or something reads
    /// it behind the `return` before it is written again. The register of a
    /// value only computed to be returned is new.
    fn find_variables(&mut self) {
        let mut touch = Touch {
            registers: std::mem::take(&mut self.work.touched),
            block: 1,
            at: OpId(0),
            found: std::mem::take(&mut self.work.variable),
        };
        touch.registers.clear();
        touch.registers.resize(256, Touched::default());
        let parameter = Touched { written: true, ..Touched::default() };
        touch.registers[..usize::from(self.function.num_parameters)].fill(parameter);
        touch.found.resize(self.ir.ops.len(), false);
        for (at, op) in self.ir.ops.iter().enumerate() {
            if self.work.lead[op.pc.index()] {
                touch.block += 1;
            }
            touch.at = OpId(at as u32);
            let word = Word::from(self.ir.word(touch.at));
            operands(self.ir.code, op, word.a, &mut touch);
            if let Form::Restored(call) = op.form {
                self.ir.restored[call as usize].results.iter().for_each(|reg| touch.write(reg.0));
            }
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

/// The first register that is written.
struct Lowest(u8);

impl Frame for Lowest {
    fn read(&mut self, _: u8) {}

    fn write(&mut self, reg: u8) {
        self.0 = self.0.min(reg);
    }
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
        let returned = &mut self.registers[usize::from(first)..][..usize::from(count)];
        let mut new = returned.iter_mut().filter(|register| !register.variable);
        match (new.next(), new.next()) {
            (None, _) => self.found[self.at.index()] = true,
            (Some(register), None) => register.waits = Some(self.at),
            _ => {}
        }
        // What follows comes from above this line.
        returned.iter_mut().for_each(|register| register.written = register.variable);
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
