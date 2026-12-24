//! Run a function and a piece of its caller side by side. Every operation of
//! one must be the next operation of the other, on the same values: for each
//! value of the function, which value of the caller it is. What only moves
//! values or loads constants runs on either side alone.
//!
//! An argument that is a constant leaves gaps: the compiler did what it could
//! with it and wrote down only the result. So an operation of the function on
//! such an argument may be missing in the caller. Constants the function has
//! itself were there when it was compiled alone: what is left to do with them
//! is done when it runs, and in the caller too.
//!
//! Where the caller does not show which argument it was, both answers are
//! tried, the likelier first. Whatever was assumed is proven at the end, by
//! doing the missing operations on the arguments that were found.

use super::{
    constant::{Const, Pool, Rule},
    side::{Ask, At, Held, JOIN, Side, as_unread},
};
use crate::{
    deserializer::constant::Constant,
    engine::ssa::*,
    op_code::OpCode::{self, *},
};

/// How many ways to choose the arguments one comparison may try, and how many
/// operations all of them may look at. Of some twenty thousand copies in real
/// code none took more than 34.
const TRIES: usize = 40;
const STEPS: u32 = 20_000;
/// Operations in a row that only move values.
const QUIET: usize = 256;

/// Where the caller has a variable the function captures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Variable {
    /// Never written: the value.
    Value(Held),
    /// A register that closures share.
    Cell(Reg),
    /// The first of its upvalues that is this variable.
    Slot(u8),
    Unknown,
}

/// What a value of the function is in the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Entry<'a> {
    /// Not computed on this way.
    Unknown,
    Same(Held),
    /// A constant of the function.
    Own(Const<'a>),
    /// A constant argument, or what the compiler worked out of some.
    Given(Const<'a>),
    /// The argument is not known yet.
    Parameter(u8),
    /// The compiler worked it out of arguments not known yet.
    Folded(u32),
    /// Several ways lead here; the value of the caller was not asked for yet.
    /// An index into [`State::joins`].
    Join(u32),
    /// A library function the caller does not even load.
    Library(u8),
    /// The function in this upvalue, loaded for nothing but a call.
    Function(u8),
}

/// What to know of functions that one side calls and the other has a copy of.
#[derive(Clone, Copy)]
pub(super) struct Functions<'x> {
    /// By upvalue of the function and of the caller: where the function in it is
    /// made. Empty until calls are back.
    pub ours: &'x [Option<(ProtoId, Pc)>],
    pub theirs: &'x [Option<(ProtoId, Pc)>],
}

/// An operand of the caller.
#[derive(Clone, Copy, Debug)]
pub(super) struct Seen<'a> {
    /// The value in the register; none for a constant in the operation.
    pub raw: ValueId,
    pub held: Held,
    pub constant: Option<Const<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Argument<'a> {
    pub entry: Entry<'a>,
    /// The value of the caller to hand over.
    pub raw: ValueId,
}

pub(super) const NOWHERE: u32 = u32::MAX;

/// How far the caller is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spot {
    /// Behind the last operation both have, and the edges since then.
    pub place: OpId,
    pub way: u32,
    /// The next one that does something, and the edges to it.
    pub next: OpId,
    pub reach: u32,
    /// What the shared variables hold that the function writes, as it has it:
    /// a run of [`State::entries`].
    pub cells: u32,
    /// Which of [`State::fields`] the function has yet to store.
    pub missing: u64,
}

/// One way into a block of the function.
#[derive(Clone, Copy)]
pub(super) struct Arrival {
    /// Ways that go on at different places of the caller have nothing to do
    /// with each other from then on, though the function has one block.
    world: u32,
    block: BlockId,
    spot: Spot,
    /// What its joins and then the shared variables are on this way, a run of
    /// [`State::entries`].
    joins: u32,
}

/// One that was taken already.
#[derive(Clone, Copy)]
struct Taken {
    reach: u32,
    joins: u32,
    before: u32,
}

/// A block where ways of the function meet.
#[derive(Clone, Copy)]
pub(super) struct Meet {
    /// The last way into it, an index into [`State::taken`].
    taken: u32,
    /// Where the caller is, and the first of its joins.
    next: OpId,
    joins: u32,
}

/// A join of the function, or a shared variable where ways meet.
#[derive(Clone, Copy)]
pub(super) struct Join<'a> {
    meet: u32,
    index: u32,
    /// What it is, once the caller showed it.
    entry: Option<Entry<'a>>,
}

#[derive(Clone, Copy)]
pub(super) struct Exit {
    pub spot: Spot,
    /// The `return`.
    pub end: OpId,
    /// What is returned, a run of [`State::entries`].
    pub values: Span,
    /// The function hands on all results of a call.
    pub open: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Folding {
    pub rule: Rule,
    pub operands: Span,
}

/// A test the compiler did on arguments that are not known.
#[derive(Clone, Copy)]
pub(super) struct Tested<'a> {
    pub asks: Ask,
    pub operands: [Entry<'a>; 2],
    pub truth: bool,
}

/// A loop the compiler wrote out.
#[derive(Clone, Copy)]
pub(super) struct Round {
    pub header: OpId,
    pub index: f64,
    pub limit: f64,
    pub step: f64,
    pub count: u32,
}

/// What to take for granted when an operation is looked at again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Assume<'a> {
    /// The caller's next operation is this one.
    Same,
    /// It is not: the compiler did it.
    Folded,
    Outcome(bool),
    Give(u8, Const<'a>),
    Truthy(u8),
    /// Nil or `false`.
    Falsy(u8),
}

/// Everything one try knows.
#[derive(Default)]
pub(super) struct State<'a> {
    /// By value of the function.
    pub known: Vec<Entry<'a>>,
    pub arguments: Vec<Argument<'a>>,
    /// Parameters that must be constants, and those that count as true or not.
    pub constant: u64,
    pub truthy: u64,
    pub falsy: u64,
    pub folds: Vec<Folding>,
    pub entries: Vec<Entry<'a>>,
    pub equations: Vec<(u32, Const<'a>)>,
    pub tests: Vec<Tested<'a>>,
    /// Edges of the caller, each with the one before it.
    ways: Vec<(EdgeId, u32)>,
    arrivals: Vec<Arrival>,
    taken: Vec<Taken>,
    meets: Vec<Meet>,
    joins: Vec<Join<'a>>,
    /// By block of the function that starts a loop: where it was met.
    pub heads: Vec<u32>,
    /// The one that is looked at, and how many there are.
    world: u32,
    worlds: u32,
    /// The operations both have.
    pub pairs: Vec<(OpId, OpId)>,
    /// Behind the last operation of the caller that is part of the copy.
    pub end: u32,
    pub exits: Vec<Exit>,
    /// Fields a table of the caller is made with, that the function stores.
    pub fields: Vec<(ValueId, Const<'a>, Const<'a>)>,
    pub rounds: Vec<Round>,
    /// Shared locals of the function, and the register of each in the caller.
    pub opened: Vec<(Reg, Reg)>,
    /// What the function leaves in those: by way out, the register of the
    /// caller, and the value.
    pub left: Vec<(usize, Reg, Entry<'a>)>,
    pub resume: Option<(OpId, Spot)>,
    pub assume: Option<Assume<'a>>,
    pub cost: u32,
    pub assumed: bool,
    /// An argument was made up: nothing shows it.
    pub invented: bool,
}

impl State<'_> {
    /// Everything another one knows, in the storage of this.
    pub fn take_over(&mut self, other: &Self) {
        macro_rules! take {
            ($($list:ident),+; $($one:ident),+) => {
                let Self { $($list),+, $($one),+ } = other;
                $(self.$list.clone_from($list);)+
                $(self.$one = *$one;)+
            };
        }
        take!(
            known, arguments, folds, entries, equations, tests, ways, arrivals, taken,
            meets, joins, heads, pairs, exits, fields, rounds, opened, left;
            constant, truthy, falsy, world, worlds, end, resume, assume, cost, assumed, invented
        );
    }
}

/// What a try may take back.
enum Change<'a> {
    Join(u32),
    Argument(u8, Argument<'a>),
}

#[derive(Clone, Copy)]
pub(super) struct Mark {
    changes: usize,
    equations: usize,
}

pub(super) enum Turn {
    On(Spot),
    /// All ways on were noted.
    Ended,
    /// There is more than one answer: they wait.
    Forked,
}

/// Storage that goes from one comparison to the next.
#[derive(Default)]
pub(super) struct Scratch<'a> {
    waiting: Vec<Box<State<'a>>>,
    spare: Vec<Box<State<'a>>>,
    changes: Vec<Change<'a>>,
    operands: Vec<Entry<'a>>,
    here: Vec<Arrival>,
}

