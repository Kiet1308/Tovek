//! The one proof of the order. The statements come out in the order of their
//! operations, and Luau evaluates the operands of each in a known order; the
//! plan is right if all that a script can notice then happens in the order it
//! has in the bytecode. An operation can be noticed if it calls, looks up,
//! stores or raises, and so can a read of a variable that closures write.
//!
//! Every expression knows the first and the last such event inside it. So two
//! operands are in order if the last one of the left stands above the first
//! one of the right, and an expression may wait for its reader while other
//! statements run if none of their events stands behind one of it. What breaks
//! the order becomes a statement of its own at its operation, and the walk
//! goes on from there. Every repair makes one more statement.
//!
//! Nearly everywhere the operands of an operation were made one after the other,
//! and nothing waits when a statement is done. Then the events are in order
//! without a look at any, so the walk only notes from where to where each
//! expression reaches. Where that is not enough it goes back to the last place
//! at which nothing waited, and compares the events from there on.

use super::{
    operands::{CLOSE, EASY, frame, framed},
    place::{self, DEEP},
    variables::Variables,
    *,
};
use crate::{
    engine::{names, program::Codes},
    op_code::OpCode::*,
};

/// What is known about an expression once it is there.
#[derive(Clone, Copy, Debug)]
pub(super) struct Seen {
    /// The first and the last event: twice an operation and one, or twice the
    /// operation that reads a shared variable.
    pub first: u32,
    pub last: u32,
    /// The first operation behind it that stores into a variable it reads.
    pub expires: OpId,
    /// Its first operation.
    pub start: OpId,
    pub nodes: u16,
    pub depth: u8,
    pub holds: u8,
}

/// Bits of [`Seen::holds`].
pub(super) const ACTS: u8 = 1;
pub(super) const TABLE: u8 = 2;
pub(super) const FUNCTION: u8 = 4;
pub(super) const SELECT: u8 = 8;

impl Seen {
    pub const NONE: Self =
        Self { first: u32::MAX, last: 0, expires: OpId::NONE, start: OpId::NONE, nodes: 0, depth: 0, holds: 0 };

    fn event(&mut self, at: u32) {
        self.first = self.first.min(at);
        self.last = self.last.max(at);
    }

    fn include(&mut self, other: &Self) {
        self.first = self.first.min(other.first);
        self.last = self.last.max(other.last);
        self.expires = self.expires.min(other.expires);
        self.start = self.start.min(other.start);
        self.nodes = self.nodes.saturating_add(other.nodes);
        self.depth = self.depth.max(other.depth);
        self.holds |= other.holds;
    }
}

/// What makes an expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum From {
    Op(OpId),
    Choice(ChoiceId),
}

/// An expression that is there and not yet read.
#[derive(Clone, Copy, Debug)]
pub(super) struct Waiting {
    pub from: From,
    /// Its last operation. Of a literal that still waits for entries, the table.
    end: OpId,
    /// The operation that takes it.
    pub reader: OpId,
    /// No statement of the source can start before this operation: it takes an
    /// operand that was there already.
    pub pending: OpId,
    /// The one that waited before it, in [`Order::waiting`].
    pub below: u32,
    /// The next below it that waits still, for statements from this operation on:
    /// those in between were read by then.
    near: (u32, OpId),
}

const NOBODY: u32 = u32::MAX;

/// An expression that stands at its reader, where nobody compares events.
#[derive(Clone, Copy)]
struct Whole {
    /// Its first operation and the last, so far. None and 0 if it is only
    /// another name of a variable, which each of several readers looks through.
    first: OpId,
    last: OpId,
    /// The value it means, copies seen through.
    means: ValueId,
    depth: u8,
    /// It is an operand in the source for certain.
    certain: bool,
}

/// What an operation has taken once its operands are there: from where on, and
/// how deep they are nested.
#[derive(Clone, Copy)]
struct Taken {
    first: OpId,
    depth: u8,
}

impl Whole {
    fn nothing(means: ValueId) -> Self {
        Self { first: OpId::NONE, last: OpId(0), means, depth: 0, certain: false }
    }
}

/// Storage that goes from function to function.
#[derive(Default)]
pub(super) struct Order {
    /// By value, once it waits.
    whole: Vec<Whole>,
    /// By operation, once it is looked at: the expression that ends there. Of an
    /// entry, the literal up to it.
    seen: Vec<Seen>,
    /// By choice.
    chosen: Vec<Seen>,
    /// All that ever waited, by where they end.
    waiting: Vec<Waiting>,
    /// By operation, once there is one: has to be a statement. A choice is known
    /// by its first test.
    bound: Vec<bool>,
    /// Choices by where they end, inner ones first.
    ends: Vec<(BlockId, std::cmp::Reverse<OpId>, ChoiceId)>,
    /// By block: some choice goes on in it.
    inside: Vec<bool>,
    todo: Vec<NodeId>,
    // ---- what the walk found that no order of statements can mend
    /// Blocks that are part of an expression and hold a statement.
    pub cuts: Vec<BlockId>,
    /// Entries that have to run where they stand.
    pub closes: Vec<OpId>,
    /// An expression that breaks the order and can be no statement.
    pub stuck: bool,
}

/// Why the walk goes back.
enum Again {
    /// Something is a statement now, and the walk goes on there.
    From(OpId),
    /// The events have to be compared.
    Carefully,
}

pub(super) struct Walk<'x, 'a> {
    pub program: &'x Program<'a>,
    pub ir: &'x Ir<'a>,
    pub style: Style,
    pub operands: &'x Operands,
    pub variables: &'x mut Variables,
    pub plan: &'x mut Plan,
    order: &'x mut Order,
    /// What came to wait last, in [`Order::waiting`].
    top: u32,
    /// The next one of [`Order::ends`].
    next: usize,
    /// Nobody looked yet at the operations from here on.
    unseen: OpId,
    /// Closures share a variable, and reading that is an event, too.
    shares: bool,
    /// Events are compared.
    careful: bool,
    /// What stands in place was decided up to here, before the walk went back
    /// to compare them.
    decided: OpId,
    // ---- while they are not
    /// Nothing waited before this operation.
    calm: OpId,
    /// The last reader of all that waits, and of what is an operand in the source
    /// for certain.
    farthest: OpId,
    certain: OpId,
    /// The operation with open results that waits.
    open: (OpId, Taken),
}

