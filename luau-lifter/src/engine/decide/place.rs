//! Whether a value stands at its one reader or is a variable. The registers
//! nearly always tell: an operand is made above what it is an operand of, and
//! copied into the frame of a call; a variable has a register of its own below.
//! Where they do not, a line above the reader's does. Only then it matters
//! whether the value has a name of its own, and how much it would add there.

use super::{
    operands::{CLOSE, FRESH, frame, framed},
    order::*,
    *,
};
use crate::{
    builtins,
    deserializer::constant::Constant,
    engine::{names, program::Codes},
    instruction::Word,
    op_code::OpCode::*,
};

static ARITHMETIC: Codes = Codes::of(&[
    LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_IDIV, LOP_MOD, LOP_POW, LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_IDIVK,
    LOP_MODK, LOP_POWK, LOP_SUBRK, LOP_DIVRK,
]);

/// What a register says about the value in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Frame {
    Operand,
    Variable,
    Open,
}

/// An expression without a name stands in place up to this many nodes, in a
/// statement of up to that many.
const SHORT: u16 = 8;
const STATEMENT: u16 = 16;
/// Of arithmetic one operation: more is a step.
const ONE: u16 = 3;

/// So many operations are looked at for the end of the next statement.
const NEAR: usize = 64;

/// Deeper expressions are split.
pub(super) const DEEP: u8 = 100;

/// A value that may stand at its reader.
struct Asked {
    maker: OpId,
    end: OpId,
    reader: OpId,
    value: ValueId,
    from: From,
}

impl Walk<'_, '_> {
    /// Whether a value that is whole at `end`, `depth` operations deep, stands at
    /// its reader, and if so,
    /// whether it is an operand in the source for certain.
    pub(super) fn stands(&mut self, depth: u8, end: OpId, from: From, value: ValueId) -> Option<bool> {
        let ir = self.ir;
        let reader = self.operands.of[value.index()].reader;
        // A choice goes on the straight line of its first test.
        let maker = match from {
            From::Op(maker) => maker,
            From::Choice(choice) => self.plan.choices[choice.index()].head,
        };
        let made = ir.op(maker).block;
        let pending = self.is_pending(end);
        let told = self.operands.of[value.index()].told;
        // Nearly all are read by an operation right behind them, for which only
        // the registers and lines matter.
        let close = told & CLOSE != 0 && depth < DEEP && self.style != Style::Plain;
        if close {
            if told & FRESH != 0 && self.reads_badly(maker, reader, value) {
                return None;
            }
            if pending || framed(ir, reader, value) {
                return (self.program.is_exact(ir.proto()) || !self.is_receiver(maker, reader, value)).then_some(true);
            }
        } else if let Some(stands) = self.apart(end, from, maker, value, depth) {
            return stands;
        }
        // All variables are recorded: this is none.
        if self.program.is_exact(self.ir.proto()) {
            return Some(true);
        }
        let forwards = self.plan.acts[maker.index()] == Act::Forward;
        if !close {
            // `return { ... }`, `return a + b`: a name in between would say nothing.
            if ir.op(reader).code == LOP_RETURN && ir.op(reader).reads.len() == 1 {
                if self.is_table(maker) {
                    return Some(false);
                }
                if !ir.op(maker).closure.known() && !self.gives_many(from) && self.is_next(end, reader) {
                    return Some(false);
                }
            }
            // `local b = a` alone reads `a`: one name is enough.
            if ir.op(reader).code == LOP_MOVE && self.plan.acts[reader.index()] == Act::Store && !ir.op(maker).closure.known() {
                return Some(false);
            }
        }
        let framed = !close && framed(ir, reader, value);
        let mut evidence = self.frame(value, reader, framed);
        // `x = f()` moves the result down to `x`.
        if forwards && evidence == Frame::Open {
            evidence = Frame::Variable;
        }
        // An argument is copied at once, also for a call Luau copies.
        if self.is_snapshot(maker, reader)
            && ir.op(reader).code != LOP_RETURN
            && !matches!(ir.op(reader).form, Form::Restored(_))
            && !framed
        {
            return None;
        }
        if evidence == Frame::Operand || pending {
            return (!self.is_receiver(maker, reader, value)).then_some(true);
        }
        let (line, below) = (ir.line(maker), ir.line(reader));
        let told = line != 0 && below != 0;
        let above = told
            && line < self.first_line(reader, below, maker)
            && !self.is_free(value, reader)
            && !self.is_chain(value, reader);
        // A condition holds no statement but in its first block.
        if self.in_condition(made) {
            return Some(false);
        }
        if evidence == Frame::Variable || above || !told && self.is_held(value, reader) {
            if self.is_snapshot(maker, reader) {
                return None;
            }
            return self.reads_well(&Asked { maker, end, reader, value, from }).then_some(false);
        }
        // A script calls its modules by a name, unless a line tells otherwise.
        (line != 0 || !self.is_module(maker) || self.stored_by_name(reader, value)).then_some(false)
    }

