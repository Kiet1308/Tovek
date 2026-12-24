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
    each_line,
    compare::{Key, callee, either, key, load, operand, operands, plain},
    constant::{Const, Pool},
    side::{Ask, At, Side},
};
use std::cell::{Cell, OnceCell};
use crate::{
    deserializer::{constant::Constant, function::Function},
    engine::ssa::*,
    op_code::OpCode::{self, *},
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

/// By upvalue of a function: the number of the variable, and the function in it
/// as [`Functions`](super::compare::Functions) has it.
type Upvalues<'x> = (Marks<'x>, &'x [Option<(ProtoId, Pc)>]);
/// Asked for only if an operation reads or writes an upvalue: they take a look
/// at all functions around.
type Marks<'x> = &'x dyn Fn() -> &'x [u64];

/// What a function does, down to its constants and variables. `marks`: as for
/// [`prints`].
pub(super) fn likeness(function: &Function, marks: &[u64]) -> u64 {
    let of = |all: u64, constant: &Constant| match constant {
        Constant::Import(path) => mix(mix(all, 7), *path as u64),
        Constant::Closure(child) => mix(mix(all, 8), *child as u64),
        Constant::Table(keys) => keys.iter().fold(mix(all, 9), |all, &key| mix(all, key as u64)),
        Constant::TableWithConstants(pairs) => {
            pairs.iter().fold(mix(all, 10), |all, &(key, value)| mix(mix(all, key as u64), value as u64))
        }
        Constant::Vector(x, y, z, w) => [x, y, z, w].iter().fold(mix(all, 11), |all, part| mix(all, part.to_bits().into())),
        Constant::VectorD(x, y, z, w) => [x, y, z, w].iter().fold(mix(all, 12), |all, part| mix(all, part.to_bits())),
        scalar => mix(all, of_constant(Pool::constant(scalar))),
    };
    let mut all = mix(function.instructions.len() as u64, u64::from(function.num_parameters));
    for &word in &function.instructions {
        let Word { code, a, b, c, aux } = word;
        all = mix(all, u64::from(u32::from_le_bytes([code as u8, a, b, c])) << 32 | u64::from(aux));
    }
    all = function.constants.iter().fold(all, of);
    all = function.functions.iter().fold(all, |all, &child| mix(all, child as u64));
    marks.iter().fold(all, |all, &mark| mix(all, mark))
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
/// Of a call of any function of the chunk.
const CALL: u64 = u64::MAX - 1;

/// The prints of an operation: without its constants, and with either of the
/// first two. A copy of an operation that has constants has them too, and may
/// have more. `marks`: by upvalue.
pub(super) fn prints(side: &Side<'_>, id: OpId, marks: Marks<'_>) -> [u64; 3] {
    let op = side.ir.op(id);
    let key = key(side, id);
    match op.code {
        LOP_GETUPVAL | LOP_SETUPVAL => {
            let slot = usize::from(side.ir.word(id).b);
            return [mix(of_key(key), marks()[slot]), LACKS, LACKS];
        }
        // What is written into a text may come from it as well.
        LOP_NAMECALL if formats(side, id) => return [of_key(Key { detail: [key.detail[0], 0, 0], ..key }), LACKS, LACKS],
        // The keys are the same; which of them have a constant may differ.
        LOP_DUPTABLE => {
            let name = |key: usize| side.ir.constants.get(key).map_or(0, |key| of_constant(Pool::constant(key)));
            let print = match side.constant(id) {
                Some(Constant::Table(keys)) => keys.iter().fold(of_key(key), |print, &key| mix(print, name(key))),
                Some(Constant::TableWithConstants(pairs)) => {
                    pairs.iter().fold(of_key(key), |print, &(key, _)| mix(print, name(key)))
                }
                _ => of_key(key),
            };
            return [print, LACKS, LACKS];
        }
        LOP_NAMECALL | LOP_NEWCLOSURE | LOP_DUPCLOSURE => return [of_key(key), LACKS, LACKS],
        // What it calls may be copied in the function, or called there.
        _ if matches!(op.form, Form::Restored(_)) => return [of_key(key), LACKS, CALL],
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

/// One of 64 for a print.
fn bit(print: u64) -> u64 {
    1 << (print >> 58)
}

/// The prints of the operation behind one, as [`Start::next`].
pub(super) fn next(side: &Side<'_>, op: OpId, (marks, functions): Upvalues<'_>, all: &mut Prints) -> u64 {
    if callee(side, op, functions).is_some() {
        return u64::MAX;
    }
    behind(side, op, functions).map_or(u64::MAX, |next| {
        all.of(side, next, marks).into_iter().filter(|&print| print != LACKS).fold(0, |bits, print| bits | bit(print))
    })
}

/// Which of them a copy of the operation has among its own.
fn print(side: &Side<'_>, id: OpId, marks: Marks<'_>) -> u64 {
    let prints = prints(side, id, marks);
    if matches!(side.ir.op(id).form, Form::Restored(_)) { prints[0] } else { wanted(prints) }
}

/// The one a copy of it has among its own.
fn wanted(prints: [u64; 3]) -> u64 {
    let [bare, second, first] = prints;
    [second, first, bare].into_iter().find(|&print| print != LACKS).expect("a print")
}

/// Whether the key an operation reads may be `X`, `Y` or `Z`.
fn may_be_axis(side: &Side<'_>, id: OpId) -> bool {
    match (constant(side, id, 1), operand(side, id, 1)) {
        (Some(Const::String(name)), _) => side.text(name as usize + 1).is_some_and(|name| name.len() == 1),
        (Some(_), _) | (None, Err(_)) => false,
        (None, Ok(value)) => side.ir.maker(side.read(value, side.before(id)).value).is_none_or(|maker| {
            let numbers = [LOP_FORNPREP, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_IDIV, LOP_MOD, LOP_POW, LOP_MINUS, LOP_LENGTH];
            !numbers.contains(&plain(side.ir.op(maker).code))
        }),
    }
}

/// Whether an operation only makes what is returned: the compiler leaves it out
/// where the caller takes no result.
fn unwanted(side: &Side<'_>, id: OpId) -> bool {
    let ir = &side.ir;
    let op = ir.op(id);
    matches!(op.code, LOP_GETUPVAL | LOP_GETGLOBAL | LOP_NEWCLOSURE | LOP_DUPCLOSURE | LOP_GETIMPORT) && op.writes.len() == 1 && {
        let value = ir.value(ValueId(op.writes.start));
        value.reads == 1 && value.joined == 0 && ir.op(value.reader).code == LOP_RETURN
    }
}

fn formats(side: &Side<'_>, id: OpId) -> bool {
    matches!(side.constant(id), Some(&Constant::String(name)) if side.text(name) == Some(b"format"))
}

/// What has to be so where an operation of the function is missing.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Needs {
    /// Parameters that are constants.
    pub constants: u64,
    /// One of them a vector.
    pub vectors: bool,
    /// The caller is the function that makes it: the variables that it shares
    /// with that one are registers there.
    pub home: bool,
}

impl Needs {
    fn either(self, other: Self) -> Self {
        Self {
            constants: self.constants & other.constants,
            vectors: self.vectors & other.vectors,
            home: self.home & other.home,
        }
    }
}

/// What an operation does whatever word says it, as a number below 256.
fn class(op: &Op) -> u8 {
    let code = match op.code {
        _ if matches!(op.form, Form::Restored(_)) => LOP_CALLFB,
        LOP_JUMPIFNOT => LOP_JUMPIF,
        LOP_JUMPIFNOTEQ | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => LOP_JUMPIFEQ,
        LOP_JUMPIFNOTLT => LOP_JUMPIFLT,
        LOP_JUMPIFNOTLE => LOP_JUMPIFLE,
        LOP_DUPCLOSURE => LOP_NEWCLOSURE,
        code => plain(code),
    };
    code as u8
}

/// An operation a copy of a function can start with.
#[derive(Clone)]
pub(super) struct Start {
    pub line: u32,
    pub print: u64,
    pub helper: ProtoId,
    pub op: OpId,
    /// Loops that start before it.
    pub loops: u32,
    pub needs: Needs,
    /// What may come next, by [`bit`] of its print; all bits if anything may.
    pub next: u64,
    /// What every copy has behind it, once somebody asks. Here, so that nobody
    /// looks at the function itself where something lacks.
    pub sure: OnceCell<[Far; SURE]>,
    /// It reads or writes a register in the function around the helper.
    pub inner: bool,
    pub only: Only,
    class: u8,
}

/// Where alone such code is a copy, if somebody may have written it twice.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Only {
    No,
    /// Between the items of a list, where no statement can stand.
    Items,
    /// See [`Side::fills_shared`].
    Shared,
}

impl Start {
    /// Of a function the compiler did as a whole: only moves are left.
    pub fn bare(line: u32, helper: ProtoId) -> Self {
        Self {
            line,
            print: 0,
            helper,
            op: OpId(0),
            loops: 0,
            needs: Needs::default(),
            next: u64::MAX,
            sure: OnceCell::new(),
            inner: false,
            only: Only::No,
            class: LOP_NOP as u8,
        }
    }

    pub fn is_bare(&self) -> bool {
        self.print == 0
    }
}

/// How the function goes on behind each of its operations.
pub(super) struct Shape {
    /// The parameters it writes itself.
    pub written: u64,
    /// By operation, once somebody asks how it goes on.
    prints: OnceCell<Vec<u64>>,
    /// What every copy has, once somebody asks.
    sure: OnceCell<Sure>,
    gone: Vec<Gone>,
    /// By upvalue, if it is a variable of the function around this one: what it
    /// holds there.
    own: Vec<Option<Operand>>,
    /// The compiler may have written a loop out.
    unrolled: bool,
}

/// Whether the caller may lack an operation of the function.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gone {
    Never,
    Maybe,
    /// In the function around it, and only there: a register is the variable.
    AtHome,
    /// It loads a function only to call it: where that was copied nothing does.
    Called,
    /// It only moves values.
    Always,
}

/// The operations that are there wherever control gets to them, the telling ones
/// first.
#[derive(Default)]
struct Sure {
    ops: Vec<Stays>,
    /// By block: a bit for each that control gets to from there, whatever the
    /// compiler did. Empty if there are too many.
    blocks: Vec<u64>,
}

struct Stays {
    print: u64,
    op: OpId,
    block: u32,
    /// How many operations of the caller may stand above it.
    above: u32,
}

/// So many of them tell enough.
const SURE: usize = 3;
/// The print of such an operation, or 0, and how many others stand above it at
/// most from where the copy starts.
pub(super) type Far = (u64, u32);
/// So many operations a function the compiler copied has at most, and a loop it
/// wrote out. The caller has a few more loads than the function.
const COPY: u32 = 256;
const LOOP: u32 = 4096;
const SURPLUS: u32 = 8;

/// What the compiler may know of a value: that it is a constant, and that it is
/// one because an argument is.
const FIXED: u8 = 1;
const GIVEN: u8 = 2;

impl Shape {
    pub fn new(side: &Side<'_>, functions: &[Option<(ProtoId, Pc)>], own: Vec<Option<Operand>>) -> Self {
        let ir = &side.ir;
        let count = ir.ops.len();
        let mut this =
            Self { written: written(ir), prints: OnceCell::new(), sure: OnceCell::new(), gone: vec![Gone::Always; count], own, unrolled: false };
        let mut known = vec![0; ir.values.len()];
        for at in 0..ir.parameters {
            known[usize::from(at)] = if this.written >> at & 1 == 0 { FIXED | GIVEN } else { FIXED };
        }
        known[ir.joins as usize..].fill(FIXED | GIVEN);
        let templates = ir.ops.iter().any(|op| op.code == LOP_DUPTABLE);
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
                _ if unwanted(side, id) => true,
                LOP_GETUPVAL | LOP_SETUPVAL => {
                    let slot = usize::from(ir.word(id).b);
                    this.gone[id.index()] = match this.own.get(slot) {
                        _ if callee(side, id, functions).is_some() => Gone::Called,
                        Some(Some(_)) => Gone::AtHome,
                        _ if unwanted(side, id) => Gone::Maybe,
                        _ => Gone::Never,
                    };
                    known[op.writes.range()].fill(FIXED | GIVEN);
                    continue;
                }
                LOP_AND | LOP_OR | LOP_NOT | LOP_JUMPIF | LOP_JUMPIFNOT => of(0) & GIVEN != 0,
                LOP_NAMECALL => formats(side, id),
                LOP_SETTABLE => templates,
                LOP_FORNPREP => {
                    let maybe = (0..3).all(|index| of(index) & FIXED != 0);
                    this.unrolled |= maybe;
                    maybe
                }
                LOP_FORNLOOP => this.unrolled,
                // The arguments stand behind it.
                LOP_GETIMPORT => op.builtin.is_some_and(Pool::folds),
                LOP_CALL => op.builtin.is_some_and(Pool::folds) && known_from(1),
                LOP_GETTABLE => of(0) & GIVEN != 0 && of(1) & FIXED != 0 && may_be_axis(side, id),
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
    /// `ahead`: whether to tell what comes next.
    pub fn starts(&self, side: &Side<'_>, marks: Marks<'_>, helper: ProtoId, ahead: bool) -> Vec<Start> {
        let ir = &side.ir;
        let mut starts = Vec::new();
        // By operation: what all ways to it so far need, and the start it is.
        let mut seen: Vec<Option<(Needs, usize)>> = vec![None; ir.ops.len()];
        let mut todo = vec![(OpId(0), 0, Needs::default())];
        // Whether nothing is left of it with some arguments.
        let mut bare = false;
        let mut budget = 256;
        while let Some((op, loops, mut needs)) = todo.pop() {
            budget -= 1;
            if budget == 0 {
                // Where other ways lead is not known.
                starts.iter_mut().for_each(|start: &mut Start| start.needs = Needs::default());
                break;
            }
            let first = seen[op.index()].is_none();
            let (known, start) = seen[op.index()].get_or_insert((needs, starts.len()));
            needs = needs.either(*known);
            if !first && needs == *known {
                continue;
            }
            *known = needs;
            let gone = self.gone[op.index()];
            if gone != Gone::Always {
                if ir.op(op).code == LOP_RETURN {
                    bare = true;
                    continue;
                }
                let (line, print, inner) = (ir.recorded(op), print(side, op, marks), gone == Gone::AtHome);
                // What the caller may have instead.
                let other = if calls_other(side, op) {
                    Some((CALL, LOP_CALLFB, needs))
                } else {
                    either(side, op).map(|either| (of_plain(either.code), either.code, Needs { home: true, ..needs }))
                };
                if first {
                    let next = if ahead && gone != Gone::Called { self.next(side, marks, op) } else { u64::MAX };
                    let class = class(ir.op(op));
                    let start = Start { print, op, loops, needs, next, inner, class, ..Start::bare(line, helper) };
                    starts.push(start.clone());
                    starts.extend(other.map(|(print, code, needs)| {
                        let next = if print == CALL { next } else { u64::MAX };
                        Start { print, class: code as u8, needs, next, ..start }
                    }));
                } else {
                    starts[*start].needs = needs;
                    if let Some((.., needs)) = other {
                        starts[*start + 1].needs = needs;
                    }
                }
                match gone {
                    Gone::Never => continue,
                    Gone::AtHome => needs.home = true,
                    Gone::Called | Gone::Always => {}
                    Gone::Maybe => {
                        for index in relied(side, op) {
                            if let Source::Parameter(value) = source(side, op, index) {
                                needs.constants |= 1 << value.0;
                            }
                        }
                        needs.vectors |= plain(ir.op(op).code) == LOP_GETTABLE;
                    }
                }
            }
            let block = ir.block(ir.op(op).block);
            if op.0 + 1 < block.ops.end {
                todo.push((OpId(op.0 + 1), loops, needs));
                continue;
            }
            // A loop the compiler wrote out has a first round.
            let numeric = ir.op(op).code == LOP_FORNPREP;
            for edge in block.out.range().skip(usize::from(numeric)) {
                let target = ir.edges[edge].target;
                let begins = !numeric && ir.entries(target).iter().any(|&edge| ir.edges[edge.index()].source >= target);
                todo.push((side.enter(EdgeId(edge as u32)), loops + u32::from(begins), needs));
            }
        }
        if bare {
            each_line(ir.lines, |line| starts.push(Start::bare(line, helper)));
        }
        starts
    }

    /// What may come behind an operation, as [`Start::next`].
    fn next(&self, side: &Side<'_>, marks: Marks<'_>, from: OpId) -> u64 {
        let ir = &side.ir;
        let mut bits = 0;
        let mut todo = [from; 8];
        let mut left = 1;
        for _ in 0..32 {
            if left == 0 {
                return if bits == 0 { u64::MAX } else { bits };
            }
            left -= 1;
            let op = todo[left];
            let block = ir.block(ir.op(op).block);
            let next = OpId(op.0 + 1);
            let last = next.0 == block.ops.end;
            let ways = if last { block.out.range() } else { 0..1 };
            for way in ways {
                let next = if last { side.enter(EdgeId(way as u32)) } else { next };
                let gone = self.gone[next.index()];
                if gone != Gone::Always {
                    if ir.op(next).code == LOP_RETURN || matches!(ir.op(next).form, Form::Restored(_)) {
                        return u64::MAX;
                    }
                    bits |= bit(print(side, next, marks));
                    bits |= if calls_other(side, next) { bit(CALL) } else { 0 };
                    bits |= either(side, next).map_or(0, |either| bit(of_plain(either.code)));
                }
                if gone != Gone::Never {
                    if left == todo.len() {
                        return u64::MAX;
                    }
                    todo[left] = next;
                    left += 1;
                }
            }
        }
        u64::MAX
    }

    /// Whether the function can go on from one of its operations as the caller
    /// does: `places` has the operations there, from the one that is as this.
    /// `has`: what the caller has of [`Needs`].
    pub fn goes_on(
        &self,
        (side, marks): (&Side<'_>, Marks<'_>),
        start: &Start,
        has: Needs,
        places: &[Place],
        walk: &mut Walk,
    ) -> bool {
        walk.looks = LOOKS;
        walk.path.clear();
        walk.bound.clear();
        let constants = (0..u32::from(side.ir.parameters)).filter(|&at| start.needs.constants >> at & 1 != 0);
        walk.bound.extend(constants.map(|at| (ValueId(at), Operand::Constant)));
        if places.first().is_some_and(|place| is_either(side, start.op, place)) {
            return true;
        }
        let called = self.gone[start.op.index()] == Gone::Called;
        let mut ahead = Ahead { shape: self, prints: self.prints(side, marks), side, has, places, walk };
        places.is_empty() || if called { ahead.goes_on(start.op) } else { ahead.stays(start.op) }
    }

    fn prints(&self, side: &Side<'_>, marks: Marks<'_>) -> &[u64] {
        self.prints.get_or_init(|| {
            let of = |id: OpId| {
                let known = side.ir.block(side.ir.op(id).block).live && !side.alone(id);
                if known { print(side, id, marks) } else { 0 }
            };
            (0..side.ir.ops.len() as u32).map(OpId).map(of).collect()
        })
    }

    /// See [`Start::sure`]. `side`: the function itself.
    pub fn sure_of(&self, side: &Side<'_>, marks: Marks<'_>, start: &Start) -> [Far; SURE] {
        let Sure { ops, blocks } = self.sure.get_or_init(|| self.sure(side, marks));
        let mut some = [(0, 0); SURE];
        let at = side.ir.op(start.op).block;
        let Some(&stay) = blocks.get(at.index()) else { return some };
        // A test that is there was not done by the compiler.
        let stay = if side.ir.end(at) == start.op {
            side.ir.successors(at).iter().fold(1 << at.0, |all, edge| all | behind_edge(blocks, at, edge))
        } else {
            stay
        };
        let first = ops.iter().find(|sure| sure.op == start.op).map_or(0, |sure| sure.above);
        let sure = ops.iter().filter(|sure| stay >> sure.block & 1 != 0 && sure.op > start.op);
        some.iter_mut().zip(sure).for_each(|(some, sure)| *some = (sure.print, sure.above - first + SURPLUS));
        some
    }

    /// By operation: whether control gets from there to one that does what the
    /// caller does first.
    pub fn hopes(&self, (side, marks): (&Side<'_>, Marks<'_>), first: &Place) -> Vec<bool> {
        let ir = &side.ir;
        let prints = self.prints(side, marks);
        let mut hopes: Vec<bool> = (0..ir.ops.len() as u32).map(OpId).map(|op| {
            first.is_like(side, op, prints[op.index()]) || is_either(side, op, first)
        }).collect();
        // Once for all code, and once more for each loop around another one.
        loop {
            let mut more = false;
            for at in (0..ir.blocks.len() as u32).rev().map(BlockId) {
                let block = ir.block(at);
                let mut on = ir.successors(at).iter().any(|edge| hopes[ir.block(edge.target).ops.start as usize]);
                for hope in hopes[block.ops.range()].iter_mut().rev() {
                    on |= *hope;
                    more |= on && !*hope;
                    *hope = on;
                }
            }
            if !more {
                return hopes;
            }
        }
    }

    fn sure(&self, side: &Side<'_>, marks: Marks<'_>) -> Sure {
        let ir = &side.ir;
        if ir.blocks.len() > 64 {
            return Sure::default();
        }
        let mut blocks = vec![0; ir.blocks.len()];
        for at in (0..blocks.len() as u32).rev().map(BlockId) {
            let ways = ir.successors(at).iter().map(|edge| behind_edge(&blocks, at, edge));
            let on = if self.gone[ir.end(at).index()] == Gone::Maybe {
                ways.fold(u64::MAX, |all, way| all & way)
            } else {
                ways.fold(0, |all, way| all | way)
            };
            blocks[at.index()] = 1 << at.0 | on;
        }
        let prints = self.prints(side, marks);
        let mut above = 0;
        let mut ops = Vec::new();
        for op in (0..ir.ops.len() as u32).map(OpId).filter(|&op| !side.alone(op)) {
            let calls = matches!(ir.op(op).form, Form::Restored(_)) || calls_other(side, op);
            if self.gone[op.index()] == Gone::Never && !calls && ir.op(op).code != LOP_RETURN && either(side, op).is_none() {
                ops.push(Stays { print: prints[op.index()], op, block: ir.op(op).block.0, above });
            }
            above += match () {
                _ if self.unrolled => LOOP,
                _ if calls => COPY,
                _ => 2,
            };
        }
        let tells = |op: OpId| ir.op(op).closure.known() || match ir.op(op).code {
            LOP_GETUPVAL | LOP_SETUPVAL | LOP_NAMECALL | LOP_GETIMPORT | LOP_GETGLOBAL | LOP_SETGLOBAL => true,
            _ => (0..operands(side, op).min(2)).any(|index| constant(side, op, index).is_some()),
        };
        ops.sort_by_key(|stays| !tells(stays.op));
        Sure { ops, blocks }
    }
}

/// The [`prints`] of a caller, made once each when they are asked for.
#[derive(Default)]
pub(super) struct Prints {
    /// By operation: zeros if nobody asked, [`LACKS`] if it only moves values.
    known: Vec<[u64; 3]>,
    /// All of them and their operations in order, if somebody looked far.
    all: Vec<(u64, OpId)>,
}

impl Prints {
    /// How many operations to look through one by one.
    const FEW: u32 = 64;

    pub fn begin(&mut self, side: &Side<'_>) {
        self.known.clear();
        self.known.resize(side.ir.ops.len(), [0; 3]);
        self.all.clear();
    }

    pub fn of(&mut self, side: &Side<'_>, id: OpId, marks: Marks<'_>) -> [u64; 3] {
        let known = &mut self.known[id.index()];
        if *known == [0; 3] {
            let does = !side.alone(id) && side.ir.block(side.ir.op(id).block).live;
            *known = if does { prints(side, id, marks) } else { [LACKS; 3] };
        }
        *known
    }

    /// Whether all is behind an operation that a copy has which starts there.
    pub fn have(&mut self, sure: &[Far], place: (&Side<'_>, OpId), marks: Marks<'_>) -> bool {
        sure.iter().take_while(|sure| sure.0 != 0).all(|&(print, within)| self.has(print, place, within, marks))
    }

    /// Whether something with a print stands at an operation or behind it, with
    /// about so many others between at most.
    fn has(&mut self, print: u64, (side, here): (&Side<'_>, OpId), within: u32, marks: Marks<'_>) -> bool {
        let mut behind = (here.0..self.known.len() as u32).map(OpId);
        if within <= Self::FEW {
            let mut left = within;
            return behind.by_ref().map(|op| self.of(side, op, marks)).take_while(|prints| {
                left -= u32::from(prints[0] != LACKS);
                left != 0
            }).any(|prints| prints.contains(&print));
        }
        if self.all.is_empty() {
            for op in (0..self.known.len() as u32).map(OpId) {
                let prints = self.of(side, op, marks);
                self.all.extend(prints.into_iter().filter(|&print| print != LACKS).map(|print| (print, op)));
            }
            self.all.sort_unstable();
        }
        let at = self.all.partition_point(|&other| other < (print, here));
        // Those that only move values stand between them too.
        self.all.get(at).is_some_and(|&(other, op)| other == print && op.0 - here.0 <= 8 * within)
    }
}

/// What control gets to in any case behind an edge out of a block.
fn behind_edge(blocks: &[u64], from: BlockId, edge: &Edge) -> u64 {
    if edge.target > from { blocks[edge.target.index()] } else { 0 }
}

/// One function against one place.
struct Ahead<'x, 'a> {
    shape: &'x Shape,
    prints: &'x [u64],
    side: &'x Side<'a>,
    has: Needs,
    places: &'x [Place],
    walk: &'x mut Walk,
}

impl Ahead<'_, '_> {
    /// Whether an operation can be the next one of the caller, and what follows
    /// it those behind.
    fn stays(&mut self, op: OpId) -> bool {
        let bound = self.walk.bound.len();
        self.is_like(op) && self.fits(op) && {
            self.walk.path.push(op);
            if self.goes_on(op) {
                return true;
            }
            self.walk.path.pop();
            false
        } || {
            self.walk.bound.truncate(bound);
            false
        }
    }

    /// Whether an operation does what the next one of the caller does.
    fn is_like(&self, op: OpId) -> bool {
        self.places[self.walk.path.len()].is_like(self.side, op, self.prints[op.index()])
    }

    /// Whether some way on behind an operation fits.
    fn goes_on(&mut self, mut op: OpId) -> bool {
        let ir = &self.side.ir;
        if self.walk.path.len() == self.places.len() {
            return true;
        }
        let bound = self.walk.bound.len();
        loop {
            let block = ir.block(ir.op(op).block);
            if op.0 + 1 == block.ops.end {
                let mut ways = block.out.range();
                return ways.is_empty() || ways.any(|edge| {
                    self.walk.bound.truncate(bound);
                    self.leads(self.side.enter(EdgeId(edge as u32)))
                });
            }
            op.0 += 1;
            if self.shape.gone[op.index()] != Gone::Always {
                return self.leads(op);
            }
        }
    }

    fn leads(&mut self, op: OpId) -> bool {
        let Some(looks) = self.walk.looks.checked_sub(1) else { return true };
        self.walk.looks = looks;
        let (stays, goes) = match self.shape.gone[op.index()] {
            // The rest is code of the caller alone.
            Gone::Never if self.side.ir.op(op).code == LOP_RETURN => return true,
            Gone::Never => (true, false),
            Gone::Maybe => (true, true),
            Gone::AtHome => (!self.has.home, self.has.home),
            Gone::Called | Gone::Always => (false, true),
        };
        // What follows is left to the comparison.
        self.has.home && is_either(self.side, op, &self.places[self.walk.path.len()])
            || stays && self.stays(op)
            || goes && self.can_go(op) && self.goes_on(op)
    }

    /// Whether the caller may lack the operation, after what it has so far: then
    /// the arguments it is on are constants.
    fn can_go(&mut self, op: OpId) -> bool {
        let (side, shape) = (self.side, self.shape);
        if shape.gone[op.index()] != Gone::Maybe {
            return true;
        }
        match plain(side.ir.op(op).code) {
            LOP_GETTABLE if !self.has.vectors => return false,
            // The table was made with the field.
            LOP_SETTABLE => {
                let Source::Result(maker, _) = source(side, op, 0) else { return false };
                let at = self.walk.path.iter().rposition(|&op| op == maker);
                if !at.is_some_and(|at| self.places[at].filled) {
                    return false;
                }
            }
            _ => {}
        }
        for index in relied(side, op) {
            match source(side, op, index) {
                Source::Parameter(value) => {
                    if self.walk.bound.iter().any(|bound| bound.0 == value && bound.1 != Operand::Constant) {
                        return false;
                    }
                    self.walk.bound.push((value, Operand::Constant));
                }
                // It may have been another one in the last round of a loop.
                Source::Result(maker, _) if !shape.unrolled && self.walk.path.contains(&maker) => return false,
                _ => {}
            }
        }
        true
    }

    /// Whether the operands of an operation come from where those of the next
    /// of the caller do: from the same earlier one, or from before the copy.
    fn fits(&mut self, op: OpId) -> bool {
        let side = self.side;
        if matches!(side.ir.op(op).form, Form::Restored(_)) {
            return true;
        }
        let theirs = self.places[self.walk.path.len()].operands;
        let bound = self.walk.bound.len();
        let mut same = |order: [usize; 2]| {
            self.walk.bound.truncate(bound);
            (0..operands(side, op).min(OPERANDS)).all(|index| {
                let of = theirs[order.get(index).copied().unwrap_or(index)];
                if of == Operand::Any {
                    return true;
                }
                match source(side, op, index) {
                    Source::Parameter(value) => {
                        let mut earlier = self.walk.bound.iter().filter(|bound| bound.0 == value);
                        let same = earlier.all(|bound| bound.1 == of);
                        self.walk.bound.push((value, of));
                        same && of != Operand::Within
                    }
                    Source::Result(maker, result) => match self.walk.path.iter().rposition(|&op| op == maker) {
                        // Or it was missing in the last round of a loop.
                        Some(at) => {
                            of == Operand::Result(at as u32, result) || self.shape.unrolled && of == Operand::Constant
                        }
                        None => match self.shape.gone[maker.index()] {
                            Gone::AtHome => {
                                let own = self.shape.own[usize::from(side.ir.word(maker).b)];
                                own.is_none_or(|own| own == Operand::Any || own == of)
                            }
                            // The compiler did it, or it gives another operand.
                            Gone::Maybe => {
                                matches!(plain(side.ir.op(maker).code), LOP_AND | LOP_OR) || of == Operand::Constant
                            }
                            _ => true,
                        },
                    },
                    Source::Constant => of == Operand::Constant,
                    Source::Any => true,
                }
            })
        };
        // The compiler puts the constant of `==` last.
        same([0, 1]) || side.question(op).is_some_and(|question| question.asks == Ask::Equal) && same([1, 0])
    }
}

/// The print of a plain operation on registers.
fn of_plain(code: OpCode) -> u64 {
    of_key(Key { code: code as u8, small: 0, detail: [0; 3] })
}

/// Whether the caller has the whole choice an operation of the function starts.
fn is_either(side: &Side<'_>, op: OpId, place: &Place) -> bool {
    place.chooses && either(side, op).is_some_and(|either| place.prints[0] == of_plain(either.code))
}

/// How many operands to look at.
const OPERANDS: usize = 4;

/// The operands that are constants if an operation may be missing.
fn relied(side: &Side<'_>, op: OpId) -> std::ops::Range<usize> {
    match plain(side.ir.op(op).code) {
        LOP_AND | LOP_OR => 0..1,
        LOP_SETTABLE => 2..3,
        // The arguments of an import stand behind it. The rest is not wanted.
        LOP_GETIMPORT | LOP_GETUPVAL | LOP_GETGLOBAL | LOP_NEWCLOSURE | LOP_DUPCLOSURE => 0..0,
        _ => 0..operands(side, op),
    }
}

/// Where an operand of the function comes from.
fn source(side: &Side<'_>, op: OpId, index: usize) -> Source {
    let Ok(value) = operand(side, op, index) else { return Source::Constant };
    let held = side.read(value, side.before(op));
    match side.ir.value(held.value).definition {
        _ if held.epoch != 0 => Source::Any,
        Definition::Parameter => Source::Parameter(held.value),
        Definition::Result(_) if load(side, held.value).is_some() => Source::Constant,
        Definition::Result(maker) => Source::Result(maker, held.value.0 - side.ir.op(maker).writes.start),
        Definition::Join { .. } => Source::Any,
    }
}

#[derive(Clone, Copy)]
enum Source {
    Any,
    Constant,
    Parameter(ValueId),
    Result(OpId, u32),
}

/// An operation of the caller, and where its operands come from.
pub(super) struct Place {
    prints: [u64; 3],
    operands: [Operand; OPERANDS],
    /// It makes a table with constants in it.
    filled: bool,
    /// A call that was not put back.
    calls: bool,
    /// `a or b`.
    chooses: bool,
}

impl Place {
    /// Whether an operation of a function, with its print, does the same.
    fn is_like(&self, side: &Side<'_>, op: OpId, print: u64) -> bool {
        self.prints.contains(&print)
            || self.prints.contains(&CALL) && calls_other(side, op)
            || self.calls && matches!(side.ir.op(op).form, Form::Restored(_))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operand {
    Any,
    Constant,
    /// Made before.
    Before(ValueId),
    /// Of the operation at an index into the places.
    Result(u32, u32),
    /// Made since, by something else.
    Within,
}

/// What a value is at some place, for an operand from before the copy.
pub(super) fn before(side: &Side<'_>, value: ValueId, at: At) -> Operand {
    let held = side.read(value, at);
    match load(side, held.value) {
        _ if held.epoch != 0 => Operand::Any,
        Some(_) => Operand::Constant,
        None => Operand::Before(held.value),
    }
}

/// Storage of [`Shape::goes_on`].
#[derive(Default)]
pub(super) struct Walk {
    /// The operations of the function so far, one for each place.
    path: Vec<OpId>,
    /// What the arguments are by now.
    bound: Vec<(ValueId, Operand)>,
    looks: usize,
}

/// How copies can start: by line, or by print where lines tell nothing.
pub(super) struct Starts {
    lines: bool,
    pub all: Vec<Start>,
    /// By start: the next one with the same line or print.
    next: Vec<u32>,
    /// By start: the first of those that is not known to do the same.
    other: Vec<Cell<u32>>,
    /// Of those the first and the last, found by hash. A power of two, more
    /// than half of it free.
    table: Vec<(u64, u32, u32)>,
    used: usize,
    /// The classes of all.
    classes: [u64; 4],
}

const NONE: u32 = u32::MAX;

impl Starts {
    pub fn new(lines: bool) -> Self {
        Self { lines, all: Vec::new(), next: Vec::new(), other: Vec::new(), table: Vec::new(), used: 0, classes: [0; 4] }
    }

    pub fn add(&mut self, starts: impl IntoIterator<Item = Start>) {
        for start in starts {
            if self.used * 2 >= self.table.len() {
                self.grow();
            }
            let id = self.all.len() as u32;
            let key = if self.lines { u64::from(start.line) } else { start.print };
            self.classes[usize::from(start.class >> 6)] |= 1 << (start.class & 63);
            self.all.push(start);
            self.next.push(NONE);
            self.other.push(Cell::new(NONE));
            let at = self.slot(key);
            let (of, first, last) = &mut self.table[at];
            if *first == NONE {
                (*of, *first) = (key, id);
                self.used += 1;
            } else {
                self.next[*last as usize] = id;
                self.other[*last as usize].set(id);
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

    /// Whether any starts with what an operation does. Most are done by this.
    pub fn have(&self, op: &Op) -> bool {
        let class = class(op);
        self.classes[usize::from(class >> 6)] >> (class & 63) & 1 != 0
    }

    pub fn on_line(&self, line: u32) -> impl Iterator<Item = &Start> {
        self.chain(if self.lines { self.first(u64::from(line)) } else { NONE })
    }

    /// Those an operation with these prints may be the first of, in the order
    /// they were added.
    pub fn at(&self, line: u32, prints: [u64; 3]) -> Row<'_> {
        let mut heads = [NONE; 3];
        if self.lines {
            heads[0] = self.first(u64::from(line));
        } else {
            for (head, print) in heads.iter_mut().zip(prints).filter(|(_, print)| *print != LACKS) {
                *head = self.first(print);
            }
        }
        Row { starts: self, prints, heads, last: (0, NONE) }
    }
}

/// See [`Starts::at`].
pub(super) struct Row<'x> {
    starts: &'x Starts,
    prints: [u64; 3],
    /// The next one with each of the prints.
    heads: [u32; 3],
    /// What came last, and for which print.
    last: (usize, u32),
}

impl<'x> Iterator for Row<'x> {
    type Item = &'x Start;

    fn next(&mut self) -> Option<&'x Start> {
        loop {
            let (which, &head) = self.heads.iter().enumerate().min_by_key(|head| head.1).expect("three");
            let start = self.starts.all.get(head as usize)?;
            self.heads[which] = self.starts.next[head as usize];
            self.last = (which, head);
            if !self.starts.lines || self.prints.contains(&start.print) {
                return Some(start);
            }
        }
    }
}

impl Row<'_> {
    /// Leave out what stands right behind the last one and does the `same`, once
    /// for all who ask: a script may have thousands of them.
    pub fn leave_out(&mut self, same: impl Fn(&Start) -> bool) {
        let Self { starts, last: (which, last), .. } = *self;
        let mut to = starts.other[last as usize].get();
        while starts.all.get(to as usize).is_some_and(&same) {
            to = starts.other[to as usize].get();
        }
        starts.other[last as usize].set(to);
        self.heads[which] = to;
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
pub(super) fn places(
    side: &Side<'_>,
    first: OpId,
    (marks, functions): Upvalues<'_>,
    all: &mut Prints,
    into: &mut Vec<Place>,
) {
    into.clear();
    let ir = &side.ir;
    let mut ops = [first; AHEAD];
    let mut op = first;
    if callee(side, first, functions).is_some() {
        let Some(next) = behind(side, first, functions) else { return };
        op = next;
    }
    for at in 0..AHEAD {
        // What a function captures is no operand of the one it is in where
        // it was compiled alone, but may be in a copy.
        let varies = matches!(ir.op(op).form, Form::Restored(_)) || ir.op(op).closure.known() || formats(side, op);
        let of = |index: usize| {
            if varies || index >= operands(side, op) {
                return Operand::Any;
            }
            let Ok(value) = operand(side, op, index) else { return Operand::Constant };
            let of = before(side, value, side.before(op));
            let Operand::Before(value) = of else { return of };
            match ir.value(value).definition {
                Definition::Result(maker) if maker >= first => match ops[..at].iter().rposition(|&op| op == maker) {
                    Some(place) => Operand::Result(place as u32, value.0 - ir.op(maker).writes.start),
                    None => Operand::Within,
                },
                Definition::Join { block, .. } if ir.block(block).ops.start > first.0 => Operand::Within,
                _ => of,
            }
        };
        let calls = ir.op(op).code == LOP_CALL && !matches!(ir.op(op).form, Form::Restored(_));
        let filled = matches!(ir.op(op).code, LOP_DUPTABLE)
            && matches!(side.constant(op), Some(Constant::TableWithConstants(_)));
        let chooses = matches!(plain(ir.op(op).code), LOP_AND | LOP_OR);
        into.push(Place { prints: all.of(side, op, marks), operands: [of(0), of(1), of(2), of(3)], filled, calls, chooses });
        ops[at] = op;
        let Some(next) = behind(side, op, functions) else { return };
        op = next;
    }
}

/// The operation behind one, over what only moves values, if there is one way.
fn behind(side: &Side<'_>, mut op: OpId, functions: &[Option<(ProtoId, Pc)>]) -> Option<OpId> {
    for _ in 0..LOOKS {
        let block = side.ir.block(side.ir.op(op).block);
        if op.0 + 1 == block.ops.end && block.out.len() != 1 {
            return None;
        }
        (op, _) = side.follow(op)?;
        if !side.alone(op) && callee(side, op, functions).is_none() {
            return Some(op);
        }
    }
    None
}

/// Whether an operation calls a function that may be one of the chunk: the
/// compiler can have copied it where it copied this one.
fn calls_other(side: &Side<'_>, op: OpId) -> bool {
    let ir = &side.ir;
    let call = ir.op(op);
    call.code == LOP_CALL && call.form == Form::Plain && call.builtin.is_none() && !call.reads.is_empty() && {
        let function = side.read(ir.operands(op)[0], side.before(op)).value;
        ir.maker(function).is_none_or(|maker| ir.op(maker).code == LOP_GETUPVAL || ir.op(maker).closure.known())
    }
}

pub(super) fn calls_out(side: &Side<'_>) -> bool {
    (0..side.ir.ops.len() as u32).any(|op| calls_other(side, OpId(op)))
}
