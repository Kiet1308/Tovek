//! Who reads each value, and what that alone says about the operation that
//! makes it: whether it can be an operand, or has to be a statement whatever
//! the control flow is. An operation nobody can notice and nobody reads says
//! nothing, and so reads nothing either.

use super::{Act, LiteralId, Operands, Plan};
use crate::{
    deserializer::constant::Constant,
    engine::{program::Ops, ssa::*},
    instruction::Word,
    op_code::OpCode::*,
};

/// Bits of [`Operands::told`]: the value has its place in the frame of its
/// reader.
pub(super) const FRAMED: u8 = 1;
/// It is no copy, and its one reader stands in the same block and is neither a
/// copy nor a `return`.
pub(super) const CLOSE: u8 = 2;
/// It is a variable of a `for`.
pub(super) const COUNTS: u8 = 4;

/// Copies are looked through, and what is returned has a place of its own.
const APART: Ops = Ops::of(&[LOP_MOVE, LOP_RETURN]);
/// Operations that take their operands from a row of registers.
const FRAMES: Ops = Ops::of(&[
    LOP_CALL, LOP_NAMECALL, LOP_CONCAT, LOP_SETLIST, LOP_FORNPREP, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT,
]);

impl Operands {
    pub(super) fn reset(&mut self, ir: &Ir<'_>) {
        macro_rules! all {
            ($($name:ident: $len:expr, $with:expr);+ $(;)?) => {$(
                self.$name.clear();
                self.$name.resize($len, $with);
            )+};
        }
        all! {
            uses: ir.values.len(), 0;
            reader: ir.values.len(), OpId::NONE;
            shared: ir.values.len(), false;
            captured: ir.values.len(), false;
            forced: ir.values.len(), false;
            told: ir.values.len(), 0;
            entry: ir.ops.len(), LiteralId::NONE;
        }
        for capture in &ir.captures {
            if let Capture::Value(value) | Capture::Shared(value) = *capture {
                self.captured[value.index()] = true;
            }
        }
        for &Named { pc, .. } in ir.called {
            let made = ir.op(ir.by_pc[pc.index()]).writes.start as usize;
            self.captured[made] = true;
            self.uses[made] = 1;
        }
    }

    /// The acts of the plan as they are if the control flow has nothing
    /// against it. What closures share is known already.
    pub(super) fn find(&mut self, ir: &Ir<'_>, plan: &mut Plan) {
        plan.acts.clear();
        plan.acts.resize(ir.ops.len(), Act::Nothing);
        // Every reader stands below, or behind a join.
        for (at, op) in ir.ops.iter().enumerate().rev() {
            if matches!(op.form, Form::Dead | Form::Step) || !ir.block(op.block).live {
                continue;
            }
            let id = OpId(at as u32);
            let needed = op.writes.range().any(|value| self.used(ir, ValueId(value as u32)));
            let open = op.produces.known() && ir.packs[op.produces.index()].demand == Demand::Open;
            // A function nobody calls is still something to read, and so are the
            // names and constants of a table.
            let tells = op.closure.known()
                || op.code == LOP_DUPTABLE
                    && matches!(ir.constant(id), Some(Constant::TableWithConstants(pairs)) if pairs.iter().any(|pair| pair.1 >= 0));
            if !needed && !open && !op.effect.acts() && !tells {
                continue;
            }
            for &read in &ir.reads[op.reads.range()] {
                self.uses[read.index()] += 1;
                if !self.reader[read.index()].known() {
                    self.reader[read.index()] = id;
                    if FRAMES.has(op.code) && framed(ir, id, read) {
                        self.told[read.index()] = FRAMED;
                    }
                }
            }
            plan.acts[at] = match op.writes.len() {
                _ if matches!(op.form, Form::For { .. }) => {
                    self.told[op.writes.range()].fill(COUNTS);
                    Act::Nothing
                }
                _ if op.effect == Effect::Control => Act::Nothing,
                0 if open => Act::Place,
                0 => nothing_made(op),
                _ if !needed && op.effect == Effect::Call => Act::Statement,
                1 => self.one_made(ir, op),
                count => {
                    let given = self.reader[op.writes.start as usize];
                    let first = ValueId(op.writes.start);
                    // `in f()`: the last operands of the header.
                    if given.known()
                        && matches!(ir.op(given).form, Form::For { numeric: false, .. })
                        && op.writes.range().all(|value| {
                            self.uses[value] == 1 && self.reader[value] == given && ir.values[value].joined == 0
                        })
                        && ir.operands(given)[3 - count.min(3)] == first
                    {
                        Act::Place
                    } else {
                        self.forced[op.writes.range()].fill(true);
                        Act::Store
                    }
                }
            };
        }
        for join in ir.joins as usize..ir.values.len() {
            self.force(ir, join);
        }
        self.see_through(ir, plan);
    }

