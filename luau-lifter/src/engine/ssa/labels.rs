//! Where the source had its labels. Luau sends a jump to a jump straight to
//! the end of the chain, and writes a `return` where it would jump to one. So
//! the exit of an inner loop may land behind the outer one, and the end of an
//! arm looks like a `return` in the middle of the function.
//!
//! A target changes only to a place from where empty jumps or an equal `return`
//! lead to the old one, so every choice made here is right for the program. The
//! lines and the shape of the code only decide which one the source had.

use super::{decode::*, operands::{Frame, operands}, *};
use crate::engine::program::is_trampoline;

/// An operation that moves control: the last of its block.
#[derive(Clone, Copy)]
pub(super) struct Jump {
    pub pc: u32,
    /// The word behind it.
    pub end: u32,
    /// Where it goes, or [`NOWHERE`].
    pub target: u32,
    /// As [`Op::code`] and [`Op::form`] have it. The step of a header is not
    /// known by its number yet.
    pub code: OpCode,
    pub form: Form,
    /// Of the header of a `for` the step, and of the step the header, by their
    /// places in the list.
    pub other: u32,
}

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
    pc: u32,
    target: u32,
}

/// A test that jumps to a `return`, or a `return` that may stand for a jump:
/// both wait for the next one that gives the same registers.
#[derive(Clone, Copy)]
pub(super) struct Waiting {
    pc: u32,
    /// Its place among the jumps.
    at: u32,
    /// As [`Block::lands`].
    given: u32,
    /// A `return`: the jump that passes it closest above, the test of its arm,
    /// and where a `break` would go.
    test: u32,
    exit: u32,
    /// The end of the innermost `for` that makes what it gives: a variable from
    /// outside has a register below its own.
    bound: u32,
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
    /// All jumps of the function, the loops they make, and where blocks begin:
    /// at a target, behind a jump and at the step of a loop.
    pub(super) fn jumps(&mut self) -> Result<(), Fault> {
        let code = self.ir.code;
        let work = &mut *self.work;
        work.jumps.clear();
        work.loops.clear();
        work.headers.clear();
        work.lead.clear();
        work.lead.resize(code.len() / 64 + 1, 0);
        let mut copies = self.ir.restored.iter().peekable();
        for &program::Jump { pc, target } in self.program.jumps(self.ir.proto()) {
            // Those of a copy go with it.
            while copies.next_if(|copy| copy.end.0 <= pc).is_some() {}
            if copies.peek().is_some_and(|copy| copy.start.0 <= pc) {
                continue;
            }
            let word = code[pc as usize];
            let end = pc + 1 + u32::from(word.code.has_aux());
            if target != NOWHERE && target as usize >= code.len() {
                return Err(Pc(pc).fault("a jump out of the function"));
            }
            let at = work.jumps.len() as u32;
            let mut jump = Jump { pc, end, target, code: word.code, form: Form::Plain, other: 0 };
            match word.code {
                LOP_JUMPX => jump.code = LOP_JUMP,
                LOP_JUMPBACK if target <= pc => {
                    jump.form = Form::Step;
                    work.loops.push(Loop { head: target, latch: pc, end });
                }
                // The body starts with a jump this one was sent after: nothing
                // gets here.
                LOP_JUMPBACK => jump.code = LOP_JUMP,
                LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => {
                    let numeric = word.code == LOP_FORNPREP;
                    jump.form = Form::For { step: OpId::NONE, numeric, count: 1 };
                    work.headers.push(at);
                }
                // A `for` ends with its step. Both jump into each other, so they
                // are one loop whatever the compiler sent the jumps after.
                LOP_FORNLOOP | LOP_FORGLOOP => {
                    let numeric = word.code == LOP_FORNLOOP;
                    let header = work.headers.pop().ok_or_else(|| Pc(pc).fault("the end of a loop without one"))?;
                    let head = &mut work.jumps[header as usize];
                    let Form::For { numeric: counts, .. } = head.form else { unreachable!("a header") };
                    let base = code[head.pc as usize].a;
                    if base != word.a || counts != numeric || !numeric && head.target != pc {
                        return Err(Pc(pc).fault("the end of another loop"));
                    }
                    let count = if numeric { 1 } else { word.aux as u8 };
                    if count == 0 || end as usize >= code.len() {
                        return Err(Pc(pc).fault("a loop without variables or an end"));
                    }
                    head.form = Form::For { step: OpId::NONE, numeric, count };
                    head.other = at;
                    (jump.form, jump.other) = (Form::Step, header);
                    work.loops.push(Loop { head: head.end, latch: pc, end });
                }
                _ => {}
            }
            work.jumps.push(jump);
        }
        if let Some(&open) = self.work.headers.last() {
            return Err(Pc(self.work.jumps[open as usize].pc).fault("a loop without an end"));
        }
        self.lead();
        Ok(())
    }

