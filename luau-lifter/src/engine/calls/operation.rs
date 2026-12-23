//! One operation of the function against the next one of the caller, and what
//! the compiler may have done where the caller has none.

use super::{
    compare::*,
    constant::{Const, Part, Pool, Rule, parts, unescaped},
    ends::Handed,
    side::{Ask, Held, Question, Side},
};
use crate::{
    deserializer::constant::Constant,
    engine::ssa::*,
    op_code::OpCode::{self, *},
};

/// How often a loop that the compiler wrote out may run.
const ROUNDS: u32 = 32;
/// Of one assumption. Below it is which of the answers were taken.
const COST: u32 = 1 << 12;

impl<'a> Compare<'_, 'a, '_> {
    /// An operation of the function that reads or does more than its upvalues.
    pub(super) fn step(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        let mut entries = std::mem::take(&mut self.operands);
        entries.clear();
        entries.extend((0..operands(self.helper, op)).map(|index| self.resolve(self.operand(op, index))));
        let turn = match self.helper.question(op) {
            Some(question) => self.test(op, question, &entries, spot),
            None => self.act(op, &entries, spot),
        };
        self.operands = entries;
        turn
    }

    /// Whether the compiler may know a value: it is a constant, or can be.
    fn constant(&self, entry: Entry<'a>) -> bool {
        matches!(entry, Entry::Own(_)) || self.open(entry) || matches!(entry, Entry::Given(_))
    }

    /// Whether it may, and the caller did not show yet.
    fn open(&self, entry: Entry<'a>) -> bool {
        match entry {
            Entry::Folded(_) => true,
            Entry::Parameter(at) => self.written >> at & 1 == 0,
            _ => false,
        }
    }