/// What evaluates its operands and makes no value.
pub(super) static CONTROL: Codes = Codes::of(&[
    LOP_JUMPIF,
    LOP_JUMPIFNOT,
    LOP_JUMPIFEQ,
    LOP_JUMPIFLE,
    LOP_JUMPIFLT,
    LOP_JUMPIFNOTEQ,
    LOP_JUMPIFNOTLE,
    LOP_JUMPIFNOTLT,
    LOP_JUMPXEQKNIL,
    LOP_JUMPXEQKB,
    LOP_JUMPXEQKN,
    LOP_JUMPXEQKS,
    LOP_RETURN,
    LOP_FORNPREP,
    LOP_FORGPREP,
    LOP_FORGPREP_NEXT,
    LOP_FORGPREP_INEXT,
]);

/// They have a constant for their other operand.
static WITH_CONSTANT: Codes = Codes::of(&[
    LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_IDIVK, LOP_MODK, LOP_POWK, LOP_SUBRK, LOP_DIVRK, LOP_ANDK, LOP_ORK,
]);

/// Comparisons that Luau turns round: `b > a` is `a < b`.
static RELATIONS: Codes = Codes::of(&[LOP_JUMPIFLT, LOP_JUMPIFLE, LOP_JUMPIFNOTLT, LOP_JUMPIFNOTLE]);

impl<'x, 'a> Walk<'x, 'a> {
    pub(super) fn new(
        program: &'x Program<'a>,
        ir: &'x Ir<'a>,
        style: Style,
        operands: &'x Operands,
        variables: &'x mut Variables,
        plan: &'x mut Plan,
        order: &'x mut Order,
    ) -> Self {
        let count = ir.ops.len();
        // What is left in there is of another function, and written before it is
        // read.
        if order.seen.len() < count {
            order.seen.resize(count, Seen::NONE);
        }
        if order.whole.len() < ir.values.len() {
            order.whole.resize(ir.values.len(), Whole::nothing(ValueId::NONE));
        }
        order.bound.clear();
        order.waiting.clear();
        order.chosen.clear();
        order.ends.clear();
        order.inside.clear();
        order.cuts.clear();
        order.closes.clear();
        order.stuck = false;
        if !plan.choices.is_empty() {
            order.chosen.resize(plan.choices.len(), Seen::NONE);
            order.inside.resize(ir.blocks.len(), false);
            for (at, choice) in plan.choices.iter().enumerate() {
                order.ends.push((choice.last, std::cmp::Reverse(choice.head), ChoiceId(at as u32)));
                let head = ir.op(choice.head).block.index();
                order.inside[head..=choice.last.index()].fill(true);
            }
            order.ends.sort_unstable();
        }
        refill(&mut plan.reversed, count, false);
        // The walk comes by every read.
        refill(&mut plan.reads, ir.reads.len(), ValueId::NONE);
        let shares = ir.captures.iter().any(|capture| matches!(capture, Capture::Shared(_)));
        Self {
            program,
            ir,
            style,
            operands,
            variables,
            plan,
            order,
            top: NOBODY,
            next: 0,
            unseen: OpId(0),
            shares,
            careful: false,
            decided: OpId(0),
            calm: OpId(0),
            farthest: OpId(0),
            certain: OpId(0),
            open: (OpId::NONE, Taken { first: OpId::NONE, depth: 0 }),
        }
    }

    /// Decide for every value whether it stands at its reader.
    pub(super) fn settle(&mut self) {
        let mut at = OpId(0);
        while at.index() < self.ir.ops.len() {
            if !self.careful && self.style != Style::Plain {
                at = self.easy(at);
            }
            at = match self.step(at) {
                Ok(()) => {
                    let next = OpId(at.0 + 1);
                    if self.careful && self.calm == next {
                        self.trust(next);
                    }
                    next
                }
                Err(_) if self.order.stuck => return,
                Err(Again::From(from)) if self.careful => {
                    let waited = self.order.waiting.partition_point(|waiting| waiting.end < from);
                    // Of an assignment with several targets nothing came to wait
                    // from there on: then it is the last of all, or `NOBODY`.
                    let below = self.order.waiting.get(waited).map(|waiting| waiting.below);
                    self.top = below.unwrap_or((waited as u32).wrapping_sub(1));
                    self.order.waiting.truncate(waited);
                    self.next = self.order.ends.partition_point(|end| self.ir.end(end.0) < from);
                    self.decided = self.decided.min(from);
                    from
                }
                Err(why) => {
                    self.careful = true;
                    self.decided = if let Again::From(from) = why { from } else { at };
                    self.calm
                }
            };
            self.unseen = self.unseen.min(at);
        }
    }

    /// Go over the operations of which registers and lines alone tell that they are
    /// operands of others right behind them: most there are. Gives the first other one.
    fn easy(&mut self, mut id: OpId) -> OpId {
        let ir = self.ir;
        // The last operation of a function is no operand.
        while self.plan.acts[id.index()] == Act::Place {
            let op = ir.op(id);
            let value = ValueId(op.writes.start);
            if op.writes.len() != 1 || self.shares && op.reads.len() > 1 {
                break;
            }
            let Reading { told, reader, .. } = self.operands.of[value.index()];
            if told & (CLOSE | EASY) != CLOSE | EASY {
                break;
            }
            let mut certain = self.certain > id || framed(ir, reader, value);
            let mut deep = DEEP;
            if !certain {
                // As a step by itself has it: see [`Self::value`].
                if self.is_inside(op.block) || self.is_bound(id) {
                    break;
                }
                certain = if id < self.decided {
                    self.order.whole[value.index()].certain
                } else if let Some(certain) = self.stands_easily(id, reader, value) {
                    certain
                } else {
                    break;
                };
                deep -= 1;
            }
            let Some(Taken { first, depth }) = self.take(op.reads.range(), Taken { first: id, depth: 0 }) else { break };
            if depth >= deep {
                break;
            }
            self.order.whole[value.index()] = Whole { first, last: id, means: value, depth: depth + 1, certain };
            let last = if certain { &mut self.certain } else { &mut self.farthest };
            *last = reader.max(*last);
            id.0 += 1;
        }
        self.farthest = self.farthest.max(self.certain);
        id
    }

