//! Statements and expressions that are several operations: a table with its
//! entries, `a[b] += c`, `a, b = b, a`.

use super::state::Plain;
use super::*;
use crate::{deserializer::constant::Constant, instruction::Word};

/// So many `nil` can stand between two items of a list.
const GAP: usize = 255;

/// Whether the store of an entry can be noticed: nobody sees the table yet, but a
/// key that is nil or no number raises.
fn raises(checker: &Checker<'_, '_>, entry: OpId) -> bool {
    let op = checker.ir.op(entry);
    op.code == LOP_SETTABLE && {
        let key = checker.plan.operands(op)[1];
        match checker.ir.maker(key).map(|load| (checker.ir.op(load).code, checker.ir.constant(load))) {
            Some((LOP_LOADN, _)) => false,
            Some((LOP_LOADK, Some(constant))) => !constant.is_key(),
            _ => matches!(checker.ir.value(key).kind, Kind::Unknown | Kind::Nil | Kind::Number),
        }
    }
}

impl Checker<'_, '_> {
    /// A table constructor, evaluated for an operation behind its last entry.
    /// Nobody can see the table before that: whoever reads it reads this value,
    /// and that is either here or in the variable it is stored in after it.
    pub(super) fn literal(&mut self, id: LiteralId, table: OpId, reader: OpId) -> Proof {
        let plan = self.plan;
        let Some(&Literal { table: own, last, entries }) = plan.literals.get(id.index()) else {
            return self.fault(table, "a literal the plan does not have");
        };
        let entries = &plan.entries[entries.range()];
        let code = self.ir.op(table).code;
        let marked = plan.acts[table.index()] == Act::Literal(id)
            && entries.iter().all(|entry| plan.acts[entry.index()] == Act::Entry(id));
        if own != table || !matches!(code, LOP_NEWTABLE | LOP_DUPTABLE) || last > reader || !marked {
            return self.fault(table, "a literal that is no table, or is not there yet");
        }
        if entries.last().copied().unwrap_or(table) != last || !entries.is_sorted_by(|a, b| a < b) {
            return self.fault(table, "a literal with its entries in another order");
        }
        self.depth += 1;
        if self.depth > DEEPEST {
            return self.fault(table, "an expression nested deeper than Luau reads");
        }
        self.runs(table)?;
        let value = ValueId(self.ir.op(table).writes.start);
        // Where in the template the next key stands at the earliest.
        let mut key = 0;
        let (mut listed, mut keyed) = (0, 0);
        for &entry in entries {
            let op = self.ir.op(entry);
            let base = plan.operands(op).first();
            if !matches!(op.code, LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETLIST) || base != Some(&value) {
                return self.fault(entry, "an entry of another table");
            }
            if code == LOP_DUPTABLE {
                key = self.template(table, entry, key)?;
            }
            if op.code == LOP_SETLIST {
                listed = self.items(entry, listed)?;
                if op.consumes.known() && entry != last {
                    return self.fault(entry, "open results in the middle of a table");
                }
            } else {
                keyed += 1;
                self.entry(entry)?;
            }
        }
        self.depth -= 1;
        if code == LOP_NEWTABLE { self.sized(table, entries, keyed) } else { Ok(()) }
    }

    /// `name = value`, `[key] = value`.
    fn entry(&mut self, id: OpId) -> Proof {
        self.runs(id)?;
        let mut late = false;
        for at in 1..self.ir.op(id).reads.len() {
            late |= self.operand(id, at)?;
        }
        if late {
            self.late(id, 1)?;
        }
        if raises(self, id) {
            return self.happens(values::when(id) + 1, id);
        }
        self.quiet += 1;
        Ok(())
    }

