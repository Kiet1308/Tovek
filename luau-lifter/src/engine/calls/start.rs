//! Which functions are worth a comparison at some place. An operation has a
//! print: what it does and on which constants and variables. The print of an
//! operation of the caller has to be that of one the function can start with,
//! and the prints behind it those the function goes on with. Few places that
//! are no copies have both, so nearly every comparison finds one.
//!
//! This only leaves out what [`Compare`](super::compare::Compare) would find
//! different: where that lets an operation of the function be missing in the
//! caller, [`gone`] says so.

use super::{
    compare::{Key, key, load, operand, operands, plain},
    constant::{Const, Pool},
    side::{Ask, Side},
};
use crate::{
    deserializer::constant::Constant,
    engine::ssa::*,
    op_code::OpCode::*,
};

/// How far behind the first operation to look.
const AHEAD: usize = 8;
/// How many operations of a function to look at for that.
const LOOKS: usize = 256;

/// One number for each different thing. Two may share one by chance: then they
/// are compared.
fn mix(seed: u64, with: u64) -> u64 {
    let mixed = (seed.rotate_left(23) ^ with).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    mixed ^ mixed >> 32
}

fn of_key(key: Key) -> u64 {
    let [a, b, c] = key.detail.map(u64::from);
    mix(mix(u64::from(key.code) | u64::from(key.small) << 8 | a << 32, b), c)
}

fn of_constant(constant: Const<'_>) -> u64 {
    let (tag, value) = match constant {
        Const::Nil => (1, 0),
        Const::Boolean(value) => (2, u64::from(value)),
        Const::Number(bits) => (3, bits),
        Const::String(id) => (4, u64::from(id)),
        Const::Integer(value) => (5, value as u64),
        Const::Other(_) => (6, 0),
    };
    mix(tag, value)
}

/// What a variable is, for [`prints`] of what reads or writes an upvalue.
pub(super) fn mark(parts: [u32; 4]) -> u64 {
    parts.iter().fold(7, |mark, &part| mix(mark, u64::from(part)))
}

/// The constant an operand is, wherever the compiler put it.
fn constant<'a>(side: &Side<'a>, id: OpId, index: usize) -> Option<Const<'a>> {
    match operand(side, id, index) {
        Err(constant) => Some(constant),
        Ok(value) => {
            let held = side.read(value, side.before(id));
            if held.epoch == 0 { load(side, held.value) } else { None }
        }
    }
}

/// For a constant an operation has not.
const LACKS: u64 = u64::MAX;

/// The prints of an operation: without its constants, and with either of the
/// first two. A copy of an operation that has constants has them too, and may
/// have more. `marks`: by upvalue.
pub(super) fn prints(side: &Side<'_>, id: OpId, marks: &[u64]) -> [u64; 3] {
    let op = side.ir.op(id);
    let key = key(side, id);
    match op.code {
        LOP_GETUPVAL | LOP_SETUPVAL => {
            let slot = usize::from(Word::from(side.ir.word(id)).b);
            return [mix(of_key(key), marks[slot]), LACKS, LACKS];
        }
        // What is written into a text may come from it as well.
        LOP_NAMECALL if formats(side, id) => return [of_key(Key { detail: [key.detail[0], 0, 0], ..key }), LACKS, LACKS],
        LOP_NAMECALL | LOP_NEWCLOSURE | LOP_DUPCLOSURE => return [of_key(key), LACKS, LACKS],
        _ if matches!(op.form, Form::Restored(_)) => return [of_key(key), LACKS, LACKS],
        _ => {}
    }
    let bare = of_key(key);
    let mut prints = [bare, LACKS, LACKS];
    let either = side.question(id).is_some_and(|question| question.asks == Ask::Equal);
    for index in 0..operands(side, id).min(2) {
        if let Some(constant) = constant(side, id, index) {
            // `==` has them in either order.
            prints[2 - index] = mix(mix(bare, if either { 1 } else { index as u64 }), of_constant(constant));
        }
    }
    prints
}

/// The one a copy of it has among its own.
fn wanted(prints: [u64; 3]) -> u64 {
    let [bare, second, first] = prints;
    [second, first, bare].into_iter().find(|&print| print != LACKS).expect("a print")
}

fn formats(side: &Side<'_>, id: OpId) -> bool {
    matches!(side.constant(id), Some(&Constant::String(name)) if side.text(name) == Some(b"format"))
}

