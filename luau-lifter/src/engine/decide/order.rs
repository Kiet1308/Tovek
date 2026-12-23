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
//! Nearly every operation takes the expressions that came to wait last, each
//! above the one evaluated before it. Then all of their events are in order
//! without a look at one, and [`Seen`] is only worked out where they lie
//! otherwise, or where something asks.

use super::{operands::frame, variables::Variables, *};
use crate::{
    engine::{names, program::Ops},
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
    /// What its reader reads, and what that means. None: open results.
    value: ValueId,
    means: ValueId,
    /// Its first operation, if it has one reader and all that waited from there
    /// on is part of it.
    start: OpId,
    /// Its last operation. Of a literal that still waits for entries, the table.
    end: OpId,
    /// The operation that takes it.
    pub reader: OpId,
    /// No statement of the source can start before this operation: it takes an
    /// operand that was there already.
    pub pending: OpId,
    /// The one that waited before it, in [`Order::waiting`].
    pub below: u32,
}

const NOBODY: u32 = u32::MAX;

/// Storage that goes from function to function.
#[derive(Default)]
pub(super) struct Order {
    /// By operation: the expression that ends there. Of an entry, the literal
    /// up to it. Left from another function until it is looked at.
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

/// Where the walk goes on after a repair: at what is a statement now.
struct Again(OpId);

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
    /// Nothing asked yet about the expressions from here on.
    unseen: OpId,
    /// Closures share a variable, and reading that is an event, too.
    shares: bool,
}