    /// Items of the list, behind `listed` others.
    fn items(&mut self, id: OpId, listed: usize) -> Proof<usize> {
        let first = (self.ir.word(id).aux as usize).wrapping_sub(1);
        if first < listed || first - listed > GAP {
            return self.fault(id, "a SETLIST index far past the array its constructor fills");
        }
        self.runs(id)?;
        self.quiet += 1;
        let count = self.ir.op(id).reads.len() - 1;
        for at in 1..=count {
            self.operand(id, at)?;
        }
        if self.ir.op(id).consumes.known() {
            self.open(id)?;
        }
        Ok(first + count)
    }

    /// The entries of a table made from a template are written in its order, so
    /// they have to be stored in that order. One that is there already can be
    /// stored again: it is written a second time, where it is stored.
    fn template(&self, table: OpId, entry: OpId, from: usize) -> Proof<usize> {
        let Some(Constant::String(name)) = self.key(entry) else {
            return self.fault(entry, "an entry the template has no place for");
        };
        let is = |key: usize| matches!(self.ir.constants.get(key), Some(Constant::String(other)) if other == name);
        let found = match self.ir.constant(table) {
            Some(Constant::Table(keys)) => keys.iter().skip(from).position(|&key| is(key)),
            Some(Constant::TableWithConstants(pairs)) => pairs.iter().skip(from).position(|&(key, _)| is(key)),
            _ => None,
        };
        let again = || match self.ir.constant(table) {
            Some(Constant::Table(keys)) => keys.iter().take(from).any(|&key| is(key)),
            Some(Constant::TableWithConstants(pairs)) => pairs.iter().take(from).any(|&(key, _)| is(key)),
            _ => false,
        };
        match found {
            Some(at) => Ok(from + at + 1),
            None if again() => Ok(from),
            None => self.fault(entry, "an entry the template has no place for"),
        }
    }

    /// The constant a keyed store stores to, where it is written as one.
    fn key(&self, store: OpId) -> Option<&Constant> {
        if self.ir.op(store).code == LOP_SETTABLE {
            let key = self.plan.operands(self.ir.op(store))[1];
            let maker = self.ir.maker(key).filter(|_| !self.plan.variable[key.index()].known())?;
            return self.ir.constant(maker);
        }
        self.ir.constant(store)
    }

    /// Luau makes a table as large as its literal says, and `pairs` goes over
    /// it by where the keys lie. So the hash part has to be the one the entries
    /// ask for.
    fn sized(&self, table: OpId, entries: &[OpId], keyed: usize) -> Proof {
        let Word { b, aux: array, .. } = self.ir.word(table);
        if keyed == 0 {
            return Ok(());
        }
        let hash = if b == 0 { 0 } else { 1usize << (b - 1).min(31) };
        // `[1] = a, [2] = b` go to the array part, but not beside another key in
        // brackets, nor beside items.
        let (mut next, mut other) = (1, false);
        for &entry in entries {
            let number = match self.ir.word(entry) {
                Word { code: LOP_SETTABLEN, c, .. } => Some(f64::from(c) + 1.0),
                Word { code: LOP_SETTABLE, .. } => {
                    match self.constant(self.plan.operands(self.ir.op(entry))[1]) {
                        Some(Plain::Number(number)) => Some(f64::from_bits(number)),
                        Some(Plain::String(_)) => continue,
                        _ => None,
                    }
                }
                Word { code: LOP_SETLIST, .. } => None,
                _ => continue,
            };
            let inside = next <= array && number == Some(f64::from(next));
            next += u32::from(inside);
            other |= !inside;
        }
        let hashed = if other { keyed } else { keyed - (next - 1) as usize };
        if hashed > hash {
            return self.fault(table, "more entries than the table was made for");
        }
        Ok(())
    }