/// Which of the places a function can be copied to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Within {
    Any,
    /// The function that makes it: the variables that it shares with it are
    /// registers there.
    Home,
    /// Those further in.
    Inner,
}

/// An operation a copy of a function can start with.
#[derive(Clone, Copy)]
pub(super) struct Start {
    pub line: u32,
    pub print: u64,
    pub helper: ProtoId,
    pub op: OpId,
    /// Loops that start before it.
    pub loops: u32,
    pub within: Within,
}

impl Start {
    /// Of a function the compiler did as a whole: only moves are left.
    pub fn bare(line: u32, helper: ProtoId) -> Self {
        Self { line, print: 0, helper, op: OpId(0), loops: 0, within: Within::Any }
    }

    pub fn is_bare(&self) -> bool {
        self.print == 0
    }
}

/// How the function goes on behind each of its operations.
pub(super) struct Shape {
    /// The parameters it writes itself.
    pub written: u64,
    /// By operation.
    prints: Vec<u64>,
    gone: Vec<Gone>,
}

/// Whether the caller may lack an operation of the function.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gone {
    Never,
    Maybe,
    /// In the function around it, and only there: a register is the variable.
    AtHome,
    /// It only moves values.
    Always,
}

/// What the compiler may know of a value: that it is a constant, and that it is
/// one because an argument is.
const FIXED: u8 = 1;
const GIVEN: u8 = 2;

impl Shape {
    /// `own`: by upvalue, whether it is a variable of the function that makes
    /// this one.
    pub fn new(side: &Side<'_>, marks: &[u64], own: &[bool]) -> Self {
        let ir = &side.ir;
        let count = ir.ops.len();
        let mut this = Self { written: written(ir), prints: vec![0; count], gone: vec![Gone::Always; count] };
        let mut known = vec![0; ir.values.len()];
        for at in 0..ir.parameters {
            known[usize::from(at)] = if this.written >> at & 1 == 0 { FIXED | GIVEN } else { FIXED };
        }
        known[ir.joins as usize..].fill(FIXED | GIVEN);
        let templates = ir.ops.iter().any(|op| op.code == LOP_DUPTABLE);
        let mut unrolled = false;
        for id in (0..count as u32).map(OpId) {
            let op = ir.op(id);
            // What nothing leads to reads nothing.
            if !ir.block(op.block).live {
                continue;
            }
            if side.alone(id) {
                if matches!(op.code, LOP_LOADK | LOP_LOADB | LOP_LOADN | LOP_LOADNIL) {
                    known[op.writes.range()].fill(FIXED);
                } else {
                    known[op.writes.range()].fill(FIXED | GIVEN);
                }
                continue;
            }
            this.prints[id.index()] = wanted(prints(side, id, marks));
            let of = |index: usize| match operand(side, id, index) {
                Err(_) => FIXED,
                Ok(value) => match side.read(value, side.before(id)) {
                    held if held.epoch == 0 => known[held.value.index()],
                    _ => FIXED | GIVEN,
                },
            };
            // An operation on constants, of which one is an argument.
            let known_from = |from: usize| {
                let all = (from..operands(side, id)).map(of);
                all.fold((FIXED, 0), |(each, some), known| (each & known, some | known)) == (FIXED, FIXED | GIVEN)
            };
            let maybe = match plain(op.code) {
                _ if matches!(op.form, Form::Restored(_)) => false,
                LOP_GETUPVAL | LOP_SETUPVAL => {
                    let slot = usize::from(Word::from(ir.word(id)).b);
                    this.gone[id.index()] = if own.get(slot) == Some(&true) { Gone::AtHome } else { Gone::Never };
                    known[op.writes.range()].fill(FIXED | GIVEN);
                    continue;
                }
                LOP_AND | LOP_OR | LOP_NOT | LOP_JUMPIF | LOP_JUMPIFNOT => of(0) & GIVEN != 0,
                LOP_NAMECALL => formats(side, id),
                LOP_SETTABLE => templates,
                LOP_FORNPREP => {
                    let maybe = (0..3).all(|index| of(index) & FIXED != 0);
                    unrolled |= maybe;
                    maybe
                }
                LOP_FORNLOOP => unrolled,
                // The arguments stand behind it.
                LOP_GETIMPORT => op.builtin.is_some_and(Pool::folds),
                LOP_CALL => op.builtin.is_some_and(Pool::folds) && known_from(1),
                LOP_GETTABLE => of(0) & GIVEN != 0 && of(1) & FIXED != 0 && constant(side, id, 1).is_none_or(|key| {
                    matches!(key, Const::String(name) if side.text(name as usize + 1).is_some_and(|name| name.len() == 1))
                }),
                LOP_MINUS | LOP_LENGTH | LOP_CONCAT | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW
                | LOP_IDIV => known_from(0),
                _ => side.question(id).is_some() && known_from(0),
            };
            this.gone[id.index()] = if maybe { Gone::Maybe } else { Gone::Never };
            known[op.writes.range()].fill(if maybe { FIXED | GIVEN } else { 0 });
        }
        this
    }

