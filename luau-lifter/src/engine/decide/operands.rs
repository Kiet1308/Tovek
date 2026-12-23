//! Who reads each value, and what that alone says about the operation that
//! makes it: whether it can be an operand, or has to be a statement whatever
//! the control flow is. An operation nobody can notice and nobody reads says
//! nothing, and so reads nothing either.

use super::{Act, Operands, Plan, Reading};
use crate::{
    deserializer::constant::Constant,
    engine::{program::Codes, ssa::*},
    instruction::Word,
    op_code::OpCode::*,
};

/// Bits of [`Reading::told`]: the value is no copy, and its one reader stands in
/// the same block and is neither a copy nor a `return`: that one may take it from
/// a row of registers.
pub(super) const CLOSE: u8 = 2;
/// It is a variable of a `for`.
pub(super) const COUNTS: u8 = 4;
/// Nothing about the operation that makes it asks for a name or for another
/// order of its operands.
pub(super) const EASY: u8 = 8;
/// One of several results of an operation.
pub(super) const SEVERAL: u8 = 16;
/// A MOVE makes it.
pub(super) const MOVED: u8 = 32;
/// It is a new table.
pub(super) const FRESH: u8 = 64;

static TABLES: Codes = Codes::of(&[LOP_NEWTABLE, LOP_DUPTABLE]);
/// Calls and tables may ask for a name, `and` and `or` for another order.
static HARD: Codes = Codes::of(&[
    LOP_CALL, LOP_NAMECALL, LOP_NEWTABLE, LOP_DUPTABLE, LOP_NEWCLOSURE, LOP_DUPCLOSURE, LOP_AND, LOP_OR,
]);
/// See [`Operands::moves`].
static MOVES: Codes = Codes::of(&[
    LOP_MOVE, LOP_GETUPVAL, LOP_SETTABLE, LOP_SETTABLEKS, LOP_SETTABLEN, LOP_SETUPVAL, LOP_CALL, LOP_NAMECALL,
]);

impl Operands {
    pub(super) fn reset(&mut self, ir: &Ir<'_>) {
        self.of.clear();
        self.of.extend(ir.values.iter().map(|value| Reading { uses: value.reads, reader: value.reader, ..Reading::NONE }));
        self.mark(ir);
    }

    /// What functions made here have, and calls put back name.
    fn mark(&mut self, ir: &Ir<'_>) {
        for capture in &ir.captures {
            if let Capture::Value(value) | Capture::Shared(value) = *capture {
                self.of[value.index()].captured = true;
            }
        }
        for &Named { pc, .. } in ir.called {
            let made = &mut self.of[ir.op(ir.by_pc[pc.index()]).writes.start as usize];
            made.captured = true;
            made.uses += 1;
        }
    }

    /// The acts of the plan as they are if the control flow has nothing
    /// against it. What closures share is known already.
    pub(super) fn find(&mut self, ir: &Ir<'_>, plan: &mut Plan) {
        if !self.sort(ir, plan) {
            // What says nothing reads nothing, and neither may what it reads.
            self.count(ir);
            self.sort(ir, plan);
        }
        for join in ir.joins as usize..ir.values.len() {
            self.of[join].forced = self.is_forced(ir, join);
        }
        self.see_through(ir, plan);
    }

    /// Say what each operation is, as far as its results tell. False: one that
    /// says nothing is counted as a reader.
    fn sort(&mut self, ir: &Ir<'_>, plan: &mut Plan) -> bool {
        let mut right = true;
        plan.acts.clear();
        plan.acts.resize(ir.ops.len(), Act::Nothing);
        self.moves.clear();
        self.closings.clear();
        self.tables.clear();
        for block in ir.blocks.iter().filter(|block| block.live) {
            for at in block.ops.range() {
                let (id, op) = (OpId(at as u32), &ir.ops[at]);
                let act = if op.writes.len() == 1 { self.one_made(ir, id, op) } else { self.others_made(ir, id, op) };
                right &= act != Act::Nothing || op.reads.is_empty() || op.effect == Effect::Control || is_header(op);
                plan.acts[at] = act;
                if MOVES.has(op.code) {
                    self.moves.push(id);
                }
            }
        }
        right
    }

    /// Count the readers of each value, but for operations that say nothing.
    fn count(&mut self, ir: &Ir<'_>) {
        for of in &mut self.of {
            *of = Reading { shared: of.shared, ..Reading::NONE };
        }
        self.mark(ir);
        // Every reader stands below, or behind a join.
        for (at, op) in ir.ops.iter().enumerate().rev() {
            if self.is_needed(ir, op) || says(ir, OpId(at as u32), op) {
                for read in &ir.reads[op.reads.range()] {
                    let of = &mut self.of[read.index()];
                    of.uses += 1;
                    if !of.reader.known() {
                        of.reader = OpId(at as u32);
                    }
                }
            }
        }
    }