    /// Go on without a look at events, if nothing waits and no choice is near.
    fn trust(&mut self, next: OpId) {
        let choice = self.ir.ops.get(next.index()).is_some_and(|op| self.is_inside(op.block));
        if !choice && self.top(next).is_none() {
            self.careful = false;
            self.order.waiting.clear();
            (self.top, self.farthest, self.certain) = (NOBODY, OpId(0), OpId(0));
        }
    }

    fn step(&mut self, id: OpId) -> Result<(), Again> {
        let ir = self.ir;
        let op = ir.op(id);
        let act = self.plan.acts[id.index()];
        if !self.careful && self.is_inside(op.block) {
            return Err(Again::Carefully);
        }
        match act {
            Act::Place | Act::Forward if op.writes.len() == 1 => {
                let taken = self.gather(id, op, act)?;
                self.value(id, id, taken)?;
            }
            Act::Nothing if op.reads.is_empty() && !op.consumes.known() => {}
            // A comparison nobody needs the boolean of moves no control.
            Act::Nothing if CONTROL.has(op.code) && !matches!(op.form, Form::Boolean(_)) => {
                self.gather(id, op, act)?;
                if !self.chooses(op.block) {
                    self.statement(id, From::Op(id), Span::default())?;
                }
            }
            Act::Nothing => self.look_through(op.reads.range()),
            _ => self.operation(id, op, act)?,
        }
        if !self.order.ends.is_empty() && id == ir.end(op.block) {
            while let Some(&(last, _, choice)) = self.order.ends.get(self.next)
                && last <= op.block
            {
                self.choice(id, choice)?;
                self.next += 1;
            }
        }
        Ok(())
    }

    /// Whether a block is part of a choice, or begins with statements and ends
    /// with the first test of one.
    fn is_inside(&self, block: BlockId) -> bool {
        self.order.inside.get(block.index()) == Some(&true)
    }

    /// Whether the test at the end of a block chooses a value.
    pub(super) fn chooses(&self, block: BlockId) -> bool {
        self.is_inside(block)
            && match self.plan.ends[block.index()] {
                End::Choose(choice) => self.plan.choices[choice.index()].kind != ChoiceKind::Kept,
                End::Operand => true,
                _ => false,
            }
    }

    /// Anything else than an expression with one value.
    fn operation(&mut self, id: OpId, op: &Op, act: Act) -> Result<(), Again> {
        let taken = self.gather(id, op, act)?;
        match act {
            Act::Multiple(_) => return self.statement(id, From::Op(id), Span::default()),
            Act::Literal(literal) => {
                let last = self.plan.literals[literal.index()].last;
                if last == id {
                    return self.value(id, id, taken);
                }
                self.wait(From::Op(id), ValueId(op.writes.start), taken, id, last, true);
                return Ok(());
            }
            Act::Entry(literal) => {
                let literal = self.plan.literals[literal.index()];
                if literal.last != id {
                    return Ok(());
                }
                return self.value(id, literal.table, taken);
            }
            // An open pack, or the list of a `for`: its reader comes next.
            Act::Place if op.writes.is_empty() => {
                let reader = self.ir.packs[op.produces.index()].consumer;
                self.wait(From::Op(id), ValueId::NONE, taken, id, reader, true);
                return Ok(());
            }
            Act::Place => {
                if !self.is_bound(id) {
                    let value = ValueId(op.writes.start);
                    self.wait(From::Op(id), value, taken, id, self.operands.of[value.index()].reader, true);
                    // Its reader takes the first one for all.
                    for value in op.writes.range().skip(1) {
                        self.order.whole[value] = Whole::nothing(ValueId(value as u32));
                    }
                    return Ok(());
                }
                op.writes.range().for_each(|value| self.keep(ValueId(value as u32), id));
                self.plan.acts[id.index()] = Act::Store;
            }
            // A script that asks for one result and never looks at it had a
            // variable for it. That is worth reading if it has a name, or if the
            // call would be one for nothing.
            Act::Statement if self.style != Style::Tight && op.writes.len() == 1 && self.has_variable(id) => {
                self.keep(ValueId(op.writes.start), id);
                self.plan.acts[id.index()] = Act::Store;
            }
            _ => {}
        }
        self.statement(id, From::Op(id), op.writes)
    }

    /// Storing into a variable that closures share is an event as well.
    fn stored(&self, id: OpId, value: ValueId, seen: &mut Seen) {
        if self.plan.var(value).is_some_and(|var| var.shared) {
            seen.event(2 * id.0 + 1);
        }
    }

    // ---- expressions

    /// Take the operands of an operation.
    fn gather(&mut self, id: OpId, op: &Op, act: Act) -> Result<Taken, Again> {
        if !self.careful {
            return self.in_order(id, op, act).ok_or(Again::Carefully);
        }
        let seen = self.sight(id, op, act)?;
        self.order.seen[id.index()] = seen;
        self.unseen = OpId(id.0 + 1);
        Ok(Taken { first: seen.start, depth: seen.depth })
    }