    /// The same for what is [`EASY`](super::operands::EASY) as well as close, and
    /// neither pending nor framed, if the registers and the lines tell at once.
    #[inline(always)]
    pub(super) fn stands_easily(&self, maker: OpId, reader: OpId, value: ValueId) -> Option<bool> {
        let ir = self.ir;
        if self.program.is_exact(ir.proto()) {
            return Some(true);
        }
        match self.frame(value, reader, false) {
            // It might be a snapshot.
            _ if !ir.held.is_empty() => None,
            Frame::Operand => Some(true),
            Frame::Variable => None,
            Frame::Open => {
                let (line, below) = (ir.line(maker), ir.line(reader));
                (below != 0 && line >= below).then_some(false)
            }
        }
    }

    /// The same for what is no operand of an operation in its own block: copies,
    /// what other blocks read, and what no register tells about.
    fn apart(&mut self, end: OpId, from: From, maker: OpId, value: ValueId, depth: u8) -> Option<Option<bool>> {
        let ir = self.ir;
        let reader = self.operands.of[value.index()].reader;
        let (made, read) = (ir.op(maker).block, ir.op(reader).block);
        let straight = made == read || self.plan.straight(made, read);
        // A copy of a variable means the variable, unless that may be stored
        // before some turn of a loop reads it.
        if self.plan.acts[maker.index()] == Act::Forward && self.copies_variable(maker) {
            let steady = || {
                let copied = self.plan.reads[ir.op(maker).reads.start as usize];
                self.plan.var(copied).is_some_and(|var| !var.shared)
                    && !self.variables.next_store(self.plan.variable[copied.index()], maker).known()
            };
            return Some((straight || steady()).then_some(false));
        }
        if ir.op(maker).code == LOP_NEWCLASS {
            return Some(Some(false));
        }
        if self.operands.seen_through(value) {
            return Some((ir.op(maker).code == LOP_GETUPVAL).then_some(false));
        }
        if !straight {
            // A constant says the same wherever it is written, and so does a
            // function nobody can replace. `f(1, v)` has both in the frame
            // while tests choose `v`, and `{ [1] = v }` has its key.
            let fixed = |maker: OpId| {
                let op = ir.op(maker);
                is_constant(ir, maker)
                    || op.effect == Effect::Pure && matches!(op.code, LOP_GETIMPORT | LOP_GETGLOBAL | LOP_GETUPVAL)
            };
            let is_key = || {
                matches!(self.plan.acts[reader.index()], Act::Entry(_))
                    && ir.op(reader).code == LOP_SETTABLE
                    && ir.operands(reader)[1] == value
            };
            let placed = matches!(from, From::Op(maker) if fixed(maker)) && (framed(ir, reader, value) || is_key());
            return Some(placed.then_some(false));
        }
        if depth >= DEEP || self.reads_badly(maker, reader, value) {
            return Some(None);
        }
        if self.style == Style::Plain {
            let stays = self.variables.part[made.index()]
                || matches!(self.plan.acts[reader.index()], Act::Entry(_))
                || next(ir, self.plan, end, reader);
            return Some(stays.then_some(false));
        }
        None
    }

