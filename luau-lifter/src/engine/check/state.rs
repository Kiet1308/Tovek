//! What the variables hold. Most take one value, where they are declared, and
//! hold it as long as they are in scope. The others are followed: each place
//! in the program has one [`Slot`] for every such variable in scope there, and
//! where several ways meet, a variable holds what it holds on all of them, or
//! the join of these values if the bytecode has one, or nothing anybody can
//! read.
//!
//! What a variable holds at the start of a loop depends on the end of it. So it
//! gets a [`Token`] there: it still has the value from before the loop, if that
//! is what comes round. At the end this is known, and if something was read
//! that rests on it and it is not so, the plan is wrong.

use super::*;
use crate::deserializer::constant::Constant;

/// `nil` from a declaration without a value.
const NIL: u32 = u32::MAX - 1;
/// One value or another, or none.
const LOST: u32 = u32::MAX;
/// What a flag holds, which is no value of the bytecode.
const SET: u32 = u32::MAX - 2;
const UNSET: u32 = u32::MAX - 3;
/// The rest is the place of a [`Token`]. All else is the number of a value.
const TOKEN: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Slot {
    pub var: VarId,
    pub holds: u32,
    /// 1 above the operation since when nothing may be stored in it any more: a
    /// closure has taken a copy, or its cell was closed. 0 if there is none.
    pub done: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Token {
    /// What the variable held before the loop.
    before: u32,
    /// Something was read that is right only if the loop does not change it.
    used: bool,
    broken: bool,
    /// The loop is over, so it is known.
    settled: bool,
}

/// By [`values::when`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Clock {
    /// When something was done last that can change what is read.
    pub done: u32,
    /// The latest time at which something was read that others may change.
    pub read: u32,
}

/// All that is known at a place in the program.
#[derive(Clone, Copy)]
pub(super) struct State {
    slots: Span,
    cells: Span,
    clock: Clock,
    /// How many ways and loops will ask for it.
    uses: u32,
}

/// A way into a block.
#[derive(Clone, Copy)]
pub(super) struct Way {
    /// The next one into the same block.
    next: u32,
    state: u32,
    pub by: By,
    /// A join that was stored already, by the statement of a choice.
    pub given: ValueId,
}

#[derive(Clone, Copy)]
pub(super) enum By {
    Edge(EdgeId),
    /// All edges from the blocks of a choice.
    Blocks(u32, u32),
}

/// A constant, so that two loads of it can be told to be equal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Plain {
    Nil,
    Boolean(bool),
    Number(u64),
    String(usize),
}