    /// Take them if each was made behind the one that is evaluated before it.
    /// Beside others, a shared variable or a copy of one can be read too early
    /// or too late.
    fn in_order(&mut self, id: OpId, op: &Op, act: Act) -> Option<Taken> {
        let ir = self.ir;
        let reads = op.reads.range();
        let mut taken = Taken { first: id, depth: 0 };
        if self.shares && (reads.len() > 1 || op.consumes.known()) && self.minds_shared(id, op) {
            return None;
        }
        if op.consumes.known() {
            let (producer, open) = self.open;
            if producer != ir.packs[op.consumes.index()].producer {
                return None;
            }
            taken = open;
        }
        let mut from = reads.start;
        match act {
            Act::Entry(literal) => {
                taken = self.take(from + 1..reads.end, taken)?;
                self.plan.reads[from] = ir.reads[from];
                let table = &mut self.order.whole[ir.reads[from].index()];
                if table.last >= taken.first {
                    return None;
                }
                table.last = id;
                table.depth = table.depth.max(taken.depth.saturating_add(1));
                let done = self.plan.literals[literal.index()].last == id;
                return Some(if done { Taken { first: table.first, depth: table.depth } } else { taken });
            }
            // The table and the key were read with the old value.
            Act::Compound { .. } => {
                self.look_through(from..reads.end - 1);
                from = reads.end - 1;
            }
            Act::Multiple(_) => return None,
            // A closure takes variables, not what is in them.
            _ if op.closure.known() => {
                if ir.evaluated(op) != 0 {
                    return None;
                }
                self.look_through(reads.clone());
                from = reads.end;
            }
            _ => {}
        }
        // The function of a library call is read behind the arguments.
        let mut late = op.code == LOP_CALL && op.builtin.is_some();
        if reads.len() == 2 {
            if RELATIONS.has(op.code) {
                late = self.is_turned(ir.operands(id));
                self.plan.reversed[id.index()] = late;
            } else if matches!(op.code, LOP_AND | LOP_OR) && !self.says_nothing(ir.reads[from + 1]) {
                return None;
            }
        }
        if late {
            taken = self.take(from..from + 1, taken)?;
            from += 1;
        }
        taken = self.take(from..reads.end, taken)?;
        taken.depth = taken.depth.saturating_add(1);
        Some(taken)
    }

    /// Whether nobody can tell if an operand of `and` or `or` runs, as far as
    /// one operation says.
    fn says_nothing(&self, value: ValueId) -> bool {
        self.plan.variable[value.index()].known() || {
            let Whole { first, last, .. } = self.order.whole[value.index()];
            first == last && !self.ir.op(last).effect.acts()
        }
    }

    /// Whether an operation reads a shared variable at another time than its
    /// position tells: with all operands there what the source copies in between,
    /// or by a copy from before the others what the source reads in place, which
    /// may be a copy of another one.
    fn minds_shared(&self, id: OpId, op: &Op) -> bool {
        let framed = self.has_frame(id, op);
        self.ir.reads[op.reads.range()].iter().enumerate().any(|(index, &read)| {
            let (value, copy) = self.operand(read);
            let again = |copy| matches!(copy, Some(From::Op(copy)) if self.operand(self.ir.operands(copy)[0]).1.is_some());
            self.plan.var(value).is_some_and(|var| var.shared)
                && (copy.is_none() == (framed && self.ir.copies_operand(id, index)) || again(copy))
        })
    }

    /// Whether an operation has operands copied before it runs.
    fn has_frame(&self, id: OpId, op: &Op) -> bool {
        frame(self.ir, id).is_some() || !matches!(op.form, Form::Plain | Form::Boolean(_)) || op.code == LOP_RETURN
    }

    /// Take some operands, each of which has to be a variable, or made before all
    /// that is evaluated behind it.
    #[inline(always)]
    fn take(&mut self, places: std::ops::Range<usize>, taken: Taken) -> Option<Taken> {
        let Taken { mut first, mut depth } = taken;
        let direct = self.variables.copies_directly();
        let (reads, whole) = (&self.ir.reads[..], &self.order.whole[..]);
        for at in places.rev() {
            let read = reads[at];
            self.plan.reads[at] = if self.plan.variable[read.index()].known() {
                if direct { self.operand(read).0 } else { read }
            } else {
                let part = &whole[read.index()];
                if part.last >= first {
                    return None;
                }
                (first, depth) = (first.min(part.first), depth.max(part.depth));
                part.means
            };
        }
        Some(Taken { first, depth })
    }

    fn look_through(&mut self, reads: std::ops::Range<usize>) {
        for at in reads {
            self.plan.reads[at] = self.operand(self.ir.reads[at]).0;
        }
    }

    /// Look at the events of all that waits, up to an operation.
    pub(super) fn look(&mut self, to: OpId) {
        for id in (self.unseen.0..to.0).map(OpId) {
            let act = self.plan.acts[id.index()];
            if act == Act::Nothing {
                continue;
            }
            match self.sight(id, self.ir.op(id), act) {
                Ok(seen) => self.order.seen[id.index()] = seen,
                // It was in order when its operands were taken.
                Err(_) => self.order.stuck = true,
            }
        }
        self.unseen = self.unseen.max(to);
    }

    fn sight(&mut self, id: OpId, op: &Op, act: Act) -> Result<Seen, Again> {
        let mut seen = match act {
            Act::Multiple(at) => self.assignment(at)?,
            _ => self.evaluate(id, op, act)?,
        };
        // Written down where it is read, it begins there.
        if act == Act::Forward && self.operands.seen_through(ValueId(op.writes.start)) {
            seen.start = OpId::NONE;
        }
        Ok(seen)
    }