    /// Where Luau copies this function again, an upvalue is a variable that its
    /// reader takes behind the calls in between: they may have stored into it.
    /// The copies it made before tell whether the source held the value.
    fn is_snapshot(&self, maker: OpId, reader: OpId) -> bool {
        let ir = self.ir;
        matches!(ir.op(maker).effect, Effect::ReadUpvalue(slot) if ir.held.iter().any(|held| held.1 == slot))
            && ir.ops[maker.index()..reader.index()].iter().any(|op| op.effect == Effect::Call)
    }

    fn copies_variable(&self, copy: OpId) -> bool {
        let value = self.plan.reads[self.ir.op(copy).reads.start as usize];
        self.plan.variable[value.index()].known() || self.ir.value(value).definition == Definition::Parameter
    }

    /// Where a value would change what is said, or look strange.
    fn reads_badly(&self, maker: OpId, reader: OpId, value: ValueId) -> bool {
        let ir = self.ir;
        let first = ir.operands(reader).first() == Some(&value);
        let table = self.is_table(maker);
        let used = match ir.op(reader).code {
            // The function called is no operand, or no table.
            _ if matches!(ir.op(reader).form, Form::Restored(_)) => false,
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_CALL | LOP_NAMECALL => first,
            // `({ Init = f }).Init()`
            LOP_GETTABLEKS if first => {
                let field = ir.op(reader).writes.start as usize;
                let next = self.operands.of[field].reader;
                next.known()
                    && matches!(ir.op(next).code, LOP_CALL | LOP_NAMECALL)
                    && ir.operands(next).first() == Some(&ValueId(field as u32))
            }
            _ => false,
        };
        table && used
    }

    /// Whether a value is a new table, also behind a copy.
    fn is_table(&self, maker: OpId) -> bool {
        let ir = self.ir;
        match ir.op(maker).code {
            LOP_NEWTABLE | LOP_DUPTABLE => true,
            LOP_MOVE => ir.maker(ir.operands(maker)[0]).is_some_and(|made| {
                matches!(ir.op(made).code, LOP_NEWTABLE | LOP_DUPTABLE)
                    && !self.plan.var(ir.operands(maker)[0]).is_some()
            }),
            _ => false,
        }
    }

    /// F1, but that `x = v + b` into an old `x` below says nothing, nor does
    /// the table of `t[k] += v`, which stays for the store.
    fn frame(&self, value: ValueId, reader: OpId, framed: bool) -> Frame {
        let evidence = if framed { Frame::Operand } else { unframed(self.ir, value, reader) };
        if evidence == Frame::Open || self.is_compound(reader) {
            return Frame::Open;
        }
        let op = self.ir.op(reader);
        let stores = evidence == Frame::Operand
            && !framed
            && op.writes.len() == 1
            && op.code != LOP_MOVE
            && self.variables.takes_several(self.plan.variable[op.writes.start as usize]);
        if stores { Frame::Open } else { evidence }
    }

    /// Whether an operation reads the old value of a compound assignment.
    fn is_compound(&self, read: OpId) -> bool {
        let ir = self.ir;
        if !self.variables.compounds {
            return false;
        }
        let mut reader = read;
        for _ in 0..3 {
            if !matches!(self.plan.acts[reader.index()], Act::Place | Act::Forward) || ir.op(reader).writes.len() != 1 {
                return false;
            }
            reader = self.operands.of[ir.op(reader).writes.start as usize].reader;
            if !reader.known() {
                return false;
            }
            if let Act::Compound { read: old } = self.plan.acts[reader.index()] {
                return old == read;
            }
        }
        false
    }