    /// A class is a statement: `local class A`, or `class A` where it goes to a
    /// variable or global at once. And what it extends has a name.
    pub(super) fn classes(&mut self, ir: &Ir<'_>, plan: &mut Plan) {
        for (at, op) in ir.ops.iter().enumerate().filter(|(_, op)| op.code == LOP_NEWCLASS) {
            if op.writes.is_empty() || plan.acts[at] == Act::Nothing {
                continue;
            }
            let (id, value) = (OpId(at as u32), op.writes.start as usize);
            let alone = self.uses[value] == 1 && ir.values[value].joined == 0 && !self.captured[value] && !self.shared[value];
            let reader = self.reader[value];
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
            self.forced[value] = !goes_on;
            // No register says more of it.
            self.told[value] &= !CLOSE;
            plan.acts[at] = if goes_on { Act::Place } else { Act::Store };
            if ir.evaluated(op) != 0 {
                self.name_of(ir, plan, ir.operands(id)[0], 2);
            }
        }
    }

    /// Whatever has not so many names at most is a variable.
    fn name_of(&mut self, ir: &Ir<'_>, plan: &mut Plan, value: ValueId, names: u32) {
        if self.forced[value.index()] || ir.value(value).definition == Definition::Parameter {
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
        self.forced[value.index()] = true;
        if let Some(maker) = maker {
            plan.acts[maker.index()] = Act::Store;
        }
    }

    /// Who reads a copy of a variable can read the variable, unless that is
    /// stored in between, which the order finds out. An upvalue nothing writes
    /// any more is such a variable, too.
    fn see_through(&mut self, ir: &Ir<'_>, plan: &mut Plan) {
        for (at, op) in ir.ops.iter().enumerate() {
            let upvalue = op.code == LOP_GETUPVAL && op.effect == Effect::Pure;
            if op.code != LOP_MOVE && !upvalue || plan.acts[at] != Act::Store {
                continue;
            }
            let value = op.writes.start as usize;
            let variable = upvalue || {
                let read = ir.reads[op.reads.start as usize];
                self.forced[read.index()] || ir.value(read).definition == Definition::Parameter
            };
            let own = self.shared[value] || self.captured[value] || ir.values[value].range.known();
            if variable && !own && self.uses[value] > 1 && ir.values[value].joined == 0 {
                self.forced[value] = false;
                plan.acts[at] = if upvalue { Act::Place } else { Act::Forward };
            }
        }
    }

    /// Whether anything has to do with a value. One that nothing reads is no
    /// value of a variable that something reads.
    pub(super) fn used(&self, ir: &Ir<'_>, value: ValueId) -> bool {
        self.uses[value.index()] != 0 || self.shared[value.index()] || ir.value(value).joined != 0
    }

    /// Whether a value is a copy of a variable that several read through, as
    /// long as nothing else is known about its register.
    pub(super) fn seen_through(&self, value: ValueId) -> bool {
        self.uses[value.index()] > 1 && !self.forced[value.index()]
    }

    fn one_made(&mut self, ir: &Ir<'_>, op: &Op) -> Act {
        let id = op.writes.start as usize;
        self.force(ir, id);
        match op.code {
            _ if self.forced[id] => Act::Store,
            LOP_MOVE if self.uses[id] == 1 && ir.values[id].joined == 0 => Act::Forward,
            code => {
                if code != LOP_MOVE {
                    self.tell(ir, op, id);
                }
                Act::Place
            }
        }
    }

    /// The first stores into a table are its entries, and read it no more.
    pub(super) fn fill(&mut self, ir: &Ir<'_>, table: OpId, entries: u32) {
        let id = ir.op(table).writes.start as usize;
        self.uses[id] -= entries;
        self.force(ir, id);
        self.tell(ir, ir.op(table), id);
    }

    /// See [`CLOSE`].
    fn tell(&mut self, ir: &Ir<'_>, maker: &Op, value: usize) {
        if self.uses[value] == 1 {
            let reader = ir.op(self.reader[value]);
            self.told[value] |= if reader.block == maker.block && !APART.has(reader.code) { CLOSE } else { 0 };
        }
    }

    fn force(&mut self, ir: &Ir<'_>, id: usize) {
        let value = &ir.values[id];
        let (uses, reader) = (self.uses[id], self.reader[id]);
        let tested = || matches!(ir.op(reader).code, LOP_JUMPIF | LOP_JUMPIFNOT);
        self.forced[id] = self.shared[id]
            || self.captured[id]
            || match (uses, value.joined) {
                // Something is noticed, but not its value.
                (0, 0) => true,
                (0, _) | (1, 0) => false,
                (1, _) => !tested(),
                _ => true,
            }
            || value.range.known() && !of_initializer(ir, value, uses, reader);
    }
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