    /// The operations a copy can start with, whatever its arguments are: those
    /// behind others that may leave nothing.
    pub fn starts(&self, side: &Side<'_>, helper: ProtoId) -> Vec<Start> {
        let ir = &side.ir;
        let mut starts = Vec::new();
        // By operation: not seen, seen from ways through the function around
        // it alone, or from others.
        let mut seen = vec![0; ir.ops.len()];
        let mut todo = vec![(OpId(0), 0, Within::Any)];
        let mut budget = 256;
        while let Some((op, loops, mut within)) = todo.pop() {
            budget -= 1;
            if budget == 0 {
                break;
            }
            let ways = if within == Within::Home { 1 } else { 2 };
            if seen[op.index()] >= ways {
                continue;
            }
            seen[op.index()] = ways;
            let gone = self.gone[op.index()];
            if gone != Gone::Always {
                if ir.op(op).code == LOP_RETURN {
                    continue;
                }
                let start = Start { line: ir.line(op), print: self.prints[op.index()], helper, op, loops, within };
                match gone {
                    Gone::Never => {
                        starts.push(start);
                        continue;
                    }
                    Gone::AtHome => {
                        if within == Within::Any {
                            starts.push(Start { within: Within::Inner, ..start });
                        }
                        within = Within::Home;
                    }
                    _ => starts.push(start),
                }
            }
            let block = ir.block(ir.op(op).block);
            if op.0 + 1 < block.ops.end {
                todo.push((OpId(op.0 + 1), loops, within));
                continue;
            }
            // A loop the compiler wrote out has a first round.
            let numeric = ir.op(op).code == LOP_FORNPREP;
            for edge in block.out.range().skip(usize::from(numeric)) {
                let target = ir.edges[edge].target;
                let begins = !numeric && ir.entries(target).iter().any(|&edge| ir.edges[edge.index()].source >= target);
                todo.push((side.enter(EdgeId(edge as u32)), loops + u32::from(begins), within));
            }
        }
        starts
    }

    /// Whether nothing may be left of a copy but moves.
    pub fn vanishes(&self, ir: &Ir<'_>) -> bool {
        self.gone.iter().zip(&ir.ops).all(|(&gone, op)| gone != Gone::Never || op.code == LOP_RETURN)
    }

    /// Whether the function can go on from one of its operations as the caller
    /// does: `places` has the operations there, from the one that is as this.
    pub fn goes_on(&self, side: &Side<'_>, from: OpId, home: bool, places: &[Place], walk: &mut Walk) -> bool {
        walk.looks = LOOKS;
        walk.path.clear();
        walk.todo.clear();
        walk.bound.clear();
        self.fits(side, from, places, walk) && {
            walk.path.push(from);
            self.step(side, home, places, walk)
        }
    }

