//! Stores that are one statement together. `t[k] += v` evaluates the table and
//! the key once, for two operations. `a, b = f()` moves the results of a call
//! down to where they belong. `a, b = b, a` keeps a value in a register above
//! while the variable it was in is stored, and the values of `t.x, t.y = v, w`
//! are all there before the first store.

use super::{operands::framed, webs::Webs, *};
use crate::{engine::program::Ops, instruction::Word, op_code::OpCode::*};

const ARITHMETIC: Ops = Ops::of(&[
    LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_IDIV, LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_MODK,
    LOP_POWK, LOP_IDIVK, LOP_CONCAT,
]);

/// More targets read better as statements.
const TARGETS: usize = 4;

/// How far a value kept for later may stand from its store.
const NEAR: u32 = 32;

pub(super) struct Finder<'x, 'a> {
    pub ir: &'x Ir<'a>,
    pub operands: &'x mut Operands,
    pub webs: &'x mut Webs,
    pub plan: &'x mut Plan,
    /// By value, if there are choices: only an operand of one of them.
    pub inner: &'x [bool],
    /// Copies of results that go to the variable of the copy at once.
    pub direct: &'x mut Vec<OpId>,
    pub compounds: &'x mut bool,
}

impl Finder<'_, '_> {
    pub(super) fn find(&mut self) {
        let ir = self.ir;
        // The stores of a run that was looked at already.
        let mut done = OpId(0);
        for at in 0..self.operands.moves.len() {
            let id = self.operands.moves[at];
            let op = ir.op(id);
            match op.code {
                LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN if self.plan.acts[id.index()] == Act::Statement => {
                    self.compound(id);
                    if id >= done {
                        done = self.targets(id);
                    }
                }
                LOP_SETUPVAL if id >= done && self.plan.acts[id.index()] == Act::Statement => {
                    done = self.targets(id);
                }
                LOP_CALL | LOP_NAMECALL if op.writes.len() > 1 => {
                    let end = self.results(id);
                    if end == id {
                        self.directly(id);
                    }
                    done = done.max(end);
                }
                LOP_MOVE if id >= done => {
                    if let Some(end) = self.exchange(id) {
                        done = end;
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether an operation stores its one result into a variable.
    fn stores(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        op.writes.len() == 1 && {
            let value = op.writes.start as usize;
            match self.plan.acts[id.index()] {
                Act::Store => true,
                Act::Place => self.ir.values[value].joined != 0 && self.inner.get(value) != Some(&true),
                Act::Forward => self.operands.seen_through(ValueId(op.writes.start)),
                _ => false,
            }
        }
    }

    /// The operation that makes a value which stands at its one reader.
    fn placed(&self, value: ValueId) -> Option<OpId> {
        let maker = self.ir.maker(value)?;
        let stands = matches!(self.plan.acts[maker.index()], Act::Place | Act::Forward | Act::Literal(_));
        (stands && !self.operands.of[value.index()].forced && self.operands.of[value.index()].uses == 1).then_some(maker)
    }

    /// `t[k] = t[k] + v` where the table was looked up once.
    fn compound(&mut self, store: OpId) {
        let ir = self.ir;
        let operands = ir.operands(store);
        let Some((&value, places)) = operands.split_last() else { return };
        let Some(maker) = self.placed(value).filter(|&maker| ARITHMETIC.has(ir.op(maker).code)) else { return };
        let Some(mut read) = self.placed(ir.operands(maker)[0]) else { return };
        if self.plan.acts[read.index()] == Act::Forward {
            let Some(copied) = self.placed(ir.operands(read)[0]) else { return };
            read = copied;
        }
        let same = match (ir.word(store), ir.word(read)) {
            (Word { code: LOP_SETTABLE, .. }, Word { code: LOP_GETTABLE, .. }) => true,
            (
                Word { code: LOP_SETTABLEN, c, .. },
                Word { code: LOP_GETTABLEN, c: d, .. },
            ) => c == d,
            _ => {
                let name = |op: OpId| match ir.constant(op) {
                    Some(&crate::deserializer::constant::Constant::String(name)) => Some(name),
                    _ => None,
                };
                (ir.op(store).code, ir.op(read).code) == (LOP_SETTABLEKS, LOP_GETTABLEKS) && name(store) == name(read)
            }
        };
        if !same || self.plan.acts[read.index()] != Act::Place || ir.operands(read) != places {
            return;
        }
        // What no variable holds stands in place for the two.
        for &place in places {
            let Some(maker) = ir.maker(place).filter(|&maker| ir.op(maker).writes.len() == 1) else { continue };
            let only = self.operands.of[place.index()].uses == 2
                && ir.value(place).joined == 0
                && !self.operands.of[place.index()].captured
                && !self.operands.of[place.index()].shared
                && !ir.value(place).range.known()
                && self.plan.acts[maker.index()] == Act::Store
                && ir.op(maker).code != LOP_MOVE;
            if only {
                self.operands.of[place.index()].uses = 1;
                self.operands.of[place.index()].reader = read;
                self.operands.of[place.index()].forced = false;
                self.plan.acts[maker.index()] = Act::Place;
            }
        }
        self.plan.acts[store.index()] = Act::Compound { read };
        *self.compounds = true;
    }

    /// A run of stores into tables, or into upvalues, whose values were all
    /// there before the first of them. Gives the end of the run.
    fn targets(&mut self, first: OpId) -> OpId {
        let ir = self.ir;
        let mut end = first;
        let upvalues = ir.op(first).code == LOP_SETUPVAL;
        while let Some(op) = ir.ops.get(end.index())
            && matches!(op.code, LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUPVAL)
            && (op.code == LOP_SETUPVAL) == upvalues
            && self.plan.acts[end.index()] == Act::Statement
            && op.block == ir.op(first).block
        {
            end.0 += 1;
        }
        let count = (end.0 - first.0) as usize;
        if !(2..=TARGETS).contains(&count) {
            return end;
        }
        let mut last: Option<(Reg, OpId)> = None;
        for store in (first.0..end.0).map(OpId) {
            let &value = ir.operands(store).last().expect("a store has a value");
            let Some(maker) = self.placed(value) else { return end };
            let (line, stored) = (ir.line(maker), ir.line(store));
            let reg = ir.value(value).reg;
            // A line above would make it a variable.
            if maker > first
                || line != 0 && line < stored
                || last.is_some_and(|(before, made)| reg.0 != before.0.wrapping_add(1) || made > maker)
                || (first.0..store.0).any(|other| self.is_same_place(OpId(other), store))
            {
                return end;
            }
            last = Some((reg, maker));
        }
        let start = self.plan.stores.len();
        self.plan.stores.extend((first.0..end.0).map(OpId));
        self.assign(start, OpId::NONE);
        end
    }

    fn is_same_place(&self, a: OpId, b: OpId) -> bool {
        let ir = self.ir;
        let (x, y) = (ir.operands(a), ir.operands(b));
        ir.op(a).code == ir.op(b).code
            && x[..x.len() - 1] == y[..y.len() - 1]
            && {
                let (word, other) = (ir.word(a), ir.word(b));
                match word.code {
                    LOP_SETUPVAL => word.b == other.b,
                    LOP_SETTABLEN => word.c == other.c,
                    LOP_SETTABLE => true,
                    _ => word.aux == other.aux,
                }
            }
    }

    /// `a, b = f()`: every result that is read is moved to its target at once.
    /// Gives the end of the moves.
    fn results(&mut self, call: OpId) -> OpId {
        let ir = self.ir;
        let op = ir.op(call);
        if self.plan.acts[call.index()] != Act::Store {
            return call;
        }
        let used = |at: usize| self.operands.used(ir, ValueId(at as u32));
        let count = op.writes.range().take_while(|&value| used(value)).count();
        if count == 0 || op.writes.range().skip(count).any(used) {
            return call;
        }
        // Which of two values one variable gets nobody can tell.
        let target = |store: OpId| match ir.op(store).code {
            LOP_MOVE => Some((LOP_MOVE, ir.values[ir.op(store).writes.start as usize].reg.0)),
            LOP_SETUPVAL => Some((LOP_SETUPVAL, ir.word(store).b)),
            _ => None,
        };
        // Behind a call put back the results go to a frame first.
        let start = self.plan.stores.len();
        let mut last = call;
        let mut copies = 0;
        for value in op.writes.range().take(count) {
            let another = |store| self.plan.stores[start..].iter().all(|&other| target(store).is_none() || target(other) != target(store));
            let store = self.result(ValueId(value as u32)).filter(|&(store, _)| store > last && another(store));
            let Some((store, between)) = store else {
                self.plan.stores.truncate(start);
                return call;
            };
            self.plan.stores.push(store);
            (last, copies) = (store, copies + between);
        }
        let end = OpId(last.0 + 1);
        let stores = std::mem::take(&mut self.plan.stores);
        let moves = |id: OpId| self.plan.acts[id.index()] == Act::Forward;
        let between = (call.0 + 1..last.0).map(OpId).filter(|&id| moves(id) && !stores[start..].contains(&id)).count();
        self.plan.stores = stores;
        if ir.op(last).block != op.block || between != copies || (last.0 - call.0) as usize != copies + count {
            self.plan.stores.truncate(start);
            return call;
        }
        self.operands.of[op.writes.range()].iter_mut().for_each(|of| of.forced = false);
        self.plan.acts[call.index()] = Act::Place;
        if count == 1 {
            // One result alone is an operand like any other.
            self.plan.stores.truncate(start);
            return end;
        }
        for at in start..self.plan.stores.len() {
            let store = self.plan.stores[at];
            for value in ir.op(store).writes.range() {
                self.operands.of[value].forced = true;
                self.plan.acts[store.index()] = Act::Store;
            }
        }
        self.assign(start, call);
        end
    }

    /// Some results of a call are in their variable at once, and the others are
    /// copied to theirs right behind it: the call stores them there.
    fn directly(&mut self, call: OpId) {
        let ir = self.ir;
        let op = ir.op(call);
        let used = |at: usize| self.operands.used(ir, ValueId(at as u32));
        let count = op.writes.range().take_while(|&value| used(value)).count();
        // A name for what nobody reads would need a line of its own.
        if self.plan.acts[call.index()] != Act::Store || op.writes.range().skip(count).any(used) {
            return;
        }
        for at in op.writes.range().take(count) {
            let copy = self.operands.of[at].reader;
            let once = self.operands.of[at].uses == 1 && ir.values[at].joined == 0 && !ir.values[at].range.known();
            if !once || self.operands.of[at].captured || self.operands.of[at].shared {
                continue;
            }
            let moves = |id: OpId| ir.op(id).code == LOP_MOVE && ir.op(id).form == Form::Plain;
            if !moves(copy) || ir.op(copy).block != op.block || !self.stores(copy) || self.is_apart(copy, ValueId(at as u32)) {
                continue;
            }
            let to = ir.op(copy).writes.start as usize;
            let reg = ir.values[to].reg;
            let apart = |id: OpId| {
                let between = ir.op(id);
                between.form == Form::Dead
                    || moves(id)
                        && ir.value(ir.operands(id)[0]).reg != reg
                        && ir.values[between.writes.start as usize].reg != reg
            };
            if !self.operands.of[to].captured
                && !self.operands.of[to].shared
                && op.writes.range().all(|other| ir.values[other].reg != reg)
                && (call.0 + 1..copy.0).map(OpId).all(apart)
            {
                self.webs.join(ValueId(at as u32), ValueId(to as u32));
                self.operands.of[at].forced = false;
                self.direct.push(copy);
            }
        }
    }

    /// Whether a copy of a result goes down to a variable that was there, on a line
    /// below the call: that is another statement. A new variable, above, would be
    /// a second name for the result.
    fn is_apart(&self, copy: OpId, result: ValueId) -> bool {
        let ir = self.ir;
        let call = ir.maker(result).map_or(0, |call| ir.line(call));
        call != 0 && ir.line(copy) > call && ir.values[ir.op(copy).writes.start as usize].reg < ir.value(result).reg
    }

    /// Where a result of a call is stored, and how many copies stand between.
    fn result(&self, result: ValueId) -> Option<(OpId, usize)> {
        let ir = self.ir;
        let (mut value, mut copies) = (result, 0);
        loop {
            let at = value.index();
            let once = self.operands.of[at].uses == 1 && ir.value(value).joined == 0 && !self.operands.of[at].captured;
            if !once || self.operands.of[at].shared || ir.value(value).range.known() {
                return None;
            }
            let store = self.operands.of[at].reader;
            if ir.operands(store).last() != Some(&value) {
                return None;
            }
            match ir.op(store).code {
                LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETGLOBAL | LOP_SETUPVAL => {
                    return (self.plan.acts[store.index()] == Act::Statement).then_some((store, copies));
                }
                LOP_MOVE if ir.op(store).form == Form::Plain => {}
                _ => return None,
            }
            let to = ValueId(ir.op(store).writes.start);
            let down = ir.value(to).reg < ir.value(value).reg;
            if self.stores(store) {
                return (down && !self.is_apart(store, result)).then_some((store, copies));
            }
            if self.plan.acts[store.index()] != Act::Forward {
                return None;
            }
            let reader = self.operands.of[to.index()].reader;
            let down_again = ir.op(reader).code == LOP_MOVE && self.goes_down(reader);
            if down && !framed(ir, reader, to) && !down_again {
                return (!self.is_apart(store, result)).then_some((store, copies));
            }
            (value, copies) = (to, copies + 1);
        }
    }

    /// A value is kept in a register above while its variable is stored, and
    /// then goes down to a variable: all the stores up to there are one.
    fn exchange(&mut self, last: OpId) -> Option<OpId> {
        let ir = self.ir;
        let first = self.kept(last)?;
        let top = ir.values[ir.op(first).writes.start as usize].reg;
        // The stores between belong to it, and so do more values kept.
        let mut stores: Vec<(OpId, OpId)> = vec![(first, last)];
        let mut at = first.0 + 1;
        let mut end = last;
        while at <= end.0 {
            let id = OpId(at);
            at += 1;
            let op = ir.op(id);
            if id == last || op.form == Form::Dead {
                continue;
            }
            match self.plan.acts[id.index()] {
                Act::Nothing => continue,
                _ if self.stores(id) || self.replaces(id, top) => {
                    if stores.iter().all(|&(_, store)| store != id) {
                        stores.push((id, id));
                    }
                }
                Act::Place | Act::Forward if op.writes.len() == 1 => {
                    // An operand of one of them; one read behind is kept too.
                    let reader = self.operands.of[op.writes.start as usize].reader;
                    if reader > end && self.kept(reader) == Some(id) && reader.0 == end.0 + 1 {
                        end = reader;
                    }
                    if reader > end {
                        return None;
                    }
                    if reader.known()
                        && self.goes_down(reader)
                        && self.placed(ValueId(op.writes.start)) == Some(id)
                        && reader != last
                    {
                        stores.push((id, reader));
                    }
                    continue;
                }
                _ => return None,
            }
        }
        // Every value is what the variables held before the first store.
        let stored =
            |value: ValueId| ir.maker(value).is_some_and(|maker| stores.iter().any(|&(_, store)| store == maker));
        let reads = (first.0..=end.0).flat_map(|at| ir.operands(OpId(at)));
        if !(2..=TARGETS).contains(&stores.len()) || reads.into_iter().any(|&read| stored(read)) {
            return None;
        }
        // A copy that one reader alone needs is no statement by itself, unless it
        // goes to a parameter. One statement is not worth another one.
        let to = |store: OpId| ir.values[ir.op(store).writes.start as usize].reg;
        if stores.iter().filter(|&&(_, store)| self.stores(store) || to(store).0 < ir.parameters).count() < 2 {
            return None;
        }
        stores.sort_unstable();
        // Which of two values one variable gets nobody can tell.
        let reg = |&(_, store): &(OpId, OpId)| to(store);
        if (1..stores.len()).any(|at| stores[..at].iter().any(|other| reg(other) == reg(&stores[at]))) {
            return None;
        }
        // Those that closures share are the variables that were read, not new
        // ones, and nobody looks at them between the stores.
        let quiet = || ir.ops[first.index()..=end.index()].iter().all(|op| op.effect == Effect::Pure);
        let settled = |&(_, store): &(OpId, OpId)| {
            let value = ValueId(ir.op(store).writes.start);
            let mut reads = (first.0..=end.0).flat_map(|at| ir.operands(OpId(at)));
            !self.operands.of[value.index()].shared || reads.any(|&read| self.webs.one(read, value)) && quiet()
        };
        if !stores.iter().all(settled) {
            return None;
        }
        for &(_, store) in &stores {
            let value = ValueId(ir.op(store).writes.start);
            let old = (first.0..=end.0)
                .flat_map(|at| ir.operands(OpId(at)))
                .find(|&&read| ir.value(read).reg == ir.value(value).reg && !self.operands.of[read.index()].captured);
            if let Some(&old) = old
                && !self.operands.of[value.index()].captured
            {
                self.webs.join(old, value);
            }
            self.operands.of[value.index()].forced = true;
        }
        let start = self.plan.stores.len();
        self.plan.stores.extend(stores.iter().map(|&(_, store)| store));
        self.assign(start, OpId::NONE);
        Some(OpId(end.0 + 1))
    }

    fn goes_down(&self, copy: OpId) -> bool {
        let ir = self.ir;
        ir.op(copy).code == LOP_MOVE
            && ir.op(copy).form == Form::Plain
            && ir.values[ir.op(copy).writes.start as usize].reg < ir.value(ir.operands(copy)[0]).reg
    }

    /// Whether a copy goes to a variable below the values that are kept, though
    /// one reader alone would do without it.
    fn replaces(&self, id: OpId, top: Reg) -> bool {
        let op = self.ir.op(id);
        self.plan.acts[id.index()] == Act::Forward
            && op.code == LOP_MOVE
            && op.form == Form::Plain
            && self.ir.values[op.writes.start as usize].reg < top
    }

    /// The operation that makes the value a MOVE takes down to its variable, if
    /// a variable that value was read from is stored in between.
    fn kept(&self, copy: OpId) -> Option<OpId> {
        let ir = self.ir;
        if !self.goes_down(copy) || !self.stores(copy) && self.plan.acts[copy.index()] != Act::Forward {
            return None;
        }
        let maker = self.placed(ir.operands(copy)[0])?;
        if ir.op(maker).block != ir.op(copy).block || copy.0 - maker.0 > NEAR || copy.0 == maker.0 + 1 {
            return None;
        }
        let reads =
            |reg: Reg| ir.operands(maker).iter().any(|&read| ir.value(read).reg == reg && !framed(ir, maker, read));
        let top = ir.value(ir.operands(copy)[0]).reg;
        let between = (maker.0 + 1..copy.0).map(OpId);
        let mut stores = between.filter(|&id| self.stores(id) || self.replaces(id, top));
        stores.any(|id| reads(ir.values[ir.op(id).writes.start as usize].reg)).then_some(maker)
    }

    /// One statement of the stores noted from `start` on.
    fn assign(&mut self, start: usize, call: OpId) {
        self.plan.multiples.push(Multiple { stores: Span::between(start, self.plan.stores.len()), call });
    }
}

/// The members say nothing by themselves, but for the last.
pub(super) fn finish(plan: &mut Plan) {
    for (at, assignment) in plan.multiples.iter().enumerate() {
        let stores = &plan.stores[assignment.stores.range()];
        let last = stores.iter().copied().max().expect("two stores or more");
        for &store in stores {
            plan.acts[store.index()] = if store == last { Act::Multiple(at as u32) } else { Act::Nothing };
        }
    }
}

/// A declaration with several values is about so many letters wide at most, and
/// one of them so many.
const WIDE: usize = 88;
const VALUE: usize = 24;
/// What a variable is called has about so many.
const NAME: usize = 5;

/// `local x, y = p.X, p.Y`: make one statement of declarations if they were one.
/// Their registers are taken before the first value is worked out, so what that
/// needs stands above them all. Only for what is looked up or calculated from
/// little: a call is a step and has a line of its own.
pub(super) fn together(program: &Program<'_>, ir: &Ir<'_>, plan: &mut Plan, run: &[(OpId, VarId)]) {
    let (&[(start, first), ..], &[.., (last, _)]) = (run, run) else { return };
    if run.len() > TARGETS {
        return;
    }
    // Where the statement begins, and what is between two values: their operands.
    let is_part = |id: OpId| match plan.acts[id.index()] {
        Act::Place | Act::Forward => true,
        Act::Nothing => ir.op(id).form == Form::Dead,
        _ => false,
    };
    let block = ir.block(ir.op(start).block).ops.start;
    let mut from = (block..start.0).rev().take_while(|&at| is_part(OpId(at))).last().unwrap_or(start.0);
    let above = plan.vars[first.index()].reg.0 + run.len() as u8;
    let mut wide = "local = ".len();
    for (at, &(id, _)) in run.iter().enumerate() {
        let own = |read: &ValueId| run[..at].iter().any(|&(_, var)| var == plan.variable[read.index()]);
        let below = |op: &Op| at + 1 != run.len() && op.writes.range().any(|made| ir.values[made].reg.0 < above);
        let parts = (from..id.0).map(OpId);
        if plan.acts[id.index()] != Act::Store
            || ir.op(id).writes.len() != 1
            || ir.op(id).code == LOP_LOADNIL
            || parts.clone().any(|part| !is_part(part) || below(ir.op(part)))
            || parts.chain([id]).any(|part| plan.operands(ir.op(part)).iter().any(own))
        {
            return;
        }
        let Some(value) = width(program, ir, plan, id, VALUE) else { return };
        // `x` for `p.X`.
        wide += value + key(program, ir, id).unwrap_or(NAME) + 2 * ", ".len();
        from = id.0 + 1;
    }
    if wide > WIDE {
        return;
    }
    let stores = plan.stores.len();
    for &(id, var) in run {
        plan.stores.push(id);
        plan.vars[var.index()].home = Home::At(last);
        plan.acts[id.index()] = Act::Nothing;
    }
    plan.acts[last.index()] = Act::Multiple(plan.multiples.len() as u32);
    plan.multiples.push(Multiple { stores: Span::between(stores, plan.stores.len()), call: OpId::NONE });
}

/// About how many letters an operation is with its operands in place. None: more
/// than so many, or something in it does more than to look up and calculate.
fn width(program: &Program<'_>, ir: &Ir<'_>, plan: &Plan, id: OpId, most: usize) -> Option<usize> {
    let op = ir.op(id);
    if matches!(op.effect, Effect::Call | Effect::Allocate) {
        return None;
    }
    let mut all = match op.code {
        LOP_MOVE => 0,
        LOP_GETTABLEKS => ".".len() + key(program, ir, id)?,
        _ if op.reads.is_empty() => NAME,
        _ => " + ".len(),
    };
    for read in plan.operands(op) {
        all += match ir.maker(*read) {
            _ if plan.variable[read.index()].known() => NAME,
            Some(maker) => width(program, ir, plan, maker, most.checked_sub(all)?)?,
            // One of several tests chooses it.
            None if ir.value(*read).definition != Definition::Parameter => return None,
            None => NAME,
        };
    }
    (all <= most).then_some(all)
}

/// How long the name of a field is that an operation reads.
fn key(program: &Program<'_>, ir: &Ir<'_>, id: OpId) -> Option<usize> {
    match (ir.op(id).code, ir.constant(id)) {
        (LOP_GETTABLEKS, Some(&crate::deserializer::constant::Constant::String(name))) => program.string(name).map(<[u8]>::len),
        _ => None,
    }
}