    /// Note where blocks begin.
    fn lead(&mut self) {
        let work = &mut *self.work;
        let mut set = |pc: u32| work.lead[pc as usize / 64] |= 1 << (pc % 64);
        for jump in &work.jumps {
            set(jump.end);
            if jump.target != NOWHERE {
                set(jump.target);
            }
            if jump.form == Form::Step {
                set(step_start(self.ir.code, jump.pc));
            }
        }
    }

    /// What a `return` gives, as [`Block::lands`] has it.
    pub(super) fn given(&self, pc: u32) -> u32 {
        let word = self.ir.code[pc as usize];
        if word.b == 1 { END } else { END | u32::from(word.a) << 8 | u32::from(word.b ^ 1) }
    }

    /// The first word from one on that does something, and the code there: a
    /// copy is a call.
    fn first(&self, mut pc: u32) -> (u32, OpCode) {
        let code = self.ir.code;
        loop {
            if self.region(pc).is_some() {
                return (pc, LOP_CALL);
            }
            // The last loop may never end.
            let Some(&word) = code.get(pc as usize) else { return (pc, LOP_NOP) };
            let words = match word.code {
                code if is_nothing(code) => 1 + u32::from(code.has_aux()),
                LOP_JUMP if is_trampoline(code, pc as usize + 1) => 2,
                code => return (pc, code),
            };
            if (pc + words) as usize >= code.len() {
                return (pc, LOP_NOP);
            }
            pc += words;
        }
    }

    /// Where control goes on from a word: another one, or a kind of `return`.
    fn lands(&self, mut pc: u32) -> u32 {
        let code = self.ir.code;
        loop {
            // The last loop may never end.
            if pc as usize == code.len() {
                return NOWHERE;
            }
            let (first, op) = self.first(pc);
            match op {
                LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK => {
                    let before = first as usize;
                    let word = code[before];
                    let target = if before > 0 && is_trampoline(code, before - 1) {
                        first.wrapping_add_signed(code[before - 1].d())
                    } else {
                        (first + 1).wrapping_add_signed(word.d())
                    };
                    if target <= pc {
                        return first;
                    }
                    pc = target;
                }
                LOP_RETURN => return self.given(first),
                _ => return first,
            }
        }
    }

    fn same(&self, a: u32, b: u32) -> bool {
        a == b || self.lands(a) == self.lands(b)
    }

    /// Whether nothing but the close of what the last turn of a `repeat` shared
    /// stands between its end and a place. A `break` above those variables goes
    /// past it, and nothing older has a register from there on.
    fn closes(&self, lasting: &Loop, target: u32) -> bool {
        let (at, code) = self.first(lasting.end);
        code == LOP_CLOSEUPVALS && self.same(target, at + 1) && {
            let low = self.ir.code[at as usize].a;
            let mut above = self.ir.code[..lasting.head as usize].iter().rev().take_while(|word| !(word.code == LOP_CLOSEUPVALS && word.a <= low));
            !above.any(|word| word.code == LOP_CAPTURE && word.a == 1 && word.b >= low)
        }
    }