    fn step(&self, side: &Side<'_>, home: bool, places: &[Place], walk: &mut Walk) -> bool {
        let ir = &side.ir;
        // Whether there are any.
        let ways = |op: OpId, todo: &mut Vec<OpId>| {
            let block = ir.block(ir.op(op).block);
            if op.0 + 1 < block.ops.end {
                todo.push(OpId(op.0 + 1));
                return true;
            }
            todo.extend(block.out.range().map(|edge| side.enter(EdgeId(edge as u32))));
            !block.out.is_empty()
        };
        let Some(theirs) = places.get(walk.path.len()) else { return true };
        let (waiting, bound) = (walk.todo.len(), walk.bound.len());
        if !ways(walk.path[walk.path.len() - 1], &mut walk.todo) {
            return true;
        }
        while walk.todo.len() > waiting {
            let op = walk.todo.pop().expect("one waits");
            let Some(looks) = walk.looks.checked_sub(1) else { return true };
            walk.looks = looks;
            let (stays, goes) = match self.gone[op.index()] {
                // The rest is code of the caller alone.
                Gone::Never if ir.op(op).code == LOP_RETURN => return true,
                Gone::Never => (true, false),
                Gone::Maybe => (true, true),
                Gone::AtHome => (!home, home),
                Gone::Always => (false, true),
            };
            if stays && theirs.prints.contains(&self.prints[op.index()]) {
                if self.fits(side, op, places, walk) {
                    walk.path.push(op);
                    if self.step(side, home, places, walk) {
                        return true;
                    }
                    walk.path.pop();
                }
                walk.bound.truncate(bound);
            }
            if goes && !ways(op, &mut walk.todo) {
                return true;
            }
        }
        false
    }

    /// Whether the operands of the next operation come from where those of the
    /// caller do: from the same earlier one, or from before the copy.
    fn fits(&self, side: &Side<'_>, op: OpId, places: &[Place], walk: &mut Walk) -> bool {
        let theirs = &places[walk.path.len()];
        // The compiler puts the constant of `==` last.
        let orders: &[[usize; 2]] = match side.question(op) {
            Some(question) if question.asks == Ask::Equal => &[[0, 1], [1, 0]],
            _ => &[[0, 1]],
        };
        let bound = walk.bound.len();
        orders.iter().any(|order| {
            walk.bound.truncate(bound);
            (0..operands(side, op).min(OPERANDS)).all(|index| {
                let of = theirs.operands[order.get(index).copied().unwrap_or(index)];
                let Ok(value) = operand(side, op, index) else { return true };
                let held = side.read(value, side.before(op));
                if held.epoch != 0 || of == Operand::Any {
                    return true;
                }
                match side.ir.value(held.value).definition {
                    Definition::Parameter => {
                        let earlier = walk.bound.iter().find(|bound| bound.0 == held.value);
                        let same = earlier.is_none_or(|bound| bound.1 == of);
                        walk.bound.push((held.value, of));
                        same && of != Operand::Within
                    }
                    Definition::Result(maker) if self.gone[maker.index()] == Gone::Never => {
                        let Some(at) = walk.path.iter().rposition(|&op| op == maker) else { return true };
                        let result = held.value.0 - side.ir.op(maker).writes.start;
                        of == Operand::Result(at as u32, result)
                    }
                    _ => true,
                }
            })
        })
    }
}

/// How many operands to look at.
const OPERANDS: usize = 3;

/// An operation of the caller, and where its operands come from.
pub(super) struct Place {
    prints: [u64; 3],
    operands: [Operand; OPERANDS],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operand {
    Any,
    Constant,
    /// Made before.
    Before(ValueId),
    /// Of the operation at an index into the places.
    Result(u32, u32),
    /// Made since, by something else.
    Within,
}

/// Storage of [`Shape::goes_on`].
#[derive(Default)]
pub(super) struct Walk {
    /// The operations of the function so far, one for each place.
    path: Vec<OpId>,
    todo: Vec<OpId>,
    /// Arguments that were seen.
    bound: Vec<(ValueId, Operand)>,
    looks: usize,
}

/// How copies can start: by line, or by print where lines tell nothing.
pub(super) struct Starts {
    lines: bool,
    pub all: Vec<Start>,
    /// By start: the next one with the same line or print.
    next: Vec<u32>,
    /// Of those the first and the last, found by hash. A power of two, more
    /// than half of it free.
    table: Vec<(u64, u32, u32)>,
    used: usize,
}

const NONE: u32 = u32::MAX;

impl Starts {
    pub fn new(lines: bool) -> Self {
        Self { lines, all: Vec::new(), next: Vec::new(), table: Vec::new(), used: 0 }
    }

    pub fn add(&mut self, starts: impl IntoIterator<Item = Start>) {
        for start in starts {
            if self.used * 2 >= self.table.len() {
                self.grow();
            }
            let id = self.all.len() as u32;
            let key = if self.lines { u64::from(start.line) } else { start.print };
            self.all.push(start);
            self.next.push(NONE);
            let at = self.slot(key);
            let (of, first, last) = &mut self.table[at];
            if *first == NONE {
                (*of, *first) = (key, id);
                self.used += 1;
            } else {
                self.next[*last as usize] = id;
            }
            *last = id;
        }
    }