    /// F2, where no lines tell: whether the register is still taken in the next
    /// statement that needs any. All a statement uses are above those of the
    /// variables, and which one is the lowest is known at its end: the arguments
    /// of a method or of a library call are there before the frame is.
    fn is_held(&self, value: ValueId, reader: OpId) -> bool {
        let ir = self.ir;
        let reg = ir.value(value).reg;
        let taken = |op: &Op| op.writes.range().any(|written| ir.values[written].reg == reg);
        if taken(ir.op(reader)) {
            return false;
        }
        let end = ir.block(ir.op(reader).block).ops.end;
        let mut above = false;
        for id in (reader.0 + 1..end).take(NEAR).map(OpId) {
            let op = ir.op(id);
            let frame = match (op.form, op.code) {
                (Form::Plain, LOP_CALL | LOP_NAMECALL) | (Form::For { .. }, _) => Some(ir.word(id).a),
                (Form::Plain, LOP_CONCAT) => Some(ir.word(id).b),
                _ => None,
            };
            let closed = matches!(op.effect, Effect::Close(from) if from <= reg);
            if closed || taken(op) || frame.is_some_and(|frame| frame <= reg.0) {
                return false;
            }
            let waits = match self.plan.acts[id.index()] {
                // What is left of a call put back tells nothing of the others.
                Act::Nothing if !CONTROL.has(op.code) => continue,
                Act::Nothing => self.chooses(op.block),
                Act::Place | Act::Forward | Act::Literal(_) | Act::Entry(_) => true,
                _ => false,
            };
            above |= frame.is_some() || op.writes.range().any(|written| ir.values[written].reg > reg);
            if above && !waits {
                return true;
            }
        }
        false
    }

    /// Whether something else is made in the register right behind a test. Then
    /// it was an operand, on an earlier line of a long condition, or its variable
    /// ends there.
    fn is_free(&self, value: ValueId, test: OpId) -> bool {
        let ir = self.ir;
        let reg = ir.value(value).reg;
        let code = ir.op(test).code;
        let behind = || ir.blocks.get(ir.op(test).block.index() + 1);
        CONTROL.has(code)
            && code != LOP_RETURN
            && !self.is_idle(test)
            && behind().is_some_and(|next| {
                let ops = &ir.ops[next.ops.range()];
                ops.iter().flat_map(|op| op.writes.range()).any(|made| ir.values[made].reg == reg)
            })
    }

    /// `f(..).field`, where the lines tell nothing: the call may go on for some, and
    /// the field stands on the last. A field of a variable is read into another
    /// register, but for `x = x.field`, which says no more than that.
    fn is_chain(&self, value: ValueId, reader: OpId) -> bool {
        let ir = self.ir;
        let op = ir.op(reader);
        matches!(op.code, LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN)
            && ir.operands(reader).first() == Some(&value)
            && ir.values[op.writes.start as usize].reg == ir.value(value).reg
    }

    /// Whether `reader` is a test of one value that chooses nothing. It is not
    /// written.
    fn is_idle(&self, reader: OpId) -> bool {
        let ir = self.ir;
        CONTROL.has(ir.op(reader).code)
            && ir.operands(reader).len() == 1
            && matches!(self.plan.ends[ir.op(reader).block.index()], End::Idle(_))
    }

    /// The line a reader starts on. A `return` has the line of what was
    /// evaluated last, so the entries of a table there stand above it.
    fn first_line(&self, reader: OpId, line: u32, maker: OpId) -> u32 {
        let ir = self.ir;
        let Act::Literal(literal) = self.plan.acts[maker.index()] else {
            return if ir.op(reader).code == LOP_RETURN && self.template(maker) != 0 {
                line.saturating_sub(self.template(maker))
            } else {
                line
            };
        };
        if ir.op(reader).code != LOP_RETURN {
            return line;
        }
        // Constants behind the last entry have no operation.
        let last = ir.line(self.plan.literals[literal.index()].last);
        if line <= last + self.template(maker) { ir.line(maker) } else { line }
    }

    /// How many constants a template has.
    fn template(&self, table: OpId) -> u32 {
        match self.ir.constant(table) {
            Some(Constant::TableWithConstants(pairs)) => pairs.iter().filter(|pair| pair.1 >= 0).count() as u32,
            _ => 0,
        }
    }

    /// Whether a block is part of a condition or of a chosen value.
    fn in_condition(&self, block: BlockId) -> bool {
        matches!(self.plan.ends[block.index()], End::Operand | End::Header)
    }