    /// All the events of an operation and of its operands, in the order Luau
    /// has them if the operation is written with its operands in place.
    fn evaluate(&mut self, id: OpId, op: &Op, act: Act) -> Result<Seen, Again> {
        let ir = self.ir;
        let mut all = Seen { nodes: 1 + u16::from(WITH_CONSTANT.has(op.code)), start: id, ..Seen::NONE };
        let reads = op.reads.range();
        let mut from = 0;
        let mut around = 0;
        match act {
            // The literal so far stands before it.
            Act::Entry(literal) => {
                all = self.order.seen[self.before(literal, id).index()];
                all.nodes = all.nodes.saturating_add(1);
                around = std::mem::take(&mut all.depth);
                from = 1;
            }
            // The table and the key were read with the old value.
            Act::Compound { .. } => from = op.reads.len() - 1,
            _ => {}
        }
        // A closure takes variables, not what is in them.
        let count = ir.evaluated(op);
        self.look_through(reads.start..reads.start + from);
        self.look_through(reads.start + count..reads.end);
        if count == 2 && RELATIONS.has(op.code) {
            self.plan.reversed[id.index()] = self.is_turned(ir.operands(id));
        }
        let turned = self.plan.reversed[id.index()];
        // The function of a library call is read behind the arguments.
        let behind = usize::from(op.code == LOP_CALL && op.builtin.is_some());
        let in_frame = self.has_frame(id, op);
        // The first variable the operation reads in its register: it does that
        // itself, behind all the operands.
        let mut late = (u32::MAX, From::Op(id));
        let (several, mut last) = (ir.takes_rest(id), None);
        for index in (from + behind..count).chain(from..from + behind.min(count)) {
            let index = if turned { 1 - index } else { index };
            // `in f()` is one call for all the operands, `helper(a, f())` for the last.
            if several {
                let made = self.operand(ir.operands(id)[index]).1;
                if made.is_some() && made == last {
                    self.plan.reads[reads.start + index] = ir.operands(id)[index];
                    continue;
                }
                last = made;
            }
            let copied = in_frame && ir.copies_operand(id, index) || act == Act::Forward;
            self.follow(id, index, copied, &mut all, &mut late)?;
        }
        if op.consumes.known() {
            let producer = ir.packs[op.consumes.index()].producer;
            let seen = self.order.seen[producer.index()];
            if seen.first < all.last {
                return Err(Again::From(self.split(From::Op(producer), all.last)));
            }
            all.include(&seen);
        }
        self.take_late(&mut all, late)?;
        // An entry goes into a table nobody has yet: only its key can raise.
        let quiet = matches!(act, Act::Entry(_)) && !self.raises(id);
        if !quiet && !matches!(op.effect, Effect::Pure | Effect::Allocate | Effect::Control | Effect::Close(_)) {
            all.event(2 * id.0 + 1);
            all.holds |= if op.effect.acts() { ACTS } else { 0 };
        }
        all.holds |= match op.code {
            LOP_NEWTABLE | LOP_DUPTABLE => TABLE,
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => FUNCTION,
            _ => 0,
        };
        all.depth = around.max(all.depth.saturating_add(1));
        Ok(all)
    }

    /// Evaluate an operand behind what is there. `late` is the first read of a
    /// variable that the operation makes itself, behind all its operands.
    fn follow(
        &mut self,
        id: OpId,
        index: usize,
        copied: bool,
        all: &mut Seen,
        late: &mut (u32, From),
    ) -> Result<(), Again> {
        let op = self.ir.op(id);
        let (value, made) = self.operand(self.ir.operands(id)[index]);
        self.plan.reads[op.reads.start as usize + index] = value;
        let mut seen = match made {
            Some(made) => self.seen(made),
            None => self.variable(value, id),
        };
        let made = made.unwrap_or(From::Op(id));
        if !copied && self.plan.variable[value.index()].known() && seen.first != u32::MAX {
            if seen.first < late.0 {
                *late = (seen.first, made);
            }
            (seen.first, seen.last) = (u32::MAX, 0);
        }
        if seen.first < all.last {
            return Err(Again::From(self.split(made, all.last)));
        }
        // `AND` and `OR` have both operands there already. Written in its
        // place, the second would only run where the first asks for it.
        if index == 1 && matches!(op.code, LOP_AND | LOP_OR) && seen.holds & ACTS != 0 {
            return Err(Again::From(self.bind(made)));
        }
        all.include(&seen);
        Ok(())
    }

    fn take_late(&mut self, all: &mut Seen, late: (u32, From)) -> Result<(), Again> {
        if late.0 < all.last {
            return Err(Again::From(self.bind(late.1)));
        }
        if late.0 != u32::MAX {
            all.event(late.0);
        }
        Ok(())
    }

    /// Tables and keys of all targets, then the values, then the stores.
    fn assignment(&mut self, at: u32) -> Result<Seen, Again> {
        let ir = self.ir;
        let Multiple { stores, call } = self.plan.multiples[at as usize];
        let nobody = (u32::MAX, From::Op(OpId::NONE));
        let mut all = Seen { nodes: 1, ..Seen::NONE };
        // Tables and keys in registers are read by the store itself.
        for at in stores.range() {
            let store = self.plan.stores[at];
            for index in 0..if Multiple::makes(ir, store) { 0 } else { ir.op(store).reads.len() - 1 } {
                self.follow(store, index, false, &mut all, &mut { nobody })?;
            }
        }
        if call.known() {
            all.include(&self.after(&all, From::Op(call))?);
        }
        for at in stores.range() {
            let store = self.plan.stores[at];
            let op = ir.op(store);
            if call.known() {
                let last = op.reads.end as usize - 1;
                self.plan.reads[last] = self.operand(ir.reads[last]).0;
            } else if Multiple::makes(ir, store) {
                self.order.seen[store.index()] = self.evaluate(store, op, Act::Store)?;
                all.include(&self.after(&all, From::Op(store))?);
            } else {
                // A field gets a variable when it is stored.
                self.follow(store, op.reads.len() - 1, !op.writes.is_empty(), &mut all, &mut { nobody })?;
            }
            if !call.known() && self.plan.stores_early(ir, &self.plan.stores[stores.range()], at - stores.start as usize) {
                all.event(2 * store.0 + 1);
            }
        }
        for at in stores.range() {
            let store = self.plan.stores[at];
            let op = ir.op(store);
            if op.writes.is_empty() {
                let mut late = nobody;
                for index in 0..op.reads.len() - usize::from(call.known()) {
                    let (value, made) = self.operand(ir.operands(store)[index]);
                    let first = made.map_or_else(|| self.variable(value, store), |made| self.seen(made)).first;
                    if self.plan.variable[value.index()].known() && first < late.0 {
                        late = (first, made.unwrap_or(From::Op(store)));
                    }
                }
                self.take_late(&mut all, late)?;
                all.event(2 * store.0 + 1);
            }
            for value in op.writes.range() {
                self.stored(store, ValueId(value as u32), &mut all);
            }
        }
        Ok(all)
    }

    /// An expression, if it may be evaluated behind what is there.
    fn after(&mut self, all: &Seen, from: From) -> Result<Seen, Again> {
        let seen = self.seen(from);
        if seen.first < all.last { Err(Again::From(self.split(from, all.last))) } else { Ok(seen) }
    }