    fn known(&self, entry: Entry<'a>) -> Option<Const<'a>> {
        match entry {
            Entry::Own(constant) | Entry::Given(constant) => Some(constant),
            _ => None,
        }
    }

    /// Whether a value counts as true, where the compiler could tell.
    fn truth(&self, entry: Entry<'a>) -> Option<bool> {
        match entry {
            Entry::Given(constant) => Some(constant.truth()),
            // Numbers and strings do, but `bit32.btest` gives a boolean.
            Entry::Folded(fold) => (self.now.folds[fold as usize].rule != Rule::Library(33)).then_some(true),
            Entry::Parameter(at) if self.now.truthy >> at & 1 != 0 => Some(true),
            Entry::Parameter(at) if self.now.falsy >> at & 1 != 0 => Some(false),
            _ => None,
        }
    }

    /// Whether the next operation of the caller has the operands of this one.
    /// Takes nothing back if not.
    /// `entries`: its operands.
    fn matches(&mut self, op: OpId, entries: &[Entry<'a>], spot: Spot) -> Option<()> {
        let swapped = self.swapped(op, entries, spot.next);
        for (index, &entry) in entries.iter().enumerate() {
            let seen = self.seen(spot.next, index ^ usize::from(swapped));
            self.unify(entry, seen)?;
        }
        Some(())
    }

    /// Of two numbers the compiler puts the constant behind: `0 + x` is `x + 0`.
    fn swapped(&self, op: OpId, entries: &[Entry<'a>], theirs: OpId) -> bool {
        let codes = (self.helper.ir.op(op).code, self.caller.ir.op(theirs).code);
        matches!(codes, (LOP_ADD, LOP_ADDK) | (LOP_MUL, LOP_MULK))
            && self.constant(entries[0])
            && !self.constant(entries[1])
            // Without lines somebody may have written it like that.
            && (!self.caller.ir.lines.is_empty()
                || self.caller.ir.value(self.caller.ir.operands(theirs)[0]).kind == Kind::Number)
    }

    fn could_match(&mut self, op: OpId, entries: &[Entry<'a>], spot: Spot) -> bool {
        let mark = self.mark();
        let matches = self.matches(op, entries, spot).is_some();
        self.undo(mark);
        matches
    }

    /// Look at the operation again with each of these taken for granted.
    fn fork(&mut self, op: OpId, spot: Spot, answers: &[(u32, Assume<'a>)]) -> Turn {
        self.now.resume = Some((op, spot));
        for (at, &(cost, assume)) in answers.iter().enumerate() {
            let mut try_ = self.spare.pop().unwrap_or_default();
            if at + 1 < answers.len() {
                try_.take_over(&self.now);
            } else {
                std::mem::swap(&mut try_, &mut self.now);
            }
            // Of answers as likely the first is tried first.
            try_.cost += cost * COST + at as u32;
            try_.assumed |= cost > 0;
            match assume {
                Assume::Give(at, constant) => {
                    try_.arguments[usize::from(at)].entry = Entry::Given(constant);
                }
                Assume::Truthy(at) => {
                    try_.truthy |= 1 << at;
                    try_.constant |= 1 << at;
                }
                Assume::Falsy(at) => {
                    try_.falsy |= 1 << at;
                    try_.constant |= 1 << at;
                }
                _ => try_.assume = Some(assume),
            }
            self.waiting.push(try_);
        }
        Turn::Forked
    }

    /// Nil or `false`, or something that counts as true.
    fn either(at: u8) -> [(u32, Assume<'a>); 2] {
        [(1, Assume::Falsy(at)), (1, Assume::Truthy(at))]
    }

    /// Something the compiler worked out of arguments that are not known.
    fn folded(&mut self, rule: Rule, operands: &[Entry<'a>]) -> Entry<'a> {
        self.now.assumed = true;
        operands.iter().for_each(|&entry| self.must_be_constant(entry));
        let start = self.now.entries.len();
        self.now.entries.extend_from_slice(operands);
        self.now.folds.push(Folding { rule, operands: Span::between(start, self.now.entries.len()) });
        Entry::Folded(self.now.folds.len() as u32 - 1)
    }

    fn must_be_constant(&mut self, entry: Entry<'a>) {
        if let Entry::Parameter(at) = entry {
            self.now.constant |= 1 << at;
        }
    }

    // ---- tests

    fn test(&mut self, op: OpId, question: Question, entries: &[Entry<'a>], spot: Spot) -> Option<Turn> {
        let asks = question.asks;
        if self.now.assume.is_none() && let Some(turn) = self.chosen(op, spot) {
            return Some(turn);
        }
        let (a, b) = (entries[0], entries.get(1).copied().unwrap_or(Entry::Own(Const::Nil)));
        let assume = self.now.assume.take();
        let outcome = if let Some(Assume::Outcome(truth)) = assume {
            entries.iter().for_each(|&entry| self.must_be_constant(entry));
            self.now.tests.push(Tested { asks, operands: [a, b], truth });
            Some(truth)
        } else if asks == Ask::Truth {
            self.truth(a)
        } else {
            let given = |entry| matches!(entry, Entry::Given(_));
            match (self.known(a), self.known(b)) {
                (Some(x), Some(y)) if given(a) || given(b) => x.compare(asks, y),
                // What counts as true is neither nil nor false.
                (Some(x), None) if asks == Ask::Equal && self.truth(b) == Some(!x.truth()) => Some(false),
                (None, Some(x)) if asks == Ask::Equal && self.truth(a) == Some(!x.truth()) => Some(false),
                _ => None,
            }
        };
        let folds = entries.iter().any(|&entry| self.open(entry)) && entries.iter().all(|&entry| self.constant(entry));
        let same = !matches!(assume, Some(Assume::Folded | Assume::Outcome(_)))
            && key(self.caller, spot.next) == key(self.helper, op);
        if same {
            let mark = self.mark();
            let matches = self.same_test(op, asks, entries, spot).is_some();
            if matches && folds && assume.is_none() {
                // It may as well be another one, behind the copy.
                self.undo(mark);
                return Some(self.fork(op, spot, &[(0, Assume::Same), (1, Assume::Folded)]));
            }
            if matches {
                self.synchronize(op, spot)?;
                let spot = Spot { cells: self.after_noise(spot), ..spot };
                if question.value.is_none() {
                    return self.part(op, spot);
                }
                let entry = self.made(spot.next, 0);
                self.write(op, 0, entry);
                return self.pass(op, spot).map(Turn::On);
            }
        }
        if let Some(truth) = outcome {
            return self.outcome(op, question, truth, spot);
        }
        if !folds {
            return None;
        }
        Some(match (asks, a, b) {
            (Ask::Truth, Entry::Parameter(at), _) => self.fork(op, spot, &Self::either(at)),
            (Ask::Equal, Entry::Parameter(at), Entry::Own(constant) | Entry::Given(constant))
            | (Ask::Equal, Entry::Own(constant) | Entry::Given(constant), Entry::Parameter(at)) => {
                self.fork(op, spot, &[(1, Assume::Give(at, constant)), (1, Assume::Outcome(false))])
            }
            _ => self.fork(op, spot, &[(1, Assume::Outcome(false)), (2, Assume::Outcome(true))]),
        })
    }

    /// The compiler puts the constant of `==` last, wherever the source has it.
    fn same_test(&mut self, op: OpId, asks: Ask, entries: &[Entry<'a>], spot: Spot) -> Option<()> {
        let mark = self.mark();
        if self.matches(op, entries, spot).is_some() {
            return Some(());
        }
        self.undo(mark);
        if asks != Ask::Equal {
            return None;
        }
        for index in 0..2 {
            let seen = self.seen(spot.next, 1 - index);
            if self.unify(entries[index], seen).is_none() {
                self.undo(mark);
                return None;
            }
        }
        Some(())
    }

    /// Go on where the compiler did the test.
    fn outcome(&mut self, op: OpId, question: Question, truth: bool, spot: Spot) -> Option<Turn> {
        if let Some(negate) = question.value {
            self.write(op, 0, Entry::Given(Const::Boolean(truth != negate)));
            return Some(Turn::On(spot));
        }
        let out = self.helper.ir.block(self.helper.ir.op(op).block).out;
        let edge = EdgeId(out.start + u32::from(truth != question.jumps_if));
        self.arrive(edge, spot)?;
        Some(Turn::Ended)
    }

    // ---- everything else

    fn act(&mut self, op: OpId, entries: &[Entry<'a>], spot: Spot) -> Option<Turn> {
        let code = plain(self.helper.ir.op(op).code);
        let same = key(self.caller, spot.next) == key(self.helper, op);
        let restored = |ir: &Ir, op: OpId| matches!(ir.op(op).form, Form::Restored(_));
        match (code, restored(&self.helper.ir, op), restored(&self.caller.ir, spot.next)) {
            (LOP_CALL, true, true) => return if same { self.restored(op, spot) } else { None },
            (LOP_CALL, true, false) if self.caller.ir.op(spot.next).code != LOP_CALL => return None,
            (LOP_CALL, true, false) | (LOP_CALL, false, true) => return self.copied(op, spot),
            _ => {}
        }
        match code {
            LOP_FORNPREP if !same => return self.write_out(op, entries, spot),
            LOP_FORNLOOP if self.now.rounds.iter().any(|round| self.step_of(round.header) == op) => {
                return self.next_round(op, spot);
            }
            LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORNLOOP | LOP_FORGLOOP => {
                return if same { self.around(op, entries, spot) } else { None };
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                if !same {
                    return None;
                }
                self.closure(op, spot)?;
                let entry = self.made(spot.next, 0);
                self.write(op, 0, entry);
                return self.pass(op, spot).map(Turn::On);
            }
            LOP_DUPTABLE => {
                if !same {
                    return None;
                }
                let missing = spot.missing | self.template(op, spot)?;
                let spot = Spot { missing, ..spot };
                let entry = self.made(spot.next, 0);
                self.write(op, 0, entry);
                return self.pass(op, spot).map(Turn::On);
            }
            _ => {}
        }
        if let Some(turn) = self.fold(op, code, entries, same, spot) {
            return turn;
        }
        if code == LOP_SETTABLE && spot.missing != 0 && let Some(field) = self.fills(entries, spot.missing) {
            self.unify(entries[2], constant_seen(self.now.fields[field].2))?;
            return Some(Turn::On(Spot { missing: spot.missing & !(1 << field), ..spot }));
        }
        if !same {
            return None;
        }
        self.matches(op, entries, spot)?;
        self.finish_operation(op, spot)
    }

    /// The operands are the same: so are the results.
    fn finish_operation(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        let (ours, theirs) = (self.helper.ir.op(op), self.caller.ir.op(spot.next));
        if ours.consumes.known() {
            let producer = |ir: &Ir, op: &Op| ir.packs[op.consumes.index()].producer;
            let made = (producer(&self.helper.ir, ours), producer(&self.caller.ir, theirs));
            if self.now.pairs.iter().rev().find(|pair| pair.0 == made.0) != Some(&made) {
                return None;
            }
        }
        let open = |ir: &Ir, op: &Op| ir.packs.get(op.produces.index()).is_some_and(|pack| pack.demand == Demand::Open);
        let (our_open, their_open) = (open(&self.helper.ir, ours), open(&self.caller.ir, theirs));
        if our_open {
            // The function may hand all results on, and the caller take some.
            let consumer = self.helper.ir.packs[ours.produces.index()].consumer;
            if !their_open && self.helper.ir.op(consumer).code != LOP_RETURN {
                return None;
            }
        } else if their_open || ours.writes.len() != theirs.writes.len() {
            return None;
        }
        self.synchronize(op, spot)?;
        for index in 0..ours.writes.len() {
            let entry = self.made(spot.next, index);
            self.write(op, index, entry);
        }
        let cells = self.after_noise(spot);
        self.pass(op, Spot { cells, ..spot }).map(Turn::On)
    }

    /// Before other code runs, shared variables have to hold what the function
    /// stored in them.
    fn synchronize(&mut self, op: OpId, spot: Spot) -> Option<()> {
        if self.cells.is_empty() && self.now.opened.is_empty() || !self.caller.noisy(spot.next) {
            return Some(());
        }
        self.own_variables_match(op, spot)?;
        self.stored(spot.cells, self.caller.before(spot.next), spot.reach)
    }

    /// Behind it they hold whatever that code left there.
    fn after_noise(&mut self, spot: Spot) -> u32 {
        if self.cells.is_empty() || !self.caller.noisy(spot.next) {
            return spot.cells;
        }
        let mut at = self.caller.before(spot.next);
        at.upto += 1;
        let cells = self.contents(at, NOWHERE);
        // Not what the operation puts there itself: that the function has to
        // store.
        let ir = &self.caller.ir;
        let written = &ir.values[ir.op(spot.next).writes.range()];
        for (index, &(_, reg)) in self.cells.iter().enumerate() {
            if written.iter().any(|value| value.reg == reg) {
                self.now.entries[cells as usize + index] = Entry::Unknown;
            }
        }
        cells
    }

    /// The header of a `for` or its step.
    fn around(&mut self, op: OpId, entries: &[Entry<'a>], spot: Spot) -> Option<Turn> {
        self.matches(op, entries, spot)?;
        self.synchronize(op, spot)?;
        let writes = self.helper.ir.op(op).writes.len();
        if writes != self.caller.ir.op(spot.next).writes.len() {
            return None;
        }
        for index in 0..writes {
            let entry = self.made(spot.next, index);
            self.write(op, index, entry);
        }
        let cells = self.after_noise(spot);
        self.part(op, Spot { cells, ..spot })
    }

    /// What the compiler may have worked out. None: nothing of the kind.
    #[allow(clippy::option_option)]
    fn fold(&mut self, op: OpId, code: OpCode, entries: &[Entry<'a>], same: bool, spot: Spot) -> Option<Option<Turn>> {
        let first = *entries.first().unwrap_or(&Entry::Unknown);
        let given = |entry: &Entry| matches!(entry, Entry::Given(_));
        let done = |this: &mut Self, entry| {
            this.write(op, 0, entry);
            Some(Some(Turn::On(spot)))
        };
        // As the compiler has it: what comes of an argument is known to it.
        let known = |entry| match entry {
            Entry::Own(constant) => Entry::Given(constant),
            entry => entry,
        };
        match code {
            LOP_NAMECALL => return self.text(op, entries, same, spot),
            LOP_GETIMPORT => {
                let builtin = self.helper.ir.op(op).builtin.filter(|&builtin| self.folds(builtin, op))?;
                return match self.now.assume.take() {
                    Some(Assume::Same) => None,
                    None if same => Some(Some(self.fork(op, spot, &[(0, Assume::Same), (1, Assume::Folded)]))),
                    _ => done(self, Entry::Library(builtin)),
                };
            }
            LOP_CALL => {
                let Entry::Library(builtin) = first else { return None };
                if self.helper.ir.op(op).consumes.known() || self.helper.ir.op(op).writes.len() != 1 {
                    return Some(None);
                }
                let result = self.work_out(Rule::Library(builtin), &entries[1..]);
                return match result {
                    Some(entry) => done(self, entry),
                    None => Some(None),
                };
            }
            LOP_AND | LOP_OR | LOP_NOT => {
                let result = |truth: bool| match code {
                    LOP_NOT => Entry::Given(Const::Boolean(!truth)),
                    _ if truth == (code == LOP_AND) => known(entries[1]),
                    _ => known(first),
                };
                if let Some(truth) = self.truth(first) {
                    return if same && self.could_match(op, entries, spot) { None } else { done(self, result(truth)) };
                }
                let assume = self.now.assume.take();
                if let Entry::Parameter(at) = first
                    && self.open(first)
                    && assume != Some(Assume::Same)
                {
                    if assume.is_none() && same && self.could_match(op, entries, spot) {
                        return Some(Some(self.fork(op, spot, &[(0, Assume::Same), (1, Assume::Folded)])));
                    }
                    return Some(Some(self.fork(op, spot, &Self::either(at))));
                }
                return None;
            }
            LOP_GETTABLE
                if !matches!(first, Entry::Given(Const::Other(_)))
                    && !(self.open(first) && self.known(entries[1]).is_some_and(|key| self.pool.is_axis(key))) =>
            {
                return None;
            }
            LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_MINUS | LOP_LENGTH
            | LOP_CONCAT | LOP_GETTABLE => {}
            _ => return None,
        }
        let assume = self.now.assume.take();
        if !entries.iter().any(|entry| given(entry) || self.open(*entry))
            || !entries.iter().all(|&entry| self.constant(entry))
            || assume == Some(Assume::Same)
        {
            return None;
        }
        if assume.is_none() && same && self.could_match(op, entries, spot) {
            if entries.iter().all(|&entry| self.known(entry).is_some()) {
                return None;
            }
            return Some(Some(self.fork(op, spot, &[(0, Assume::Same), (1, Assume::Folded)])));
        }
        match self.work_out(Rule::Code(code), entries) {
            Some(entry) => done(self, entry),
            None if same => None,
            None => Some(None),
        }
    }

    /// The result of an operation on constants, now or when they are known.
    fn work_out(&mut self, rule: Rule, operands: &[Entry<'a>]) -> Option<Entry<'a>> {
        if !operands.iter().all(|&entry| self.constant(entry)) {
            return None;
        }
        let known: Option<Vec<Const>> = operands.iter().map(|&entry| self.known(entry)).collect();
        match known {
            Some(known) => self.pool.fold(rule, &known).map(Entry::Given),
            None => Some(self.folded(rule, operands)),
        }
    }

    /// Whether the compiler can do a library call whose function this loads.
    fn folds(&self, builtin: u8, op: OpId) -> bool {
        if !self.pool.standard() || !Pool::folds(builtin) {
            return false;
        }
        let ir = &self.helper.ir;
        let block = ir.block(ir.op(op).block).ops.end;
        let call = (op.0 + 1..block).map(OpId).find(|&call| {
            ir.op(call).code == LOP_CALL && ir.op(call).builtin == Some(builtin)
        });
        call.is_some_and(|call| {
            let mut some = false;
            let all = (1..operands(self.helper, call)).all(|index| {
                let entry = self.resolve(self.operand(call, index));
                some |= !matches!(entry, Entry::Own(_));
                self.constant(entry)
            });
            some && all
        })
    }

    // ---- interpolated strings

    /// `` `{x}..` ``: constant strings are part of the text, with any other
    /// value between them written `%*`.
    #[allow(clippy::option_option)]
    fn text(&mut self, op: OpId, entries: &[Entry<'a>], same: bool, spot: Spot) -> Option<Option<Turn>> {
        let Entry::Own(Const::String(text)) = entries[0] else { return None };
        let is_format = matches!(self.helper.ir.constant(op), Some(&Constant::String(name))
            if self.pool.text(name as u32 - 1) == b"format");
        if !is_format || self.helper.ir.op(op).consumes.known() || self.helper.ir.op(op).writes.len() != 1 {
            return None;
        }
        if !parts(self.pool.text(text)).any(|part| matches!(part, Part::Hole)) {
            return None;
        }
        Some(self.fill_text(op, text, &entries[1..], same, spot))
    }

    fn fill_text(&mut self, op: OpId, text: u32, holes: &[Entry<'a>], same: bool, spot: Spot) -> Option<Turn> {
        let theirs = spot.next;
        let format = matches!((self.helper.ir.constant(op), self.caller.ir.constant(theirs)),
            (Some(Constant::String(a)), Some(Constant::String(b))) if a == b);
        let target = if format && (same || self.caller.ir.op(theirs).code == LOP_NAMECALL) {
            self.seen(theirs, 0).constant
        } else {
            None
        };
        let Some(Const::String(target)) = target else {
            // Constant strings alone leave one constant.
            let entry = self.work_out(Rule::Text(text), holes)?;
            self.write(op, 0, entry);
            return Some(Turn::On(spot));
        };
        if self.caller.ir.op(theirs).writes.len() != 1 || self.caller.ir.op(theirs).consumes.known() {
            return None;
        }
        let ours: Vec<Option<Vec<u8>>> = parts(self.pool.text(text)).map(|part| match part {
            Part::Text(text) => Some(text.to_vec()),
            Part::Hole => None,
        }).collect();
        let whole = self.pool.text(target).to_vec();
        let mut found = Vec::new();
        let mut budget = 4096;
        let count = operands(self.caller, theirs) - 1;
        if self.align(&ours, &whole, holes, count, &mut found, &mut budget).is_none() {
            // The next text of the caller is another one.
            let entry = self.work_out(Rule::Text(text), holes)?;
            self.write(op, 0, entry);
            return Some(Turn::On(spot));
        }
        for (&hole, filled) in holes.iter().zip(&found) {
            let seen = match filled {
                Filled::Operand(index) => self.seen(theirs, 1 + index),
                Filled::Text(text) => constant_seen(self.pool.intern(text)?),
            };
            self.unify(hole, seen)?;
        }
        self.finish_operation(op, spot)
    }

    /// Which operand or constant string of the caller stands in each hole.
    fn align(
        &self,
        ours: &[Option<Vec<u8>>],
        rest: &[u8],
        holes: &[Entry<'a>],
        operands: usize,
        found: &mut Vec<Filled>,
        budget: &mut u32,
    ) -> Option<()> {
        *budget = budget.checked_sub(1)?;
        let Some((part, behind)) = ours.split_first() else {
            let used = found.iter().filter(|filled| matches!(filled, Filled::Operand(_))).count();
            return (rest.is_empty() && used == operands).then_some(());
        };
        if let Some(text) = part {
            return self.align(behind, rest.strip_prefix(&text[..])?, holes, operands, found, budget);
        }
        let at = found.len();
        if let Some(rest) = rest.strip_prefix(b"%*") {
            let used = found.iter().filter(|filled| matches!(filled, Filled::Operand(_))).count();
            if used < operands {
                found.push(Filled::Operand(used));
                if self.align(behind, rest, holes, operands, found, budget).is_some() {
                    return Some(());
                }
                found.truncate(at);
            }
        }
        let hole = *holes.get(at)?;
        let given = match hole {
            Entry::Given(Const::String(id)) => Some(self.pool.text(id)),
            _ if self.open(hole) => None,
            _ => return None,
        };
        // The longest one first: what follows it may be in it as well.
        let end = rest.windows(2).position(|pair| pair == b"%*").unwrap_or(rest.len());
        for end in (0..=end).rev() {
            let text: Vec<u8> = unescaped(&rest[..end]).collect();
            if given.is_some_and(|given| given != text) {
                continue;
            }
            found.push(Filled::Text(text));
            if self.align(behind, &rest[end..], holes, operands, found, budget).is_some() {
                return Some(());
            }
            found.truncate(at);
        }
        None
    }

    // ---- tables

    /// `{ x = a, y = 2 }`: the template of the caller has the constants that
    /// arguments are. Tells which fields the function has yet to store.
    fn template(&mut self, op: OpId, spot: Spot) -> Option<u64> {
        let fields = |ir: &Ir<'a>, op: OpId| -> Option<Vec<(Const<'a>, Option<Const<'a>>)>> {
            let at = |index: usize| ir.constants.get(index).map(Pool::constant);
            match ir.constant(op)? {
                Constant::Table(keys) => keys.iter().map(|&key| Some((at(key)?, None))).collect(),
                Constant::TableWithConstants(pairs) => {
                    let value = |index: i32| usize::try_from(index).ok().and_then(at);
                    pairs.iter().map(|&(key, index)| Some((at(key)?, value(index)))).collect()
                }
                _ => None,
            }
        };
        let (ours, theirs) = (fields(&self.helper.ir, op)?, fields(&self.caller.ir, spot.next)?);
        let table = ValueId(self.caller.ir.op(spot.next).writes.start);
        let mut missing = 0;
        for (our, their) in ours.into_iter().zip(theirs) {
            match (our, their) {
                ((key, value), (other, given)) if key != other || value.is_some() && value != given => return None,
                ((key, None), (_, Some(given))) => {
                    missing |= 1u64.checked_shl(self.now.fields.len() as u32)?;
                    self.now.fields.push((table, key, given));
                }
                _ => {}
            }
        }
        Some(missing)
    }

    /// The field a store is of, if the table of the caller has it from the start.
    fn fills(&self, entries: &[Entry<'a>], missing: u64) -> Option<usize> {
        let (Entry::Same(Held { value: table, epoch: 0 }), Some(key)) = (entries[0], self.known(entries[1])) else {
            return None;
        };
        let mut fields = self.now.fields.iter().enumerate();
        Some(fields.find(|&(at, &(of, field, _))| missing >> at & 1 != 0 && of == table && field == key)?.0)
    }

    /// Whether an operation reads a table that lacks fields so far, for more
    /// than to store in it.
    pub(super) fn sees_unfinished(&self, op: OpId, missing: u64) -> bool {
        let ir = &self.helper.ir;
        let stores = plain(ir.op(op).code) == LOP_SETTABLE;
        let tables = |held: Held| {
            self.now.fields.iter().enumerate().any(|(at, field)| missing >> at & 1 != 0 && field.0 == held.value)
        };
        ir.operands(op).iter().skip(usize::from(stores)).any(|&value| {
            matches!(self.entry(value, self.helper.before(op)), Entry::Same(held) if tables(held))
        })
    }

    // ---- functions made in the copy

    fn closure(&mut self, op: OpId, spot: Spot) -> Option<()> {
        let theirs = spot.next;
        let (helper, caller) = (self.helper, self.caller);
        let itself = (ValueId(helper.ir.op(op).writes.start), ValueId(caller.ir.op(theirs).writes.start));
        let (ours, others) = (helper.captures(op), caller.captures(theirs));
        if ours.len() != others.len() {
            return None;
        }
        for (&our, &their) in ours.iter().zip(others) {
            match (our, their) {
                (Capture::Value(a), Capture::Value(b)) if (a, b) == itself => {}
                (Capture::Value(a), Capture::Value(b)) => {
                    self.unify(self.entry(a, helper.before(op)), self.look(b, caller.before(theirs)))?;
                }
                (Capture::Shared(a), Capture::Shared(b)) => {
                    let regs = (helper.ir.value(a).reg, caller.ir.value(b).reg);
                    if (a, b) != itself {
                        self.unify(self.entry(a, helper.before(op)), self.look(b, caller.before(theirs)))?;
                    }
                    match self.now.opened.iter().find(|pair| pair.0 == regs.0 || pair.1 == regs.1) {
                        Some(&known) if known != regs => return None,
                        Some(_) => {}
                        None => self.now.opened.push(regs),
                    }
                }
                (Capture::Parent(slot), their) => match (self.places[usize::from(slot)], their) {
                    (Variable::Slot(slot), Capture::Parent(other)) if slot == self.slot(other) => {}
                    (Variable::Value(held), Capture::Value(value)) if caller.read(value, caller.before(theirs)) == held => {}
                    (Variable::Cell(reg), Capture::Shared(value)) if caller.ir.value(value).reg == reg => {}
                    _ => return None,
                },
                _ => return None,
            }
        }
        Some(())
    }

    // ---- loops the compiler wrote out

    fn step_of(&self, header: OpId) -> OpId {
        match self.helper.ir.op(header).form {
            Form::For { step, .. } => step,
            _ => OpId::NONE,
        }
    }

    fn write_out(&mut self, op: OpId, entries: &[Entry<'a>], spot: Spot) -> Option<Turn> {
        let number = |entry| self.known(entry)?.as_number();
        let (index, step) = (number(entries[0])?, number(entries[2])?);
        let limit = match entries[1] {
            Entry::Parameter(at) if self.open(entries[1]) => {
                let answers: Vec<_> = (1..=ROUNDS / 2)
                    .map(|count| (1, Assume::Give(at, Const::number(index + step * f64::from(count - 1)))))
                    .collect();
                return Some(self.fork(op, spot, &answers));
            }
            limit => number(limit)?,
        };
        let out = self.helper.ir.block(self.helper.ir.op(op).block).out;
        self.now.rounds.push(Round { header: op, index, limit, step, count: 0 });
        self.start_round(EdgeId(out.start + 1), EdgeId(out.start), spot)
    }

    fn next_round(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        let round = self.now.rounds.last_mut()?;
        round.index += round.step;
        round.count += 1;
        if round.count > ROUNDS {
            return None;
        }
        let out = self.helper.ir.block(self.helper.ir.op(op).block).out;
        self.start_round(EdgeId(out.start), EdgeId(out.start + 1), spot)
    }

    /// Another round over one edge, or out of the loop over the other.
    fn start_round(&mut self, body: EdgeId, end: EdgeId, spot: Spot) -> Option<Turn> {
        let &Round { header, index, limit, step, .. } = self.now.rounds.last()?;
        let goes = if step > 0.0 { index <= limit } else { limit <= index };
        if !goes {
            self.now.rounds.pop();
            self.arrive(end, spot)?;
            return Some(Turn::Ended);
        }
        self.write(header, 0, Entry::Given(Const::number(index)));
        // Loops inside begin anew.
        let blocks = self.helper.ir.op(header).block.index() + 1..=self.helper.ir.op(self.step_of(header)).block.index();
        self.now.heads[blocks].fill(NOWHERE);
        self.arrive(body, spot)?;
        Some(Turn::Ended)
    }

    // ---- calls that are back already

    /// One side calls a function the compiler copied on the other.
    fn copied(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        let (ours, theirs) = (self.helper.ir.op(op), self.caller.ir.op(spot.next));
        let place = self.called(spot.next)?;
        let same = match ours.form {
            Form::Restored(at) => match self.helper.ir.restored[at as usize].callee {
                Callee::Outer { home, pc } => (home, pc) == place,
                Callee::Made(_) => {
                    let made = self.entry(self.helper.ir.operands(op)[0], self.helper.before(op));
                    matches!(made, Entry::Same(held) if self.made_at(held.value) == Some(place))
                }
            },
            _ => match self.operand(op, 0) {
                Entry::Function(slot) => self.functions.ours[usize::from(slot)] == Some(place),
                Entry::Same(held) => self.made_at(held.value) == Some(place),
                // The caller handed the function over.
                parameter @ Entry::Parameter(_) if place.0 == self.caller.ir.proto() => {
                    let made = ValueId(self.caller.ir.op(self.caller.ir.by_pc[place.1.index()]).writes.start);
                    self.unify(parameter, self.look(made, self.caller.before(spot.next)))?;
                    true
                }
                _ => false,
            },
        };
        let open = |ir: &Ir, op: &Op| {
            op.consumes.known() || ir.packs.get(op.produces.index()).is_some_and(|pack| pack.demand == Demand::Open)
        };
        if !same || open(&self.caller.ir, theirs) || ours.consumes.known() {
            return None;
        }
        self.arguments_match(op, spot)?;
        self.behind_call(op, spot)
    }

    /// The arguments of two calls of one function, put back or not.
    fn arguments_match(&mut self, op: OpId, spot: Spot) -> Option<()> {
        // What a written call does not pass is nil, one put back does not say.
        let handed = |side: &Side<'a>, op: OpId| match side.ir.op(op).form {
            Form::Restored(_) => (side.handed(op), Handed::Nothing),
            _ => {
                let values = side.ir.operands(op)[1..].iter();
                (values.map(|&value| Handed::Value(value)).collect(), Handed::Constant(Const::Nil))
            }
        };
        let ((ours, no_more), (theirs, nor_there)) = (handed(self.helper, op), handed(self.caller, spot.next));
        for index in 0..ours.len().max(theirs.len()) {
            let our = ours.get(index).copied().unwrap_or(no_more);
            let their = theirs.get(index).copied().unwrap_or(nor_there);
            let entry = match our {
                Handed::Value(value) => Some(self.entry(value, self.helper.before(op))),
                Handed::Constant(constant) => Some(Entry::Own(constant)),
                Handed::Unsaid => None,
                Handed::Nothing => continue,
            };
            let seen = match their {
                Handed::Value(value) => Some(self.look(value, self.caller.before(spot.next))),
                Handed::Constant(constant) => Some(constant_seen(constant)),
                Handed::Unsaid => None,
                Handed::Nothing => continue,
            };
            match (entry, seen) {
                (Some(entry), Some(seen)) => self.unify(entry, seen)?,
                (Some(entry), None) => self.is_false(entry)?,
                (None, Some(seen)) => seen.constant.filter(|constant| !constant.truth()).map(|_| ())?,
                (None, None) => {}
            }
        }
        Some(())
    }

    /// Whether a value is nil or `false`, as far as the compiler knew.
    fn is_false(&mut self, entry: Entry<'a>) -> Option<()> {
        match self.resolve(entry) {
            Entry::Own(constant) | Entry::Given(constant) => (!constant.truth()).then_some(()),
            Entry::Parameter(at) if self.now.truthy >> at & 1 == 0 => {
                self.now.falsy |= 1 << at;
                self.now.constant |= 1 << at;
                Some(())
            }
            Entry::Folded(fold) => {
                self.now.equations.push((fold, Const::Boolean(false)));
                Some(())
            }
            _ => None,
        }
    }

    /// The same function on both sides, called with the same arguments.
    fn restored(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        self.arguments_match(op, spot)?;
        self.behind_call(op, spot)
    }

    fn behind_call(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        self.synchronize(op, spot)?;
        let count = self.helper.ir.op(op).writes.len().min(self.caller.ir.op(spot.next).writes.len());
        for index in 0..count {
            let entry = self.made(spot.next, index);
            self.write(op, index, entry);
        }
        let cells = self.after_noise(spot);
        self.pass(op, Spot { cells, ..spot }).map(Turn::On)
    }
}

enum Filled {
    Operand(usize),
    Text(Vec<u8>),
}