    fn is_needed(&self, ir: &Ir<'_>, op: &Op) -> bool {
        op.writes.range().any(|value| self.used(ir, ValueId(value as u32)))
    }

    /// An operation with one result.
    fn one_made(&mut self, ir: &Ir<'_>, id: OpId, op: &Op) -> Act {
        let at = op.writes.start as usize;
        let (value, of) = (&ir.values[at], &mut self.of[at]);
        // Nearly all: an operand of one other operation.
        let plain = of.uses == 1 && value.joined == 0 && !(of.captured | of.shared) && !value.range.known();
        if plain && !matches!(op.form, Form::For { .. }) {
            if op.code == LOP_MOVE {
                of.told = MOVED;
                return Act::Forward;
            }
            of.told = told(ir, op, of, true);
            if TABLES.has(op.code) {
                self.tables.push(id);
            }
            return Act::Place;
        }
        let needed = of.uses != 0 || value.joined != 0 || of.shared;
        if !needed && !says(ir, id, op) {
            return Act::Nothing;
        }
        if TABLES.has(op.code) {
            self.tables.push(id);
        }
        if is_header(op) {
            of.told = COUNTS;
            return Act::Nothing;
        }
        if !needed && op.effect == Effect::Call {
            return Act::Statement;
        }
        let forced = self.is_forced(ir, at);
        let of = &mut self.of[at];
        of.forced = forced;
        of.told = if op.code == LOP_MOVE { MOVED } else { told(ir, op, of, value.joined == 0) };
        match op.code {
            _ if forced => Act::Store,
            LOP_MOVE if of.uses == 1 && value.joined == 0 => Act::Forward,
            _ => Act::Place,
        }
    }

    /// An operation with no result, or several.
    fn others_made(&mut self, ir: &Ir<'_>, id: OpId, op: &Op) -> Act {
        if matches!(op.form, Form::Dead | Form::Step) {
            return Act::Nothing;
        }
        let writes = op.writes.range();
        let needed = !writes.is_empty() && self.is_needed(ir, op);
        if !needed && !says(ir, id, op) {
            return Act::Nothing;
        }
        if is_header(op) {
            self.of[writes].iter_mut().for_each(|of| of.told = COUNTS | SEVERAL);
            return Act::Nothing;
        }
        if let Effect::Close(_) = op.effect {
            self.closings.push(id);
        }
        if op.effect == Effect::Control {
            return Act::Nothing;
        }
        if writes.is_empty() {
            return if is_open(ir, op) { Act::Place } else { nothing_made(op) };
        }
        if !needed && op.effect == Effect::Call {
            return Act::Statement;
        }
        let first = ValueId(op.writes.start);
        let given = self.of[first.index()].reader;
        // `in f()`: the last operands of the header.
        let listed = given.known()
            && matches!(ir.op(given).form, Form::For { numeric: false, .. })
            && writes.clone().all(|value| {
                self.of[value].uses == 1 && self.of[value].reader == given && ir.values[value].joined == 0
            })
            && ir.operands(given)[3 - op.writes.len().min(3)] == first;
        for of in &mut self.of[writes] {
            of.told = SEVERAL;
            of.forced = !listed;
        }
        if listed { Act::Place } else { Act::Store }
    }

    /// A class is a statement: `local class A`, or `class A` where it goes to a
    /// variable or global at once. And what it extends has a name.
    pub(super) fn classes(&mut self, ir: &Ir<'_>, plan: &mut Plan) {
        for (at, op) in ir.ops.iter().enumerate().filter(|(_, op)| op.code == LOP_NEWCLASS) {
            if op.writes.is_empty() || plan.acts[at] == Act::Nothing {
                continue;
            }
            let (id, value) = (OpId(at as u32), op.writes.start as usize);
            let Reading { uses, reader, captured, shared, .. } = self.of[value];
            let alone = uses == 1 && ir.values[value].joined == 0 && !captured && !shared;
            let goes_on = alone && !ir.values[value].range.known() && reader.0 == id.0 + 1 && ir.op(reader).block == op.block && {
                let name = |constant: Option<&Constant>| match constant {
                    Some(&Constant::String(name)) => Some(name),
                    _ => None,
                };
                match ir.op(reader).code {
                    LOP_MOVE => plan.acts[reader.index()] == Act::Store,
                    LOP_SETUPVAL => true,
                    LOP_SETGLOBAL => matches!(ir.constant(id), Some(Constant::ClassShape(shape))
                        if name(ir.constants.get(shape.name)) == name(ir.constant(reader))),
                    _ => false,
                }
            };
            // No register says more of it.
            (self.of[value].forced, self.of[value].told) = (!goes_on, 0);
            plan.acts[at] = if goes_on { Act::Place } else { Act::Store };
            if ir.evaluated(op) != 0 {
                self.name_of(ir, plan, ir.operands(id)[0], 2);
            }
        }
    }