    /// What an operand means, and what makes it if that waits for the reader.
    pub(super) fn operand(&self, read: ValueId) -> (ValueId, Option<From>) {
        if self.plan.variable[read.index()].known() {
            // Its variable has the value since before the copy.
            let copy = self.ir.maker(read).filter(|copy| self.plan.acts[copy.index()] == Act::Forward);
            return (copy.map_or(read, |copy| self.plan.reads[self.ir.op(copy).reads.start as usize]), None);
        }
        match self.ir.value(read).definition {
            Definition::Parameter => (read, None),
            Definition::Join { .. } => (read, Some(From::Choice(self.plan.chosen[read.index()]))),
            Definition::Result(maker) => {
                let copied = self.plan.acts[maker.index()] == Act::Forward;
                let value = if copied { self.plan.reads[self.ir.op(maker).reads.start as usize] } else { read };
                (value, Some(From::Op(maker)))
            }
        }
    }

    /// The expression that waits for its reader, whole.
    pub(super) fn seen(&self, from: From) -> Seen {
        match from {
            From::Op(maker) => match self.plan.acts[maker.index()] {
                Act::Literal(literal) => self.order.seen[self.plan.literals[literal.index()].last.index()],
                _ => self.order.seen[maker.index()],
            },
            From::Choice(choice) => self.order.chosen[choice.index()],
        }
    }

    /// A read of a variable at an operation.
    fn variable(&self, value: ValueId, at: OpId) -> Seen {
        let mut seen = Seen { nodes: 1, ..Seen::NONE };
        let var = self.plan.variable[value.index()];
        if var.known() {
            seen.expires = self.variables.next_store(var, at);
            if self.plan.vars[var.index()].shared {
                seen.event(2 * at.0);
            }
        }
        seen
    }

    /// Whether the store of an entry can fail: its key may be nil or no number.
    fn raises(&self, entry: OpId) -> bool {
        let ir = self.ir;
        ir.op(entry).code == LOP_SETTABLE && {
            let key = ir.operands(entry)[1];
            match ir.maker(key).map(|op| (ir.op(op).code, ir.constant(op))) {
                Some((LOP_LOADN, _)) => false,
                Some((LOP_LOADK, Some(constant))) => !constant.is_key(),
                _ => !matches!(ir.value(key).kind, Kind::String | Kind::Boolean | Kind::Table | Kind::Function),
            }
        }
    }

    /// The entry of a literal before an operation, or the table.
    fn before(&self, literal: LiteralId, op: OpId) -> OpId {
        let entries = self.plan.literal(literal);
        match entries.partition_point(|&entry| entry < op) {
            0 => self.plan.literals[literal.index()].table,
            at => entries[at - 1],
        }
    }

    /// Whether the second operand of a relation stands first: it was made
    /// first, or the first one is a constant.
    fn is_turned(&self, operands: &[ValueId]) -> bool {
        let start = |value: ValueId| {
            let from = self.operand(value).1?;
            Some(if self.careful { self.seen(from).start } else { self.order.whole[value.index()].first })
        };
        match (self.is_number(operands[0]), self.is_number(operands[1])) {
            (true, second) => !second,
            (false, true) => false,
            _ => matches!((start(operands[0]), start(operands[1])), (Some(first), Some(second)) if second < first),
        }
    }

    /// Whether a value is a constant that stands where it is read.
    fn is_number(&self, value: ValueId) -> bool {
        self.ir.maker(value).is_some_and(|op| {
            matches!(self.ir.op(op).code, LOP_LOADK | LOP_LOADN) && self.plan.acts[op.index()] == Act::Place
        })
    }

    /// A value is whole at `end`: it waits for its reader, or is stored.
    fn value(&mut self, end: OpId, maker: OpId, taken: Taken) -> Result<(), Again> {
        let value = ValueId(self.ir.op(maker).writes.start);
        if !self.plan.variable[value.index()].known() {
            // It goes over an edge into a chosen value.
            if self.operands.of[value.index()].uses == 0 {
                return Ok(());
            }
            let reader = self.operands.of[value.index()].reader;
            let decided = end < self.decided;
            if !self.is_bound(maker)
                && let Some(certain) = if decided {
                    Some(self.order.whole[value.index()].certain)
                } else {
                    self.stands(taken.depth, end, From::Op(maker), value)
                }
            {
                self.wait(From::Op(maker), value, taken, end, reader, certain);
                return Ok(());
            }
            self.keep(value, maker);
            if !matches!(self.plan.acts[maker.index()], Act::Literal(_)) {
                self.plan.acts[maker.index()] = Act::Store;
            }
            if let Some(again) = self.part_compound(maker, reader) {
                return Err(Again::From(again));
            }
        }
        if let Act::Literal(literal) = self.plan.acts[maker.index()]
            && self.plan.var(value).is_some_and(|var| var.shared)
            && let Some(entry) = self.noticed_entry(literal)
            && self.is_taken(self.plan.variable[value.index()], maker)
        {
            self.order.closes.push(entry);
        }
        self.statement(end, From::Op(end), Span { start: value.0, end: value.0 + 1 })
    }

    /// Whether a closure made above has a variable.
    fn is_taken(&self, var: VarId, at: OpId) -> bool {
        let ir = self.ir;
        let above = &ir.closures[..ir.closures.partition_point(|site| site.op < at)];
        above.iter().flat_map(|site| &ir.captures[site.captures.range()]).any(|capture| {
            matches!(*capture, Capture::Shared(value) if self.plan.variable[value.index()] == var)
        })
    }

    /// Of a table that goes right into a variable closures share, where a copied
    /// function made it: the first entry behind something that can be noticed.
    /// The closures have the table by then, without it.
    fn noticed_entry(&self, literal: LiteralId) -> Option<OpId> {
        let ir = self.ir;
        let mut from = self.plan.literals[literal.index()].table.0 + 1;
        self.plan.literal(literal).iter().copied().find(|&entry| {
            let above = std::mem::replace(&mut from, entry.0 + 1)..entry.0;
            let shared = |&read: &ValueId| self.plan.var(self.operand(read).0).is_some_and(|var| var.shared);
            above.map(OpId).any(|op| {
                !matches!(ir.op(op).effect, Effect::Pure | Effect::Allocate) || ir.operands(op).iter().any(shared)
            })
                || ir.operands(entry)[1..].iter().any(shared)
                || self.raises(entry)
        })
    }