    /// `base[key] op= value`: the base and the key are evaluated once, then the
    /// old value is read, then the operand.
    pub(super) fn compound(&mut self, id: OpId, read: OpId) -> Proof {
        let (ir, plan) = (self.ir, self.plan);
        let bad = "no compound assignment";
        let (store, Some(&load)) = (ir.op(id), ir.ops.get(read.index())) else { return self.fault(id, bad) };
        let same_word = match (store.code, load.code) {
            (LOP_SETTABLE, LOP_GETTABLE) | (LOP_SETUPVAL, LOP_GETUPVAL) => true,
            (LOP_SETTABLEKS, LOP_GETTABLEKS) | (LOP_SETGLOBAL, LOP_GETGLOBAL) => {
                matches!((ir.constant(id), ir.constant(read)), (Some(Constant::String(a)), Some(Constant::String(b))) if a == b)
            }
            (LOP_SETTABLEN, LOP_GETTABLEN) => true,
            _ => false,
        };
        let slot = |op: OpId| match ir.word(op) {
            Word { code: LOP_SETUPVAL | LOP_GETUPVAL, b, .. } => b,
            Word { code: LOP_SETTABLEN | LOP_GETTABLEN, c, .. } => c,
            _ => 0,
        };
        let (stored, loaded) = (plan.operands(store), plan.operands(&load));
        let value = stored[stored.len() - 1];
        let maker = ir.maker(value).filter(|&maker| {
            let op = ir.op(maker);
            plan.acts[maker.index()] == Act::Place
                && matches!(
                    op.code,
                    LOP_ADD
                        | LOP_SUB
                        | LOP_MUL
                        | LOP_DIV
                        | LOP_MOD
                        | LOP_POW
                        | LOP_IDIV
                        | LOP_ADDK
                        | LOP_SUBK
                        | LOP_MULK
                        | LOP_DIVK
                        | LOP_MODK
                        | LOP_POWK
                        | LOP_IDIVK
                        | LOP_CONCAT
                )
                && ir.maker(plan.operands(op)[0]) == Some(read)
        });
        let Some(maker) = maker.filter(|_| {
            same_word
                && slot(id) == slot(read)
                && stored[..stored.len() - 1] == *loaded
                && !plan.variable[value.index()].known()
                && !plan.variable[load.writes.start as usize].known()
                && plan.acts[read.index()] == Act::Place
        }) else {
            return self.fault(id, bad);
        };
        self.run(read)?;
        self.runs(maker)?;
        let mut late = false;
        for at in 1..ir.op(maker).reads.len() {
            late |= self.operand(maker, at)?;
        }
        if late {
            self.late(maker, 1)?;
        }
        if !matches!(ir.op(maker).effect, Effect::Pure | Effect::Allocate) {
            self.happens(values::when(maker) + 1, maker)?;
        }
        self.runs(id)?;
        // Those in registers of their own are read again for the store.
        for at in 0..loaded.len() {
            let var = plan.variable[stored[at].index()];
            if var.known() {
                self.look(var, stored[at], id)?;
                self.notice(var, ir.operands(id)[at], id)?;
            }
        }
        self.happens(values::when(id) + 1, id)
    }

