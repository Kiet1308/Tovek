//! Expressions that are right by where they stand. Nearly always the operands
//! of an operation were made one after the other right before it, with no
//! statement in between. So the values that wait for their reader are a stack:
//! each operation takes its operands off the top and puts there what it makes,
//! and a statement leaves nothing behind. Then to run the operations in the
//! order of the bytecode is to run the statement in the order of Luau, each once,
//! and one look at each is a proof.
//!
//! This only ever says yes. Where something lies otherwise the statement is run
//! by recursion, as [`super::values`] has it, and that finds what is wrong with
//! it, if anything is.

use super::{state::Clock, tables::raises, *};

/// What waits for its reader.
#[derive(Clone, Copy)]
pub(super) struct Waiting {
    /// The value. Of a table that is not full yet, [`FILLS`] too; of open
    /// results the operation and [`OPEN`].
    what: u32,
    depth: u16,
    /// Some of it does something.
    acts: bool,
}

const FILLS: u32 = 1 << 31;
const OPEN: u32 = 1 << 30;

/// A table on the way to its last entry: the entry that comes next, and what the
/// ones before say about it.
#[derive(Clone, Copy, Default)]
pub(super) struct Filled {
    next: u32,
    keyed: u32,
    key: usize,
    listed: usize,
}

/// The operations since the last statement.
#[derive(Clone, Copy)]
pub(super) struct Row {
    pub first: OpId,
    /// Something lies otherwise.
    pub broken: bool,
    /// How many of them do something, and when one did so last or read something.
    acting: u32,
    clock: Clock,
}

impl Row {
    pub(super) fn from(first: OpId) -> Self {
        Self { first, broken: false, acting: 0, clock: Clock::default() }
    }
}

impl Checker<'_, '_> {
    /// The operations from here on belong to another statement.
    pub(super) fn begin_row(&mut self, first: OpId) {
        self.row = Row::from(first);
        self.work.stack.clear();
    }

    /// Goes on over operations that are no statements, up to the first of which
    /// [`Self::gather`] has more to ask. Most operations are such, so all the
    /// loop needs is at hand.
    pub(super) fn along(&mut self, from: usize, to: usize) -> usize {
        let (ops, acts, plan) = (&self.ir.ops[..to], &self.plan.acts[..to], self.plan);
        let Workspace { stack, vars, now, .. } = &mut *self.work;
        let Row { mut broken, mut acting, mut clock, .. } = self.row;
        let mut at = from;
        while at < to {
            let op = &ops[at];
            match acts[at] {
                Act::Place if !broken => {}
                Act::Place | Act::Nothing | Act::Forward => {
                    self.acting += u32::from(values::acts(op));
                    at += 1;
                    continue;
                }
                _ => break,
            }
            let library = op.code == LOP_CALL && op.builtin.is_some();
            let more = op.closure.known() | op.consumes.known() | library | matches!(op.code, LOP_AND | LOP_OR);
            if more || plan.reversed[at] || op.writes.len() != 1 || op.form == Form::Dead {
                break;
            }
            let mut below = Waiting { what: op.writes.start, depth: 0, acts: false };
            let right = plan.reads[op.reads.range()].iter().rev().all(|value| {
                let var = plan.variable[value.index()];
                if var.known() {
                    let known = &vars[var.index()];
                    let holds = known.plain || now.get(known.slot as usize).is_some_and(|slot| slot.holds == value.0);
                    return known.declared && holds;
                }
                let Some(top) = stack.pop() else { return false };
                below.depth = below.depth.max(top.depth);
                below.acts |= top.acts;
                top.what == value.0
            });
            if !right || u32::from(below.depth) >= DEEPEST {
                broken = true;
                continue;
            }
            let (time, acts) = (values::when(OpId(at as u32)) + values::DONE, values::acts(op));
            acting += u32::from(acts);
            self.acting += u32::from(acts);
            match op.effect {
                Effect::Pure | Effect::Allocate => {}
                Effect::ReadUpvalue(_) => clock.read = time,
                _ => clock.done = time,
            }
            stack.push(Waiting { depth: below.depth + 1, acts: below.acts || acts, ..below });
            at += 1;
        }
        self.row = Row { broken, acting, clock, ..self.row };
        at
    }

    /// The walk is at an operation that is no statement by itself.
    pub(super) fn gather(&mut self, id: OpId) {
        if !self.row.broken {
            self.row.broken = self.waits(id).is_none();
        }
    }

    /// Runs an operation that is a statement or the last of one, with its operands.
    pub(super) fn perform(&mut self, id: OpId) -> Proof {
        // What is evaluated later than its block is not in the row.
        let here = self.here == id && !self.row.broken;
        if here && self.takes(id, 0).is_some() && self.work.stack.is_empty() {
            self.runs_in_row(id);
            if self.ends_row(id) {
                return Ok(());
            }
        }
        self.begin_row(OpId(id.0 + 1));
        self.run(id)
    }

    /// The same for a value that is all there is: a table that is stored once it
    /// is full, or one that several ways choose.
    pub(super) fn is_row(&mut self, value: ValueId, id: OpId) -> bool {
        let all = matches!(self.work.stack[..], [Waiting { what, .. }] if what == value.0);
        !self.row.broken && all && self.ends_row(id)
    }

    /// All of the row ran.
    fn ends_row(&mut self, id: OpId) -> bool {
        let Row { first, acting, clock, .. } = self.row;
        if self.clock.done.max(self.clock.read) > values::when(first) || self.owes() {
            return false;
        }
        self.acted += acting;
        self.clock = Clock { done: self.clock.done.max(clock.done), read: self.clock.read.max(clock.read) };
        self.work.seen[first.index()..=id.index()].fill(true);
        self.begin_row(OpId(id.0 + 1));
        true
    }