/// What evaluates its operands and makes no value.
const CONTROL: Ops = Ops::of(&[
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

/// The second operand of `AND` and `OR` may say nothing, and one operand can be
/// all that a `for` goes over.
const PARTICULAR: Ops =
    Ops::of(&[LOP_AND, LOP_OR, LOP_FORNPREP, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT]);

/// Comparisons that Luau turns round: `b > a` is `a < b`.
const RELATIONS: Ops = Ops::of(&[LOP_JUMPIFLT, LOP_JUMPIFLE, LOP_JUMPIFNOTLT, LOP_JUMPIFNOTLE]);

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
        if order.seen.len() < count {
            order.seen.resize(count, Seen::NONE);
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
        plan.reversed.resize(count, false);
        plan.reads.extend_from_slice(&ir.reads);
        let shares = ir.captures.iter().any(|capture| matches!(capture, Capture::Shared(_)));
        Self { program, ir, style, operands, variables, plan, order, top: NOBODY, next: 0, unseen: OpId(0), shares }
    }

    /// Decide for every value whether it stands at its reader.
    pub(super) fn settle(&mut self) {
        let mut at = 0;
        while at < self.ir.ops.len() {
            let Err(Again(from)) = self.step(OpId(at as u32)) else {
                at += 1;
                continue;
            };
            if self.order.stuck {
                return;
            }
            at = from.index();
            self.unseen = self.unseen.min(from);
            let waited = self.order.waiting.partition_point(|waiting| waiting.end < from);
            self.top = self.order.waiting[waited].below;
            self.order.waiting.truncate(waited);
            self.next = self.order.ends.partition_point(|end| self.ir.end(end.0) < from);
        }
    }

    fn step(&mut self, id: OpId) -> Result<(), Again> {
        let ir = self.ir;
        let op = ir.op(id);
        let act = self.plan.acts[id.index()];
        if act != Act::Nothing {
            self.operation(id, op, act)?;
        } else if !op.reads.is_empty() || op.consumes.known() {
            if CONTROL.has(op.code) {
                self.gather(id, op, act)?;
                // What a choice is made of does not wait, so it is looked at now.
                if self.is_inside(op.block) {
                    self.look(OpId(id.0 + 1));
                }
                if !self.chooses(op.block) {
                    self.statement(id, From::Op(id), Span::default())?;
                }
            } else {
                for at in op.reads.range() {
                    self.plan.reads[at] = self.operand(ir.reads[at]).0;
                }
            }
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

    fn is_inside(&self, block: BlockId) -> bool {
        self.order.inside.get(block.index()) == Some(&true)
    }

    /// Whether the test at the end of a block chooses a value.
    fn chooses(&self, block: BlockId) -> bool {
        self.is_inside(block)
            && match self.plan.ends[block.index()] {
                End::Choose(choice) => self.plan.choices[choice.index()].kind != ChoiceKind::Kept,
                End::Operand => true,
                _ => false,
            }
    }

    fn operation(&mut self, id: OpId, op: &Op, act: Act) -> Result<(), Again> {
        let start = self.gather(id, op, act)?;
        match act {
            Act::Place | Act::Forward if op.writes.len() == 1 => return self.value(id, id, start),
            Act::Multiple(_) => return self.statement(id, From::Op(id), Span::default()),
            Act::Literal(literal) => {
                let last = self.plan.literals[literal.index()].last;
                if last == id {
                    return self.value(id, id, start);
                }
                self.wait(From::Op(id), ValueId(op.writes.start), id, id, last, true);
                return Ok(());
            }
            Act::Entry(literal) => {
                let literal = self.plan.literals[literal.index()];
                if literal.last != id {
                    return Ok(());
                }
                return self.value(id, literal.table, start);
            }
            // An open pack, or the list of a `for`: its reader comes next.
            Act::Place if op.writes.is_empty() => {
                let reader = self.ir.packs[op.produces.index()].consumer;
                self.wait(From::Op(id), ValueId::NONE, start, id, reader, true);
                return Ok(());
            }
            Act::Place => {
                if !self.is_bound(id) {
                    let value = ValueId(op.writes.start);
                    self.wait(From::Op(id), value, start, id, self.operands.reader[value.index()], true);
                    return Ok(());
                }
                op.writes.range().for_each(|value| self.keep(ValueId(value as u32), id));
                self.plan.acts[id.index()] = Act::Store;
            }
            // A script that asks for one result and never looks at it had a
            // variable for it, which is worth reading if it has a name of its own.
            Act::Statement if self.style != Style::Tight && op.writes.len() == 1 && self.has_name(ValueId(op.writes.start)) => {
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

    /// Take the operands of an operation. Gives where the expression begins, if
    /// they were in order.
    fn gather(&mut self, id: OpId, op: &Op, act: Act) -> Result<OpId, Again> {
        if let Some(start) = self.in_order(id, op, act) {
            return Ok(start);
        }
        self.look(id);
        let seen = self.sight(id, op, act)?;
        self.order.seen[id.index()] = seen;
        self.unseen = OpId(id.0 + 1);
        if let Act::Entry(literal) = act {
            let table = From::Op(self.plan.literals[literal.index()].table);
            let mut at = self.top;
            while let Some(waiting) = self.order.waiting.get_mut(at as usize) {
                at = waiting.below;
                if waiting.from == table {
                    waiting.start = OpId::NONE;
                    break;
                }
            }
        }
        Ok(OpId::NONE)
    }

    /// Take them if they are what came to wait last, each above the one that is
    /// evaluated before it, and were made in the same way. Then the operations
    /// of each stand behind those of the one before, and behind what still waits.
    /// Beside others, a shared variable or a copy of one can be read too early
    /// or too late.
    fn in_order(&mut self, id: OpId, op: &Op, act: Act) -> Option<OpId> {
        if PARTICULAR.has(op.code) {
            return None;
        }
        let (mut top, mut start) = (self.top, id);
        if self.shares && (op.reads.len() > 1 || op.consumes.known()) && self.reads_shared(op) {
            return None;
        }
        if op.consumes.known() {
            let producer = From::Op(self.ir.packs[op.consumes.index()].producer);
            let waiting = self.waiting(top).filter(|waiting| waiting.from == producer && waiting.start.known())?;
            (top, start) = (waiting.below, waiting.start);
        }
        let reads = op.reads.range();
        // What stands before those: the table of an entry, and what the read of
        // the old value has taken. A closure takes variables.
        let before = match act {
            Act::Entry(_) => 1,
            Act::Compound { .. } => reads.len() - 1,
            Act::Multiple(_) => return None,
            _ if op.closure.known() => reads.len(),
            _ => 0,
        };
        // The function of a library call is read behind the arguments.
        let mut behind = 0;
        if op.code == LOP_CALL && op.builtin.is_some() {
            behind = 1;
            self.take_last(reads.start, &mut top, &mut start)?;
        } else if reads.len() == 2 && RELATIONS.has(op.code) {
            let placed = [0, 1].map(|index| !self.plan.variable[self.ir.reads[reads.start + index].index()].known());
            if placed == [true; 2] {
                return None;
            }
            self.plan.reversed[id.index()] = placed[0] && self.is_number(self.ir.reads[reads.start]);
        }
        for at in (reads.start + before + behind..reads.end).rev() {
            self.take_last(at, &mut top, &mut start)?;
        }
        for at in reads.start..reads.start + before {
            self.plan.reads[at] = self.operand(self.ir.reads[at]).0;
        }
        if let Act::Entry(literal) = act {
            let table = self.ir.reads[reads.start];
            let waiting = self.waiting(top).filter(|waiting| waiting.value == table && waiting.start.known())?;
            if self.plan.literals[literal.index()].last == id {
                (top, start) = (waiting.below, waiting.start);
            }
        }
        self.top = top;
        Some(start)
    }

    fn reads_shared(&self, op: &Op) -> bool {
        self.ir.reads[op.reads.range()].iter().any(|&read| {
            let variable = self.operand(read).0;
            self.plan.var(variable).is_some_and(|var| var.shared)
        })
    }

    /// Take an operand that is a variable, or that waits at the top.
    fn take_last(&mut self, at: usize, top: &mut u32, start: &mut OpId) -> Option<()> {
        let read = self.ir.reads[at];
        self.plan.reads[at] = if self.plan.variable[read.index()].known() {
            if self.variables.copies_directly() { self.operand(read).0 } else { read }
        } else {
            let waiting = self.waiting(*top).filter(|waiting| waiting.value == read && waiting.start.known())?;
            (*top, *start) = (waiting.below, waiting.start);
            waiting.means
        };
        Some(())
    }

    /// Look at everything before an operation that nothing asked about yet.
    pub(super) fn look(&mut self, to: OpId) {
        for id in (self.unseen.0..to.0).map(OpId) {
            let (op, act) = (self.ir.op(id), self.plan.acts[id.index()]);
            let reads = !op.reads.is_empty() || op.consumes.known();
            if act == Act::Nothing && !(reads && CONTROL.has(op.code)) {
                continue;
            }
            match self.sight(id, op, act) {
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
        let mut all = Seen { nodes: 1, start: id, ..Seen::NONE };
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
        let count = if op.closure.known() { 0 } else { op.reads.len() };
        for index in (0..op.reads.len()).filter(|&index| index < from || index >= count) {
            self.plan.reads[reads.start + index] = self.operand(ir.operands(id)[index]).0;
        }
        if count == 2 && RELATIONS.has(op.code) {
            self.plan.reversed[id.index()] = self.is_turned(ir.operands(id));
        }
        let turned = self.plan.reversed[id.index()];
        // The function of a library call is read behind the arguments.
        let behind = usize::from(op.code == LOP_CALL && op.builtin.is_some());
        let in_frame =
            frame(ir, id).is_some() || !matches!(op.form, Form::Plain | Form::Boolean(_)) || op.code == LOP_RETURN;
        // The first variable the operation reads in its register: it does that
        // itself, behind all the operands.
        let mut late = (u32::MAX, From::Op(id));
        let mut last = None;
        for index in (from + behind..count).chain(from..from + behind.min(count)) {
            let index = if turned { 1 - index } else { index };
            // `in f()` is one call for all the operands.
            let made = self.operand(ir.operands(id)[index]).1;
            if made.is_some() && made == last && matches!(op.form, Form::For { .. }) {
                self.plan.reads[reads.start + index] = ir.operands(id)[index];
                continue;
            }
            last = made;
            let copied = in_frame && ir.copies_operand(id, index) || act == Act::Forward;
            self.take(id, index, copied, &mut all, &mut late)?;
        }
        if op.consumes.known() {
            let producer = ir.packs[op.consumes.index()].producer;
            let seen = self.order.seen[producer.index()];
            if seen.first < all.last {
                return Err(self.split(From::Op(producer), all.last));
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
    fn take(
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
            return Err(self.split(made, all.last));
        }
        // `AND` and `OR` have both operands there already. Written in its
        // place, the second would only run where the first asks for it.
        if index == 1 && matches!(op.code, LOP_AND | LOP_OR) && seen.holds & ACTS != 0 {
            return Err(self.bind(made));
        }
        all.include(&seen);
        Ok(())
    }

    fn take_late(&mut self, all: &mut Seen, late: (u32, From)) -> Result<(), Again> {
        if late.0 < all.last {
            return Err(self.bind(late.1));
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
                self.take(store, index, false, &mut all, &mut { nobody })?;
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
                self.take(store, op.reads.len() - 1, true, &mut all, &mut { nobody })?;
            }
        }
        for at in stores.range() {
            let store = self.plan.stores[at];
            let op = ir.op(store);
            if op.writes.is_empty() {
                let mut late = nobody;
                for index in 0..op.reads.len() - 1 {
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
        if seen.first < all.last { Err(self.split(from, all.last)) } else { Ok(seen) }
    }

    /// What an operand means, and what makes it if that waits for the reader.
    fn operand(&self, read: ValueId) -> (ValueId, Option<From>) {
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
            let constant = ir.maker(key).is_some_and(|op| matches!(ir.op(op).code, LOP_LOADK | LOP_LOADN));
            !constant && !matches!(ir.value(key).kind, Kind::String | Kind::Boolean | Kind::Table | Kind::Function)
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
        let start = |value: ValueId| self.operand(value).1.map(|from| self.seen(from).start);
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
    fn value(&mut self, end: OpId, maker: OpId, start: OpId) -> Result<(), Again> {
        let value = ValueId(self.ir.op(maker).writes.start);
        if !self.plan.variable[value.index()].known() {
            // It goes over an edge into a chosen value.
            if self.operands.uses[value.index()] == 0 {
                self.look(OpId(end.0 + 1));
                return Ok(());
            }
            let reader = self.operands.reader[value.index()];
            if !self.is_bound(maker)
                && let Some(certain) = self.stands(start, end, From::Op(maker), value)
            {
                // Each reader of a copy looks through it, and it stays for the next.
                let start = if self.operands.seen_through(value) { OpId::NONE } else { start };
                self.wait(From::Op(maker), value, start, end, reader, certain);
                return Ok(());
            }
            self.keep(value, maker);
            if !matches!(self.plan.acts[maker.index()], Act::Literal(_)) {
                self.plan.acts[maker.index()] = Act::Store;
            }
            if let Some(again) = self.part_compound(maker, reader) {
                return Err(again);
            }
        }
        self.statement(end, From::Op(end), Span { start: value.0, end: value.0 + 1 })
    }

    /// `t[k] += v` is `t[k] = old + v` once the old value or the new one has a
    /// variable. Then the table and the key are read twice.
    fn part_compound(&mut self, maker: OpId, mut reader: OpId) -> Option<Again> {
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
                return placed.into_iter().map(|from| self.bind(from).0).min().map(Again);
            }
            let made = ir.op(reader).writes;
            if made.len() != 1 {
                return None;
            }
            reader = self.operands.reader[made.start as usize];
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
            let unread = self.operands.uses[output.index()] == 0;
            if unread && (self.ir.value(output).joined != 0 || all.holds & ACTS == 0) {
                return Ok(());
            }
            if !unread
                && !self.is_bound(head)
                && kind == ChoiceKind::Whole
                && let Some(certain) = self.stands(OpId::NONE, end, From::Choice(id), output)
            {
                self.wait(From::Choice(id), output, OpId::NONE, end, self.operands.reader[output.index()], certain);
                return Ok(());
            }
            self.keep(output, head);
        }
        self.statement(end, From::Choice(id), Span { start: output.0, end: output.0 + 1 })
    }

    /// Whether a value says what it is.
    pub(super) fn has_name(&self, value: ValueId) -> bool {
        names::meaningful(self.program, self.ir, value, &|_| None).is_some()
    }

    // ---- statements

    /// What waits nearest to the top and is not read before `id`.
    pub(super) fn top(&mut self, id: OpId) -> Option<&Waiting> {
        while let Some(waiting) = self.order.waiting.get(self.top as usize)
            && waiting.reader <= id
        {
            self.top = waiting.below;
        }
        self.order.waiting.get(self.top as usize)
    }

    pub(super) fn waiting(&self, at: u32) -> Option<&Waiting> {
        self.order.waiting.get(at as usize)
    }

    /// Let an expression wait for its reader. `certain`: it is an operand in
    /// the source too, so no statement starts in between.
    fn wait(&mut self, from: From, value: ValueId, start: OpId, end: OpId, reader: OpId, certain: bool) {
        let below = self.top(end).map_or(OpId(0), |waiting| waiting.pending);
        let pending = if certain { below.max(reader) } else { below };
        let means = match from {
            From::Op(maker) if self.plan.acts[maker.index()] == Act::Forward => {
                self.plan.reads[self.ir.op(maker).reads.start as usize]
            }
            _ => value,
        };
        self.order.waiting.push(Waiting { from, value, means, start, end, reader, pending, below: self.top });
        self.top = self.order.waiting.len() as u32 - 1;
    }

    /// A statement is done at `id`, with what `from` makes, and has stored
    /// `values`. All that still waits runs behind it.
    fn statement(&mut self, id: OpId, from: From, values: Span) -> Result<(), Again> {
        let next = OpId(id.0 + 1);
        if self.top(id).is_none() {
            self.unseen = next;
            return Ok(());
        }
        self.look(next);
        let mut seen = match from {
            From::Op(at) => self.order.seen[at.index()],
            From::Choice(choice) => self.order.chosen[choice.index()],
        };
        for value in values.range() {
            self.stored(id, ValueId(value as u32), &mut seen);
        }
        let mut again = OpId::NONE;
        let mut at = self.top;
        while let Some(&waiting) = self.waiting(at) {
            let Waiting { from, reader, below, .. } = waiting;
            at = below;
            if reader <= id {
                continue;
            }
            let breaks = |other: &Seen| other.first < seen.last || other.expires <= id;
            let Some(literal) = self.unfinished(&waiting) else {
                if breaks(&self.seen(from)) {
                    let Again(first) = self.bind(from);
                    again = again.min(first);
                }
                continue;
            };
            // Of a literal that waits for more entries, the values it has.
            if !breaks(&self.order.seen[self.before(literal, id).index()]) {
                continue;
            }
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
                        (_, Some(from)) if breaks(&self.seen(from)) => {
                            let Again(first) = self.bind(from);
                            again = again.min(first);
                        }
                        // It has to be read there.
                        (value, None) if breaks(&self.variable(value, entry)) => self.order.closes.push(entry),
                        _ => {}
                    }
                }
            }
        }
        if again.known() { Err(Again(again)) } else { Ok(()) }
    }

    /// A literal that waits for more entries.
    pub(super) fn unfinished(&self, waiting: &Waiting) -> Option<LiteralId> {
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
    fn bind(&mut self, from: From) -> Again {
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
        Again(end)
    }

    /// The same for the largest parts of an expression that were there before
    /// an event which it would now come after.
    fn split(&mut self, from: From, event: u32) -> Again {
        let ir = self.ir;
        let end = match from {
            From::Op(maker) => match self.plan.acts[maker.index()] {
                Act::Literal(literal) => self.plan.literals[literal.index()].last,
                _ => maker,
            },
            From::Choice(choice) => ir.end(self.plan.choices[choice.index()].last),
        };
        if 2 * end.0 < event {
            return self.bind(from);
        }
        let mut parts = Vec::new();
        let reads = |op: OpId, first: usize, parts: &mut Vec<From>| {
            parts.extend(ir.operands(op).iter().skip(first).filter_map(|&read| self.operand(read).1));
            if ir.op(op).consumes.known() {
                parts.push(From::Op(ir.packs[ir.op(op).consumes.index()].producer));
            }
        };
        match from {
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
        let first = parts.into_iter().map(|part| self.split(part, event).0).min();
        first.map_or_else(|| self.bind(from), Again)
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
