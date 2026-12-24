//! Expressions, in the order Luau evaluates them. An operation stands where it
//! is read, so running it runs its operands first. What a script can notice
//! has to come out in the order of the operations, each once.
//!
//! A variable that is an operand by itself is read when the operation runs,
//! behind the operands around it, unless the operation copies its operands
//! into its frame first. That matters only for a variable that others change:
//! no expression stores into one.

use super::*;
use crate::engine::program::Codes;

/// The operation and what of it: its operands are read, then it does what it
/// does, then its result is stored.
pub(super) fn when(op: OpId) -> u32 {
    op.0 * 4
}
const DONE: u32 = 1;
pub(super) const STORED: u32 = 2;

/// Whether the program has to run an operation as often as the bytecode does.
/// Jumps are looked at as jumps, and a cell closes with its variable.
pub(super) fn acts(op: &Op) -> bool {
    let noticed =
        matches!(op.effect, Effect::Lookup | Effect::Dynamic | Effect::Store | Effect::Call | Effect::WriteUpvalue(_));
    noticed & (op.form != Form::Dead)
}

/// Operations of which not all operands are evaluated one after the other.
static UNLIKE: Codes = Codes::of(&[LOP_AND, LOP_OR, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT]);

/// Whether an assignment has a variable among its targets twice. Which one
/// is stored last is nothing Luau promises.
pub(super) fn twice(targets: &[VarId]) -> bool {
    let known = |at: usize| targets[at].known() && targets[..at].contains(&targets[at]);
    (1..targets.len()).any(known)
}

impl Checker<'_, '_> {
    /// Something happens that can be noticed, after all that happened so far.
    pub(super) fn happens(&mut self, time: u32, op: OpId) -> Proof {
        if time <= self.clock.done || time < self.clock.read {
            return self.fault(op, "operations in another order");
        }
        self.clock.done = time;
        if self.work.cells.is_empty() { Ok(()) } else { self.shows_cells(time, op) }
    }

    /// Something is read that others may change: nothing behind it has
    /// happened yet, and what stands before it does not come later.
    pub(super) fn notices(&mut self, time: u32, op: OpId) -> Proof {
        if time < self.clock.done {
            return self.fault(op, "something read after it may have changed");
        }
        self.clock.read = self.clock.read.max(time);
        Ok(())
    }

    /// The operation runs here: not twice, not in another loop, and if it can
    /// be noticed only where control gets whenever it gets to the operation.
    pub(super) fn runs(&mut self, id: OpId) -> Proof {
        let op = self.ir.op(id);
        let again = std::mem::replace(&mut self.work.seen[id.index()], true);
        if op.effect == Effect::Pure {
            // A constant may be written wherever it is read.
            if again && !op.reads.is_empty() {
                return self.fault(id, "an operation that runs twice");
            }
            return Ok(());
        }
        if again {
            return self.fault(id, "an operation that runs twice");
        }
        if self.work.turn[op.block.index()] != self.turn {
            return self.fault(id, "an operation that runs in another loop");
        }
        if acts(op) {
            self.acted += 1;
            if self.work.line[op.block.index()] != self.line {
                return self.fault(id, "an operation that runs under another condition");
            }
        }
        Ok(())
    }

    /// Runs an operation with its operands.
    pub(super) fn run(&mut self, id: OpId) -> Proof {
        self.depth += 1;
        if self.depth > DEEPEST {
            return self.fault(id, "an expression nested deeper than Luau reads");
        }
        self.runs(id)?;
        let op = self.ir.op(id);
        let turned = self.plan.reversed.get(id.index()) == Some(&true);
        if op.closure.known() | turned | UNLIKE.has(op.code) | self.ir.takes_rest(id) {
            self.operands(id, op, turned)?;
        } else {
            let mut late = false;
            for (index, at) in op.reads.range().enumerate() {
                late |= self.operand_at(id, index, at)?;
            }
            self.rest(id, op, late)?;
        }
        self.depth -= 1;
        match op.effect {
            Effect::Pure | Effect::Allocate | Effect::Close(_) => Ok(()),
            Effect::ReadUpvalue(_) => self.notices(when(id) + DONE, id),
            // A test of truth is noticed by nobody; the header of a loop may
            // raise or ask for `__iter`.
            Effect::Control if !matches!(op.form, Form::For { .. }) => Ok(()),
            _ => self.happens(when(id) + DONE, id),
        }
    }