    /// `a, t.b = x, y` or `a, t.b = f()`: tables and keys, then the values, then
    /// the stores from left to right.
    pub(super) fn multiple(&mut self, id: OpId, at: u32) -> Proof {
        let (ir, plan) = (self.ir, self.plan);
        let Some(&Multiple { stores, call }) = plan.multiples.get(at as usize) else {
            return self.fault(id, "an assignment the plan does not have");
        };
        let stores = &plan.stores[stores.range()];
        if stores.iter().max() != Some(&id) || call.known() && !stores.is_sorted_by(|a, b| a < b) {
            return self.fault(id, "an assignment with its stores in another order");
        }
        let moved = |store: OpId| ValueId(ir.op(store).writes.start);
        for &store in stores {
            match ir.op(store).code {
                _ if Multiple::makes(ir, store) && !call.known() => {
                    if !plan.variable[moved(store).index()].known()
                        || matches!(ir.op(store).form, Form::Dead | Form::For { .. })
                    {
                        return self.fault(store, "an assignment to nothing");
                    }
                }
                LOP_MOVE if plan.variable[moved(store).index()].known() && ir.op(store).form != Form::Dead => {}
                LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETGLOBAL | LOP_SETUPVAL => {
                    for at in 0..ir.op(store).reads.len() - 1 {
                        self.operand(store, at)?;
                    }
                }
                _ => return self.fault(store, "an assignment to nothing"),
            }
        }
        let (mut early, before) = (Vec::new(), self.clock.read);
        if call.known() {
            let writes = ir.ops.get(call.index()).map_or(Span::default(), |op| op.writes);
            for (at, &store) in stores.iter().enumerate() {
                let given = writes.start + at as u32;
                if !writes.contains(given as usize) || plan.operands(ir.op(store)).last() != Some(&ValueId(given)) {
                    return self.fault(store, "an assignment of another result");
                }
            }
            if plan.acts[call.index()] != Act::Place {
                return self.fault(call, "an assignment of results that are elsewhere");
            }
            self.run(call)?;
        } else {
            for (index, &store) in stores.iter().enumerate() {
                if Multiple::makes(ir, store) {
                    self.run(store)?;
                } else {
                    let at = ir.op(store).reads.len() - 1;
                    if self.operand(store, at)? && !ir.op(store).writes.is_empty() {
                        // What goes to a variable is there before the next value. A
                        // field gets it from the register when it is stored.
                        let var = plan.variable[plan.operands(ir.op(store))[at].index()];
                        self.notice(var, ir.operands(store)[at], store)?;
                    }
                }
                if plan.stores_early(ir, stores, index) && self.work.vars[plan.variable[moved(store).index()].index()].declared {
                    if !Multiple::makes(ir, store) {
                        self.runs(store)?;
                    }
                    self.store(moved(store), store)?;
                    early.push(store);
                }
            }
        }
        let target = |&store: &OpId| match (ir.op(store).code, ir.word(store)) {
            _ if !ir.op(store).writes.is_empty() => plan.variable[moved(store).index()].0,
            // Behind all variables of the function.
            (LOP_SETUPVAL, Word { b, .. }) => plan.vars.len() as u32 + u32::from(b),
            _ => NONE,
        };
        let targets: Vec<VarId> = stores.iter().map(target).map(VarId).collect();
        if values::twice(&targets) {
            return self.fault(id, "one variable for two results of a call");
        }
        // `local a, b = b, a`: all of them begin here or none does.
        let mut begin = 0;
        for &store in stores.iter().filter(|&&store| !ir.op(store).writes.is_empty()) {
            let var = plan.variable[moved(store).index()];
            if matches!(plan.vars[var.index()].home, Home::At(at) if at == id || at == store) {
                self.declare(var, id)?;
                begin += 1;
            }
        }
        if begin != 0 && begin != stores.len() {
            return self.fault(id, "`local` in front of some of the targets");
        }
        // Which of several variables is stored first nobody can tell.
        let mut stores = stores.to_vec();
        if stores.iter().all(|&store| !ir.op(store).writes.is_empty()) {
            stores.sort_unstable();
        }
        // Where nothing runs in between it is one moment: a variable may be read
        // before another one is stored that the bytecode stores first.
        let reads = self.clock.read;
        if !call.known() && !stores.iter().any(|&store| plan.runs(ir, store)) {
            self.clock.read = before;
        }
        for store in stores {
            if early.contains(&store) {
                continue;
            }
            if Multiple::makes(ir, store) {
                self.store(moved(store), store)?;
                continue;
            }
            self.runs(store)?;
            if ir.op(store).code == LOP_MOVE {
                self.store(moved(store), store)?;
                continue;
            }
            for at in 0..ir.op(store).reads.len() {
                let var = plan.variable[plan.operands(ir.op(store))[at].index()];
                if var.known() {
                    self.notice(var, ir.operands(store)[at], store)?;
                }
            }
            self.happens(values::when(store) + 1, store)?;
        }
        self.clock.read = self.clock.read.max(reads);
        Ok(())
    }
}