    /// `export function f` is stored in the table of the module at the end.
    pub(super) fn exports(&mut self, ir: &Ir<'_>, plan: &mut Plan) {
        for (at, op) in ir.ops.iter().enumerate().filter(|(_, op)| op.closure.known() && op.writes.len() == 1) {
            let of = &mut self.of[op.writes.start as usize];
            let later = of.reader.known() && of.reader.0 > at as u32 + 1;
            if of.uses == 1 && later && ir.op(of.reader).code == LOP_SETTABLEKS && plan.acts[at] == Act::Place {
                (of.forced, of.told) = (true, 0);
                plan.acts[at] = Act::Store;
            }
        }
    }

    /// Whatever has not so many names at most is a variable.
    fn name_of(&mut self, ir: &Ir<'_>, plan: &mut Plan, value: ValueId, names: u32) {
        if self.of[value.index()].forced || ir.value(value).definition == Definition::Parameter {
            return;
        }
        let maker = ir.maker(value);
        let word = maker.map(|maker| ir.word(maker));
        let named = maker.is_some_and(|maker| match ir.op(maker).code {
            LOP_GETGLOBAL | LOP_GETUPVAL => true,
            LOP_GETIMPORT => word.is_some_and(|word| word.aux >> 30 <= names),
            LOP_GETTABLEKS | LOP_GETTABLE | LOP_GETTABLEN if names == 2 => {
                self.name_of(ir, plan, ir.operands(maker)[0], 1);
                true
            }
            _ => false,
        });
        if named && plan.acts[maker.expect("it was looked at").index()] == Act::Place {
            return;
        }
        self.of[value.index()].forced = true;
        if let Some(maker) = maker {
            plan.acts[maker.index()] = Act::Store;
        }
    }

    /// Who reads a copy of a variable can read the variable, unless that is
    /// stored in between, which the order finds out. An upvalue nothing writes
    /// any more is such a variable, too.
    fn see_through(&mut self, ir: &Ir<'_>, plan: &mut Plan) {
        for &id in &self.moves {
            let op = ir.op(id);
            let upvalue = op.code == LOP_GETUPVAL && op.effect == Effect::Pure;
            if op.code != LOP_MOVE && !upvalue || plan.acts[id.index()] != Act::Store {
                continue;
            }
            let variable = upvalue || {
                let read = ir.reads[op.reads.start as usize];
                self.of[read.index()].forced || ir.value(read).definition == Definition::Parameter
            };
            let (of, value) = (&mut self.of[op.writes.start as usize], &ir.values[op.writes.start as usize]);
            let own = of.shared || of.captured || value.range.known();
            if variable && !own && of.uses > 1 && value.joined == 0 {
                of.forced = false;
                plan.acts[id.index()] = if upvalue { Act::Place } else { Act::Forward };
            }
        }
    }

    /// Whether anything has to do with a value. One that nothing reads is no
    /// value of a variable that something reads.
    pub(super) fn used(&self, ir: &Ir<'_>, value: ValueId) -> bool {
        let of = &self.of[value.index()];
        of.uses != 0 || of.shared || ir.value(value).joined != 0
    }

    /// Whether a value is a copy of a variable that several read through, as
    /// long as nothing else is known about its register.
    pub(super) fn seen_through(&self, value: ValueId) -> bool {
        let of = &self.of[value.index()];
        of.uses > 1 && !of.forced
    }

    /// The first stores into a table are its entries, and read it no more.
    pub(super) fn fill(&mut self, ir: &Ir<'_>, table: OpId, entries: u32) {
        let id = ir.op(table).writes.start as usize;
        self.of[id].uses -= entries;
        self.of[id].forced = self.is_forced(ir, id);
        self.of[id].told = told(ir, ir.op(table), &self.of[id], ir.values[id].joined == 0);
    }

