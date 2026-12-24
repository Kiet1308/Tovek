//! Tests whose answer the function itself gives: of a constant, of what an
//! earlier test has told, or of a number that says which arm of a loop comes
//! next. The walk over the values notes every test that might be one, which is
//! seldom, and the few are looked at here. `input` settles them then.

use super::{operands::clobbered, values::*, *};
use rustc_hash::FxHashMap;
use std::cell::Cell;

/// A test and the one before it of the same value, if there is one.
#[derive(Clone, Copy)]
pub(super) struct Suspect {
    test: OpId,
    before: OpId,
}

/// The last test of a register: the function and the value, and the operation.
#[derive(Clone, Copy)]
pub(super) struct Tested(u64, OpId);

impl Tested {
    pub const NONE: Self = Self(u64::MAX, OpId::NONE);
}

/// Whether a function answers a test itself, or one it is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) enum Asks {
    #[default]
    Nothing,
    Itself,
    Given,
}

/// So many words in front of a closure are searched for what it takes.
const NEAR: usize = 1 << 12;
/// So many joins are followed to see what a value can be.
const SOME: usize = 1 << 10;

#[derive(Clone, Copy, PartialEq)]
enum Known {
    Nil,
    Boolean(bool),
    Number(f64),
    String(usize),
}

/// What the search has found out for the tests before.
struct Search {
    /// See [`Builder::find_above`].
    above: Vec<u32>,
    /// See [`Builder::is_state`].
    states: FxHashMap<ValueId, bool>,
    /// So many more values are looked at in this function.
    left: usize,
    seen: Seen,
}

/// By value: the last search that came there.
#[derive(Default)]
pub(super) struct Seen {
    marks: Vec<u32>,
    turn: u32,
}

/// Where a value comes from.
struct Sources {
    constants: Vec<Known>,
    /// It may come from the turn of a loop before.
    round: bool,
}

impl Builder<'_, '_> {
    /// The operation at hand is a test that ends a block: note it if it might
    /// have an answer.
    #[inline(always)]
    pub(super) fn ask(&mut self, code: OpCode, a: u8, aux: u32) {
        let kind = |held: u32| self.ir.values.get(held as usize).map_or(Kind::Unknown, |value| value.kind);
        let held = self.regs.get(a);
        let mut before = OpId::NONE;
        let might = if TWO.has(code) {
            let other = self.regs.get(aux as u8);
            match (kind(held), kind(other)) {
                (Kind::Unknown, Kind::Unknown) => false,
                (Kind::Unknown, _) => held >= WAITING || self.is_upvalue(held),
                (_, Kind::Unknown) => other >= WAITING || self.is_upvalue(other),
                _ => true,
            }
        } else {
            let mark = u64::from(self.work.turn) << 32 | u64::from(held);
            let Tested(last, test) = std::mem::replace(&mut self.work.tested[usize::from(a)], Tested(mark, self.op));
            if last == mark {
                before = test;
            }
            last == mark || held >= WAITING || kind(held) != Kind::Unknown
        };
        if might {
            self.work.suspects.push(Suspect { test: self.op, before });
        }
    }

    /// The next operation tests what this one takes from an upvalue that never
    /// changes, or this is a loop between constants.
    #[cold]
    pub(super) fn suspect(&mut self, test: OpId) {
        self.work.suspects.push(Suspect { test, before: OpId::NONE });
    }

    fn is_upvalue(&self, held: u32) -> bool {
        let maker = self.ir.values.get(held as usize).map(|value| value.definition);
        matches!(maker, Some(Definition::Result(op)) if self.ir.op(op).code == LOP_GETUPVAL)
    }

    /// Whether one of the tests has an answer.
    #[cold]
    pub(super) fn answers(&mut self) -> Asks {
        let suspects = std::mem::take(&mut self.work.suspects);
        let mut seen = std::mem::take(&mut self.work.sources);
        if seen.marks.len() < self.ir.values.len() {
            seen.marks.resize(self.ir.values.len(), 0);
        }
        let mut search = Search { above: Vec::new(), states: FxHashMap::default(), left: SOME + 16 * self.ir.ops.len(), seen };
        let answer = suspects.iter().map(|suspect| self.answer(suspect, &mut search)).find(|&asks| asks != Asks::Nothing);
        (self.work.suspects, self.work.sources) = (suspects, search.seen);
        answer.unwrap_or_default()
    }