pub(super) struct Compare<'x, 'a, 'p> {
    pub pool: &'x mut Pool<'p>,
    pub helper: &'x Side<'a>,
    pub caller: &'x Side<'a>,
    /// By upvalue of the function.
    pub places: &'x [Variable],
    /// By upvalue of the caller: the first that is the same variable.
    pub slots: &'x [u8],
    pub functions: Functions<'x>,
    /// Those of them that are registers the closures of the caller share.
    pub cells: Vec<(u8, Reg)>,
    /// Parameters the function writes itself.
    pub written: u64,
    /// By operation of the function: whether one from there on may be the first
    /// of the caller. Empty if nobody knows.
    hopes: &'x [bool],
    /// The first operation of the caller.
    pub start: OpId,
    /// The function starts with a loop, and so does the copy.
    pub looped: bool,
    /// A copy may be nothing but loads and moves.
    pub bare: bool,
    /// The caller may take more results than the function ever gives.
    pub fill: bool,
    /// The try at hand, those that wait and those that are done.
    pub now: Box<State<'a>>,
    pub waiting: Vec<Box<State<'a>>>,
    pub spare: Vec<Box<State<'a>>>,
    changes: Vec<Change<'a>>,
    /// Storage for what an operation reads.
    pub operands: Vec<Entry<'a>>,
    /// The ways into the block that is next.
    here: Vec<Arrival>,
    pub steps: u32,
}