    fn is_forced(&self, ir: &Ir<'_>, id: usize) -> bool {
        let value = &ir.values[id];
        let Reading { uses, reader, shared, captured, .. } = self.of[id];
        shared
            || captured
            || match (uses, value.joined) {
                // Something is noticed, but not its value.
                (0, 0) => true,
                (0, _) | (1, 0) => false,
                (1, _) => !matches!(ir.op(reader).code, LOP_JUMPIF | LOP_JUMPIFNOT),
                _ => true,
            }
            || value.range.known() && !of_initializer(ir, value, uses, reader)
    }
}

/// Whether an operation says something even if nothing needs what it makes. A
/// function nobody calls is still something to read, and so are the names and
/// constants of a table.
fn says(ir: &Ir<'_>, id: OpId, op: &Op) -> bool {
    op.effect.acts() && op.form != Form::Dead && op.form != Form::Step
        || op.closure.known()
        || is_open(ir, op)
        || op.code == LOP_DUPTABLE
            && matches!(ir.constant(id), Some(Constant::TableWithConstants(pairs)) if pairs.iter().any(|pair| pair.1 >= 0))
}

fn is_open(ir: &Ir<'_>, op: &Op) -> bool {
    op.produces.known() && ir.packs[op.produces.index()].demand == Demand::Open
}

fn is_header(op: &Op) -> bool {
    matches!(op.form, Form::For { .. })
}

/// Bits of [`Reading::told`] for what one operation makes. `alone`: it goes into
/// no join.
fn told(ir: &Ir<'_>, maker: &Op, of: &Reading, alone: bool) -> u8 {
    let table = if TABLES.has(maker.code) { FRESH } else { 0 };
    if of.uses != 1 || of.forced {
        return table;
    }
    let reader = ir.op(of.reader);
    let close = reader.block == maker.block && reader.code != LOP_MOVE && reader.code != LOP_RETURN;
    let easy = maker.form == Form::Plain && !HARD.has(maker.code) && alone;
    table | if close { CLOSE | if easy { EASY } else { 0 } } else { 0 }
}

fn nothing_made(op: &Op) -> Act {
    match op.code {
        LOP_CLOSEUPVALS | LOP_JUMP | LOP_JUMPBACK | LOP_RETURN | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ
        | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL
        | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => Act::Nothing,
        _ => Act::Statement,
    }
}

/// A recorded range of native code starts above the initializer. What the
/// next value of the register is made of is an operand there:
/// `local x = a.b.c` writes it twice. And without a name to say, one that is
/// only returned needs no variable. A function names it, though, and a call
/// would be one in parentheses.
fn of_initializer(ir: &Ir<'_>, value: &Value, uses: u32, reader: OpId) -> bool {
    if !ir.ranges[value.range.index()].native {
        return false;
    }
    let says = matches!(value.definition, Definition::Result(maker)
        if ir.op(maker).closure.known() || ir.op(maker).effect == Effect::Call && value.kind == Kind::Unknown);
    if uses == 1 && value.joined == 0 && !says && ir.op(reader).code == LOP_RETURN {
        return ir.op(reader).reads.len() == 1;
    }
    // `local x = a and b or c`: each operand is there for the join alone.
    if value.joined == 1 {
        return true;
    }
    uses == 1
        && value.joined == 0
        && ir.op(reader).writes.range().next().is_some_and(|made| {
            let made = &ir.values[made];
            (made.reg, made.range) == (value.reg, value.range)
        })
}

/// The register the frame of an operation starts at, and the first operand
/// that is copied into it. All operands a call, a list or `..` takes stand in
/// a row there; a variable has a register of its own below.
pub(super) fn frame(ir: &Ir<'_>, reader: OpId) -> Option<(u8, usize)> {
    match (ir.op(reader).code, ir.word(reader)) {
        _ if ir.op(reader).form != Form::Plain => None,
        (LOP_CALL, Word { a, .. }) => Some((a, 0)),
        (LOP_NAMECALL, Word { a, .. }) => Some((a.saturating_add(2), 1)),
        (LOP_CONCAT, Word { b, .. }) => Some((b, 0)),
        (LOP_SETLIST, Word { b, .. }) => Some((b, 1)),
        _ => None,
    }
}

/// Whether a value stands in its place in the frame of its reader.
pub(in crate::engine) fn framed(ir: &Ir<'_>, reader: OpId, value: ValueId) -> bool {
    let reg = ir.value(value).reg.0;
    match ir.op(reader).form {
        Form::For { .. } => true,
        _ => frame(ir, reader).is_some_and(|(base, first)| {
            reg >= base && ir.operands(reader).get(first + usize::from(reg - base)) == Some(&value)
        }),
    }
}