    /// Operands that do not just stand in a row.
    fn operands(&mut self, id: OpId, op: &Op, turned: bool) -> Proof {
        let mut late = false;
        if op.closure.known() {
            for at in 0..self.ir.evaluated(op) {
                late |= self.operand(id, at)?;
            }
            if late {
                self.late(id, 0)?;
            }
            return self.captured(id);
        }
        match op.code {
            // The second operand is evaluated only if the first one asks for it,
            // but the bytecode has it already.
            LOP_AND | LOP_OR => {
                late |= self.operand(id, 0)?;
                let noticed = self.acted - self.quiet;
                late |= self.operand(id, 1)?;
                if self.acted - self.quiet != noticed {
                    return self.fault(id, "an operand that may not run");
                }
            }
            // `b > a` is `a < b` with the other operand first.
            LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE => {
                late |= self.operand(id, 1)?;
                late |= self.operand(id, 0)?;
            }
            _ if !turned && self.ir.takes_rest(id) => {
                let mut at = 0;
                while at < op.reads.len() {
                    at = match self.spread(id, at)? {
                        Some(next) => next,
                        None => {
                            late |= self.operand(id, at)?;
                            at + 1
                        }
                    };
                }
            }
            _ => return self.fault(id, "operands that cannot change places"),
        }
        self.rest(id, op, late)
    }

    /// What is behind the operands that have a place each.
    fn rest(&mut self, id: OpId, op: &Op, late: bool) -> Proof {
        if op.consumes.known() {
            self.open(id)?;
        }
        if late { self.late(id, 0) } else { Ok(()) }
    }

    /// All results of the last operand, for an operation that takes them.
    pub(super) fn open(&mut self, id: OpId) -> Proof {
        let producer = self.ir.packs[self.ir.op(id).consumes.index()].producer;
        if self.plan.acts[producer.index()] != Act::Place {
            return self.fault(producer, "open results that are not the last operand");
        }
        self.run(producer)
    }

    /// `for ... in f()`, `helper(a, f())`: the results of one call that are the
    /// rest of the operands stand there as one.
    fn spread(&mut self, id: OpId, at: usize) -> Proof<Option<usize>> {
        let operands = self.plan.operands(self.ir.op(id));
        let Some(maker) = self.ir.maker(operands[at]) else { return Ok(None) };
        let writes = self.ir.op(maker).writes;
        let whole = writes.len() > 1
            && operands[at..].iter().all(|value| !self.plan.variable[value.index()].known())
            && self.plan.acts[maker.index()] == Act::Place
            && operands[at..].iter().map(|value| value.0).eq(writes.start..writes.end);
        if whole {
            self.run(maker)?;
        }
        Ok(whole.then_some(operands.len()))
    }

    /// One operand where it stands. True: it is a variable that is read only
    /// when the operation runs, and that others change.
    pub(super) fn operand(&mut self, id: OpId, index: usize) -> Proof<bool> {
        self.operand_at(id, index, self.ir.op(id).reads.range().start + index)
    }

    /// `at`: its place among all reads.
    fn operand_at(&mut self, id: OpId, index: usize, at: usize) -> Proof<bool> {
        let wanted = self.plan.reads[at];
        let var = self.plan.variable[wanted.index()];
        if !var.known() {
            return self.place(wanted, id).map(|()| false);
        }
        self.look(var, wanted, id)?;
        if self.work.vars[var.index()].shared == NONE {
            return Ok(false);
        }
        if !self.ir.copies_operand(id, index) {
            return Ok(true);
        }
        self.notice(var, self.ir.operands(id)[index], id).map(|()| false)
    }