    pub(super) fn unthread(&mut self) -> Result<(), Fault> {
        let mut moved = !self.work.loops.is_empty() && self.leave_loops()?;
        if self.program.threads && self.work.jumps.len() > 1 {
            moved |= self.join_returns();
        }
        if moved {
            // Blocks start at other places than the jumps said.
            self.work.lead.fill(0);
            self.lead();
        }
        Ok(())
    }

    /// Send a jump to another place that comes to the same. Whether it moved.
    fn send(&mut self, at: usize, target: u32) -> bool {
        std::mem::replace(&mut self.work.jumps[at].target, target) != target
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
            let Jump { pc, target, code, form, other, .. } = self.work.jumps[at];
            self.go_on(&mut around, &mut next, pc);
            match form {
                Form::For { numeric, .. } => {
                    let end = self.work.jumps[other as usize].end;
                    if numeric && !self.same(target, end) {
                        return Err(Pc(pc).fault("a loop that is skipped to another place"));
                    }
                    // A generic one jumps to its step, where a block starts too.
                    moved |= self.send(at, end) && numeric;
                }
                Form::Step if code != LOP_JUMPBACK => {
                    // Its body is behind the header, which closed it.
                    let head = around.last().expect("its own loop").head;
                    if !self.same(target, head) {
                        return Err(Pc(pc).fault("a loop that goes on at another place"));
                    }
                    moved |= self.send(at, head);
                }
                Form::Plain if target != NOWHERE => {
                    for lasting in around.iter().rev() {
                        if (lasting.head..=lasting.latch).contains(&target) {
                            break;
                        }
                        if self.same(target, lasting.end) || self.closes(lasting, target) {
                            moved |= self.send(at, lasting.end);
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
            // One that ended above it would stay below it on the stack.
            while around.last().is_some_and(|before| before.latch < lasting.head) {
                around.pop();
            }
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
        let returns = self.work.jumps.iter().filter(|jump| jump.code == LOP_RETURN);
        given.extend(returns.map(|jump| self.given(jump.pc)));
        given.sort_unstable();
        let mut twice = given.windows(2).filter(|pair| pair[0] == pair[1]).map(|pair| pair[0]);
        let (some, values) = (twice.next(), twice.any(|given| given != END));
        self.work.todo = given;
        let Some(some) = some else { return false };
        let values = values || some != END;
        self.work.variable.clear();
        let (mut over, mut waiting) = (std::mem::take(&mut self.work.over), std::mem::take(&mut self.work.waiting));
        over.clear();
        waiting.clear();
        let mut around = std::mem::take(&mut self.work.around);
        around.clear();
        let mut next = 0;
        let mut moved = false;
        for at in 0..self.work.jumps.len() {
            let Jump { pc, end, target, code, form, .. } = self.work.jumps[at];
            while over.last().is_some_and(|jump: &Over| jump.target <= pc) {
                over.pop();
            }
            if code != LOP_RETURN {
                if form == Form::Step || target == NOWHERE || target <= pc {
                    continue;
                }
                let landed = self.first(target);
                if landed.1 == LOP_RETURN {
                    // Behind a loop it was sent to on purpose.
                    if code != LOP_JUMP && !self.ends_loop(target) {
                        let given = self.given(landed.0);
                        waiting.push(Waiting { pc, at: at as u32, given, test: NOWHERE, exit: NOWHERE, bound: NOWHERE, stood: Stood::No });
                    }
                } else {
                    over.push(Over { pc, target });
                }
                continue;
            }
            let given = self.given(pc);
            let closes = |word: Word| word.code == LOP_CLOSEUPVALS && word.a <= self.ir.code[pc as usize].a;
            if given & 0xff == 1 || given != END && pc > 0 && closes(self.ir.code[pc as usize - 1]) {
                // All values of a pack, or some whose registers were just closed: no
                // jump gets here with them.
                continue;
            }
            // Those no jump passes from between.
            let mut passing = over.last().map_or(NOWHERE, |jump| jump.pc);
            let mut start = if passing != NOWHERE { waiting.partition_point(|earlier| earlier.pc <= passing) } else { 0 };
            // Right behind it stands another kind of `return`. The last test that
            // goes there does too, or if none does, the `return` that stood for
            // a jump: the arm that ends here is theirs, and of no test above.
            let (behind, op) = if (end as usize) < self.ir.code.len() { self.first(end) } else { (pc, LOP_NOP) };
            if op == LOP_RETURN && self.given(behind) != given {
                let other = self.given(behind);
                let target = |earlier: &Waiting| self.work.jumps[earlier.at as usize].target;
                let there = waiting.iter().enumerate().skip(start).filter(|(_, earlier)| earlier.given == other && target(earlier) >= end);
                if let Some((index, last)) = there.max_by_key(|(_, earlier)| target(earlier) != NOWHERE) {
                    (start, passing) = (index + 1, last.pc);
                }
            }
            // The first test that hands on the value it tests: from there on
            // it is one expression.
            let mut chained = NOWHERE;
            let mut arms = 0;
            let mut sure = false;
            let mut written = false;
            // Nothing above a loop jumps into it.
            self.go_on(&mut around, &mut next, pc);
            let inside = around.last().map_or(0, |lasting| lasting.head);
            for earlier in waiting[start..].iter_mut().filter(|earlier| earlier.given == given && earlier.pc >= inside) {
                let jump = self.work.jumps[earlier.at as usize];
                if jump.code == LOP_RETURN {
                    if earlier.stood != Stood::Yes {
                        earlier.stood = self.stood_for_jump(earlier, at);
                    }
                    arms += u32::from(earlier.stood != Stood::No);
                    sure |= earlier.stood == Stood::Yes;
                } else {
                    written |= self.written_target(&jump) == pc;
                    if chained == NOWHERE && self.hands_on(&jump, pc) {
                        chained = earlier.pc;
                    }
                }
            }
            sure |= arms >= ARMS;
            let mut stood = if written { Stood::No } else { Stood::Perhaps };
            let mut left = start;
            for index in start..waiting.len() {
                let earlier = waiting[index];
                if earlier.given != given || earlier.pc < inside {
                    waiting[left] = earlier;
                    left += 1;
                    continue;
                }
                let of = earlier.at as usize;
                if self.work.jumps[of].code != LOP_RETURN {
                    // One above is the whole `else` of the test.
                    let landed = self.first(self.work.jumps[of].target).0;
                    if landed > pc && landed != behind {
                        moved |= self.join(of, pc, values);
                        stood = Stood::Yes;
                    }
                } else if chained < earlier.pc || matches!(earlier.stood, Stood::Yes | Stood::Alone) || sure && earlier.stood == Stood::Perhaps {
                    moved |= self.join(of, pc, values);
                }
            }
            waiting.truncate(left);
            if (end as usize) < self.ir.code.len() {
                let exit = around.last().map_or(NOWHERE, |lasting| lasting.end);
                let of = self.ir.code[pc as usize];
                let makes = |lasting: &&Loop| {
                    let step = self.ir.code[lasting.latch as usize];
                    matches!(step.code, LOP_FORNLOOP | LOP_FORGLOOP) && step.a <= of.a
                };
                let made = if of.b > 1 { around.iter().rev().find(makes) } else { None };
                let bound = made.map_or(NOWHERE, |lasting| lasting.end);
                waiting.push(Waiting { pc, at: at as u32, given, test: passing, exit, bound, stood });
            }
        }
        (self.work.over, self.work.waiting, self.work.around) = (over, waiting, around);
        moved
    }

    /// Sends a jump, or a `return` that was one, to the `return` at `pc`. `asks`:
    /// somebody may ask for variables later, and the jumps as they were tell those.
    fn join(&mut self, at: usize, pc: u32, asks: bool) -> bool {
        if asks && self.work.variable.is_empty() {
            self.find_variables();
        }
        let code = &mut self.work.jumps[at].code;
        if *code == LOP_RETURN {
            *code = LOP_JUMP;
        }
        self.send(at, pc)
    }

    /// Whether a test jumps right to a `return` of the value it tests, or of
    /// the boolean loaded above it.
    fn hands_on(&self, test: &Jump, last: u32) -> bool {
        let word = |pc: u32| self.ir.code[pc as usize];
        let given = word(last);
        given.b == 2
            && test.target == last
            && match test.code {
                LOP_JUMPIF | LOP_JUMPIFNOT => word(test.pc).a == given.a,
                _ => test.pc > 0 && {
                    let above = word(self.previous(test.pc));
                    above.code == LOP_LOADB && above.a == given.a && above.c == 0
                },
            }
    }

    /// Whether the last trip of a loop ends above a word.
    fn ends_loop(&self, pc: u32) -> bool {
        pc > 0 && self.jump_at(self.previous(pc)).is_some_and(|at| self.work.jumps[at].form == Form::Step)
    }

    /// The word a test jumps to in the bytecode.
    fn written_target(&self, test: &Jump) -> u32 {
        let word = self.ir.code[test.pc as usize];
        let offset = if test.code == LOP_LOADB { i32::from(word.c) } else { word.d() };
        (test.pc + 1).wrapping_add_signed(offset)
    }

    /// Where the operation above one begins.
    fn previous(&self, pc: u32) -> u32 {
        let code = self.ir.code;
        let word = |pc: u32| code[pc as usize];
        let mut pc = pc - 1;
        if let Some(copy) = self.region(pc) {
            return self.ir.restored[copy as usize].start.0;
        }
        if pc > 0 && word(pc - 1).code.has_aux() {
            pc -= 1;
        }
        match word(pc).code {
            LOP_CAPTURE => {
                while word(pc).code == LOP_CAPTURE {
                    pc -= 1;
                }
                pc
            }
            LOP_CALL | LOP_CALLFB if pc >= 2 && matches!(word(pc - 2).code, LOP_NAMECALL | LOP_NAMECALLUDATA) => pc - 2,
            LOP_JUMPX if is_trampoline(code, pc as usize) => pc - 1,
            // A comparison and its two booleans.
            LOP_LOADB if pc >= 3 && word(pc - 3).code.has_aux() && comparison(word(pc - 3), code, pc as usize - 1).is_some()
                && self.jump_at(pc - 3).is_none() => pc - 3,
            _ => pc,
        }
    }

    /// The operation above one that does something, or the first.
    fn above(&self, mut pc: u32) -> u32 {
        loop {
            pc = self.previous(pc);
            if pc == 0 || self.first(pc).0 == pc {
                return pc;
            }
        }
    }

    /// The jump at a word, by its place in the list.
    fn jump_at(&self, pc: u32) -> Option<usize> {
        self.work.jumps.binary_search_by_key(&pc, |jump| jump.pc).ok()
    }

    /// Whether the compiler wrote the `return` instead of a jump to the one at
    /// `last` in the list, the next one that gives the same and that nothing
    /// between them passes.
    fn stood_for_jump(&mut self, waiting: &Waiting, last: usize) -> Stood {
        let Waiting { pc, at, given, test, exit, bound, stood } = *waiting;
        // With a label at it, it was a `return` before jumps were sent on. And
        // at the end of the outermost block nothing is left to skip.
        if stood == Stood::No || test == NOWHERE {
            return Stood::No;
        }
        let (code, lines) = (self.ir.code, self.ir.lines);
        let word = |pc: u32| code[pc as usize];
        let line = |pc: u32| lines.get(pc as usize).copied().unwrap_or(0);
        let end = pc + 1;
        let (at, to) = (at as usize, self.work.jumps[last].pc);
        // What a `for` makes ends with it, and no jump takes it along.
        if bound <= to {
            return Stood::No;
        }
        let before = self.above(pc);
        let copied = self.region(before).is_some();
        let jumped = if copied { None } else { self.jump_at(before).map(|at| self.work.jumps[at]) };
        let alone = jumped.is_some_and(|jump| jump.target != NOWHERE && jump.form != Form::Step);
        // Behind the loop around it nothing is left but `last`. Who stores a
        // variable and leaves says `break`, and who does nothing else in an
        // `else` too. For `if c then break end` the test itself would jump.
        let leaves = exit != NOWHERE && self.first(exit).0 == to;
        if leaves && if given == END { alone && jumped.is_some_and(|jump| jump.code == LOP_JUMP) } else { self.is_variable(at) } {
            return Stood::Yes;
        }
        // Alone in its arm: `if c then return end`.
        if alone {
            return Stood::No;
        }
        if given != END {
            // `return a and x or b`: the operands meet at the `return`. So do
            // those of `local v = a and x or b` with the `return` below.
            let made = self.above(to);
            let one = line(pc) == line(to) && word(pc).b == 2;
            let meets = one || line(pc) != line(to) && made > pc && line(pc) == line(made);
            if line(pc) != 0 && line(pc) == line(test) && meets {
                return Stood::Yes;
            }
            // `return a, if c then x else y`: all but the last stands above.
            if line(pc) != 0 && line(pc) == line(test) && line(pc) == line(to) && self.makes_last(test, pc) {
                return Stood::Yes;
            }
            // Else it takes a variable that was there before, and `last` gives
            // no value it computes itself: such a `return` has the line of that.
            let computes = made > pc
                && line(made) == line(to)
                && line(to) != 0
                && line(to) != line(pc)
                && word(made).a == word(to).a;
            // `return nil` at the end: nobody stores that for a `return` below.
            let nothing = made > pc && word(made).code == LOP_LOADNIL && word(made).a == word(to).a;
            if nothing || !self.is_variable(at) || computes && !self.is_variable(last) {
                return Stood::No;
            }
        }
        if !copied && word(before).code == LOP_CLOSEUPVALS {
            Stood::No
        } else if line(pc) != 0 && copied {
            // Behind a copied function the line is one of that. An `elseif`
            // starts with its test, on one line.
            let next = self.first(end).0;
            let test = self.work.jumps[at + 1..last].iter().find(|jump| jump.pc >= next && jump.target != NOWHERE);
            if self.count(end, to, |_| true) < FEW {
                Stood::Alone
            } else if test.is_some_and(|test| line(test.pc) == line(next)) {
                Stood::Perhaps
            } else {
                Stood::No
            }
        } else if line(pc) == 0 {
            match self.count(end, to, |op| self.acts(op)) {
                ..=SHORT => Stood::Yes,
                ..=LONG => Stood::Perhaps,
                _ => Stood::No,
            }
        } else if line(pc) != line(before) {
            // A jump has the line of the statement before it.
            Stood::No
        } else if line(test) == line(pc) && line(self.first(end).0) != line(pc) {
            // An arm on the line of its test may end in a `return`.
            Stood::Perhaps
        } else {
            Stood::Yes
        }
    }

    /// The operations from a word up to another one, in order.
    fn operations(&self, from: u32, to: u32) -> impl Iterator<Item = Op> {
        let (mut pc, mut fast) = (from, None);
        let mut next = self.work.jumps.partition_point(|jump| jump.pc < from);
        std::iter::from_fn(move || {
            if pc >= to {
                return None;
            }
            let op = if let Some(copy) = self.region(pc) {
                fast = None;
                self.call_of(copy)
            } else {
                let jump = self.work.jumps.get(next).filter(|jump| jump.pc == pc);
                next += usize::from(jump.is_some());
                self.decode(pc, jump, &mut fast)
            };
            pc = op.end.0;
            Some(op)
        })
    }

    /// How many operations between two words do something that `counts`; all
    /// above [`LONG`] are as many.
    fn count(&self, from: u32, to: u32, counts: impl Fn(&Op) -> bool) -> u32 {
        self.operations(from, to).filter(counts).take(LONG as usize + 1).count() as u32
    }

    /// Whether an operation is about a statement of the source, or a test.
    fn acts(&self, op: &Op) -> bool {
        let word = |pc: u32| self.ir.code[pc as usize];
        match op.form {
            Form::Restored(_) | Form::For { .. } => true,
            Form::Dead | Form::Step | Form::Boolean(_) => false,
            Form::Plain => match word(op.pc.0).code {
                LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETUDATAKS | LOP_SETTABLEN | LOP_SETGLOBAL | LOP_SETUPVAL
                | LOP_NEWCLASS | LOP_RETURN | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
                | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN
                | LOP_JUMPXEQKS => true,
                LOP_CALL | LOP_CALLFB => word(op.pc.0).c == 1,
                LOP_NAMECALL | LOP_NAMECALLUDATA => word(op.pc.0 + 2).c == 1,
                _ => false,
            },
        }
    }

    /// Whether an arm only computes the last of the values it returns.
    fn makes_last(&self, test: u32, pc: u32) -> bool {
        let word = self.ir.code[pc as usize];
        let mut lowest = Lowest(u8::MAX);
        let test = self.jump_at(test).expect("a jump");
        for (at, op) in self.operations(self.work.jumps[test].end, pc).enumerate() {
            if at as u32 >= LONG {
                return false;
            }
            operands(self.ir.code, &op, word.a, &mut lowest);
        }
        word.b > 2 && lowest.0 == word.a + word.b - 2
    }

    /// Whether a `return` gives a variable, by its place among the jumps. In most
    /// functions nobody asks.
    fn is_variable(&mut self, at: usize) -> bool {
        if self.work.variable.is_empty() {
            self.find_variables();
        }
        self.work.variable[at]
    }

    /// Which `return`s give variables that were there before the block they
    /// end: the register held something nobody had read yet, or something reads
    /// it behind the `return` before it is written again. The register of a
    /// value only computed to be returned is new, and a variable that is declared
    /// in the arm that returns it is one of that arm alone.
    fn find_variables(&mut self) {
        let mut touch = Touch {
            registers: std::mem::take(&mut self.work.touched),
            block: 1,
            at: 0,
            found: std::mem::take(&mut self.work.variable),
            tests: false,
            constant: None,
            here: Known { held: Registers::below(self.function.num_parameters), ..Known::default() },
            over: Vec::new(),
        };
        touch.registers.clear();
        touch.registers.resize(256, Touched::default());
        let parameter = Touched { written: true, ..Touched::default() };
        touch.registers[..usize::from(self.function.num_parameters)].fill(parameter);
        touch.found.resize(self.work.jumps.len(), false);
        for op in self.operations(0, self.ir.code.len() as u32) {
            if self.leads(op.pc.0) {
                touch.block += 1;
            }
            while let Some((_, known)) = touch.over.pop_if(|over| over.0 <= op.pc.0) {
                touch.here = known;
            }
            let word = self.ir.code[op.pc.index()];
            let jump = self.work.jumps.get(touch.at as usize).filter(|jump| jump.pc == op.pc.0);
            if matches!(op.code, LOP_CALL | LOP_NAMECALL) {
                // Its frame is all there is from there on.
                let below = Registers::below(word.a);
                touch.here = Known { held: touch.here.held.and(below), read: touch.here.read.and(below), own: touch.here.own.and(below) };
            }
            touch.tests = matches!(op.code, LOP_JUMPIF | LOP_JUMPIFNOT);
            operands(self.ir.code, &op, word.a, &mut touch);
            // No variable has the constant of a comparison.
            if let Some(reg) = touch.constant.filter(|&reg| asks::TWO.has(word.code) && u32::from(reg) == word.aux) {
                touch.here.held.set(reg, false);
            }
            touch.constant = matches!(op.code, LOP_LOADN | LOP_LOADK).then_some(word.a);
            if let Some(jump) = jump {
                touch.leap(jump);
            }
            if let Form::Restored(call) = op.form {
                self.ir.restored[call as usize].results.iter().for_each(|reg| touch.write(reg.0));
            }
            if jump.is_some() {
                if op.code == LOP_RETURN && word.b > 1 {
                    touch.leave(word.a, word.b - 1);
                }
                touch.at += 1;
                touch.block += 1;
            }
        }
        (self.work.touched, self.work.variable) = (touch.registers, touch.found);
    }
}

/// Where the block of a step begins: at the longer jump it was given, which is
/// where a `continue` goes.
pub(super) fn step_start(code: &[Word], pc: u32) -> u32 {
    if pc > 0 && is_trampoline(code, pc as usize - 1) { pc - 2 } else { pc }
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
    /// The `return` that waits to hear what comes next, by its place among the
    /// jumps.
    waits: Option<u32>,
}

/// The first register that is written.
struct Lowest(u8);

impl Frame for Lowest {
    fn read(&mut self, _: u8) {}

    fn write(&mut self, reg: u8) {
        self.0 = self.0.min(reg);
    }
}

#[derive(Clone, Copy, Default)]
struct Registers([u64; 4]);

impl Registers {
    fn below(reg: u8) -> Self {
        let bits = |at: u8| u64::MAX.checked_shr(64 - u32::from(reg.saturating_sub(at * 64).min(64))).unwrap_or(0);
        Self([bits(0), bits(1), bits(2), bits(3)])
    }

    fn and(self, other: Self) -> Self {
        Self(std::array::from_fn(|at| self.0[at] & other.0[at]))
    }

    fn has(self, reg: u8) -> bool {
        self.0[usize::from(reg / 64)] >> (reg % 64) & 1 != 0
    }

    fn set(&mut self, reg: u8, to: bool) {
        let word = &mut self.0[usize::from(reg / 64)];
        *word = *word & !(1 << (reg % 64)) | u64::from(to) << (reg % 64);
    }
}

/// What is so of the registers on every way to a place.
#[derive(Clone, Copy, Default)]
struct Known {
    /// Something was stored there.
    held: Registers,
    /// And was read since.
    read: Registers,
    /// And read again: an expression computes nothing twice, so it is a variable.
    own: Registers,
}

struct Touch {
    registers: Vec<Touched>,
    block: u32,
    /// The next jump.
    at: u32,
    found: Vec<bool>,
    /// The operation at hand asks whether a value is true, as `a or b` does before
    /// it gives it.
    tests: bool,
    /// The register that the one before it loaded a number or a text to.
    constant: Option<u8>,
    here: Known,
    /// The jumps forwards over the operation at hand: where they land, and what
    /// is known where they start.
    over: Vec<(u32, Known)>,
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
            self.found[waits as usize] = !written;
        }
    }

    fn leap(&mut self, jump: &Jump) {
        if jump.target == NOWHERE || jump.target <= jump.pc {
            return;
        }
        // Behind an arm that jumps over its `else` all is as in front of the arm.
        if jump.code == LOP_JUMP
            && let Some((_, known)) = self.over.pop_if(|over| over.0 == jump.end)
        {
            self.here = known;
        }
        self.over.push((jump.target, self.here));
    }

    fn leave(&mut self, first: u8, count: u8) {
        let above = self.over.last().map_or(self.here, |over| over.1);
        let own = (first..first + count).any(|reg| self.here.own.has(reg) && !above.held.has(reg));
        let returned = &mut self.registers[usize::from(first)..][..usize::from(count)];
        let mut new = returned.iter_mut().filter(|register| !register.variable);
        match (new.next(), new.next()) {
            _ if own => {}
            (None, _) => self.found[self.at as usize] = true,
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
        if !self.tests {
            self.here.own.set(reg, self.here.own.has(reg) || self.here.read.has(reg));
            self.here.read.set(reg, true);
        }
    }

    fn write(&mut self, reg: u8) {
        self.touch(reg, true);
        self.here.held.set(reg, true);
        self.here.read.set(reg, false);
    }
}