impl<'x, 'a, 'p> Compare<'x, 'a, 'p> {
    pub fn new(
        pool: &'x mut Pool<'p>,
        (helper, written, places, hopes): (&'x Side<'a>, u64, &'x [Variable], &'x [bool]),
        (caller, slots, start): (&'x Side<'a>, &'x [u8], OpId),
        functions: Functions<'x>,
        (looped, bare): (bool, bool),
        scratch: &mut Scratch<'a>,
    ) -> Self {
        let cells = places.iter().enumerate().filter_map(|(slot, place)| match *place {
            Variable::Cell(reg) => Some((slot as u8, reg)),
            _ => None,
        });
        let mut spare = std::mem::take(&mut scratch.spare);
        Self {
            pool,
            helper,
            caller,
            places,
            slots,
            functions,
            cells: cells.collect(),
            written,
            hopes,
            start,
            looped,
            bare,
            fill: false,
            now: spare.pop().unwrap_or_default(),
            waiting: std::mem::take(&mut scratch.waiting),
            spare,
            changes: std::mem::take(&mut scratch.changes),
            operands: std::mem::take(&mut scratch.operands),
            here: std::mem::take(&mut scratch.here),
            steps: STEPS,
        }
    }

    pub fn recycle(mut self, scratch: &mut Scratch<'a>) {
        self.spare.append(&mut self.waiting);
        self.spare.push(self.now);
        (scratch.waiting, scratch.spare) = (self.waiting, self.spare);
        (scratch.changes, scratch.operands, scratch.here) = (self.changes, self.operands, self.here);
    }

    /// Try the arguments until `finish` takes one. Of tries that assume
    /// something, the one with the most operations is kept, and of those one
    /// that makes no argument up.
    pub fn run<T>(&mut self, mut finish: impl FnMut(&mut Self) -> Option<T>) -> Option<(T, usize)> {
        self.begin();
        let mut best: Option<(T, (usize, bool))> = None;
        for _ in 0..TRIES {
            let gone = self.go();
            if gone == Some(true) {
                let size = self.now.pairs.len();
                if best.as_ref().is_none_or(|best| best.1 < (size, true))
                    && let Some(done) = finish(self)
                {
                    let rank = (size, !self.now.invented);
                    if best.as_ref().is_none_or(|best| best.1 < rank) {
                        best = Some((done, rank));
                    }
                    if !self.now.assumed {
                        break;
                    }
                }
            }
            let next = (0..self.waiting.len()).rev().min_by_key(|&at| self.waiting[at].cost);
            let Some(next) = next else { break };
            let next = self.waiting.swap_remove(next);
            self.spare.push(std::mem::replace(&mut self.now, next));
        }
        best.map(|(done, (size, _))| (done, size))
    }

    fn begin(&mut self) {
        let (values, blocks) = (self.helper.ir.values.len(), self.helper.ir.blocks.len());
        let now = &mut self.now;
        now.known.clear();
        now.known.resize(values, Entry::Unknown);
        now.arguments.clear();
        now.arguments.extend((0..self.helper.ir.parameters).map(|at| Argument {
            entry: Entry::Parameter(at),
            raw: ValueId::NONE,
        }));
        now.heads.clear();
        now.heads.resize(blocks, NOWHERE);
        (now.world, now.worlds) = (0, 0);
        (now.constant, now.truthy, now.falsy) = (0, 0, 0);
        (now.cost, now.assumed, now.invented, now.assume) = (0, false, false, None);
        now.folds.clear();
        now.entries.clear();
        now.equations.clear();
        now.tests.clear();
        now.ways.clear();
        now.arrivals.clear();
        now.taken.clear();
        now.meets.clear();
        now.joins.clear();
        now.pairs.clear();
        now.exits.clear();
        now.fields.clear();
        now.end = self.start.0;
        now.rounds.clear();
        now.opened.clear();
        now.left.clear();
        // The values of a loop that starts here come from the one way into it.
        let ir = &self.caller.ir;
        let block = ir.op(self.start).block;
        let mut way = NOWHERE;
        if self.looped {
            let mut outside = ir.entries(block).iter().filter(|&&edge| ir.edges[edge.index()].source < block);
            if let (Some(&edge), None) = (outside.next(), outside.next()) {
                self.now.ways.push((edge, NOWHERE));
                way = 0;
            }
        }
        let at = self.caller.before(self.start);
        let cells = self.contents(at, way);
        self.now.resume = self.settle(self.start, way, (cells, 0)).map(|spot| (OpId(0), spot));
    }

    /// Whether everything was compared, or answers wait.
    fn go(&mut self) -> Option<bool> {
        self.changes.clear();
        let (op, spot) = self.now.resume.take()?;
        let mut turn = self.walk(op, spot)?;
        while let Turn::Ended = turn {
            let Some((world, block)) = self.now.arrivals.iter().map(|arrival| (arrival.world, arrival.block)).min()
            else {
                return Some(true);
            };
            let (op, spot) = self.merge(world, block)?;
            turn = self.walk(op, spot)?;
        }
        Some(false)
    }

    fn walk(&mut self, mut op: OpId, mut spot: Spot) -> Option<Turn> {
        let helper = self.helper;
        loop {
            self.steps = self.steps.checked_sub(1)?;
            if helper.alone(op) {
                // What a shared variable holds has to be noted now.
                if helper.shares() && helper.ir.op(op).code == LOP_MOVE && helper.ir.op(op).form == Form::Plain {
                    let entry = self.entry(helper.ir.operands(op)[0], helper.before(op));
                    self.now.known[helper.ir.op(op).writes.start as usize] = entry;
                }
            } else {
                spot = match self.operation(op, spot)? {
                    Turn::On(spot) => spot,
                    turn => return Some(turn),
                };
            }
            let (next, edge) = helper.follow(op)?;
            if edge.known() {
                self.arrive(edge, spot)?;
                return Some(Turn::Ended);
            }
            op = next;
        }
    }

    fn operation(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        if spot.missing != 0 && self.sees_unfinished(op, spot.missing)
            || self.now.pairs.is_empty() && self.hopes.get(op.index()) == Some(&false)
        {
            return None;
        }
        let word = self.helper.ir.word(op);
        if let Some(slot) = callee(self.helper, op, self.functions.ours)
            && matches!(self.places[usize::from(slot)], Variable::Slot(_) | Variable::Unknown)
        {
            self.write(op, 0, Entry::Function(slot));
            return Some(Turn::On(spot));
        }
        if self.unwanted(op) && !self.stands_at(op, spot.next) {
            return Some(Turn::On(spot));
        }
        match self.helper.ir.op(op).code {
            LOP_RETURN => {
                self.leave(op, None, spot)?;
                Some(Turn::Ended)
            }
            LOP_GETUPVAL => {
                let entry = match self.places[usize::from(word.b)] {
                    Variable::Unknown => return None,
                    Variable::Value(_) | Variable::Cell(_) => self.in_register(word.b, spot)?,
                    Variable::Slot(slot) => {
                        let ir = &self.caller.ir;
                        if ir.op(spot.next).code != LOP_GETUPVAL || self.slot(ir.word(spot.next).b) != slot {
                            return None;
                        }
                        let entry = self.made(spot.next, 0);
                        let spot = self.pass(op, spot)?;
                        self.write(op, 0, entry);
                        return Some(Turn::On(spot));
                    }
                };
                self.write(op, 0, entry);
                Some(Turn::On(spot))
            }
            LOP_SETUPVAL => {
                let value = self.operand(op, 0);
                match self.places[usize::from(word.b)] {
                    Variable::Cell(reg) => {
                        let (from, at) = (spot.cells as usize, self.cell(reg));
                        let cells = self.now.entries.len() as u32;
                        self.now.entries.extend_from_within(from..from + self.cells.len());
                        self.now.entries[cells as usize + at] = value;
                        Some(Turn::On(Spot { cells, ..spot }))
                    }
                    Variable::Slot(slot) => {
                        let ir = &self.caller.ir;
                        if ir.op(spot.next).code != LOP_SETUPVAL || self.slot(ir.word(spot.next).b) != slot {
                            return None;
                        }
                        let seen = self.seen(spot.next, 0);
                        self.unify(value, seen)?;
                        self.pass(op, spot).map(Turn::On)
                    }
                    _ => None,
                }
            }
            _ => self.step(op, spot),
        }
    }

    /// What an upvalue of the function is that is a register of the caller.
    fn in_register(&self, slot: u8, spot: Spot) -> Option<Entry<'a>> {
        match self.places[usize::from(slot)] {
            Variable::Value(held) => Some(self.entry_of(held)),
            Variable::Cell(reg) => Some(self.now.entries[spot.cells as usize + self.cell(reg)]),
            _ => None,
        }
    }

    /// The test in front of an upvalue that the caller has as one operation
    /// with a register.
    pub fn chosen(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        let Either { code, upvalue, join } = either(self.helper, op)?;
        let next = self.caller.ir.op(spot.next);
        if plain(next.code) != code || next.form != Form::Plain {
            return None;
        }
        let mark = self.mark();
        let entries = [self.operand(op, 0), self.in_register(upvalue, spot)?];
        for (index, entry) in entries.into_iter().enumerate() {
            let seen = self.seen(spot.next, index);
            if self.unify(entry, seen).is_none() {
                self.undo(mark);
                return None;
            }
        }
        let made = self.made(spot.next, 0);
        let spot = self.pass(op, spot)?;
        let Definition::Join { block, .. } = self.helper.ir.value(join).definition else { return None };
        self.now.known[join.index()] = made;
        if let Some(end) = self.returns(block) {
            if self.helper.ir.op(end).block != block {
                return None;
            }
            self.leave(end, None, spot)?;
            return Some(Turn::Ended);
        }
        let joins = self.now.entries.len() as u32;
        self.now.entries.push(made);
        let cells = spot.cells as usize;
        self.now.entries.extend_from_within(cells..cells + self.cells.len());
        self.now.arrivals.push(Arrival { world: self.now.world, block, spot, joins });
        Some(Turn::Ended)
    }