    /// P2: whether what was a variable in the source reads better in place. Its
    /// author made a step of it there, so it goes only if it is short and a name
    /// would say nothing that the expression does not.
    fn reads_well(&mut self, asked: &Asked) -> bool {
        let ir = self.ir;
        let &Asked { maker, end, reader, value, from } = asked;
        if ir.op(maker).closure.known() {
            return self.named_by_reader(maker, reader, value);
        }
        // `return (f())` makes the reader stop.
        if self.takes_parentheses(maker, reader)
            || ir.op(reader).code == LOP_RETURN && self.gives_many(From::Op(maker))
        {
            return false;
        }
        // The key says what it is.
        if self.is_table(maker) && self.stored_by_name(reader, value) && self.is_next(end, reader) {
            return !self.is_one_of_several(reader);
        }
        // What is stored at once is a statement already, and has a name there. Any
        // other call or item of a table is a step.
        let stored = matches!(
            ir.op(reader).code,
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUPVAL | LOP_SETGLOBAL
        ) && ir.operands(reader).last() == Some(&value);
        let made = self.behind_copies(maker);
        let step = matches!(ir.op(made).code, LOP_CALL | LOP_NAMECALL | LOP_GETTABLE | LOP_GETTABLEN);
        if !stored && step && matches!(from, From::Op(_)) {
            // Without its reader the call is a statement.
            return matches!(ir.op(made).code, LOP_CALL | LOP_NAMECALL)
                && self.is_idle(reader)
                && !self.has_variable(made);
        }
        let short = if !stored && ARITHMETIC.has(ir.op(made).code) { ONE } else { SHORT };
        self.look(OpId(end.0 + 1));
        let seen = self.seen(from);
        if seen.nodes > short || seen.holds & (TABLE | FUNCTION | SELECT) != 0 {
            return false;
        }
        // `a.b():C()` is long enough before something else is done with it.
        if self.is_method_of_call(maker) && ir.op(reader).code == LOP_NAMECALL && ir.operands(reader)[0] == value {
            return false;
        }
        // An interpolated string shows values, it does not make them.
        if seen.holds & ACTS != 0 && self.is_text(reader) {
            return false;
        }
        self.beside(reader, value, end).fold(seen.nodes, u16::saturating_add) <= STATEMENT
            // This takes the longest to find out.
            && self.rank(value) < names::TELLING
    }