    /// The operation itself runs, behind its operands.
    fn runs_in_row(&mut self, id: OpId) {
        let op = self.ir.op(id);
        let time = values::when(id) + values::DONE;
        self.row.acting += u32::from(values::acts(op));
        match op.effect {
            Effect::Pure | Effect::Allocate | Effect::Close(_) => {}
            Effect::ReadUpvalue(_) => self.row.clock.read = time,
            Effect::Control if !matches!(op.form, Form::For { .. }) => {}
            _ => self.row.clock.done = time,
        }
    }

    /// An operation puts what it makes on the stack.
    fn waits(&mut self, id: OpId) -> Option<()> {
        let op = self.ir.op(id);
        let what = match self.plan.acts[id.index()] {
            Act::Place if op.writes.len() == 1 => op.writes.start,
            Act::Place if op.writes.is_empty() => id.0 | OPEN,
            Act::Literal(literal) if matches!(op.code, LOP_NEWTABLE | LOP_DUPTABLE) => {
                let &Literal { table, entries, .. } = self.plan.literals.get(literal.index())?;
                if table != id {
                    return None;
                }
                self.work.filled[literal.index()] = Filled::default();
                op.writes.start | if entries.is_empty() { 0 } else { FILLS }
            }
            Act::Entry(literal) => return self.enters(literal, id),
            _ => return None,
        };
        let below = self.takes(id, 0)?;
        self.runs_in_row(id);
        self.work.stack.push(Waiting { what, depth: below.depth + 1, acts: below.acts || values::acts(op) });
        (u32::from(below.depth) < DEEPEST).then_some(())
    }

    /// An operation takes its operands from `from` on off the stack. Gives what is
    /// known of them together.
    fn takes(&mut self, id: OpId, from: usize) -> Option<Waiting> {
        let op = self.ir.op(id);
        let mut all = Waiting { what: 0, depth: 0, acts: false };
        if op.closure.known() {
            return self.captured(id).ok().map(|()| all);
        }
        if op.consumes.known() {
            self.take(self.ir.packs[op.consumes.index()].producer.0 | OPEN, &mut all)?;
        }
        let mut reads = op.reads.start as usize + from..op.reads.end as usize;
        // The operand that is evaluated last, if that is not the last one: `b > a`
        // is `a < b` with the other operand first, and nobody can tell when the
        // function of a library is loaded.
        let turned = self.plan.reversed.get(id.index()) == Some(&true);
        if turned || op.builtin.is_some() && op.code == LOP_CALL {
            let relation = matches!(op.code, LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE);
            let first = self.plan.reads[reads.start];
            let pure = || self.ir.maker(first).is_some_and(|load| self.ir.op(load).effect == Effect::Pure);
            if if turned { !relation } else { !pure() } {
                return None;
            }
            self.operand_of_row(reads.start, &mut all)?;
            reads.start += 1;
        }
        for at in reads.rev() {
            self.operand_of_row(at, &mut all)?;
            // The second operand may not run.
            if all.acts && matches!(op.code, LOP_AND | LOP_OR) && at != op.reads.start as usize {
                return None;
            }
        }
        Some(all)
    }

    /// One operand: a variable that holds it now, or what is on top.
    fn operand_of_row(&mut self, at: usize, all: &mut Waiting) -> Option<()> {
        let value = self.plan.reads[at];
        let var = self.plan.variable[value.index()];
        if !var.known() {
            return self.take(value.0, all);
        }
        // When a shared one is read is not told by the place alone.
        let known = &self.work.vars[var.index()];
        let holds = known.plain || self.work.now.get(known.slot as usize).is_some_and(|slot| slot.holds == value.0);
        (known.declared && known.shared == NONE && holds).then_some(())
    }

    fn take(&mut self, what: u32, all: &mut Waiting) -> Option<()> {
        let top = self.work.stack.pop().filter(|top| top.what == what)?;
        all.depth = all.depth.max(top.depth);
        all.acts |= top.acts;
        Some(())
    }

    /// The next entry of the table on top, once its operands are gone.
    fn enters(&mut self, literal: LiteralId, id: OpId) -> Option<()> {
        let (ir, plan) = (self.ir, self.plan);
        let &Literal { table, entries, last } = plan.literals.get(literal.index())?;
        let entries = &plan.entries[entries.range()];
        let mut filled = self.work.filled[literal.index()];
        let (op, value) = (ir.op(id), ir.op(table).writes.start);
        let fills = matches!(op.code, LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETLIST);
        if !fills || entries.get(filled.next as usize) != Some(&id) || plan.operands(op)[0] != ValueId(value) {
            return None;
        }
        filled.next += 1;
        let done = filled.next as usize == entries.len();
        if op.consumes.known() && !done {
            return None;
        }
        let made = ir.op(table).code;
        if made == LOP_DUPTABLE {
            filled.key = self.template(table, id, filled.key).ok()?;
        }
        if op.code == LOP_SETLIST {
            filled.listed = self.listed(id, filled.listed).ok()?;
        } else {
            filled.keyed += 1;
        }
        self.work.filled[literal.index()] = filled;
        let below = self.takes(id, 1)?;
        let top = self.work.stack.last_mut().filter(|top| top.what == value | FILLS)?;
        top.depth = top.depth.max(below.depth + 1);
        top.acts = true;
        if done {
            top.what = value;
        }
        if u32::from(below.depth) >= DEEPEST || done && last != id {
            return None;
        }
        self.row.acting += u32::from(values::acts(op));
        if raises(self, id) {
            self.row.clock.done = values::when(id) + values::DONE;
        }
        if done && made == LOP_NEWTABLE { self.sized(table, entries, filled.keyed as usize).ok() } else { Some(()) }
    }
}