    fn answer(&self, &Suspect { test, before }: &Suspect, search: &mut Search) -> Asks {
        let Some(op) = self.ir.ops.get(test.index()) else { return Asks::Nothing };
        let given = &Cell::new(false);
        // A call may have been put back in its place.
        let first = match self.ir.operands(test).first() {
            Some(&first) if JUMPS.has(op.code) || op.code == LOP_FORNPREP => first,
            _ => return Asks::Nothing,
        };
        let mut constants = [None; 3];
        let operands = self.ir.operands(test).iter().zip(&mut constants);
        operands.for_each(|(&value, constant)| *constant = self.constant(value, given, search));
        let asks = match (op.code, &constants[..self.ir.operands(test).len()]) {
            (LOP_FORNPREP, &[Some(Known::Number(first)), Some(Known::Number(limit)), Some(Known::Number(step))]) => {
                step > 0.0 && first > limit || step < 0.0 && first < limit
            }
            (LOP_FORNPREP, _) => false,
            (code, &[one, other]) if TWO.has(code) => match (one, other) {
                (Some(_), Some(_)) => true,
                (Some(Known::Number(_)), None) => self.is_state(self.ir.operands(test)[1], search),
                (None, Some(Known::Number(_))) => self.is_state(first, search),
                _ => false,
            },
            (_, [Some(_)]) => true,
            (LOP_JUMPIF | LOP_JUMPIFNOT, _) if matches!(self.ir.value(first).kind, Kind::Table | Kind::Function) => self.silences(test, true),
            (_, [None]) if matches!(self.ir.value(first).kind, Kind::Table | Kind::Function) => self.silences(test, false),
            (code, [None]) => {
                before.known() && self.is_told(test, before, &mut search.above) || code == LOP_JUMPXEQKN && self.is_state(first, search)
            }
            _ => false,
        };
        match asks {
            true if given.get() => Asks::Given,
            true => Asks::Itself,
            false => Asks::Nothing,
        }
    }

    /// Whether a closure may have stored something else where it is.
    fn is_exposed(&self, value: ValueId) -> bool {
        self.work.exposed.get(value.index()) == Some(&true)
    }

    /// The constant a value is, wherever it comes from. `given`: it may be one
    /// that the function was given.
    fn constant(&self, mut value: ValueId, given: &Cell<bool>, search: &mut Search) -> Option<Known> {
        // Most come from one place.
        loop {
            match self.ir.value(value).definition {
                _ if self.is_exposed(value) => return None,
                Definition::Parameter => return None,
                Definition::Join { .. } => break,
                Definition::Result(op) if self.ir.op(op).code == LOP_MOVE => value = self.ir.operands(op)[0],
                Definition::Result(op) => return self.loaded(op, given),
            }
        }
        let sources = self.sources(value, false, given, search)?;
        if let [constant] = sources.constants[..] { Some(constant) } else { None }
    }

    /// Whether a value is a number that only constants and itself make, and
    /// that goes round a loop.
    fn is_state(&self, value: ValueId, search: &mut Search) -> bool {
        // Most tests of a machine ask the same one.
        if let Some(&known) = search.states.get(&value) {
            return known;
        }
        let is_state = self.sources(value, true, &Cell::new(false), search).is_some_and(|sources| {
            let mut numbers = sources.constants.iter().filter(|known| matches!(known, Known::Number(_)));
            let first = numbers.next();
            sources.round && numbers.any(|other| Some(other) != first)
        });
        search.states.insert(value, is_state);
        is_state
    }