    /// Whether the caller loads a function there only to call it.
    pub fn loads(&self, op: OpId) -> bool {
        callee(self.caller, op, self.functions.theirs).is_some()
    }

    /// Where the function an operation of the caller calls is made.
    pub fn called(&self, call: OpId) -> Option<(ProtoId, Pc)> {
        let ir = &self.caller.ir;
        if let Form::Restored(at) = ir.op(call).form {
            return match ir.restored[at as usize].callee {
                Callee::Made(pc) => Some((ir.proto(), pc)),
                Callee::Outer { home, pc } => Some((home, pc)),
            };
        }
        let held = self.caller.read(ir.operands(call)[0], self.caller.before(call));
        self.made_at(held.value)
    }

    /// Where a function the caller has is made.
    pub fn made_at(&self, value: ValueId) -> Option<(ProtoId, Pc)> {
        let ir = &self.caller.ir;
        let maker = ir.maker(value)?;
        match callee(self.caller, maker, self.functions.theirs) {
            Some(slot) => self.functions.theirs[usize::from(slot)],
            None => ir.op(maker).closure.known().then(|| (ir.proto(), ir.op(maker).pc)),
        }
    }

    /// Whether an operation only makes what is returned, without any effect:
    /// the compiler leaves it out where the caller takes no result.
    fn unwanted(&self, op: OpId) -> bool {
        let ir = &self.helper.ir;
        let &Op { code, writes, .. } = ir.op(op);
        let plain = match code {
            LOP_GETUPVAL => matches!(self.places[usize::from(ir.word(op).b)], Variable::Slot(_)),
            LOP_GETGLOBAL | LOP_NEWCLOSURE | LOP_DUPCLOSURE => true,
            LOP_GETIMPORT => ir.word(op).aux >> 30 == 1,
            _ => false,
        };
        plain && writes.len() == 1 && {
            let value = ir.value(ValueId(writes.start));
            value.reads == 1 && value.joined == 0 && ir.op(value.reader).code == LOP_RETURN
        }
    }

    fn stands_at(&self, op: OpId, theirs: OpId) -> bool {
        let (ours, caller) = (&self.helper.ir, &self.caller.ir);
        key(self.helper, op) == key(self.caller, theirs) && ours.recorded(op) == caller.recorded(theirs)
    }

    pub fn slot(&self, slot: u8) -> u8 {
        self.slots[usize::from(slot)]
    }

    /// The place of a shared register among [`Self::cells`].
    fn cell(&self, reg: Reg) -> usize {
        self.cells.iter().position(|cell| cell.1 == reg).expect("a cell")
    }

    // ---- ways through the caller

    /// Go on in the caller over what only moves values.
    fn settle(&mut self, place: OpId, way: u32, (cells, missing): (u32, u64)) -> Option<Spot> {
        let (mut next, mut reach) = (place, way);
        for _ in 0..QUIET {
            if !self.caller.alone(next) && !self.loads(next) {
                return Some(Spot { place, way, next, reach, cells, missing });
            }
            let (behind, edge) = self.caller.follow(next)?;
            if edge.known() {
                reach = self.take(edge, reach);
            }
            next = behind;
        }
        None
    }

    pub fn take(&mut self, edge: EdgeId, before: u32) -> u32 {
        self.now.ways.push((edge, before));
        self.now.ways.len() as u32 - 1
    }

    /// The last edge of a way, and the way before it.
    pub fn way(&self, way: u32) -> Option<(EdgeId, u32)> {
        self.now.ways.get(way as usize).copied()
    }

    /// Behind the next operation of the caller, which is that of the function.
    pub fn pass(&mut self, op: OpId, spot: Spot) -> Option<Spot> {
        self.pair(op, spot.next);
        let (place, edge) = self.caller.follow(spot.next)?;
        let way = if edge.known() { self.take(edge, NOWHERE) } else { NOWHERE };
        self.settle(place, way, (spot.cells, spot.missing))
    }

    fn pair(&mut self, ours: OpId, theirs: OpId) {
        self.now.pairs.push((ours, theirs));
        self.now.end = self.now.end.max(theirs.0 + 1);
    }

    /// Both ways on from an operation that both have.
    pub fn part(&mut self, op: OpId, spot: Spot) -> Option<Turn> {
        self.pair(op, spot.next);
        let out = |side: &Side, op: OpId| side.ir.block(side.ir.op(op).block).out;
        let (ours, theirs) = (out(self.helper, op), out(self.caller, spot.next));
        if ours.len() != theirs.len() {
            return None;
        }
        for (our, their) in ours.range().zip(theirs.range()) {
            let their = EdgeId(their as u32);
            let way = self.take(their, NOWHERE);
            let spot = self.settle(self.caller.enter(their), way, (spot.cells, spot.missing))?;
            self.arrive(EdgeId(our as u32), spot)?;
        }
        Some(Turn::Ended)
    }

    /// What an operand of the caller was where a way to it began.
    pub fn along(&self, mut seen: Seen<'a>, mut way: u32) -> Seen<'a> {
        let caller = self.caller;
        while way != NOWHERE {
            let (edge, before) = self.now.ways[way as usize];
            let Edge { source, target, .. } = caller.ir.edges[edge.index()];
            let Held { value, epoch } = seen.held;
            if let Some((reg, block)) = as_unread(value) {
                if block == target || epoch == JOIN | target.0 {
                    seen = self.held_by(reg, caller.behind(source)).unwrap_or(seen);
                }
            } else if value.known() {
                let joined = |value: ValueId| {
                    matches!(caller.ir.value(value).definition, Definition::Join { block, .. } if block == target)
                };
                if joined(value) || epoch == JOIN | target.0 {
                    let value = if joined(value) { caller.ir.input(value, edge) } else { value };
                    seen = self.look(value, caller.behind(source));
                }
            }
            way = before;
        }
        seen
    }

    /// What a shared register holds at the end of a way.
    pub fn content(&self, reg: Reg, mut at: At, mut way: u32) -> Option<Seen<'a>> {
        while way != NOWHERE && !self.caller.stored_in_block(reg, at) {
            let (edge, before) = self.now.ways[way as usize];
            (at, way) = (self.caller.behind(self.caller.ir.edges[edge.index()].source), before);
        }
        self.held_by(reg, at)
    }