    /// How many nodes the other operands of a reader are, as far as they are
    /// there already. What is still to come, or a variable, is one at least.
    fn beside(&self, reader: OpId, value: ValueId, end: OpId) -> impl Iterator<Item = u16> + '_ {
        let operands = self.ir.operands(reader);
        operands.iter().enumerate().filter(move |&(_, &read)| read != value).map(move |(at, &read)| {
            let last = self.operands.of[read.index()].reader == reader && !operands[..at].contains(&read);
            let Some(from) = self.operand(read).1.filter(|_| last) else { return 1 };
            let whole = match from {
                From::Op(maker) => match self.plan.acts[maker.index()] {
                    Act::Literal(literal) => self.plan.literals[literal.index()].last,
                    _ => maker,
                },
                From::Choice(choice) => self.ir.end(self.plan.choices[choice.index()].last),
            };
            if whole < end { self.seen(from).nodes } else { 1 }
        })
    }

    /// Whether a copy is one of several variables with new tables a call takes:
    /// `f(a, b)` reads better than the two in a row.
    fn is_one_of_several(&self, copy: OpId) -> bool {
        let ir = self.ir;
        let table = |made: OpId| matches!(ir.op(made).code, LOP_NEWTABLE | LOP_DUPTABLE);
        let copied = |&value: &ValueId| {
            let copy = ir.maker(value).filter(|&copy| ir.op(copy).code == LOP_MOVE);
            copy.and_then(|copy| ir.maker(ir.operands(copy)[0])).is_some_and(table)
        };
        let Some(value) = ir.op(copy).writes.range().next() else { return false };
        let reader = self.operands.of[value].reader;
        reader.known()
            && matches!(ir.op(reader).code, LOP_CALL | LOP_NAMECALL)
            && ir.operands(reader).iter().filter(|value| copied(value)).count() > 1
    }

    /// Whether no statement stands between a value and its reader.
    fn is_next(&self, end: OpId, reader: OpId) -> bool {
        let between = end.index() + 1..reader.index();
        between.len() < 256
            && self.plan.acts[between].iter().all(|act| !matches!(act, Act::Store | Act::Statement | Act::Multiple(_)))
    }

    /// What makes a value, behind all copies of it.
    fn behind_copies(&self, mut maker: OpId) -> OpId {
        while self.plan.acts[maker.index()] == Act::Forward
            && let Some(copied) = self.ir.maker(self.ir.operands(maker)[0])
        {
            maker = copied;
        }
        maker
    }

    /// Whether `return` would give more than the one result that is taken.
    fn gives_many(&self, from: From) -> bool {
        let ir = self.ir;
        let From::Op(maker) = from else { return false };
        let maker = self.behind_copies(maker);
        ir.op(maker).effect == Effect::Call
            && matches!(ir.op(maker).code, LOP_CALL | LOP_NAMECALL)
            && !gives_one(self.program, ir, maker)
    }

    /// `pairs((f()))`: the last operand of a call would give all it has, and so
    /// would that of `for _ in (f()) do`.
    fn takes_parentheses(&self, maker: OpId, mut reader: OpId) -> bool {
        let ir = self.ir;
        if ir.op(maker).builtin.is_some() || !self.gives_many(From::Op(maker)) {
            return false;
        }
        let mut value = ValueId(ir.op(maker).writes.start);
        while self.plan.acts[reader.index()] == Act::Forward {
            value = ValueId(ir.op(reader).writes.start);
            if self.operands.seen_through(value) {
                return false;
            }
            reader = self.operands.of[value.index()].reader;
        }
        let op = ir.op(reader);
        if let Form::For { numeric: false, .. } = op.form {
            let nil = |value: ValueId| ir.maker(value).is_some_and(|op| ir.op(op).code == LOP_LOADNIL);
            return matches!(*ir.operands(reader), [first, state, index] if first == value && nil(state) && nil(index));
        }
        let takes_more = match op.form {
            Form::Restored(at) => {
                let call = &ir.restored[at as usize];
                call.arguments.len() < usize::from(self.program.function(call.helper).num_parameters)
            }
            _ => op.reads.len() > 1,
        };
        matches!(op.code, LOP_CALL | LOP_NAMECALL | LOP_SETLIST)
            && takes_more
            && op.builtin.is_none()
            && !op.consumes.known()
            && ir.operands(reader).last() == Some(&value)
    }

    /// `f():Name()`
    fn is_method_of_call(&self, maker: OpId) -> bool {
        let ir = self.ir;
        ir.op(maker).code == LOP_NAMECALL
            && ir.maker(ir.operands(maker)[0]).is_some_and(|object| {
                ir.op(object).effect == Effect::Call && self.plan.acts[object.index()] == Act::Place
            })
    }

    /// `` `a{b}` `` is a call of `format` on the text.
    fn is_text(&self, mut reader: OpId) -> bool {
        let ir = self.ir;
        while self.plan.acts[reader.index()] == Act::Forward {
            reader = self.operands.of[ir.op(reader).writes.start as usize].reader;
        }
        ir.op(reader).code == LOP_NAMECALL
            && matches!(ir.constant(reader), Some(&Constant::String(name)) if self.program.string(name) == Some(b"format"))
            && ir.maker(ir.operands(reader)[0]).is_some_and(|object| ir.op(object).code == LOP_LOADK)
    }

    /// `function M.name()`: the store says the name of the function. Without
    /// names its register, which is free behind the store.
    fn named_by_reader(&self, closure: OpId, reader: OpId, value: ValueId) -> bool {
        let ir = self.ir;
        let child = ir.closures[ir.op(closure).closure.index()].child;
        let name = self.program.function(child).function_name;
        // What stood above the table it is listed in stays there: the table is
        // a list of names then.
        if let Act::Entry(literal) = self.plan.acts[reader.index()]
            && self.plan.literals[literal.index()].table > closure
        {
            return false;
        }
        if ir.lines.is_empty() {
            return ir.op(reader).code == LOP_SETTABLEKS && !self.is_held(value, reader);
        }
        name != 0
            && matches!(ir.op(reader).code, LOP_SETTABLEKS | LOP_SETGLOBAL)
            && matches!(ir.constant(reader), Some(&Constant::String(stored)) if stored == name)
    }

    /// `x.Name = v`, a field of a literal, or a variable of its own.
    fn stored_by_name(&self, reader: OpId, value: ValueId) -> bool {
        match self.ir.op(reader).code {
            LOP_SETTABLEKS => self.ir.operands(reader).last() == Some(&value),
            LOP_MOVE => self.plan.acts[reader.index()] == Act::Store,
            code => matches!(code, LOP_SETUPVAL | LOP_SETGLOBAL),
        }
    }

    /// `require(...)` and `:GetService(...)`: what a script starts with.
    fn is_module(&self, maker: OpId) -> bool {
        let ir = self.ir;
        let named = |op: OpId, wanted: &[u8]| matches!(ir.constant(op), Some(&Constant::String(name)) if self.program.string(name) == Some(wanted));
        match ir.op(maker).code {
            LOP_NAMECALL => named(maker, b"GetService"),
            LOP_CALL if ir.op(maker).form == Form::Plain => {
                ir.maker(ir.operands(maker)[0]).is_some_and(|callee| match ir.op(callee).code {
                    LOP_GETGLOBAL => named(callee, b"require"),
                    LOP_GETIMPORT => self.import(callee) == Some(b"require"),
                    _ => false,
                })
            }
            _ => false,
        }
    }

    /// The last name of an import.
    fn import(&self, load: OpId) -> Option<&[u8]> {
        let path = self.ir.word(load).aux;
        let index = path >> [0, 20, 10, 0][(path >> 30) as usize] & 1023;
        match self.ir.constants.get(index as usize) {
            Some(&Constant::String(name)) => self.program.string(name),
            _ => None,
        }
    }

    /// The call `f(x).Parent = p` stores into, which is worth a name.
    fn is_receiver(&self, maker: OpId, mut reader: OpId, mut value: ValueId) -> bool {
        let ir = self.ir;
        if !matches!(ir.op(maker).code, LOP_CALL | LOP_NAMECALL) {
            return false;
        }
        for _ in 0..8 {
            if ir.operands(reader).first() != Some(&value) {
                return false;
            }
            match ir.op(reader).code {
                LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN => {
                    // `getmetatable(x).__index = y` says it all.
                    // A call put back has its arguments alone.
                    let of_library = (ir.op(maker).code, ir.op(maker).form) == (LOP_CALL, Form::Plain)
                        && ir.maker(ir.operands(maker)[0]).is_some_and(|callee| {
                            ir.op(callee).code == LOP_GETIMPORT && self.import(callee) == Some(b"getmetatable")
                        });
                    return !of_library;
                }
                LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN => {
                    value = ValueId(ir.op(reader).writes.start);
                    if self.operands.of[value.index()].uses != 1 || ir.value(value).joined != 0 {
                        return false;
                    }
                    reader = self.operands.of[value.index()].reader;
                }
                _ => return false,
            }
        }
        false
    }
}