impl Checker<'_, '_> {
    /// The value that is loaded, if it is a constant.
    pub(super) fn constant(&self, value: ValueId) -> Option<Plain> {
        let maker = self.ir.maker(value)?;
        match (self.ir.op(maker).code, self.ir.word(maker)) {
            (LOP_LOADNIL, _) => Some(Plain::Nil),
            (LOP_LOADB, Word { b, .. }) => Some(Plain::Boolean(b != 0)),
            (LOP_LOADN, word) => Some(Plain::Number(f64::from(word.d()).to_bits())),
            (LOP_LOADK, _) => match self.ir.constant(maker)? {
                Constant::Nil => Some(Plain::Nil),
                Constant::Boolean(value) => Some(Plain::Boolean(*value)),
                Constant::Number(number) => Some(Plain::Number(number.to_bits())),
                Constant::String(text) => Some(Plain::String(*text)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether a value says the same wherever it is written: a constant, or an
    /// upvalue or function nobody changes.
    pub(super) fn is_fixed(&self, value: ValueId) -> bool {
        self.ir.maker(value).is_some_and(|maker| {
            let op = self.ir.op(maker);
            self.constant(value).is_some()
                || op.effect == Effect::Pure && matches!(op.code, LOP_GETUPVAL | LOP_GETIMPORT | LOP_GETGLOBAL)
        })
    }

    /// Whether two values are the same whenever both are there: copies of one
    /// that no closure changes, or the same constant.
    pub(super) fn alike(&self, a: ValueId, b: ValueId) -> bool {
        let shared = |value: ValueId| {
            self.work.vars.get(self.plan.variable[value.index()].index()).is_some_and(|var| var.shared != NONE)
        };
        // A copy of what closures share is a value of its own: each copy may
        // have found another one there.
        let origin = |mut value: ValueId| {
            // No source copies a value on and on; what is not found is refused.
            for _ in 0..64 {
                match self.ir.maker(value).filter(|&maker| self.ir.op(maker).code == LOP_MOVE && !shared(value)) {
                    Some(maker) if !shared(self.ir.operands(maker)[0]) => value = self.ir.operands(maker)[0],
                    _ => break,
                }
            }
            value
        };
        if a == b {
            return true;
        }
        let (first, second) = (origin(a), origin(b));
        first == second || self.constant(first).is_some_and(|a| self.constant(second) == Some(a))
    }

    /// Whether what a variable holds is a value. One that closures share may be
    /// changed since, so there an equal value is not enough: it has to be the
    /// one that was stored.
    fn holds(&mut self, held: u32, wanted: ValueId, shared: bool) -> bool {
        if held == wanted.0 {
            return true;
        }
        match held {
            LOST | SET | UNSET => false,
            NIL => self.constant(wanted) == Some(Plain::Nil),
            _ if held & TOKEN != 0 => {
                let token = self.work.tokens[(held ^ TOKEN) as usize];
                let right = !token.broken && self.holds(token.before, wanted, shared);
                self.work.tokens[(held ^ TOKEN) as usize].used |= right;
                right
            }
            _ => !shared && self.alike(ValueId(held), wanted),
        }
    }

    /// What is held, once the loops that are over count no more.
    fn settled(&self, mut held: u32) -> u32 {
        while held & TOKEN != 0 && held < UNSET {
            let token = self.work.tokens[(held ^ TOKEN) as usize];
            if !token.settled {
                break;
            }
            held = if token.broken { LOST } else { token.before };
        }
        held
    }

    fn meet(&self, a: u32, b: u32) -> u32 {
        if a == b {
            return a;
        }
        let (a, b) = (self.settled(a), self.settled(b));
        if a == b || a < TOKEN && b < TOKEN && self.alike(ValueId(a), ValueId(b)) { a } else { LOST }
    }

    // ---- declare, read, store

    pub(super) fn declare(&mut self, var: VarId, at: OpId) -> Proof {
        self.count(var, at)?;
        let known = &mut self.work.vars[var.index()];
        if known.declared {
            return self.fault(at, "a variable that is declared twice");
        }
        known.declared = true;
        if !known.plain {
            known.slot = self.work.now.len() as u32;
            self.work.now.push(Slot { var, holds: NIL, done: 0 });
            self.state = NONE;
        }
        if self.work.vars[var.index()].shared != NONE { self.renewed(var, at) } else { Ok(()) }
    }

    /// One more name in scope, for a variable of the plan or for nothing.
    pub(super) fn count(&mut self, var: VarId, at: OpId) -> Proof {
        self.work.scope.push(var);
        if self.work.scope.len() as u32 > LOCALS {
            return self.fault(at, "more variables at once than a function can have");
        }
        Ok(())
    }

    /// The names declared since the scope had `start` of them are gone.
    pub(super) fn forget(&mut self, start: u32) {
        while self.work.scope.len() as u32 > start {
            let var = self.work.scope.pop().expect("a name");
            let Some(known) = self.work.vars.get_mut(var.index()) else { continue };
            known.declared = false;
            if !known.plain {
                self.work.now.pop();
                self.state = NONE;
            }
        }
    }

    /// The variable a value lives in has to hold it now.
    pub(super) fn look(&mut self, var: VarId, wanted: ValueId, reader: OpId) -> Proof {
        let known = self.work.vars[var.index()];
        if !known.declared {
            return self.fault(reader, "a variable that is read where it is not in scope");
        }
        if !known.plain && !self.holds(self.work.now[known.slot as usize].holds, wanted, known.shared != NONE) {
            return self.fault(reader, "a variable that holds another value where it is read");
        }
        Ok(())
    }

    /// `from`: the operation that puts it into the register.
    pub(super) fn store(&mut self, value: ValueId, from: OpId) -> Proof {
        let var = self.plan.variable[value.index()];
        let known = self.work.vars[var.index()];
        if !known.declared {
            return self.fault(from, "a variable that is stored where it is not in scope");
        }
        if known.shared != NONE {
            let op = self.kept_in_cell(var, value, from)?;
            // All results of one operation are there at once.
            if self.clock.done != values::when(op) + values::STORED {
                self.happens(values::when(op) + values::STORED, op)?;
            }
        }
        if known.plain {
            return Ok(());
        }
        let slot = &mut self.work.now[known.slot as usize];
        if slot.done != 0 {
            return self.fault(from, "a store into a variable a closure has taken");
        }
        slot.holds = value.0;
        self.state = NONE;
        Ok(())
    }

    /// Nobody can read the variable until it is stored again.
    pub(super) fn lose(&mut self, var: VarId) {
        let known = self.work.vars[var.index()];
        if !known.plain && known.declared {
            self.work.now[known.slot as usize].holds = LOST;
            self.state = NONE;
        }
    }

    pub(super) fn set_flag(&mut self, flag: VarId, set: bool) {
        let slot = self.work.vars[flag.index()].slot;
        self.work.now[slot as usize].holds = if set { SET } else { UNSET };
        self.state = NONE;
    }

    /// Whether a flag is set, if that is known.
    pub(super) fn flag(&mut self, flag: VarId) -> Option<bool> {
        let mut held = self.work.now[self.work.vars[flag.index()].slot as usize].holds;
        while held & TOKEN != 0 && held < UNSET {
            let token = &mut self.work.tokens[(held ^ TOKEN) as usize];
            if token.broken {
                return None;
            }
            token.used = true;
            held = token.before;
        }
        match held {
            SET => Some(true),
            UNSET => Some(false),
            _ => None,
        }
    }

    /// Nothing may be stored in a variable from now on.
    pub(super) fn close(&mut self, var: VarId, at: OpId) {
        let known = self.work.vars[var.index()];
        if !known.plain && known.declared {
            let slot = &mut self.work.now[known.slot as usize];
            if slot.done == 0 {
                slot.done = at.0 + 1;
                self.state = NONE;
            }
        }
    }

    // ---- ways

    /// What is known here, for a way that starts here.
    pub(super) fn keep(&mut self) -> u32 {
        if self.state != NONE && self.work.states[self.state as usize].clock == self.clock {
            return self.state;
        }
        let work = &mut *self.work;
        let (slots, cells) = (work.kept.len(), work.kept_cells.len());
        work.kept.extend_from_slice(&work.now);
        work.kept_cells.extend_from_slice(&work.cells);
        self.state = work.states.len() as u32;
        work.states.push(State {
            slots: Span::between(slots, work.kept.len()),
            cells: Span::between(cells, work.kept_cells.len()),
            clock: self.clock,
            uses: 0,
        });
        self.state
    }

    /// What is known here, until it is given back.
    pub(super) fn hold_on(&mut self) -> u32 {
        let state = self.keep();
        self.work.states[state as usize].uses += 1;
        state
    }

    /// Nobody asks for a state on this account any more. Most end in the order
    /// opposite to the one they begin in, so what lies on top makes room.
    pub(super) fn give_back(&mut self, state: u32) {
        let work = &mut *self.work;
        // A loop nothing gets to has none.
        let Some(given) = work.states.get_mut(state as usize) else { return };
        given.uses -= 1;
        while let Some(&State { slots, cells, uses: 0, .. }) = work.states.last()
            && self.state != work.states.len() as u32 - 1
        {
            work.kept.truncate(slots.start as usize);
            work.kept_cells.truncate(cells.start as usize);
            work.states.pop();
        }
    }

    /// The program goes from here to the start of a block.
    pub(super) fn lead(&mut self, block: u32, by: By, given: ValueId) {
        self.goes_to(block);
        let state = self.hold_on();
        let first = &mut self.work.reached[block as usize];
        self.work.ways.push(Way { next: *first, state, by, given });
        *first = self.work.ways.len() as u32 - 1;
    }

    /// The program goes from here to the start of a block, where the bytecode
    /// takes an edge to an empty one before it. What is joined on the way there
    /// is joined for the variables too.
    pub(super) fn lead_over(&mut self, mut edge: EdgeId, block: u32, given: ValueId) {
        let before = self.work.now.clone();
        loop {
            let at = self.ir.edges[edge.index()].target;
            if at.0 == block {
                break;
            }
            for join in self.ir.joins(at) {
                let var = self.plan.variable[join.index()];
                let Some(&known) = self.work.vars.get(var.index()).filter(|known| known.declared && !known.plain)
                else {
                    continue;
                };
                let input = self.work.copies[self.input(join, edge).index()].from;
                if self.holds(self.work.now[known.slot as usize].holds, input, known.shared != NONE) {
                    self.work.now[known.slot as usize].holds = join.0;
                    self.state = NONE;
                }
            }
            edge = EdgeId(self.ir.block(at).out.start);
        }
        self.lead(block, By::Edge(edge), given);
        if self.work.now != before {
            self.work.now = before;
            self.state = NONE;
        }
    }

    /// The program is at the start of a block: put together what is known from
    /// all the ways that lead there. False if none does.
    pub(super) fn arrive(&mut self, block: u32) -> Proof<bool> {
        let joins = self.joined(block);
        let first = std::mem::replace(&mut self.work.reached[block as usize], NONE);
        let Some(&Way { next, state, .. }) = self.work.ways.get(first as usize) else { return Ok(false) };
        let State { slots, cells, clock, .. } = self.work.states[state as usize];
        self.clock = clock;
        // Nothing to do where the program just goes on.
        if state != self.state || next != NONE {
            for at in 0..self.work.now.len() {
                self.work.now[at] = self.arriving(slots, at);
            }
            let work = &mut *self.work;
            if self.shares {
                work.cells.clear();
                work.cells.extend_from_slice(&work.kept_cells[cells.range()]);
            }
            self.state = if next == NONE && work.now.len() == slots.len() { state } else { NONE };
        }
        let mut way = next;
        while let Some(&Way { next, state, .. }) = self.work.ways.get(way as usize) {
            let State { slots, cells, clock, .. } = self.work.states[state as usize];
            for at in 0..self.work.now.len() {
                let now = self.work.now[at];
                let other = self.arriving(slots, at);
                if now != other {
                    let done =
                        if now.done == 0 || other.done == 0 { now.done | other.done } else { now.done.min(other.done) };
                    self.work.now[at] = Slot { holds: self.meet(now.holds, other.holds), done, ..now };
                }
            }
            if self.shares {
                self.meet_cells(cells);
            }
            self.clock = Clock { done: self.clock.done.max(clock.done), read: self.clock.read.max(clock.read) };
            way = next;
        }
        if self.shares
            && let Some(from) = self.ir.closed_above(BlockId(block))
        {
            self.close_cells(from, OpId(self.ir.block(BlockId(block)).ops.start));
        }
        for join in joins {
            let join = ValueId(join);
            let var = self.plan.variable[join.index()];
            if var.known() {
                self.settle_join(block, join, var, first)?;
            }
        }
        let mut way = first;
        while let Some(&Way { next, state, .. }) = self.work.ways.get(way as usize) {
            self.give_back(state);
            way = next;
        }
        Ok(true)
    }

    /// What a variable holds on a way. A way over the question about a flag goes
    /// past the declaration of the next flag, which stands right above it. Else
    /// only the `continue` of a `repeat` goes past one, and there nothing is.
    fn arriving(&self, slots: Span, at: usize) -> Slot {
        let var = self.work.now[at].var;
        match self.work.kept[slots.range()].get(at) {
            Some(slot) if slot.var == var => *slot,
            _ if self.work.vars[var.index()].values == 0 => Slot { var, holds: UNSET, done: 0 },
            _ => Slot { var, holds: LOST, done: 0 },
        }
    }

    /// The joins of a block. Those of the blocks before are behind us.
    fn joined(&mut self, block: u32) -> std::ops::Range<u32> {
        let of = |join: u32| match self.ir.values.get(join as usize)?.definition {
            Definition::Join { block, .. } => Some(block.0),
            _ => None,
        };
        while of(self.next_join).is_some_and(|of| of < block) {
            self.next_join += 1;
        }
        let start = self.next_join;
        while of(self.next_join) == Some(block) {
            self.next_join += 1;
        }
        start..self.next_join
    }

    /// A variable holds a join if on every way it holds what the join takes.
    fn settle_join(&mut self, block: u32, join: ValueId, var: VarId, first: u32) -> Proof {
        let pc = self.ir.op(OpId(self.ir.blocks[block as usize].ops.start)).pc;
        let bad = |checker: &Self| checker.wrong(pc, "a variable that does not get its value on every way");
        let known = self.work.vars[var.index()];
        if !known.declared {
            return bad(self);
        }
        let mut way = first;
        while let Some(&Way { next, state, by, given }) = self.work.ways.get(way as usize) {
            way = next;
            if known.plain {
                if given != join {
                    return bad(self);
                }
                continue;
            }
            let slots = self.work.states[state as usize].slots;
            let there = self.work.kept[slots.range()].get(known.slot as usize).filter(|slot| slot.var == var);
            let Some(&Slot { holds, .. }) = there else { return bad(self) };
            let right = match by {
                _ if given == join => holds == join.0,
                By::Edge(edge) => {
                    let wanted = self.work.copies[self.input(join, edge).index()].from;
                    self.holds(holds, wanted, known.shared != NONE)
                }
                By::Blocks(from, to) => {
                    // They stand in the order of the blocks they come from.
                    let entries = self.ir.entries(BlockId(block));
                    let above = |last: u32| entries.partition_point(|edge| self.ir.edges[edge.index()].source.0 < last);
                    let mut all = true;
                    for &input in &self.ir.inputs(join)[above(from)..above(to + 1)] {
                        all &= self.holds(holds, self.work.copies[input.index()].from, known.shared != NONE);
                    }
                    all
                }
            };
            if !right {
                return bad(self);
            }
        }
        if !known.plain {
            self.work.now[known.slot as usize].holds = join.0;
            self.state = NONE;
        }
        Ok(())
    }

    fn input(&self, join: ValueId, edge: EdgeId) -> ValueId {
        self.ir.inputs(join)[self.work.place[edge.index()] as usize]
    }

    /// What a value of a block is when control comes over an edge that leads
    /// there, maybe through empty blocks. `given` has its value already.
    pub(super) fn over(&mut self, value: ValueId, edge: EdgeId, block: u32, given: ValueId) -> Proof<ValueId> {
        let mut path = [edge; 2];
        let mut long = Vec::new();
        let target = |edge: EdgeId| self.ir.edges[edge.index()].target.0;
        let mut last = edge;
        while target(last) != block {
            let empty = self.ir.block(BlockId(target(last)));
            if empty.lands == target(last) || empty.out.len() != 1 {
                let source = self.ir.edges[edge.index()].source;
                return self.fault(self.ir.end(source), "a jump to another place");
            }
            if last != edge {
                long.push(last);
            }
            last = EdgeId(empty.out.start);
        }
        path[1] = last;
        // From the end back to the start, each join on the way gives what it
        // takes there.
        let mut value = value;
        let mut step = |checker: &mut Self, over: EdgeId| {
            let at = checker.ir.edges[over.index()].target;
            if value != given
                && matches!(checker.ir.value(value).definition, Definition::Join { block, .. } if block == at)
            {
                value = checker.input(value, over);
            }
        };
        step(self, path[1]);
        for &over in long.iter().rev() {
            step(self, over);
        }
        if path[0] != path[1] {
            step(self, path[0]);
        }
        Ok(self.work.copies[value.index()].from)
    }

    // ---- loops

    /// The program is at the first block of a loop, before the first turn. The
    /// first `slots` variables are not made anew by each turn.
    pub(super) fn enter_loop(&mut self, head: u32, latch: u32, slots: u32) -> Proof {
        let from = self.ir.blocks[head as usize].ops.start;
        for at in 0..slots as usize {
            let Slot { var, holds, .. } = self.work.now[at];
            let known = self.work.vars[var.index()];
            let joined = holds < TOKEN
                && matches!(self.ir.values[holds as usize].definition, Definition::Join { block, .. } if block.0 == head);
            if joined {
                self.work.carried.push((at as u32, holds));
            } else if known.stored >= from && holds != LOST {
                let token = TOKEN | self.work.tokens.len() as u32;
                self.work.tokens.push(Token { before: holds, used: false, broken: false, settled: false });
                self.work.carried.push((at as u32, token));
                self.work.now[at].holds = token;
                self.state = NONE;
            }
        }
        if slots == 0 || self.ir.closures.is_empty() { Ok(()) } else { self.ahead(head, latch, slots) }
    }

    /// Control goes back over `edge` to the head of a loop. `carried` is what
    /// was assumed there, `start` what was known.
    pub(super) fn go_round(&mut self, edge: EdgeId, carried: u32, start: u32) -> Proof {
        let end = self.ir.edges[edge.index()].source;
        let bad = |checker: &Self| {
            checker.fault(checker.ir.end(end), "a variable that a turn of a loop leaves with another value")
        };
        for at in carried as usize..self.work.carried.len() {
            let (slot, head) = self.work.carried[at];
            let holds = self.settled(self.work.now[slot as usize].holds);
            if head & TOKEN != 0 {
                let token = self.work.tokens[(head ^ TOKEN) as usize];
                if holds != head && holds != self.settled(token.before) {
                    self.work.tokens[(head ^ TOKEN) as usize].broken = true;
                    if token.used {
                        return bad(self);
                    }
                }
                continue;
            }
            let input = self.input(ValueId(head), edge);
            let shared = self.work.vars[self.work.now[slot as usize].var.index()].shared != NONE;
            if !self.holds(holds, self.work.copies[input.index()].from, shared) {
                return bad(self);
            }
        }
        let State { slots, cells, .. } = self.work.states[start as usize];
        for at in 0..slots.len() {
            let before = self.work.kept[slots.start as usize + at];
            if before.done == 0 && self.work.now.get(at).is_some_and(|now| now.done != 0) {
                return self.fault(self.ir.end(end), "a variable that a loop closes and goes on with");
            }
        }
        self.same_cells(cells, self.ir.end(end))
    }

    /// The loop is over.
    pub(super) fn leave_loop(&mut self, carried: u32) {
        for (_, head) in self.work.carried.drain(carried as usize..) {
            if head & TOKEN != 0 {
                self.work.tokens[(head ^ TOKEN) as usize].settled = true;
            }
        }
    }
}