    fn held_by(&self, reg: Reg, at: At) -> Option<Seen<'a>> {
        let value = self.caller.content(reg, at)?;
        if as_unread(value).is_some() {
            let held = Held { value, epoch: self.caller.noise(at) };
            return Some(Seen { raw: ValueId::NONE, held, constant: None });
        }
        Some(self.look(value, at))
    }

    /// The contents of all shared registers that the function reads or writes.
    pub fn contents(&mut self, at: At, way: u32) -> u32 {
        let start = self.now.entries.len() as u32;
        for index in 0..self.cells.len() {
            let entry = match self.content(self.cells[index].1, at, way) {
                Some(seen) => seen.constant.map_or(Entry::Same(seen.held), Entry::Own),
                None => Entry::Unknown,
            };
            self.now.entries.push(entry);
        }
        start
    }

    /// The shared registers hold what the function has them hold.
    pub fn stored(&mut self, cells: u32, at: At, way: u32) -> Option<()> {
        for index in 0..self.cells.len() {
            let seen = self.content(self.cells[index].1, at, way);
            self.unify(self.now.entries[cells as usize + index], seen?)?;
        }
        Some(())
    }

    // ---- operands

    /// What reading a value of the caller gives.
    pub fn look(&self, raw: ValueId, at: At) -> Seen<'a> {
        let held = self.caller.read(raw, at);
        let constant = if held.epoch == 0 { load(self.caller, held.value) } else { None };
        Seen { raw, held, constant }
    }

    pub fn seen(&self, op: OpId, index: usize) -> Seen<'a> {
        match operand(self.caller, op, index) {
            Ok(value) => self.look(value, self.caller.before(op)),
            Err(constant) => constant_seen(constant),
        }
    }

    /// A result of the caller.
    pub fn made(&self, op: OpId, index: usize) -> Entry<'a> {
        let writes = self.caller.ir.op(op).writes;
        Entry::Same(Held { value: ValueId(writes.start + index as u32), epoch: 0 })
    }

    pub fn operand(&self, op: OpId, index: usize) -> Entry<'a> {
        match operand(self.helper, op, index) {
            Ok(value) => self.entry(value, self.helper.before(op)),
            Err(constant) => Entry::Own(constant),
        }
    }

    /// What a value of the function is.
    pub fn entry(&self, value: ValueId, at: At) -> Entry<'a> {
        let held = self.helper.read(value, at);
        if held.epoch == 0 {
            return self.resolve(self.entry_at(held.value));
        }
        // The function's own variable, changed by a call: so was the caller's.
        self.own_variable(self.helper.ir.value(held.value).reg, held.epoch).unwrap_or(Entry::Unknown)
    }

    fn own_variable(&self, reg: Reg, epoch: u32) -> Option<Entry<'a>> {
        let &(_, theirs) = self.now.pairs.iter().rev().find(|pair| pair.0.0 + 1 == epoch)?;
        let &(_, reg) = self.now.opened.iter().find(|pair| pair.0 == reg)?;
        let at = At { block: self.caller.ir.op(theirs).block, upto: theirs.0 + 1 };
        Some(Entry::Same(Held { value: self.caller.content(reg, at)?, epoch: theirs.0 + 1 }))
    }

    /// What the function's own shared variables hold at some point: the
    /// register of the caller, and the value.
    fn own_variables(&self, at: At) -> Option<Vec<(Reg, Entry<'a>)>> {
        let shared = self.now.opened.iter().filter(|pair| self.helper.shared(pair.0, at));
        shared.map(|&(ours, theirs)| {
            let value = self.helper.content(ours, at).filter(|&value| as_unread(value).is_none())?;
            Some((theirs, self.entry(value, at)))
        }).collect()
    }

    /// Whether they hold the same in the caller.
    pub fn own_variables_match(&mut self, op: OpId, spot: Spot) -> Option<()> {
        for (reg, entry) in self.own_variables(self.helper.before(op))? {
            let seen = self.content(reg, self.caller.before(spot.next), spot.reach)?;
            self.unify(entry, seen)?;
        }
        Some(())
    }

    fn entry_at(&self, value: ValueId) -> Entry<'a> {
        match self.helper.ir.value(value).definition {
            Definition::Parameter => Entry::Parameter(value.0 as u8),
            _ => match self.now.known[value.index()] {
                Entry::Unknown => load(self.helper, value).map_or(Entry::Unknown, Entry::Own),
                entry => entry,
            },
        }
    }

    /// What an entry stands for by now.
    pub fn resolve(&self, mut entry: Entry<'a>) -> Entry<'a> {
        loop {
            let next = match entry {
                Entry::Parameter(at) => self.now.arguments[usize::from(at)].entry,
                Entry::Join(join) => match self.now.joins[join as usize].entry {
                    Some(known) => known,
                    None => return entry,
                },
                _ => return entry,
            };
            if next == entry {
                return entry;
            }
            entry = next;
        }
    }

    pub fn entry_of(&self, held: Held) -> Entry<'a> {
        match held.epoch {
            0 => load(self.caller, held.value).map_or(Entry::Same(held), Entry::Own),
            _ => Entry::Same(held),
        }
    }

    pub fn write(&mut self, op: OpId, index: usize, entry: Entry<'a>) {
        let writes = self.helper.ir.op(op).writes;
        if index < writes.len() {
            self.now.known[writes.start as usize + index] = entry;
        }
    }

    // ---- the same value

    /// Whether a value of the function is what the caller has. Notes what
    /// follows of it; [`Self::undo`] takes that back.
    pub fn unify(&mut self, entry: Entry<'a>, seen: Seen<'a>) -> Option<()> {
        self.steps = self.steps.checked_sub(1)?;
        match self.resolve(entry) {
            Entry::Same(held) => (held == seen.held && seen.held.value.known()).then_some(()),
            Entry::Own(constant) | Entry::Given(constant) => (seen.constant == Some(constant)).then_some(()),
            Entry::Parameter(at) => self.bind(at, seen),
            Entry::Folded(fold) => {
                self.now.equations.push((fold, seen.constant?));
                Some(())
            }
            Entry::Join(join) => {
                // Around a loop it is asked for again: then this holds.
                self.changes.push(Change::Join(join));
                self.now.joins[join as usize].entry = Some(seen.constant.map_or(Entry::Same(seen.held), Entry::Own));
                let Join { meet, index, .. } = self.now.joins[join as usize];
                let mut taken = self.now.meets[meet as usize].taken;
                while taken != NOWHERE {
                    let Taken { reach, joins, before } = self.now.taken[taken as usize];
                    self.unify(self.now.entries[(joins + index) as usize], self.along(seen, reach))?;
                    taken = before;
                }
                Some(())
            }
            Entry::Function(slot) => {
                (self.made_at(seen.held.value) == self.functions.ours[usize::from(slot)]).then_some(())
            }
            Entry::Unknown | Entry::Library(_) => None,
        }
    }

    fn bind(&mut self, at: u8, seen: Seen<'a>) -> Option<()> {
        let bit = 1 << at;
        let (entry, raw) = if let Some(constant) = seen.constant {
            if (if constant.truth() { self.now.falsy } else { self.now.truthy }) & bit != 0 {
                return None;
            }
            let entry = if self.written & bit != 0 { Entry::Own(constant) } else { Entry::Given(constant) };
            (entry, seen.raw)
        } else {
            if self.now.constant & bit != 0 || !seen.raw.known() {
                return None;
            }
            (Entry::Same(seen.held), self.outside(seen)?)
        };
        let argument = &mut self.now.arguments[usize::from(at)];
        self.changes.push(Change::Argument(at, *argument));
        (argument.entry, argument.raw) = (entry, raw);
        Some(())
    }

    /// The value to hand over for an operand: one that was there before the
    /// copy.
    fn outside(&self, seen: Seen<'a>) -> Option<ValueId> {
        let ir = &self.caller.ir;
        let mut raw = seen.raw;
        loop {
            let copy = ir.maker(raw).filter(|&maker| ir.op(maker).code == LOP_MOVE);
            match copy {
                Some(copy) if self.inside(raw) || self.leads(copy) => raw = ir.operands(copy)[0],
                _ if self.inside(raw) => return None,
                _ => break,
            }
        }
        // The variable itself, if nothing stored in it since the copy began.
        let itself = raw == seen.held.value;
        let before = self.caller.before(self.start);
        (!itself || seen.held == self.caller.read(raw, before)).then_some(raw)
    }

    /// Whether a move above the first operation is of the copy too: it has a line
    /// of the function.
    fn leads(&self, copy: OpId) -> bool {
        let ir = &self.caller.ir;
        let line = ir.recorded(copy);
        copy < self.start
            && line != 0
            && ir.op(copy).block == ir.op(self.start).block
            && line == ir.recorded(self.start)
            && self.helper.ir.lines.contains(&line)
            && (copy.0 + 1..self.start.0).all(|op| self.caller.alone(OpId(op)))
    }

    /// Whether the copy makes a value of the caller. A loop it begins with
    /// changes what it joins at its start on every turn. What is no value of it
    /// counts as one: nobody can hand that over.
    pub fn inside(&self, value: ValueId) -> bool {
        let Some(value) = self.caller.ir.values.get(value.index()) else { return true };
        match value.definition {
            Definition::Parameter => false,
            Definition::Result(op) => op >= self.start,
            Definition::Join { block, .. } => {
                let start = self.caller.ir.block(block).ops.start;
                start > self.start.0 || start == self.start.0 && self.looped
            }
        }
    }

    pub fn mark(&self) -> Mark {
        Mark { changes: self.changes.len(), equations: self.now.equations.len() }
    }

    pub fn undo(&mut self, mark: Mark) {
        self.now.equations.truncate(mark.equations);
        for change in self.changes.drain(mark.changes..).rev() {
            match change {
                Change::Join(join) => self.now.joins[join as usize].entry = None,
                Change::Argument(at, argument) => self.now.arguments[usize::from(at)] = argument,
            }
        }
    }

    // ---- blocks of the function

    /// Control goes over an edge of the function.
    pub fn arrive(&mut self, edge: EdgeId, spot: Spot) -> Option<()> {
        let ir = &self.helper.ir;
        let Edge { source, target, .. } = ir.edges[edge.index()];
        if let Some(end) = self.returns(target) {
            return self.leave(end, Some(edge), spot);
        }
        let joins = self.now.entries.len() as u32;
        for join in ir.joins(target) {
            let entry = self.entry(ir.input(join, edge), self.helper.behind(source));
            self.now.entries.push(entry);
        }
        let cells = spot.cells as usize;
        self.now.entries.extend_from_within(cells..cells + self.cells.len());
        let head = self.now.heads[target.index()];
        if head == NOWHERE {
            self.now.arrivals.push(Arrival { world: self.now.world, block: target, spot, joins });
            return Some(());
        }
        // A loop goes round: what it began with must hold again.
        let Meet { next, joins: first, .. } = self.now.meets[head as usize];
        if spot.next != next {
            return None;
        }
        self.keep_to(spot, next)?;
        self.take_in(head, spot.reach, joins);
        for index in 0..(ir.joins(target).count() + self.cells.len()) as u32 {
            let entry = self.now.entries[(joins + index) as usize];
            match self.now.joins[(first + index) as usize].entry {
                None => {}
                Some(Entry::Same(held)) => {
                    let seen = Seen { raw: held.value, held, constant: None };
                    self.unify(entry, self.along(seen, spot.reach))?;
                }
                Some(Entry::Own(constant)) => self.unify(entry, constant_seen(constant))?,
                Some(_) => return None,
            }
        }
        Some(())
    }

    fn take_in(&mut self, meet: u32, reach: u32, joins: u32) {
        let last = &mut self.now.meets[meet as usize].taken;
        let before = std::mem::replace(last, self.now.taken.len() as u32);
        self.now.taken.push(Taken { reach, joins, before });
    }

    /// What a way passes before it meets others is part of the copy.
    fn keep_to(&mut self, spot: Spot, place: OpId) -> Option<()> {
        let mut op = spot.place;
        while op != place {
            self.now.end = self.now.end.max(op.0 + 1);
            (op, _) = self.caller.follow(op).filter(|_| op != spot.next)?;
        }
        Some(())
    }

    /// The `return` a block leads to over what only moves values.
    fn returns(&self, block: BlockId) -> Option<OpId> {
        let ir = &self.helper.ir;
        let mut op = OpId(ir.block(block).ops.start);
        for _ in 0..QUIET {
            if ir.op(op).code == LOP_RETURN {
                return Some(op);
            }
            if !self.helper.alone(op) {
                return None;
            }
            (op, _) = self.helper.follow(op)?;
        }
        None
    }

    /// The function ends. Each way to a `return` ends by itself: the caller
    /// goes on from each at a place of its own.
    fn leave(&mut self, end: OpId, edge: Option<EdgeId>, spot: Spot) -> Option<()> {
        if spot.missing != 0 {
            return None;
        }
        let ir = &self.helper.ir;
        // The edges from the last operation to the `return`.
        let mut path = [EdgeId::NONE; 16];
        let mut count = 0;
        let mut next = edge;
        while let Some(edge) = next.take() {
            *path.get_mut(count)? = edge;
            count += 1;
            let mut op = self.helper.enter(edge);
            while op != end && next.is_none() {
                let (behind, edge) = self.helper.follow(op)?;
                op = behind;
                next = edge.known().then_some(edge);
            }
        }
        let exit = self.now.exits.len();
        let left = self.own_variables(self.helper.before(end))?;
        self.now.left.extend(left.into_iter().map(|(reg, entry)| (exit, reg, entry)));
        let start = self.now.entries.len();
        for &value in ir.operands(end) {
            let (mut value, mut at) = (value, self.helper.before(end));
            for &edge in path[..count].iter().rev() {
                let held = self.helper.read(value, at);
                let Edge { source, target, .. } = ir.edges[edge.index()];
                if held.epoch == 0
                    && matches!(ir.value(held.value).definition, Definition::Join { block, .. } if block == target)
                {
                    (value, at) = (ir.input(held.value, edge), self.helper.behind(source));
                }
            }
            let entry = self.entry(value, at);
            self.now.entries.push(entry);
        }
        let pack = ir.op(end).consumes;
        if pack.known() {
            // The caller takes as many of the results as it wants.
            let producer = ir.packs[pack.index()].producer;
            let &(_, theirs) = self.now.pairs.iter().rev().find(|pair| pair.0 == producer)?;
            let theirs_op = self.caller.ir.op(theirs);
            if self.caller.ir.packs[theirs_op.produces.index()].demand == Demand::Open {
                return None;
            }
            for index in 0..theirs_op.writes.len() {
                self.now.entries.push(self.made(theirs, index));
            }
        }
        let values = Span::between(start, self.now.entries.len());
        self.now.exits.push(Exit { spot, end, values, open: pack.known() });
        Some(())
    }

    /// Whether a block starts a loop that the caller has as one.
    fn looped(&self, block: BlockId) -> bool {
        let ir = &self.helper.ir;
        let back = ir.entries(block).iter().any(|&edge| ir.edges[edge.index()].source >= block);
        back && !self.now.rounds.iter().any(|round| {
            // The body stands behind the header.
            ir.op(round.header).block.0 + 1 == block.0
        })
    }

    /// Go on with a block of the function once every way into it is known.
    fn merge(&mut self, world: u32, block: BlockId) -> Option<(OpId, Spot)> {
        if self.now.world != world {
            // Loops from here on are met anew.
            self.now.world = world;
            self.now.heads[block.index()..].fill(NOWHERE);
        }
        let mut here = std::mem::take(&mut self.here);
        here.clear();
        self.now.arrivals.retain(|arrival| {
            let others = (arrival.world, arrival.block) != (world, block);
            if !others {
                here.push(*arrival);
            }
            others
        });
        let next = self.meet(block, &mut here);
        self.here = here;
        next
    }

    /// `here`: all ways into the block.
    fn meet(&mut self, block: BlockId, here: &mut Vec<Arrival>) -> Option<(OpId, Spot)> {
        let ir = &self.helper.ir;
        let spot = here[0].spot;
        if here.iter().any(|arrival| arrival.spot.next != spot.next) {
            // The compiler knew where some of them go on.
            if !self.now.rounds.is_empty() {
                return None;
            }
            self.now.worlds += 1;
            let other = self.now.worlds;
            for arrival in here.extract_if(.., |arrival| arrival.spot.next != spot.next) {
                self.now.arrivals.push(Arrival { world: other, ..arrival });
            }
        }
        let first = OpId(ir.block(block).ops.start);
        let looped = self.looped(block);
        if here.len() == 1 && !looped {
            for (index, join) in ir.joins(block).enumerate() {
                self.now.known[join.index()] = self.now.entries[here[0].joins as usize + index];
            }
            return Some((first, spot));
        }
        if here.iter().any(|arrival| arrival.spot.missing != spot.missing) {
            return None;
        }
        // Where the ways of the caller meet.
        let place = if looped {
            spot.next
        } else {
            here[1..].iter().try_fold(spot.place, |place, other| self.meeting(place, other.spot.place))?
        };
        let meet = self.now.meets.len() as u32;
        let joins = self.now.joins.len() as u32;
        self.now.meets.push(Meet { taken: NOWHERE, next: spot.next, joins });
        for arrival in &*here {
            self.keep_to(arrival.spot, place)?;
            self.take_in(meet, arrival.spot.reach, arrival.joins);
        }
        // The joins, and then the shared variables.
        let met = self.now.entries.len();
        let count = ir.joins(block).count();
        for index in 0..count + self.cells.len() {
            let entries = here.iter().map(|arrival| self.resolve(self.now.entries[arrival.joins as usize + index]));
            let entry = entries.reduce(|a, b| if a == b { a } else { Entry::Unknown }).unwrap_or(Entry::Unknown);
            let same = !looped && entry != Entry::Unknown;
            self.now.entries.push(if same { entry } else { Entry::Join(joins + index as u32) });
            self.now.joins.push(Join { meet, index: index as u32, entry: None });
        }
        for (join, at) in ir.joins(block).zip(met..) {
            self.now.known[join.index()] = self.now.entries[at];
        }
        if looped {
            self.now.heads[block.index()] = meet;
        }
        Some((first, self.settle(place, NOWHERE, ((met + count) as u32, spot.missing))?))
    }

    /// The first operation on the way from both places.
    fn meeting(&self, a: OpId, b: OpId) -> Option<OpId> {
        let caller = self.caller;
        let on = move |&op: &OpId| if caller.alone(op) || self.loads(op) { Some(caller.follow(op)?.0) } else { None };
        let from = |op| std::iter::successors(Some(op), on).take(QUIET);
        from(a).find(|&op| from(b).any(|other| other == op))
    }
}