fn is_constant(ir: &Ir<'_>, op: OpId) -> bool {
    matches!(ir.op(op).code, LOP_LOADK | LOP_LOADN | LOP_LOADB | LOP_LOADNIL)
}

/// Whether a call gives one result, whatever it is asked for.
pub(super) fn gives_one(program: &Program<'_>, ir: &Ir<'_>, call: OpId) -> bool {
    let op = ir.op(call);
    match (op.code, op.form) {
        (_, Form::Restored(at)) => ir.restored[at as usize].exact,
        (LOP_CALL, _) => ir.maker(ir.operands(call)[0]).is_some_and(|callee| {
            library(program, ir, callee).is_some_and(builtins::gives_one)
        }),
        _ => false,
    }
}

/// Whether a call does nothing but to give a result.
pub(super) fn only_calculates(program: &Program<'_>, ir: &Ir<'_>, call: OpId) -> bool {
    let op = ir.op(call);
    if op.code != LOP_CALL || op.form != Form::Plain {
        return false;
    }
    let path = match op.builtin.and_then(builtins::builtin_paths) {
        Some([path, ..]) => path.split_once('.').or(Some(("", path))).map(|(of, name)| (of.as_bytes(), name.as_bytes())),
        _ => ir.maker(ir.operands(call)[0]).and_then(|callee| library(program, ir, callee)),
    };
    path.is_some_and(builtins::only_calculates)
}