    /// All constants a value can come from; none if it can be something else.
    /// `steps`: what is worked out from a value counts as the value. Without, one
    /// constant is enough.
    fn sources(&self, value: ValueId, steps: bool, given: &Cell<bool>, search: &mut Search) -> Option<Sources> {
        let Search { left, seen: Seen { marks, turn }, .. } = search;
        *turn = turn.wrapping_add(1);
        marks[value.index()] = *turn;
        let (mut open, mut count) = (vec![value], 1);
        let mut sources = Sources { constants: Vec::new(), round: false };
        while let Some(value) = open.pop() {
            if self.is_exposed(value) || count > SOME {
                return None;
            }
            let mut follow = |value: ValueId| {
                if std::mem::replace(&mut marks[value.index()], *turn) != *turn {
                    count += 1;
                    open.push(value);
                }
            };
            match self.ir.value(value).definition {
                Definition::Parameter => return None,
                Definition::Join { block, .. } => {
                    let back = |edge: &EdgeId| self.ir.edges[edge.index()].source >= block;
                    sources.round |= self.ir.entries(block).iter().any(back);
                    let inputs = self.ir.inputs(value);
                    *left = left.checked_sub(inputs.len())?;
                    inputs.iter().for_each(|&input| follow(input));
                }
                Definition::Result(op) => {
                    let code = self.ir.op(op).code;
                    if code == LOP_MOVE || steps && STEPS.has(code) {
                        follow(self.ir.operands(op)[0]);
                        continue;
                    }
                    let known = self.loaded(op, given)?;
                    if !sources.constants.contains(&known) {
                        sources.constants.push(known);
                    }
                    if !steps && sources.constants.len() > 1 {
                        return None;
                    }
                }
            }
        }
        Some(sources)
    }

    /// The constant an operation loads.
    fn loaded(&self, op: OpId, given: &Cell<bool>) -> Option<Known> {
        let word = self.ir.word(op);
        match self.ir.op(op).code {
            LOP_GETUPVAL => {
                let slot = self.slots[usize::from(word.b)];
                let root = slot.root.filter(|root| slot.readonly && !root.shared)?;
                // With optimizations no closure takes a constant, and those that
                // take nothing are one object.
                if self.program.proto(root.home).ops.has(LOP_DUPCLOSURE) {
                    return None;
                }
                let home = self.program.function(root.home);
                let writes = |word: &Word| {
                    let (first, count) = clobbered(*word);
                    first <= root.reg.0 && root.reg.0 < first.saturating_add(count)
                };
                let near = root.pc.index().saturating_sub(NEAR)..root.pc.index();
                let load = near.rev().find(|&pc| writes(&home.instructions[pc]))?;
                // One of two values has a jump to behind it, right above.
                let code = &home.instructions;
                let behind = load + 1 + usize::from(code[load].code.has_aux());
                let over = |pc: usize| match code[pc].code {
                    LOP_LOADB => pc + 1 + usize::from(code[pc].c) == behind && pc != load,
                    code => JUMPS.has(code) && (pc + 1).checked_add_signed(home.instructions[pc].d() as isize) == Some(behind),
                };
                if (load.saturating_sub(NEAR)..load).any(over) {
                    return None;
                }
                let known = loaded(home.instructions[load], &home.constants);
                given.set(known.is_some());
                known
            }
            _ => loaded(word, self.ir.constants),
        }
    }

    /// Whether every way to a test goes through one side of an earlier one that
    /// tells its outcome, and what is on the other side would do something.
    fn is_told(&self, test: OpId, before: OpId, above: &mut Vec<u32>) -> bool {
        let ir = &self.ir;
        if above.is_empty() {
            self.find_above(above);
        }
        let (block, first) = (ir.op(test).block, ir.op(before).block);
        let mut at = block;
        while above[at.index()] != first.0 {
            if at.0 <= first.0 || at.0 == 0 {
                return false;
            }
            at = BlockId(above[at.index()]);
        }
        let &[entry] = ir.entries(at) else { return false };
        let (this, that) = (ir.word(test), ir.word(before));
        let jumps = ir.edges[entry.index()].kind == EdgeKind::Taken;
        let held = jumps == jumps_if_true(that);
        let told = same_question(this, that).then_some(held).or(match (that.code, this.code) {
            // It is that constant, or true.
            (LOP_JUMPXEQKN | LOP_JUMPXEQKS, LOP_JUMPIF | LOP_JUMPIFNOT) if held => Some(true),
            (LOP_JUMPXEQKNIL, LOP_JUMPIF | LOP_JUMPIFNOT) if held => Some(false),
            (LOP_JUMPIF | LOP_JUMPIFNOT, LOP_JUMPXEQKNIL) if held => Some(false),
            (LOP_JUMPXEQKN, LOP_JUMPXEQKN) | (LOP_JUMPXEQKS, LOP_JUMPXEQKS) if held => Some(false),
            (LOP_JUMPXEQKNIL, _) if held => Some(false),
            _ => None,
        });
        told.is_some_and(|holds| self.silences(test, holds))
    }