/// What an operation of the function and one of its caller have in common: all
/// but the operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    pub code: u8,
    pub small: u8,
    pub detail: [u32; 3],
}

/// The upvalue an operation loads, if it is a function that is only called:
/// where its code was copied, nothing loads it.
pub(super) fn callee(side: &Side<'_>, op: OpId, functions: &[Option<(ProtoId, Pc)>]) -> Option<u8> {
    let ir = &side.ir;
    if functions.is_empty() || ir.op(op).code != LOP_GETUPVAL {
        return None;
    }
    let slot = ir.word(op).b;
    let value = ValueId(ir.op(op).writes.start);
    let Value { reads: 1, joined: 0, reader, .. } = *ir.value(value) else { return None };
    let call = ir.op(reader);
    (functions[usize::from(slot)].is_some()
        && call.code == LOP_CALL
        && call.form == Form::Plain
        && ir.operands(reader)[0] == value)
        .then_some(slot)
}

/// `x or v` with an upvalue `v`: a jump over the load of it. Where `v` is a
/// register it is one operation.
#[derive(Clone, Copy)]
pub(super) struct Either {
    pub code: OpCode,
    pub upvalue: u8,
    /// The value it all is, which the block behind it starts with.
    pub join: ValueId,
}

pub(super) fn either(side: &Side<'_>, id: OpId) -> Option<Either> {
    let ir = &side.ir;
    let code = match ir.op(id).code {
        LOP_JUMPIF => LOP_OR,
        LOP_JUMPIFNOT => LOP_AND,
        _ => return None,
    };
    let target = |edge: u32| ir.edges[edge as usize].target;
    let out = ir.block(ir.op(id).block).out;
    let (behind, block) = (target(out.start), ir.block(target(out.start + 1)));
    let load = ir.op(OpId(block.ops.start));
    let joins = &mut ir.joins(behind);
    let join = joins.next()?;
    let leads = load.code == LOP_GETUPVAL
        && (block.into.len(), block.out.len()) == (1, 1)
        && target(block.out.start) == behind
        && (block.ops.start + 1..block.ops.end).all(|op| side.alone(OpId(op)))
        && joins.next().is_none()
        && ir.input(join, EdgeId(out.start)) == ir.operands(id)[0]
        && ir.input(join, EdgeId(block.out.start)) == ValueId(load.writes.start);
    leads.then(|| Either { code, upvalue: ir.word(OpId(block.ops.start)).b, join })
}