    /// `t[k] += v` is `t[k] = old + v` once the old value or the new one has a
    /// variable. Then the table and the key are read twice.
    fn part_compound(&mut self, maker: OpId, mut reader: OpId) -> Option<OpId> {
        let ir = self.ir;
        for _ in 0..3 {
            if let Act::Compound { read } = self.plan.acts[reader.index()] {
                let made = ir.maker(*ir.operands(reader).last()?)?;
                if maker != read && maker != made {
                    return None;
                }
                self.plan.acts[reader.index()] = Act::Statement;
                let places = ir.operands(read).iter().filter_map(|&place| self.operand(place).1);
                let placed: Vec<From> = places.collect();
                return placed.into_iter().map(|from| self.bind(from)).min();
            }
            let made = ir.op(reader).writes;
            if made.len() != 1 {
                return None;
            }
            reader = self.operands.of[made.start as usize].reader;
            if !reader.known() {
                return None;
            }
        }
        None
    }

    /// A choice ends at the last operation of a block.
    fn choice(&mut self, end: OpId, id: ChoiceId) -> Result<(), Again> {
        let Choice { output, head, kind, tree, .. } = self.plan.choices[id.index()];
        let mut all = Seen { nodes: 1, start: head, ..Seen::NONE };
        self.order.todo.clear();
        self.order.todo.push(tree);
        while let Some(node) = self.order.todo.pop() {
            let seen = match self.plan.nodes[node.index()] {
                Node::Test(test) => self.order.seen[test.index()],
                Node::Value { value, .. } => match self.operand(value) {
                    (_, Some(from)) => self.seen(from),
                    (value, None) => self.variable(value, end),
                },
                Node::Not(a) => {
                    self.order.todo.push(a);
                    continue;
                }
                Node::And(a, b) | Node::Or(a, b) => {
                    self.order.todo.extend([b, a]);
                    continue;
                }
                Node::Select(a, b, c) => {
                    self.order.todo.extend([c, b, a]);
                    all.holds |= SELECT;
                    continue;
                }
            };
            all.include(&seen);
        }
        all.depth = all.depth.saturating_add(1);
        self.order.chosen[id.index()] = all;
        if !self.plan.variable[output.index()].known() {
            // It goes on over an edge, or nobody notices that it is left out.
            let unread = self.operands.of[output.index()].uses == 0;
            if unread && (self.ir.value(output).joined != 0 || all.holds & ACTS == 0) {
                return Ok(());
            }
            if !unread
                && !self.is_bound(head)
                && kind == ChoiceKind::Whole
                && let Some(certain) = self.stands(all.depth, end, From::Choice(id), output)
            {
                self.wait(From::Choice(id), output, Taken { first: all.start, depth: all.depth }, end, self.operands.of[output.index()].reader, certain);
                return Ok(());
            }
            self.keep(output, head);
        }
        self.statement(end, From::Choice(id), Span { start: output.0, end: output.0 + 1 })
    }

    /// Whether the variable of a call's one result, which nothing reads, says
    /// something.
    pub(super) fn has_variable(&self, call: OpId) -> bool {
        let ir = self.ir;
        let value = ValueId(ir.op(call).writes.start);
        let recorded = ir.ranges.get(ir.value(value).range.index()).is_some_and(|range| range.name != 0);
        recorded || place::only_calculates(self.program, ir, call) || self.rank(value) >= names::MEANINGFUL
    }

    /// How well a value says what it is.
    pub(super) fn rank(&self, value: ValueId) -> u8 {
        names::rank(self.program, self.ir, value)
    }

    // ---- statements

    /// What waits nearest to the top and is not read before `id`.
    fn top(&mut self, id: OpId) -> Option<&Waiting> {
        while let Some(waiting) = self.order.waiting.get(self.top as usize)
            && waiting.reader <= id
        {
            self.top = waiting.below;
        }
        self.order.waiting.get(self.top as usize)
    }

    fn waiting(&self, at: u32) -> Option<&Waiting> {
        self.order.waiting.get(at as usize)
    }

    /// Let an expression wait for its reader. `certain`: it is an operand in
    /// the source too, so no statement starts in between.
    fn wait(&mut self, from: From, value: ValueId, taken: Taken, end: OpId, reader: OpId, certain: bool) {
        if self.careful {
            let below = self.top(end).map_or(OpId(0), |waiting| waiting.pending);
            let pending = if certain { below.max(reader) } else { below };
            self.order.waiting.push(Waiting { from, end, reader, pending, below: self.top, near: (NOBODY, OpId::NONE) });
            self.top = self.order.waiting.len() as u32 - 1;
            return;
        }
        self.farthest = self.farthest.max(reader);
        if certain {
            self.certain = self.certain.max(reader);
        }
        if !value.known() {
            self.open = (end, taken);
            return;
        }
        let means = match from {
            From::Op(maker) if self.plan.acts[maker.index()] == Act::Forward => {
                self.plan.reads[self.ir.op(maker).reads.start as usize]
            }
            _ => value,
        };
        let Taken { first, depth } = taken;
        self.order.whole[value.index()] = if self.operands.seen_through(value) {
            Whole { depth, ..Whole::nothing(means) }
        } else {
            Whole { first, last: end, means, depth, certain }
        };
    }

    /// Whether the reader of something certain is still to come: then no
    /// statement of the source starts here.
    pub(super) fn is_pending(&mut self, end: OpId) -> bool {
        let pending = if self.careful { self.top(end).map_or(OpId(0), |waiting| waiting.pending) } else { self.certain };
        pending > end
    }