/// The library function an import is, if nobody can change it.
pub(super) fn library<'a>(program: &Program<'a>, ir: &Ir<'_>, load: OpId) -> Option<builtins::Path<'a>> {
    let Word { code: LOP_GETIMPORT, aux: path, .. } = ir.word(load) else { return None };
    if !program.fixed_import(program.function(ir.proto()), path) {
        return None;
    }
    let name = |at: u32| match ir.constants.get((path >> at & 1023) as usize) {
        Some(&Constant::String(name)) => program.string(name),
        _ => None,
    };
    match path >> 30 {
        1 => Some((b"", name(20)?)),
        2 => Some((name(20)?, name(10)?)),
        _ => None,
    }
}

/// Whether nothing that can be noticed stands between a value and its reader,
/// so that nobody can tell where it is evaluated.
pub(super) fn next(ir: &Ir<'_>, plan: &Plan, end: OpId, reader: OpId) -> bool {
    let quiet = |at: usize| {
        let op = &ir.ops[at];
        match plan.acts[at] {
            Act::Nothing | Act::Forward | Act::Place | Act::Literal(_) => {
                matches!(op.effect, Effect::Pure | Effect::Allocate)
            }
            // Nobody else has the table; only a computed key can raise.
            Act::Entry(_) => op.code != LOP_SETTABLE,
            _ => false,
        }
    };
    let (made, read) = (ir.op(end).block, ir.op(reader).block);
    is_constant(ir, end) && plan.straight(made, read) || made == read && (end.index() + 1..reader.index()).all(quiet)
}

/// Whether a `return` makes the last of its values itself. Then it makes or
/// copies all of them; only variables in a row are returned where they are.
/// It has the line of what it made.
fn makes_last(ir: &Ir<'_>, id: OpId) -> bool {
    let above = ir.ops[..id.index()].iter().rposition(|op| op.form != Form::Dead);
    ir.op(id).consumes.known() || ir.line(id) != 0 && above.is_some_and(|above| ir.line(OpId(above as u32)) == ir.line(id))
}

/// F1: the register of a value against those of its reader.
pub(super) fn evidence(ir: &Ir<'_>, value: ValueId, reader: OpId) -> Frame {
    if framed(ir, reader, value) { Frame::Operand } else { unframed(ir, value, reader) }
}

/// The same for a value that is not [`framed`].
fn unframed(ir: &Ir<'_>, value: ValueId, reader: OpId) -> Frame {
    let reg = ir.value(value).reg;
    let op = ir.op(reader);
    match op.code {
        LOP_NAMECALL => {
            let object = ir.operands(reader).first() == Some(&value);
            let same = frame(ir, reader).is_some_and(|(base, _)| base == reg.0.saturating_add(2));
            if object && same { Frame::Operand } else { Frame::Variable }
        }
        _ if matches!(op.form, Form::Restored(_)) => Frame::Open,
        // The fast path of a library call reads a variable where it is.
        LOP_CALL if op.form == Form::Plain => Frame::Variable,
        LOP_SETLIST | LOP_CONCAT => Frame::Open,
        // What is made for a store comes behind its table.
        LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN if ir.operands(reader)[0] != value && reg < ir.value(ir.operands(reader)[0]).reg => Frame::Variable,
        LOP_RETURN if op.reads.len() > 1 && makes_last(ir, reader) => Frame::Operand,
        _ if op.writes.len() == 1 => match reg.cmp(&ir.values[op.writes.start as usize].reg) {
            std::cmp::Ordering::Less => Frame::Variable,
            std::cmp::Ordering::Equal => Frame::Open,
            std::cmp::Ordering::Greater => Frame::Operand,
        },
        _ => Frame::Open,
    }
}