pub(super) fn key(side: &Side<'_>, id: OpId) -> Key {
    let ir = &side.ir;
    let op = ir.op(id);
    let word = ir.word(id);
    let name = |at: u32| match ir.constants.get(at as usize) {
        Some(&Constant::String(name)) => name as u32,
        _ => u32::MAX,
    };
    let key = |code: OpCode, small, detail| Key { code: code as u8, small, detail };
    if let Form::Restored(at) = op.form {
        return key(LOP_CALLFB, 0, [ir.restored[at as usize].helper.0, 0, 0]);
    }
    if let Some(question) = side.question(id) {
        let code = match question.asks {
            Ask::Truth => LOP_JUMPIF,
            Ask::Equal => LOP_JUMPIFEQ,
            Ask::Less => LOP_JUMPIFLT,
            Ask::LessEqual => LOP_JUMPIFLE,
        };
        let value = question.value.map_or(0, |negate| 2 + u8::from(negate));
        return key(code, value << 1 | u8::from(question.jumps_if), [0; 3]);
    }
    let packs = |pack: PackId| u32::from(pack.known());
    match op.code {
        LOP_GETIMPORT => {
            let at = |part: u32| if word.aux >> 30 > part { name(word.aux >> (20 - 10 * part) & 1023) } else { 0 };
            key(op.code, 0, [at(0), at(1), at(2)])
        }
        LOP_GETGLOBAL | LOP_SETGLOBAL => key(op.code, 0, [name(word.aux), 0, 0]),
        LOP_NAMECALL => {
            let method = match ir.constant(id) {
                Some(&Constant::String(name)) => name as u32,
                _ => u32::MAX,
            };
            key(op.code, 0, [method, op.reads.len() as u32, packs(op.consumes)])
        }
        // One in a copy is another class.
        LOP_NEWCLASS => key(op.code, 0, [ir.proto, op.pc.0, 0]),
        LOP_CALL => key(op.code, 0, [op.reads.len() as u32, packs(op.consumes), 0]),
        LOP_CONCAT | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => {
            key(op.code, 0, [op.reads.len() as u32, op.writes.len() as u32, 0])
        }
        LOP_NEWTABLE => key(op.code, word.b, [word.aux, 0, 0]),
        LOP_DUPTABLE => {
            let fields = match ir.constant(id) {
                Some(Constant::Table(keys)) => keys.len(),
                Some(Constant::TableWithConstants(pairs)) => pairs.len(),
                _ => 0,
            };
            key(op.code, 0, [fields as u32, 0, 0])
        }
        LOP_SETLIST => key(op.code, 0, [word.aux, op.reads.len() as u32, packs(op.consumes)]),
        // The caller may hand out one object where the function cannot.
        LOP_NEWCLOSURE | LOP_DUPCLOSURE => key(LOP_NEWCLOSURE, 0, [ir.closures[op.closure.index()].child.0, 0, 0]),
        LOP_FORGLOOP => key(op.code, 0, [word.aux, 0, 0]),
        LOP_GETVARARGS => key(op.code, 0, [op.writes.len() as u32, packs(op.produces), 0]),
        code => key(plain(code), 0, [0; 3]),
    }
}