    /// The variables among the operands that others change, once the rest is
    /// there.
    pub(super) fn late(&mut self, id: OpId, from: usize) -> Proof {
        for index in from..self.ir.evaluated(self.ir.op(id)) {
            let var = self.plan.variable[self.plan.operands(self.ir.op(id))[index].index()];
            if var.known() && !self.ir.copies_operand(id, index) {
                self.notice(var, self.ir.operands(id)[index], id)?;
            }
        }
        Ok(())
    }

    /// A variable is read here that the bytecode read where the value left the
    /// register: at a MOVE, or at the operation itself.
    pub(super) fn notice(&mut self, var: VarId, raw: ValueId, reader: OpId) -> Proof {
        let known = self.work.vars[var.index()];
        if known.shared == NONE {
            return Ok(());
        }
        let copy = self.work.copies[raw.index()].at;
        let time = when(if copy.known() { copy } else { reader });
        // Behind its close the register is all that is left of a cell. Only what
        // runs could change the one that the closures have now.
        let done = self.work.now[known.slot as usize].done;
        if done != 0 && self.clock.done >= when(OpId(done)) {
            return self.fault(reader, "a variable that is read after its cell was closed");
        }
        self.notices(time, reader)
    }

    /// A value that stands where it is read.
    pub(super) fn place(&mut self, value: ValueId, reader: OpId) -> Proof {
        match self.ir.value(value).definition {
            Definition::Result(op) => match self.plan.acts[op.index()] {
                // Of several results only the first can stand alone.
                Act::Place if self.ir.op(op).writes.start == value.0 => self.run(op),
                Act::Literal(id) => self.literal(id, op, reader),
                _ => self.fault(reader, "a value that stands nowhere"),
            },
            Definition::Join { .. } => self.chosen(value, reader),
            Definition::Parameter => self.fault(reader, "a parameter without a name"),
        }
    }

    // ---- statements

    /// What an operation says by itself.
    pub(super) fn statement(&mut self, id: OpId) -> Proof {
        self.at = id;
        self.depth = 0;
        let op = self.ir.op(id);
        let act = self.plan.acts[id.index()];
        if !matches!(act, Act::Literal(_) | Act::Entry(_)) {
            self.may_stand(id)?;
        }
        match act {
            Act::Nothing | Act::Place | Act::Forward => return Ok(()),
            Act::Literal(literal) | Act::Entry(literal) => {
                let Some(&Literal { table, last, .. }) = self.plan.literals.get(literal.index()) else {
                    return self.fault(id, "a literal the plan does not have");
                };
                let made = ValueId(self.ir.op(table).writes.start);
                if last != id || !self.plan.variable[made.index()].known() {
                    return Ok(());
                }
                self.may_stand(id)?;
                self.literal(literal, table, id)?;
                self.name(made, id)?;
                self.store(made, id)?;
            }
            Act::Store => {
                if op.writes.is_empty() {
                    return self.fault(id, "a store of nothing");
                }
                self.run(id)?;
                let targets = &self.plan.variable[op.writes.range()];
                if targets.len() > 1 && twice(targets) {
                    return self.fault(id, "one variable for two results of a call");
                }
                self.names(id)?;
                for value in op.writes.range() {
                    let value = ValueId(value as u32);
                    if self.plan.variable[value.index()].known() {
                        self.store(value, id)?;
                    }
                }
                // Nothing may be stored in it behind the closure it is in.
                let own = std::mem::replace(&mut self.own, VarId::NONE);
                if own.known() {
                    self.close(own, id);
                }
            }
            Act::Statement => {
                // Those the source has no words for alone.
                if op.code == LOP_CLOSEUPVALS
                    || op.code == LOP_SETLIST && !self.only_filled(id)
                    || !matches!(op.form, Form::Plain | Form::Boolean(_) | Form::Restored(_))
                    || op.effect == Effect::Control
                    || op.produces.known() && self.ir.packs[op.produces.index()].demand == Demand::Open
                {
                    return self.fault(id, "an operation that is no statement");
                }
                self.run(id)?;
                self.unnamed(id)?;
                if op.code == LOP_SETLIST && op.consumes.known() {
                    // The items and the number of each, in a block of their own.
                    let names = self.work.scope.len() as u32;
                    self.count(VarId::NONE, id)?;
                    self.count(VarId::NONE, id)?;
                    self.forget(names);
                }
            }
            Act::Compound { read } => self.compound(id, read)?,
            Act::Multiple(at) => self.multiple(id, at)?,
        }
        if self.own.known() {
            return self.fault(id, "a function that has itself where it is not stored");
        }
        Ok(())
    }