    /// A statement is done at `id`, with what `from` makes, and has stored
    /// `values`. All that still waits runs behind it.
    fn statement(&mut self, id: OpId, from: From, values: Span) -> Result<(), Again> {
        let next = OpId(id.0 + 1);
        if if self.careful { self.top(id).is_none() } else { self.farthest <= id } {
            (self.calm, self.unseen) = (next, next);
            return Ok(());
        }
        if !self.careful {
            return Err(Again::Carefully);
        }
        let mut seen = match from {
            From::Op(at) => self.order.seen[at.index()],
            From::Choice(choice) => self.order.chosen[choice.index()],
        };
        for value in values.range() {
            self.stored(id, ValueId(value as u32), &mut seen);
        }
        let mut again = OpId::NONE;
        let (mut at, mut above) = (self.top, NOBODY);
        while let Some(&waiting) = self.waiting(at) {
            let Waiting { from, reader, below, near, .. } = waiting;
            let here = std::mem::replace(&mut at, if near.1 <= id { near.0 } else { below });
            if reader <= id {
                continue;
            }
            self.set_near(above, here, id);
            above = here;
            let breaks = |other: &Seen| other.first < seen.last || other.expires <= id;
            let Some(literal) = self.unfinished(&waiting) else {
                if breaks(&self.seen(from)) {
                    let first = self.bind(from);
                    again = again.min(first);
                }
                continue;
            };
            // Of a literal that waits for more entries, the values it has.
            if !breaks(&self.order.seen[self.before(literal, id).index()]) {
                continue;
            }
            let mut broken = Vec::new();
            for entry in self.plan.literals[literal.index()].entries.range() {
                let entry = self.plan.entries[entry];
                if entry >= id {
                    break;
                }
                if self.raises(entry) && 2 * entry.0 < seen.last {
                    self.order.closes.push(entry);
                }
                for index in 1..self.ir.op(entry).reads.len() {
                    match self.operand(self.ir.operands(entry)[index]) {
                        (_, Some(from)) if breaks(&self.seen(from)) && !broken.contains(&from) => {
                            broken.push(from);
                            let first = self.bind(from);
                            again = again.min(first);
                        }
                        // It has to be read there.
                        (value, None) if breaks(&self.variable(value, entry)) => self.order.closes.push(entry),
                        _ => {}
                    }
                }
            }
        }
        self.set_near(above, NOBODY, id);
        if again.known() { Err(Again::From(again)) } else { Ok(()) }
    }

    fn set_near(&mut self, above: u32, near: u32, from: OpId) {
        if let Some(above) = self.order.waiting.get_mut(above as usize) {
            above.near = (near, from);
        }
    }

    /// A literal that waits for more entries.
    fn unfinished(&self, waiting: &Waiting) -> Option<LiteralId> {
        let From::Op(maker) = waiting.from else { return None };
        match self.plan.acts[maker.index()] {
            Act::Literal(literal) if waiting.end == maker && self.plan.literals[literal.index()].last != maker => Some(literal),
            _ => None,
        }
    }

    fn is_bound(&self, at: OpId) -> bool {
        self.order.bound.get(at.index()) == Some(&true)
    }

    /// Make a statement of an expression that its reader would run too late.
    fn bind(&mut self, from: From) -> OpId {
        let (at, end) = match from {
            From::Choice(choice) => {
                let Choice { head, last, .. } = self.plan.choices[choice.index()];
                (head, self.ir.end(last))
            }
            From::Op(maker) => match self.plan.acts[maker.index()] {
                Act::Literal(literal) => (maker, self.plan.literals[literal.index()].last),
                _ => (maker, maker),
            },
        };
        if self.order.bound.is_empty() {
            self.order.bound.resize(self.ir.ops.len(), false);
        }
        // It is one already, or can be none.
        self.order.stuck |= std::mem::replace(&mut self.order.bound[at.index()], true);
        end
    }

    /// The same for the largest parts of an expression that were there before
    /// an event which it would now come after.
    fn split(&mut self, from: From, event: u32) -> OpId {
        // `{ a, a }` leads to what makes `a` twice.
        let mut parts = Vec::new();
        self.parts(from, event, &mut parts);
        parts.into_iter().map(|part| self.bind(part)).min().expect("one part or the whole")
    }

    fn parts(&self, from: From, event: u32, all: &mut Vec<From>) {
        let ir = self.ir;
        let end = match from {
            From::Op(maker) => match self.plan.acts[maker.index()] {
                Act::Literal(literal) => self.plan.literals[literal.index()].last,
                _ => maker,
            },
            From::Choice(choice) => ir.end(self.plan.choices[choice.index()].last),
        };
        let mut parts = Vec::new();
        // `x - x` reads one copy twice.
        let reads = |op: OpId, first: usize, parts: &mut Vec<From>| {
            for from in ir.operands(op).iter().skip(first).filter_map(|&read| self.operand(read).1) {
                if !parts.contains(&from) {
                    parts.push(from);
                }
            }
            if ir.op(op).consumes.known() {
                parts.push(From::Op(ir.packs[ir.op(op).consumes.index()].producer));
            }
        };
        match from {
            _ if 2 * end.0 < event => {}
            From::Op(maker) => match self.plan.acts[maker.index()] {
                Act::Literal(literal) => {
                    self.plan.literal(literal).iter().for_each(|&entry| reads(entry, 1, &mut parts))
                }
                _ => reads(maker, 0, &mut parts),
            },
            // Only what it tests first can stand above it.
            From::Choice(choice) => reads(self.plan.choices[choice.index()].head, 0, &mut parts),
        }
        parts.retain(|&part| self.seen(part).first < event);
        if parts.is_empty() && !all.contains(&from) {
            all.push(from);
        }
        parts.into_iter().for_each(|part| self.parts(part, event, all));
    }

    /// Give a value a variable of its own, with a statement at `at`.
    fn keep(&mut self, value: ValueId, at: OpId) {
        let block = self.ir.op(at).block;
        if self.variables.part[block.index()] {
            self.order.cuts.push(block);
        }
        let maker = self.ir.maker(value);
        self.plan.variable[value.index()] = VarId(self.plan.vars.len() as u32);
        self.plan.vars.push(Var {
            home: Home::At(maker.unwrap_or(OpId::NONE)),
            reg: self.ir.value(value).reg,
            range: self.ir.value(value).range,
            shared: false,
            invented: false,
        });
    }
}