    fn grow(&mut self) {
        let size = (self.table.len() * 2).max(64);
        for old in std::mem::replace(&mut self.table, vec![(0, NONE, NONE); size]) {
            if old.1 != NONE {
                let at = self.slot(old.0);
                self.table[at] = old;
            }
        }
    }

    /// Where a key is, or would be.
    fn slot(&self, key: u64) -> usize {
        let last = self.table.len() - 1;
        let mut at = mix(0, key) as usize & last;
        while self.table[at].1 != NONE && self.table[at].0 != key {
            at = at + 1 & last;
        }
        at
    }

    fn first(&self, key: u64) -> u32 {
        if self.table.is_empty() { NONE } else { self.table[self.slot(key)].1 }
    }

    fn chain(&self, first: u32) -> impl Iterator<Item = &Start> {
        let some = |at: u32| (at != NONE).then_some(at);
        std::iter::successors(some(first), move |&at| some(self.next[at as usize])).map(|at| &self.all[at as usize])
    }

    pub fn on_line(&self, line: u32) -> impl Iterator<Item = &Start> {
        self.chain(if self.lines { self.first(u64::from(line)) } else { NONE })
    }

    /// Those an operation with these prints may be the first of, in the order
    /// they were added.
    pub fn at(&self, line: u32, prints: [u64; 3]) -> impl Iterator<Item = &Start> {
        let mut heads = [NONE; 3];
        if self.lines {
            heads[0] = self.first(u64::from(line));
        } else {
            for (head, print) in heads.iter_mut().zip(prints).filter(|(_, print)| *print != LACKS) {
                *head = self.first(print);
            }
        }
        std::iter::from_fn(move || {
            loop {
                let head = heads.iter_mut().min().expect("three");
                let start = self.all.get(*head as usize)?;
                *head = self.next[*head as usize];
                if !self.lines || prints.contains(&start.print) {
                    return Some(start);
                }
            }
        })
    }
}

fn written(ir: &Ir<'_>) -> u64 {
    let parameters = ir.parameters;
    ir.values[usize::from(parameters)..].iter().fold(0, |written, value| {
        if value.reg.0 < parameters { written | 1 << value.reg.0 } else { written }
    })
}

/// What the caller does from an operation on: that one and those behind it,
/// over what only moves values, as long as there is one way.
pub(super) fn places(side: &Side<'_>, first: OpId, marks: &[u64], into: &mut Vec<Place>) {
    into.clear();
    let ir = &side.ir;
    let mut ops = [first; AHEAD];
    let mut op = first;
    for at in 0..AHEAD {
        // What a function captures is no operand of the one it is in where
        // it was compiled alone, but may be in a copy.
        let varies = matches!(ir.op(op).form, Form::Restored(_)) || ir.op(op).closure.known() || formats(side, op);
        let of = |index: usize| {
            if varies || index >= operands(side, op) {
                return Operand::Any;
            }
            let Ok(value) = operand(side, op, index) else { return Operand::Constant };
            let held = side.read(value, side.before(op));
            if held.epoch != 0 {
                return Operand::Any;
            }
            if load(side, held.value).is_some() {
                return Operand::Constant;
            }
            match ir.value(held.value).definition {
                Definition::Result(maker) if maker >= first => match ops[..at].iter().rposition(|&op| op == maker) {
                    Some(place) => Operand::Result(place as u32, held.value.0 - ir.op(maker).writes.start),
                    None => Operand::Within,
                },
                Definition::Join { block, .. } if ir.block(block).ops.start > first.0 => Operand::Within,
                _ => Operand::Before(held.value),
            }
        };
        into.push(Place { prints: prints(side, op, marks), operands: [of(0), of(1), of(2)] });
        ops[at] = op;
        let Some(next) = behind(side, op) else { return };
        op = next;
    }
}

/// The operation behind one, over what only moves values, if there is one way.
fn behind(side: &Side<'_>, mut op: OpId) -> Option<OpId> {
    for _ in 0..LOOKS {
        let block = side.ir.block(side.ir.op(op).block);
        if op.0 + 1 == block.ops.end && block.out.len() != 1 {
            return None;
        }
        (op, _) = side.follow(op)?;
        if !side.alone(op) {
            return Some(op);
        }
    }
    None
}