    /// Whether `t[1] = a t[2] = b` is what a SETLIST does: nobody can have given
    /// the new table a metatable. Either nothing else had it, or nothing has run
    /// since but stores into it, also of itself.
    fn only_filled(&self, id: OpId) -> bool {
        let ir = self.ir;
        let mut table = self.plan.operands(ir.op(id))[0];
        let mut seen = Vec::new();
        let maker = loop {
            seen.push(table);
            let Some(m) = ir.maker(table) else { return false };
            let op = ir.op(m);
            if op.code == LOP_NEWTABLE {
                break m;
            }
            if op.code == LOP_MOVE && !op.reads.is_empty() {
                let next = self.plan.operands(op)[0];
                if seen.contains(&next) {
                    return false;
                }
                table = next;
                continue;
            }
            return false;
        };
        let mut aliases = vec![ValueId(ir.op(maker).writes.start)];
        let mut escaped = false;
        let mut only_fills_or_pure = true;
        for raw in maker.0 + 1..id.0 {
            let op_id = OpId(raw);
            let op = ir.op(op_id);
            let reads = self.plan.operands(op);
            let raw_reads = ir.operands(op_id);
            if op.code == LOP_MOVE
                && !reads.is_empty()
                && !op.writes.is_empty()
                && (aliases.contains(&reads[0]) || raw_reads.first().is_some_and(|r| aliases.contains(r)))
            {
                let dst = ValueId(op.writes.start);
                if !aliases.contains(&dst) {
                    aliases.push(dst);
                }
                continue;
            }
            let is_fill = matches!(op.code, LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETLIST)
                && !reads.is_empty()
                && (aliases.contains(&reads[0]) || raw_reads.first().is_some_and(|r| aliases.contains(r)));
            if reads.iter().skip(usize::from(is_fill)).any(|r| aliases.contains(r))
                || raw_reads.iter().skip(usize::from(is_fill)).any(|r| aliases.contains(r))
            {
                escaped = true;
            }
            if !is_fill && op.effect.acts() {
                only_fills_or_pure = false;
            }
        }
        !escaped || only_fills_or_pure
    }

    /// `local` in front of a statement for the variables that begin with it.
    fn names(&mut self, id: OpId) -> Proof {
        let writes = self.ir.op(id).writes.range();
        let named = |value: &usize| self.plan.variable[*value].known();
        let Some(last) = writes.clone().rev().find(named) else {
            return self.unnamed(id);
        };
        for value in writes.start..last + 1 {
            if self.plan.variable[value].known() {
                self.name(ValueId(value as u32), id)?;
            } else {
                self.count(VarId::NONE, id)?;
            }
        }
        Ok(())
    }

    /// Declares the variable of a value if it begins with the statement at `at`.
    pub(super) fn name(&mut self, value: ValueId, at: OpId) -> Proof {
        let var = self.plan.variable[value.index()];
        if self.plan.vars[var.index()].home == Home::At(at) { self.declare(var, at) } else { Ok(()) }
    }

    /// A result nothing takes: `local _ = a.b`, but `f()`.
    fn unnamed(&mut self, id: OpId) -> Proof {
        let op = self.ir.op(id);
        if op.writes.is_empty() || matches!(op.code, LOP_CALL | LOP_NAMECALL) {
            return Ok(());
        }
        self.count(VarId::NONE, id)
    }
}