/// The code whose operands are all in registers.
pub(super) fn plain(code: OpCode) -> OpCode {
    match code {
        LOP_ADDK => LOP_ADD,
        LOP_SUBK | LOP_SUBRK => LOP_SUB,
        LOP_MULK => LOP_MUL,
        LOP_DIVK | LOP_DIVRK => LOP_DIV,
        LOP_MODK => LOP_MOD,
        LOP_POWK => LOP_POW,
        LOP_IDIVK => LOP_IDIV,
        LOP_ANDK => LOP_AND,
        LOP_ORK => LOP_OR,
        LOP_GETTABLEKS | LOP_GETTABLEN => LOP_GETTABLE,
        LOP_SETTABLEKS | LOP_SETTABLEN => LOP_SETTABLE,
        code => code,
    }
}

/// Which operand of an operation is part of its words.
fn fixed(code: OpCode) -> Option<usize> {
    match code {
        LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK
        | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB
        | LOP_JUMPXEQKN | LOP_JUMPXEQKS => Some(1),
        LOP_SUBRK | LOP_DIVRK => Some(0),
        _ => None,
    }
}

pub(super) fn operands(side: &Side<'_>, id: OpId) -> usize {
    let op = side.ir.op(id);
    op.reads.len() + usize::from(fixed(op.code).is_some() && !matches!(op.form, Form::Restored(_)))
}

/// An operand in the order the plain form has them: a value, or a constant that
/// is part of the operation.
pub(super) fn operand<'a>(side: &Side<'a>, id: OpId, index: usize) -> Result<ValueId, Const<'a>> {
    let op = side.ir.op(id);
    let reads = side.ir.operands(id);
    match fixed(op.code) {
        Some(at) if at == index => {
            let word = side.ir.word(id);
            Err(match op.code {
                LOP_GETTABLEN | LOP_SETTABLEN => Const::number(f64::from(word.c) + 1.0),
                LOP_JUMPXEQKNIL => Const::Nil,
                LOP_JUMPXEQKB => Const::Boolean(word.aux & 1 != 0),
                _ => side.constant(id).map_or(Const::Nil, Pool::constant),
            })
        }
        Some(at) => Ok(reads[index - usize::from(index > at)]),
        None => Ok(reads[index]),
    }
}

/// The constant a value is loaded from.
pub(super) fn load<'a>(side: &Side<'a>, value: ValueId) -> Option<Const<'a>> {
    let maker = side.ir.maker(value)?;
    let word = side.ir.word(maker);
    match side.ir.op(maker).code {
        LOP_LOADNIL => Some(Const::Nil),
        LOP_LOADB => Some(Const::Boolean(word.b != 0)),
        LOP_LOADN => Some(Const::number(f64::from(word.d()))),
        LOP_LOADK => side.constant(maker).map(Pool::constant),
        _ => None,
    }
}

pub(super) fn constant_seen(constant: Const<'_>) -> Seen<'_> {
    Seen { raw: ValueId::NONE, held: Held { value: ValueId::NONE, epoch: 0 }, constant: Some(constant) }
}