    /// Whether something that acts never runs if a test always `holds`, or never.
    fn silences(&self, test: OpId, holds: bool) -> bool {
        let ir = &self.ir;
        let never = if holds == jumps_if_true(ir.word(test)) { EdgeKind::Fallthrough } else { EdgeKind::Taken };
        ir.successors(ir.op(test).block).iter().filter(|edge| edge.kind == never).any(|edge| {
            let acts = |op: &Op| matches!(op.effect, Effect::Store | Effect::Call | Effect::WriteUpvalue(_));
            let block = ir.blocks.get(edge.target.index());
            block.is_some_and(|block| block.into.len() == 1 && ir.ops[block.ops.range()].iter().any(acts))
        })
    }

    /// By block: the last one that every way there goes through.
    fn find_above(&self, above: &mut Vec<u32>) {
        let ir = &self.ir;
        for at in 0..ir.blocks.len() as u32 {
            let sources = ir.entries(BlockId(at)).iter().map(|edge| ir.edges[edge.index()].source.0).filter(|&source| source < at);
            let meet = |mut a: u32, mut b: u32| {
                while a != b {
                    if a > b { a = above[a as usize] } else { b = above[b as usize] }
                }
                a
            };
            let block = sources.reduce(meet).unwrap_or(0);
            above.push(block);
        }
    }
}

pub(super) const TWO: Ops = Ops::of(&[LOP_JUMPIFEQ, LOP_JUMPIFNOTEQ, LOP_JUMPIFLT, LOP_JUMPIFNOTLT, LOP_JUMPIFLE, LOP_JUMPIFNOTLE]);
const JUMPS: Ops = Ops::of(&[LOP_JUMP, LOP_JUMPIF, LOP_JUMPIFNOT, LOP_JUMPXEQKNIL, LOP_JUMPXEQKB, LOP_JUMPXEQKN, LOP_JUMPXEQKS]).with(TWO);
const STEPS: Ops = Ops::of(&[LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_MODK, LOP_IDIVK, LOP_ADD, LOP_SUB, LOP_MUL]);

fn loaded(word: Word, constants: &[Constant]) -> Option<Known> {
    let constant = |at: usize| match *constants.get(at)? {
        Constant::Nil => Some(Known::Nil),
        Constant::Boolean(value) => Some(Known::Boolean(value)),
        Constant::Number(value) => Some(Known::Number(value)),
        Constant::String(name) => Some(Known::String(name)),
        _ => None,
    };
    match word.code {
        LOP_LOADNIL => Some(Known::Nil),
        LOP_LOADB => Some(Known::Boolean(word.b != 0)),
        LOP_LOADN => Some(Known::Number(word.d().into())),
        LOP_LOADK => constant(word.d() as usize),
        LOP_LOADKX => constant(word.aux as usize),
        _ => None,
    }
}

/// Whether a test jumps if what it asks is so.
fn jumps_if_true(word: Word) -> bool {
    if matches!(word.code, LOP_JUMPIF | LOP_JUMPIFNOT) { word.code == LOP_JUMPIF } else { word.aux >> 31 == 0 }
}

/// Whether two tests of a value ask the same.
fn same_question(a: Word, b: Word) -> bool {
    let truth = |word: Word| matches!(word.code, LOP_JUMPIF | LOP_JUMPIFNOT);
    truth(a) && truth(b) || a.code == b.code && (a.aux ^ b.aux) << 1 == 0
}
