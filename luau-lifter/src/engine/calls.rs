//! Luau `-O2` puts the code of a small local function in place of a call of
//! it. This finds such code and says which call to put back.
//!
//! A piece of code is a copy if it does what the function does, operation by
//! operation, on the same values ([`compare`]). That is the proof; everything
//! here only chooses where to try. With line info a copy stands on the lines of
//! the function, and starts with one of the operations the function can start
//! with. A function is compiled before those that call it, so the callers are
//! looked at in order and find all about their helpers known.
//!
//! The compiler copies a copy along. So both sides are compared as they are
//! first. Where it copied an inner function on one side only, they agree once
//! the inner calls are back: then functions with calls are compared again.

mod compare;
mod constant;
mod ends;
mod frames;
mod operation;
mod side;
mod start;
#[cfg(test)]
mod tests;

use super::{
    CallFrames,
    decide::framed,
    program::{Creation, Program},
    ssa::{self, *},
    stages::{Stage, timed},
};
use crate::{deserializer::constant::Constant, op_code::OpCode::*};
use compare::{Compare, Functions, Scratch, Variable, plain};
use constant::{Const, Pool};
use ends::{Found, Handed};
use side::{Held, Side, Taken};
use start::{Needs, Only, Operand, Prints, Shape, Start, Starts, Walk, calls_out, mark, places};
use std::cell::{OnceCell, RefCell};

/// What the chunk gets back.
#[derive(Default)]
pub(in crate::engine) struct Recovered {
    calls: Vec<Vec<Restored>>,
    /// Strings only an argument has, numbered on behind those of the chunk.
    pub texts: Vec<Box<str>>,
    /// The functions that were built on the way, with their calls back.
    pub built: Vec<Option<Built>>,
}

/// No calls.
impl From<Vec<Option<Built>>> for Recovered {
    fn from(built: Vec<Option<Built>>) -> Self {
        Self { built, ..Self::default() }
    }
}

impl Recovered {
    /// The calls of a function in the order of its code.
    pub fn calls(&self, id: ProtoId) -> &[Restored] {
        self.calls.get(id.index()).map_or(&[], Vec::as_slice)
    }
}

/// Larger functions are never copied.
const MOST_WORDS: usize = 16_384;
const MOST_PARAMETERS: u8 = 64;
/// With so many registers taken Luau leaves every call where it is.
const CROWDED: u8 = 128;
/// How many functions to compare with a place before looking for ones that do
/// the same, and how many of those to remember.
const SOME: usize = 8;
/// How deep calls in calls are put back.
const DEPTH: usize = 6;

pub(in crate::engine) fn recover<'a>(program: &'a Program<'a>, frames: CallFrames, work: &mut Workspace) -> Recovered {
    again(program, frames, work, Vec::new())
}

/// `built`: functions that are there already, without any calls back; or nothing.
pub(in crate::engine) fn again<'a>(
    program: &'a Program<'a>,
    frames: CallFrames,
    work: &mut Workspace,
    mut built: Vec<Option<Built>>,
) -> Recovered {
    let lines = program.lines_tell();
    if program.texts.environment
        || frames == CallFrames::Preserve
        || program.protos.len() < 2
        || if lines {
            !program.protos.iter().any(|proto| proto.shares_lines)
        } else {
            // Code of a level that copies nothing.
            !program.optimized
        }
    {
        return Recovered::from(built);
    }
    let count = program.protos.len();
    built.resize_with(count, || None);
    let side = |(built, id): (Option<Built>, u32)| {
        let side = |built: Built| Some(Box::new(Side::new(program, *built.with(program, ProtoId(id), &[]))));
        built.map_or_else(OnceCell::new, |built| OnceCell::from(side(built)))
    };
    let raw: Vec<Slow<Side<'a>>> = built.into_iter().zip(0..).map(side).collect();
    let mut found = find(program, (frames, lines), work, &raw, &[]);
    if found.calls.iter().all(Vec::is_empty) {
        found.calls = Vec::new();
    }
    // Where a call of a small function was left in place, the compiler copied
    // no function at all: code like it was written by hand.
    if !lines {
        let mut copies = vec![0; count];
        found.calls.iter().flatten().for_each(|call| copies[call.helper.index()] += 1);
        // So it is if the calls left are the most by far.
        let none = copies.iter().sum::<u32>() * 2 <= found.survivors.iter().sum();
        let banned: Vec<bool> = (copies.iter().zip(&found.survivors))
            .map(|(&found, &left)| 0 < found && (none || found <= left))
            .collect();
        if banned.contains(&true) {
            found = find(program, (frames, lines), work, &raw, &banned);
        }
    }
    let Search { mut calls, texts, unsaid, mut built, .. } = found;
    for (id, calls) in calls.iter_mut().enumerate().filter(|(id, _)| program.chunk.functions[*id].is_vararg) {
        for call in calls {
            if hand_on(program, ProtoId(id as u32), call) {
                built[id] = None;
            }
        }
    }
    say(&mut calls, unsaid, |helper| raw[helper.index()].get().and_then(Option::as_ref).is_some_and(|side| is_flag(side)));
    for ((id, side), built) in raw.into_iter().enumerate().zip(&mut built) {
        let Some(side) = side.into_inner().flatten() else { continue };
        // One with calls was built again, or is.
        if calls.get(id).is_none_or(Vec::is_empty) {
            *built = Some(side.ir.kept());
        } else {
            work.recycle(side.ir);
        }
    }
    Recovered { calls, texts, built }
}

/// Something to be found when it is first asked for, if there is any.
type Slow<T> = OnceCell<Option<Box<T>>>;

/// What one search gives.
struct Search {
    calls: Vec<Vec<Restored>>,
    /// Strings for them.
    texts: Vec<Box<str>>,
    /// Arguments not decided yet.
    unsaid: Vec<Unsaid>,
    /// Without lines: how many calls of each function the compiler left where it
    /// could have copied it.
    survivors: Vec<u32>,
    /// The functions with these calls, as far as they were built.
    built: Vec<Option<Built>>,
}

/// `raw` gets the functions built for it. `banned`: functions that are no
/// helpers, or nothing.
fn find<'a>(
    program: &'a Program<'a>,
    (frames, lines): (CallFrames, bool),
    work: &mut Workspace,
    raw: &[Slow<Side<'a>>],
    banned: &[bool],
) -> Search {
    let calls: Vec<OnceCell<Vec<Restored>>> = raw.iter().map(|_| OnceCell::new()).collect();
    let mut built: Vec<Option<Built>> = raw.iter().map(|_| None).collect();
    let (texts, unsaid, survivors) = {
        let again: Vec<_> = raw.iter().map(|_| OnceCell::new()).collect();
        let mut finder = Finder {
            program,
            lines,
            work: RefCell::new(work),
            calls: &calls,
            raw,
            again: &again,
            sites: sites(program),
            known: raw.iter().map(|_| Known::default()).collect(),
            outer: Starts::new(lines),
            walk: Walk::default(),
            ahead: Vec::new(),
            prints: RefCell::default(),
            pool: Pool::new(program),
            unsaid: Vec::new(),
        };
        let survivors = if lines { Vec::new() } else { finder.survivors() };
        finder.search(banned, frames, &mut built);
        let (texts, unsaid) = (finder.pool.texts, finder.unsaid);
        for (side, built) in again.into_iter().zip(&mut built) {
            if let Some(side) = side.into_inner().flatten() {
                *built = Some(side.ir.kept());
            }
        }
        (texts, unsaid, survivors)
    };
    let calls = calls.into_iter().map(|calls| calls.into_inner().unwrap_or_default()).collect();
    Search { calls, texts, unsaid, survivors, built }
}

/// The loads and moves above the operation a copy was found by that are the
/// first of the function: `local best = value`.
fn moves_before(side: &Side<'_>, (start, after): (OpId, OpId), ours: &Side<'_>, from: OpId) -> OpId {
    let ir = &side.ir;
    let mut first = start;
    let mut own = ours.ir.ops[..from.index()].iter().enumerate().rev();
    while first > after && side.alone(OpId(first.0 - 1)) && ir.op(OpId(first.0 - 1)).block == ir.op(start).block {
        let at = OpId(first.0 - 1);
        let code = ir.op(at).code;
        let like = |(id, op): (usize, &ssa::Op)| {
            ours.ir.recorded(OpId(id as u32)) == ir.recorded(at)
                && (op.code == code || op.code == LOP_MOVE || (op.code, code) == (LOP_GETUPVAL, LOP_MOVE))
        };
        if ir.op(at).writes.len() != 1 || !own.any(like) {
            break;
        }
        first = at;
    }
    first
}

/// `f(a, ...)`: Luau loads as many of the extra arguments as the function has
/// parameters left, right in front of the copy. Whether a call is one now.
fn hand_on(program: &Program<'_>, caller: ProtoId, call: &mut Restored) -> bool {
    let code = &program.function(caller).instructions;
    let quiet = |word: &Word| matches!(word.code, LOP_MOVE | LOP_LOADK | LOP_LOADN | LOP_LOADB | LOP_LOADNIL);
    let Some(load) = (0..call.start.index()).rev().find(|&pc| !quiet(&code[pc])) else { return false };
    let word = code[load];
    let parameters = usize::from(program.function(call.helper).num_parameters);
    if word.code != LOP_GETVARARGS || word.b < 2 || usize::from(word.b - 1) > parameters {
        return false;
    }
    let first = parameters - usize::from(word.b - 1);
    let pc = Pc(load as u32);
    // Variables with a name of their own are worth more.
    let named = program.ranges(caller).iter().any(|range| range.reg.0 == word.a && range.start.0 == pc.0 + 1);
    let rest = call.arguments.get(first..).unwrap_or(&[]);
    let mut regs = word.a..;
    let mut same = |argument: &ssa::Place| {
        let reg = Reg(regs.next().expect("as many as parameters"));
        matches!(*argument, ssa::Place::Nothing) || *argument == ssa::Place::Made { pc, reg }
    };
    let whole = !named && rest.iter().all(&mut same) && rest.iter().any(|argument| *argument != ssa::Place::Nothing);
    if whole {
        call.arguments.truncate(first);
        call.arguments.push(ssa::Place::Rest);
    }
    whole
}

/// Arguments that are nil, or `false` where a test for truth is all that tells:
/// `setVisible(false)` goes with `setVisible(true)`, and with a function whose
/// first parameter is nothing but tested. An option that is seldom given is
/// left out.
fn say(calls: &mut [Vec<Restored>], mut unsaid: Vec<Unsaid>, flag: impl Fn(ProtoId) -> bool) {
    unsaid.retain(|place| {
        calls[place.caller.index()].iter().any(|call| (call.start, call.helper) == (place.start, place.helper))
    });
    unsaid.sort_unstable();
    for same in unsaid.chunk_by(|a, b| (a.helper, a.index) == (b.helper, b.index)) {
        let Unsaid { helper, index, .. } = same[0];
        let given = || {
            let of = calls.iter().flatten().filter(|call| call.helper == helper);
            of.filter(|call| call.arguments.get(index) == Some(&ssa::Place::Boolean(true))).count()
        };
        let said = index == 0 && flag(helper) || same.len() <= given();
        let argument = if said { ssa::Place::Boolean(false) } else { ssa::Place::Nothing };
        for place in same {
            let call = calls[place.caller.index()].iter_mut().find(|call| call.start == place.start);
            call.expect("it is there").arguments[index] = argument;
        }
    }
    for call in calls.iter_mut().flatten() {
        // The first stays if it is known: it says that the function takes
        // something.
        while match call.arguments.last() {
            Some(ssa::Place::Nil) => call.arguments.len() > 1,
            last => last == Some(&ssa::Place::Nothing),
        } {
            call.arguments.pop();
        }
    }
}

/// An argument of a call that may be nil or `false`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Unsaid {
    helper: ProtoId,
    index: usize,
    caller: ProtoId,
    start: Pc,
}

/// What an upvalue is, whichever function asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Identity {
    Value(ProtoId, Held),
    /// A register, and the last scope that ended in it before.
    Cell(ProtoId, Reg, u32),
}

fn sites(program: &Program<'_>) -> Vec<Option<Creation>> {
    let mut sites: Vec<Option<Creation>> = vec![None; program.protos.len()];
    // Luau writes a function behind those inside it.
    for id in (0..program.protos.len() as u32).rev().map(ProtoId) {
        let printed = |home: ProtoId| home > id && (home == program.main() || sites[home.index()].is_some());
        sites[id.index()] = program.creations(id).find(|creation| printed(creation.home)).copied();
    }
    sites
}

/// What is known of a function, by its upvalues and as a whole, once asked for.
#[derive(Default)]
struct Known {
    variables: OnceCell<Vec<Option<Identity>>>,
    /// The first that is the same variable.
    slots: OnceCell<Vec<u8>>,
    /// One number for each variable.
    marks: OnceCell<Vec<u64>>,
    /// Where the function in it is made, if it is one.
    functions: OnceCell<Vec<Option<(ProtoId, Pc)>>>,
    /// See [`Finder::likeness`].
    likeness: OnceCell<u64>,
    /// See [`Finder::has_name`].
    named: OnceCell<bool>,
    /// See [`Finder::scope_end`].
    ended: OnceCell<Pc>,
    /// How it goes on, as it is and with its calls put back.
    shapes: [OnceCell<Box<Shape>>; 2],
}

struct Finder<'r, 's, 'a, 'w> {
    program: &'a Program<'a>,
    /// Whether lines tell the code of one function from that of another.
    lines: bool,
    work: RefCell<&'w mut Workspace>,
    calls: &'s [OnceCell<Vec<Restored>>],
    /// Functions as they are; none for one that cannot be built.
    raw: &'s [Slow<Side<'a>>],
    /// Functions with their calls put back.
    again: &'r [Slow<Side<'s>>],
    /// By function: the place that makes it in the code it was written in, or
    /// in a copy of that if every call of the function around it was copied.
    sites: Vec<Option<Creation>>,
    known: Vec<Known>,
    /// How those with calls can start.
    outer: Starts,
    walk: Walk,
    /// What the caller does from the place on that is looked at.
    ahead: Vec<start::Place>,
    /// The prints of the caller.
    prints: RefCell<Prints>,
    pool: Pool<'a>,
    unsaid: Vec<Unsaid>,
}

/// A copy that was found.
struct Copy<'s> {
    helper: ProtoId,
    found: Found<'s>,
}

impl<'r, 's: 'r, 'a> Finder<'r, 's, 'a, '_> {
    fn raw(&self, id: ProtoId) -> Option<&'s Side<'a>> {
        self.raw[id.index()].get_or_init(|| {
            let ir = timed(Stage::Values, || ssa::build(self.program, id, &[], &mut self.work.borrow_mut())).ok()?;
            Some(Box::new(Side::new(self.program, *ir)))
        }).as_deref()
    }

    fn site(&self, id: ProtoId) -> Option<&Creation> {
        self.sites[id.index()].as_ref()
    }

    /// Find the calls of all functions but `banned` ones. `built` gets those that
    /// have some, if they were built with all of them.
    fn search(&mut self, banned: &[bool], frames: CallFrames, built: &mut [Option<Built>]) {
        let program = self.program;
        let ids = || (0..program.protos.len() as u32).map(ProtoId);
        let lines = self.lines;
        let mut helpers: Vec<bool> = ids().map(|id| {
            (!lines || program.proto(id).lends_lines) && banned.get(id.index()) != Some(&true) && self.eligible(id)
        }).collect();
        if !helpers.contains(&true) {
            return;
        }
        let texts = program.texts;
        if texts.debug && (texts.info || texts.traceback) {
            let callee = |id, side: &Side<'a>, value, op| self.function(id, side, side.read(value, side.before(op)).value);
            let seen = frames::seen(|id| self.raw(id), program.protos.len() as u32, callee, frames == CallFrames::Relaxed);
            let Some(seen) = seen else { return };
            helpers.iter_mut().zip(seen).for_each(|(helper, seen)| *helper &= !seen);
        }
        let starts_of = |this: &Self, id: ProtoId, side: &Side<'_>, again| {
            let mut starts = this.shape(id, side, again).starts(side, &|| this.marks(id), id, !lines);
            if lines {
                starts.retain(|start| program.is_shared(start.line, id));
            } else {
                let only = match () {
                    _ if this.stands_out(id) || this.is_left_over(id) => Only::No,
                    _ if this.stores(id) => Only::Items,
                    _ => Only::Shared,
                };
                starts.iter_mut().for_each(|start| start.only = only);
                starts.extend(this.stores(id).then(|| Start::bare(0, id)));
            }
            starts
        };
        let mut starts = Starts::new(lines);
        for id in ids().filter(|id| helpers[id.index()]) {
            if let Some(side) = self.raw(id) {
                starts.add(starts_of(self, id, side, false));
            }
        }
        if starts.all.is_empty() {
            return;
        }
        let mut scratch = Scratch::default();
        for id in ids() {
            let found = if lines && !program.proto(id).shares_lines { None } else { self.calls_of(id, &starts, &mut scratch) };
            let (calls, whole) = found.map_or((None, None), |(calls, whole)| (Some(calls), whole));
            let calls = calls.map(|calls| self.calls[id.index()].get_or_init(|| calls));
            if !helpers[id.index()] {
                built[id.index()] = whole;
                continue;
            }
            let side = match calls {
                Some(calls) => self.again[id.index()].get_or_init(|| match whole {
                    Some(whole) => Some(Box::new(Side::new(program, *whole.with(program, id, calls)))),
                    None => self.build(id, calls).map(Box::new),
                }).as_deref(),
                // The compiler may have copied what it calls, along with it.
                None => self.raw(id).filter(|side| calls_out(side)).map(|side| side as &Side<'_>),
            };
            if let Some(side) = side {
                let starts = starts_of(self, id, side, true);
                self.outer.add(starts);
            }
        }
    }

    /// The calls of a function, and it with them if it was built so.
    fn calls_of(&mut self, id: ProtoId, starts: &Starts, scratch: &mut Scratch<'r>) -> Option<(Vec<Restored>, Option<Built>)> {
        if !self.shows(id, starts) {
            return None;
        }
        let side = self.raw(id)?;
        let copies = self.scan(id, side, false, starts, scratch);
        if copies.is_empty() {
            return None;
        }
        let calls = self.restored(side, &[], &copies)?;
        Some(self.outer_calls(id, calls))
    }

    fn build<'l>(&self, id: ProtoId, calls: &'l [Restored]) -> Option<Side<'l>>
    where
        'a: 'l,
    {
        let ir = timed(Stage::Values, || ssa::build(self.program, id, calls, &mut self.work.borrow_mut())).ok()?;
        Some(Side::new(self.program, *ir))
    }

    /// Whether a function has code on a line where a copy can start.
    fn shows(&self, id: ProtoId, starts: &Starts) -> bool {
        let mut some = !self.lines && !starts.all.is_empty();
        each_line(self.program.lines(id), |line| {
            some |= starts.on_line(line).any(|start| start.helper < id);
        });
        some
    }

    /// Calls in place of copies that hold calls already, inner ones first.
    fn outer_calls(&mut self, id: ProtoId, mut calls: Vec<Restored>) -> (Vec<Restored>, Option<Built>) {
        let outer = std::mem::replace(&mut self.outer, Starts::new(self.lines));
        let mut built = None;
        for _ in 0..DEPTH {
            if !self.shows(id, &outer) {
                break;
            }
            let Some(side) = self.build(id, &calls) else { break };
            let copies = self.scan(id, &side, true, &outer, &mut Scratch::default());
            let more = if copies.is_empty() { None } else { self.restored(&side, &calls, &copies) };
            let Some(more) = more else {
                drop(copies);
                built = Some(side.ir.kept());
                break;
            };
            calls = more;
        }
        self.outer = outer;
        (calls, built)
    }

    /// How many calls of each function are left that the compiler would have
    /// put its code in place of, had it done so at all.
    fn survivors(&self) -> Vec<u32> {
        let program = self.program;
        let mut left = vec![0; program.protos.len()];
        let ids = || (0..program.protos.len() as u32).map(ProtoId);
        for id in ids() {
            let Some(side) = self.raw(id) else { continue };
            let ir = &side.ir;
            for op in (0..ir.ops.len() as u32).map(OpId) {
                let call = ir.op(op);
                if call.code != LOP_CALL || call.reads.is_empty() {
                    continue;
                }
                let function = ir.operands(op)[0];
                if ir.values[function.index()].reg.0 >= CROWDED {
                    continue;
                }
                let held = side.read(function, side.before(op));
                let helper = self.function(id, side, held.value);
                let Some(helper) = helper else { continue };
                let open = ir.packs.get(call.produces.index()).is_some_and(|pack| pack.demand == Demand::Open);
                let mut around = Some(id);
                while around.is_some_and(|around| around != helper) {
                    around = around.and_then(|around| self.site(around)).map(|site| site.home);
                }
                if around.is_none() && (!open || program.proto(helper).returns_one) && self.small(helper) {
                    left[helper.index()] += 1;
                }
            }
        }
        left
    }

    /// The function of the chunk a value is.
    fn function(&self, id: ProtoId, side: &Side<'_>, value: ValueId) -> Option<ProtoId> {
        let made = |side: &Side<'_>, home: ProtoId, value: ValueId| {
            let op = side.ir.op(side.ir.maker(value)?);
            let child = side.ir.closures.get(op.closure.index())?.child;
            self.site(child).filter(|at| at.home == home && at.pc == op.pc).map(|_| child)
        };
        made(side, id, value).or_else(|| {
            let load = side.ir.maker(value).filter(|&load| side.ir.op(load).code == LOP_GETUPVAL)?;
            let slot = usize::from(side.ir.word(load).b);
            let Some(Identity::Value(home, held)) = self.variables(id)[slot] else { return None };
            made(self.raw(home)?, home, held.value)
        })
    }

    /// Whether the compiler copies a function wherever it is called.
    fn small(&self, id: ProtoId) -> bool {
        let Some(side) = self.raw(id) else { return false };
        // One that calls itself is worth less than it costs.
        let itself = self.site(id).and_then(|made| {
            let home = self.raw(made.home)?;
            let op = home.ir.by_pc[made.pc.index()];
            Some(home.captures(op).contains(&Capture::Value(ValueId(home.ir.op(op).writes.start))))
        });
        if itself != Some(false) {
            return false;
        }
        let mut size = 0;
        for op in (0..side.ir.ops.len() as u32).map(OpId) {
            size += match plain(side.ir.op(op).code) {
                _ if side.alone(op) || side.question(op).is_some() => 0,
                LOP_FORNLOOP | LOP_FORGLOOP => return false,
                LOP_RETURN | LOP_GETUPVAL | LOP_SETUPVAL => 0,
                LOP_CALL | LOP_NAMECALL => 3,
                LOP_NEWTABLE | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE => 10,
                _ => 1,
            };
        }
        !self.program.function(id).is_vararg && size <= 20
    }

    /// Whether code like that of a function is hardly ever written twice: it
    /// has names, texts, functions or variables of its own.
    fn stands_out(&self, id: ProtoId) -> bool {
        let Some(side) = self.raw(id) else { return false };
        let ir = &side.ir;
        let mut count = 0;
        let mut upvalues = [false; 256];
        for op in (0..ir.ops.len() as u32).map(OpId) {
            let word = ir.word(op);
            count += match ir.op(op).code {
                _ if ir.op(op).form == Form::Dead => 0,
                LOP_GETIMPORT => word.aux >> 30,
                LOP_NEWCLOSURE | LOP_DUPCLOSURE => 2,
                LOP_GETUPVAL | LOP_SETUPVAL => u32::from(!std::mem::replace(&mut upvalues[usize::from(word.b)], true)),
                _ => u32::from(matches!(side.constant(op), Some(Constant::String(_)))),
            };
        }
        count >= 2
    }

    /// Whether nothing uses a function that does more than a step or two. Nobody
    /// writes one for nothing: the calls of it are copies.
    fn is_left_over(&self, id: ProtoId) -> bool {
        let unread = self.site(id).and_then(|made| {
            let home = self.raw(made.home)?;
            // Code nothing leads to makes none.
            let op = Some(home.ir.op(home.ir.by_pc[made.pc.index()])).filter(|op| op.closure.known())?;
            let value = ValueId(op.writes.start);
            let Value { reads, joined, .. } = *home.ir.value(value);
            Some(reads == 0 && joined == 0 && home.captured(value) == Taken::Never)
        });
        let Some(side) = self.raw(id).filter(|_| unread == Some(true)) else { return false };
        let steps = (0..side.ir.ops.len() as u32).map(|op| match side.ir.op(OpId(op)) {
            Op { form: Form::Dead, .. } => 0,
            // A loop is one, whatever it asks for.
            Op { code: LOP_JUMPBACK, .. } => 1,
            Op { effect: Effect::Control, writes, .. } => u32::from(writes.is_empty() && side.ir.op(OpId(op)).reads.len() == 2),
            Op { code: LOP_MOVE | LOP_LOADK | LOP_LOADN | LOP_LOADB | LOP_LOADNIL | LOP_GETUPVAL, .. } => 0,
            _ => 1,
        });
        steps.sum::<u32>() > 1
    }

    /// Whether a function stores in a variable from outside.
    fn stores(&self, id: ProtoId) -> bool {
        self.raw(id).is_some_and(|side| side.ir.ops.iter().any(|op| matches!(op.effect, Effect::WriteUpvalue(_))))
    }

    /// Whether there is a name to call a function by. One that is handed to a
    /// call or stored right away was in a register that is free again behind
    /// that.
    fn has_name(&self, id: ProtoId) -> bool {
        *self.known[id.index()].named.get_or_init(|| {
            let Some(creation) = self.site(id) else { return false };
            let Some(home) = self.raw(creation.home) else { return false };
            let ir = &home.ir;
            let made = ir.by_pc[creation.pc.index()];
            let value = ValueId(ir.op(made).writes.start);
            // The variable of a class has none of its methods.
            ir.op(made).pc == creation.pc && ir.op(made).closure.known() && !home.changes(value) && self.stays(home, value, made)
        })
    }

    /// The table a function is written in, the name there, and the last word of
    /// the constructor. Luau copies those too if nothing is stored into the
    /// table later on.
    fn member(&self, id: ProtoId) -> Option<(Pc, u32, Pc)> {
        let creation = self.site(id)?;
        let home = self.raw(creation.home)?;
        let ir = &home.ir;
        let made = ir.by_pc[creation.pc.index()];
        let value = ValueId(ir.op(made).writes.start);
        let Value { reads: 1, joined: 0, reader, .. } = *ir.values.get(value.index())? else { return None };
        let &[table, stored] = ir.operands(reader) else { return None };
        let Some(&Constant::String(name)) = ir.constant(reader) else { return None };
        let table = home.read(table, home.before(reader)).value;
        let maker = ir.maker(table).filter(|&maker| match ir.constant(maker) {
            Some(Constant::Table(keys)) => keys.iter().any(|&key| {
                matches!(ir.constants.get(key), Some(&Constant::String(of)) if of == name)
            }),
            _ => false,
        })?;
        // The rest of the constructor.
        let mut last = reader;
        for op in (reader.0 + 1..ir.ops.len() as u32).map(OpId) {
            match ir.operands(op).iter().position(|&read| read == table) {
                Some(0) if matches!(ir.op(op).code, LOP_SETTABLEKS | LOP_SETLIST) => last = op,
                Some(_) => break,
                None => {}
            }
        }
        let kept = !home.changes(table) && self.stays(home, table, last);
        (ir.op(reader).code == LOP_SETTABLEKS && stored == value && kept)
            .then(|| (ir.op(maker).pc, name as u32 - 1, ir.op(last).pc))
    }

    /// Whether a value has a register of its own behind an operation.
    fn stays(&self, home: &Side<'_>, value: ValueId, behind: OpId) -> bool {
        let ir = &home.ir;
        // Closures capture variables, and what nothing reads was one.
        if ir.value(value).reads == 0 || ir.value(value).reader <= behind || home.captured(value) != Taken::Never {
            return true;
        }
        let reg = ir.value(value).reg.0;
        for op in &ir.ops[behind.index() + 1..] {
            // A call clears its frame, and variables stand below.
            if matches!(op.code, LOP_CALL | LOP_NAMECALL)
                && op.form != Form::Dead
                && ir.code[op.pc.index()].a <= reg
            {
                return false;
            }
            let writes = ir.values[op.writes.range()].iter().map(|value| value.reg.0);
            if let Some(next) = writes.filter(|&written| written >= reg).min() {
                return next > reg;
            }
        }
        // `function t.f() .. end` at the end of the code.
        let next = ir.ops[behind.index() + 1..].iter().position(|op| op.form != Form::Dead);
        next.is_none_or(|next| {
            let next = OpId((behind.index() + 1 + next) as u32);
            ir.recorded(next) != ir.recorded(behind) || !matches!(plain(ir.op(next).code), LOP_SETTABLE | LOP_SETGLOBAL)
        })
    }

    /// Whether the compiler may have copied a function, and the copy can be
    /// told and called.
    fn eligible(&self, id: ProtoId) -> bool {
        let function = self.program.function(id);
        !function.is_vararg
            && function.num_parameters <= MOST_PARAMETERS
            && function.instructions.len() <= MOST_WORDS
            && self.program.made_once(id)
            && (self.lines || self.stands_out(id) || self.stores(id) || self.is_left_over(id) || self.raw(id).is_some_and(Side::gives_table))
            && (self.has_name(id) || self.lines && self.member(id).is_some())
    }

    /// Every copy in a function, from its start on. `again`: of functions with
    /// their calls put back.
    fn scan<'l>(
        &mut self,
        id: ProtoId,
        side: &'l Side<'l>,
        again: bool,
        starts: &Starts,
        scratch: &mut Scratch<'l>,
    ) -> Vec<Copy<'l>>
    where
        'r: 'l,
    {
        let ir = &side.ir;
        self.prints.get_mut().begin(side);
        let mut copies: Vec<Copy<'l>> = Vec::new();
        let vectors = ir.constants.iter().any(|of| matches!(of, Constant::Vector(..) | Constant::VectorD(..)));
        let mut op = OpId(0);
        // Whether copies can start on a line, and any that leave only moves.
        let (mut line, mut some, mut moves) = (0, !self.lines, false);
        let mut bare = false;
        while op.index() < ir.ops.len() {
            let here = op;
            op.0 += 1;
            if self.lines && ir.recorded(here) != line {
                line = ir.recorded(here);
                some = starts.on_line(line).next().is_some();
                moves = starts.on_line(line).any(|start| start.is_bare());
            }
            if !some {
                continue;
            }
            let mut lone = false;
            if side.alone(here) {
                bare |= moves;
                // Without lines nothing else tells of such a copy.
                if self.lines || !side.stores_in_list(here) {
                    continue;
                }
                lone = true;
            } else if !starts.have(ir.op(here)) {
                continue;
            }
            if !ir.block(ir.op(here).block).live {
                continue;
            }
            let after = copies.last().map_or(OpId(0), |copy| copy.found.end);
            if let Some(copy) = self.longest((id, side, vectors), (here, after), lone, again, starts, scratch)
                && self.handed(side, &copies, &copy).is_some()
            {
                op = copy.found.end;
                copies.push(copy);
            }
        }
        if bare {
            let count = copies.len();
            self.bare((id, side), starts, &mut copies, scratch);
            let bare: Vec<OpId> = copies[count..].iter().map(|copy| copy.found.start).collect();
            copies.sort_by_key(|copy| copy.found.start);
            if !bare.is_empty() && copies.iter().any(|copy| self.handed(side, &copies, copy).is_none()) {
                copies.retain(|copy| bare.binary_search(&copy.found.start).is_err());
            }
        }
        copies
    }

    /// Copies of which only loads and moves are left. Any constant on the line
    /// of a function could be one, so the caller must have no code of its own
    /// there. What follows a copy has its line until the compiler sets another,
    /// so only what stands before the first other operation can be told.
    fn bare<'l>(
        &mut self,
        (id, side): (ProtoId, &'l Side<'l>),
        starts: &Starts,
        copies: &mut Vec<Copy<'l>>,
        scratch: &mut Scratch<'l>,
    ) where
        'r: 'l,
    {
        let ir = &side.ir;
        let spans: Vec<(OpId, OpId)> = copies.iter().map(|copy| (copy.found.start, copy.found.end)).collect();
        let copied = |op: OpId| {
            let at = spans.partition_point(|span| span.1 <= op);
            spans.get(at).filter(|span| span.0 <= op).map(|span| span.1)
        };
        let begins = |op: OpId| op.0 == 0 || ir.recorded(OpId(op.0 - 1)) != ir.recorded(op);
        // What a function of one line does may stand right behind the word that
        // makes it, on the same line.
        let makes = |op: OpId| {
            ir.closures.get(ir.op(op).closure.index()).is_some_and(|site| {
                self.program.function(site.child).line_defined as u32 == ir.recorded(op)
            })
        };
        let code = |op: OpId| !side.alone(op) && !makes(op);
        let ops = || (0..ir.ops.len() as u32).map(OpId);
        let own = ops().filter(|&op| begins(op) && code(op) && copied(op).is_none()).map(|op| ir.recorded(op));
        let mut own: Vec<u32> = own.chain([self.program.function(id).line_defined as u32]).collect();
        // But there moves alone may be the arguments of a call.
        let made: Vec<u32> = ops().filter(|&op| makes(op)).map(|op| ir.recorded(op)).collect();
        let moves = |this: &Self, id: ProtoId| {
            this.raw(id).is_some_and(|side| {
                (0..side.ir.ops.len() as u32).map(OpId).all(|op| side.alone(op) || side.ir.op(op).code == LOP_RETURN)
            })
        };
        own.sort_unstable();
        // Whether an operation of the caller has the line by now.
        let mut passed = false;
        let others: Vec<bool> = (0..ir.ops.len() as u32).map(|op| code(OpId(op))).collect();
        let mut op = OpId(0);
        while op.index() < ir.ops.len() {
            let here = op;
            op.0 += 1;
            passed &= !begins(here);
            if let Some(end) = copied(here) {
                op = end;
                continue;
            }
            let there = ir.op(here);
            passed |= others[here.index()];
            if passed
                || !side.alone(here)
                || there.form != Form::Plain
                || there.writes.len() != 1
                || fallback(side, here)
                || own.binary_search(&ir.recorded(here)).is_ok()
            {
                continue;
            }
            // A constant that another copy loads for itself, just above it.
            let of_another = |value: ValueId| {
                let &Value { reads, joined, reader, .. } = ir.value(value);
                let handed = |copy: &Copy<'_>| {
                    copy.found.arguments.iter().any(|argument| matches!(*argument, Handed::Value(of) if of == value))
                };
                reads == 1 && joined == 0 && copied(reader).is_some() && !copies.iter().any(handed)
            };
            if let Some(copy) = self.longest((id, side, false), (here, here), true, false, starts, scratch)
                && (here.0..copy.found.end.0).all(|op| copied(OpId(op)).is_none())
                && !copy.found.results.iter().any(|result| result.1.known() && of_another(result.1))
                && !(made.contains(&ir.recorded(here)) && (moves(self, copy.helper) || self.is_given(id, side, copy.helper, here)))
            {
                op = copy.found.end;
                copies.push(copy);
            }
        }
    }

    /// Whether what an operation loads is an argument of a function that is made
    /// for this call: `(function(x) return x + 2 end)(1)`.
    fn is_given(&self, caller: ProtoId, side: &Side<'_>, helper: ProtoId, op: OpId) -> bool {
        let ir = &side.ir;
        let reader = ir.value(ValueId(ir.op(op).writes.start)).reader;
        if !reader.known() {
            return false;
        }
        let reader = ir.op(reader);
        let called = ir.reads[reader.reads.range()].first().and_then(|&callee| ir.maker(callee));
        reader.code == LOP_CALL
            && self.site(helper).is_some_and(|site| site.home == caller && called == Some(ir.by_pc[site.pc.index()]))
    }

    /// The function that explains the most of the code from an operation on.
    /// `after`: where the last copy ended.
    fn longest<'l>(
        &mut self,
        (id, side, vectors): (ProtoId, &'l Side<'l>, bool),
        (here, after): (OpId, OpId),
        bare: bool,
        again: bool,
        starts: &Starts,
        scratch: &mut Scratch<'l>,
    ) -> Option<Copy<'l>>
    where
        'r: 'l,
    {
        let mut best: Option<Copy<'l>> = None;
        let mut tried = ProtoId::NONE;
        let line = side.ir.recorded(here);
        let own = if bare { [0; 3] } else { self.prints.borrow_mut().of(side, here, &|| self.marks(id)) };
        // What comes behind it.
        let mut next = None;
        self.ahead.clear();
        // Of functions that do the same: those that are done, and those that fit.
        let (mut turns, mut alike, mut fits) = (0, Vec::new(), Vec::new());
        let mut row = starts.at(line, own);
        // Those of the functions behind this one come last.
        while let Some(start) = row.next().filter(|start| start.helper < id) {
            let home = self.site(start.helper).is_some_and(|site| site.home == id);
            let needs = start.needs;
            let proves = match start.only {
                Only::No => true,
                only => only == Only::Items && side.in_list(here) || side.fills_shared(here),
            };
            if !proves || start.helper == tried || if home { start.inner } else { needs.home } || needs.vectors && !vectors {
                continue;
            }
            if start.next != u64::MAX {
                let behind = || {
                    start::next(side, here, (&|| self.marks(id), self.functions(id, again)), &mut self.prints.borrow_mut())
                };
                if start.next & *next.get_or_insert_with(behind) == 0 {
                    continue;
                }
            }
            // A script may have thousands of them, but few are there at a place.
            turns += 1;
            if turns > SOME && !self.lines && !self.in_scope(id, start.helper, side.ir.op(here).pc) {
                continue;
            }
            // Of many that do the same the first from each scope is enough.
            let like_of = |start: &Start| {
                let site = self.site(start.helper).map(|site| site.home);
                (self.likeness(start.helper), start.op, site, self.has_name(start.helper))
            };
            let like = (turns > SOME && !self.lines && !again).then(|| like_of(start));
            if let Some(like) = like.filter(|like| alike.contains(like)) {
                row.leave_out(|other| other.helper < id && like_of(other) == like);
                continue;
            }
            let note = |alike: &mut Vec<_>| alike.extend(like.filter(|_| alike.len() < SOME));
            // Nearly every place on the line of a function is a copy of it. Without
            // lines nearly none is.
            let has = Needs { home, vectors, ..Needs::default() };
            if !self.lines && !bare && !like.is_some_and(|like| fits.contains(&like)) {
                let sure = start.sure.get_or_init(|| {
                    let helper = self.helper(start.helper, again).expect("it has starts");
                    self.shape_of(start.helper, again).sure_of(helper, &|| self.marks(start.helper), start)
                });
                if !self.prints.borrow_mut().have(sure, (side, here), &|| self.marks(id))
                    || !self.goes_on((id, side, here), start, has, again)
                {
                    note(&mut alike);
                    continue;
                }
                note(&mut fits);
            }
            let Some(helper) = self.helper(start.helper, again) else { continue };
            // A function of a table that only calls another one says nothing new.
            let own = |op: OpId| {
                !helper.alone(op) && !matches!(helper.ir.op(op).form, Form::Restored(_)) && helper.ir.op(op).code != LOP_RETURN
            };
            if !self.visible(id, side, start.helper, here)
                || again && !(0..helper.ir.ops.len() as u32).any(|op| own(OpId(op))) && !self.has_name(start.helper)
            {
                continue;
            }
            note(&mut alike);
            let last = std::mem::replace(&mut tried, start.helper);
            let kind = (start.loops != 0, bare);
            let found = begin(side, here, start.loops, after)
                .and_then(|first| self.compare((id, side, first, after), (start.helper, helper, start.op), (kind, again), scratch));
            let Some(found) = found else {
                // It may be one that starts with another operation.
                if self.lines && !bare && !self.goes_on((id, side, here), start, has, again) {
                    tried = last;
                }
                continue;
            };
            if !self.in_scope(id, start.helper, side.ir.op(here).pc) {
                continue;
            }
            let sure = !found.assumed || found.size >= 3 || found.size * 2 >= helper.ir.ops.len() - lone(helper);
            if !self.lines && !sure {
                continue;
            }
            // Of copies as long the outermost function, which comes last.
            // Without lines two functions may be alike: then the one from the
            // nearer scope, and the first.
            // A function of a table is another way to the local one it calls.
            let better = |best: &Copy<'_>| {
                let home = |id: ProtoId| self.site(id).map(|site| site.home);
                match (self.has_name(best.helper), self.has_name(start.helper)) {
                    (true, false) => best.found.size < found.size,
                    (false, true) => best.found.size <= found.size,
                    _ => {
                        best.found.end < found.end
                            || best.found.end == found.end
                                && (self.lines || home(start.helper) < home(best.helper))
                    }
                }
            };
            if best.as_ref().is_none_or(better) {
                best = Some(Copy { helper: start.helper, found });
            }
        }
        best
    }

    /// A function to compare with. `again`: with its calls, if it has any.
    fn helper<'l>(&self, id: ProtoId, again: bool) -> Option<&'l Side<'l>>
    where
        'r: 'l,
    {
        match self.again[id.index()].get().filter(|_| again) {
            Some(side) => side.as_deref(),
            None => self.raw(id).map(|side| side as &Side<'_>),
        }
    }

    /// Of one that has [`Start`]s.
    fn shape_of(&self, id: ProtoId, again: bool) -> &Shape {
        self.known[id.index()].shapes[usize::from(again)].get().expect("it has starts")
    }

    /// See [`Shape::goes_on`].
    fn goes_on(
        &mut self,
        (id, side, here): (ProtoId, &Side<'_>, OpId),
        start: &start::Start,
        has: Needs,
        again: bool,
    ) -> bool {
        let (mut ahead, mut walk) = (std::mem::take(&mut self.ahead), std::mem::take(&mut self.walk));
        if ahead.is_empty() {
            places(side, here, (&|| self.marks(id), self.functions(id, again)), &mut self.prints.borrow_mut(), &mut ahead);
        }
        let helper = self.helper(start.helper, again).expect("it has starts");
        let goes_on = self.shape_of(start.helper, again).goes_on((helper, &|| self.marks(start.helper)), start, has, &ahead, &mut walk);
        (self.ahead, self.walk) = (ahead, walk);
        goes_on
    }

    fn compare<'l>(
        &mut self,
        (caller, side, start, after): (ProtoId, &'l Side<'l>, OpId, OpId),
        (helper, ours, from): (ProtoId, &'l Side<'l>, OpId),
        (kind, again): ((bool, bool), bool),
        scratch: &mut Scratch<'l>,
    ) -> Option<Found<'l>>
    where
        'r: 'l,
    {
        let places = self.places(caller, side, helper)?;
        let slots = self.slots(caller).to_vec();
        let written = self.shape_of(helper, again).written;
        let functions = |id| self.functions(id, again).to_vec();
        let (our, their) = (functions(helper), functions(caller));
        let functions = Functions { ours: &our, theirs: &their };
        // What the caller does first is known if somebody looked ahead for it.
        let hopes = self.ahead.first().filter(|_| !kind.1).map_or_else(Vec::new, |first| {
            self.shape_of(helper, again).hopes((ours, &|| self.marks(helper)), first)
        });
        let least = self.stores_before(side, (start, after), ours, from, &places);
        let first = if self.lines { moves_before(side, (least, after), ours, from) } else { least };
        let lines = &ours.ir.lines;
        let span = (lines.iter().copied().filter(|&line| line != 0).min(), lines.iter().copied().max());
        let lines = span.0.zip(span.1).filter(|_| self.lines);
        for start in [Some(first), (first != least).then_some(least)].into_iter().flatten() {
            let ours = (ours, written, places.as_slice(), hopes.as_slice());
            let mut compare = Compare::new(&mut self.pool, ours, (side, &slots, start), functions, kind, scratch);
            let found = compare.run(|compare| compare.finish(lines));
            compare.recycle(scratch);
            if let Some((found, size)) = found {
                return Some(Found { size, ..found });
            }
        }
        None
    }

    /// Where the copy starts if the function stores in variables of the caller
    /// above the operation both begin with: there that is a move. `after`: the
    /// end of the last copy; `from`: that operation of the function.
    fn stores_before(
        &self,
        side: &Side<'_>,
        (start, after): (OpId, OpId),
        ours: &Side<'_>,
        from: OpId,
        places: &[Variable],
    ) -> OpId {
        let stores = ours.ir.ops[..from.index()].iter().filter(|op| op.code == LOP_SETUPVAL);
        let mut regs: Vec<Reg> = stores.filter_map(|op| {
            match places[usize::from(ours.ir.code[op.pc.index()].b)] {
                Variable::Cell(reg) => Some(reg),
                _ => None,
            }
        }).collect();
        let ir = &side.ir;
        let (mut first, mut at) = (start, start);
        while !regs.is_empty() && at > after && side.alone(OpId(at.0 - 1)) && ir.op(OpId(at.0 - 1)).block == ir.op(start).block {
            at.0 -= 1;
            if self.lines && !ours.ir.lines.contains(&ir.recorded(at)) {
                break;
            }
            let count = regs.len();
            regs.retain(|&reg| !ir.op(at).writes.range().any(|value| ir.values[value].reg == reg));
            if regs.len() != count {
                first = at;
            }
        }
        first
    }

    // ---- names of values across functions

    /// Whether a function can be called at a place: it is made on every way
    /// there. A function that is never stored in anything but its variable
    /// stays what it is.
    fn visible(&self, caller: ProtoId, side: &Side<'_>, helper: ProtoId, op: OpId) -> bool {
        let (Some(&creation), Some(named)) = (self.site(helper), self.name_of(helper)) else { return false };
        // Code nothing leads to makes none.
        let made = |side: &Side<'_>, pc: Pc| Some(side.ir.by_pc[pc.index()]).filter(|&op| side.ir.block(side.ir.op(op).block).live);
        if creation.home == caller {
            return made(side, named).is_some_and(|made| side.dominates(made, op) && side.reaches(made, op));
        }
        let mut inner = caller;
        loop {
            let Some(&site) = self.site(inner) else { return false };
            if site.home == creation.home {
                let Some(home) = self.raw(site.home) else { return false };
                return made(home, named).zip(made(home, site.pc))
                    .is_some_and(|(made, site)| home.dominates(made, site) && home.reaches(made, site));
            }
            inner = site.home;
        }
    }

    /// The last word of what gives a function its name. A table has one behind
    /// its constructor, and the functions in there cannot call each other
    /// through it.
    fn name_of(&self, id: ProtoId) -> Option<Pc> {
        if self.has_name(id) { self.site(id).map(|site| site.pc) } else { self.member(id).map(|member| member.2) }
    }

    /// Whether the variable of a function is there at a word of another one, as
    /// far as registers tell.
    fn in_scope(&self, caller: ProtoId, helper: ProtoId, mut place: Pc) -> bool {
        let Some(&Creation { home, pc, .. }) = self.site(helper) else { return false };
        let mut inner = caller;
        while inner != home {
            let Some(site) = self.site(inner) else { return false };
            (inner, place) = (site.home, site.pc);
        }
        pc < place && place < self.scope_end(helper)
    }

    /// Where the register of a function goes to something else: there it is no
    /// variable any more.
    fn scope_end(&self, id: ProtoId) -> Pc {
        *self.known[id.index()].ended.get_or_init(|| {
            let end = || {
                let ir = &self.raw(self.site(id)?.home)?.ir;
                let made = ir.by_pc[self.name_of(id)?.index()];
                let value = ir.op(made).writes.range().next().map_or_else(|| ir.operands(made)[0], |value| ValueId(value as u32));
                let reg = ir.value(value).reg;
                // Or a call has its frame there.
                let over = |op: &&ssa::Op| {
                    ir.values[op.writes.range()].iter().any(|value| value.reg == reg)
                        || op.code == LOP_CALL && op.form == Form::Plain && ir.code[op.pc.index()].a <= reg.0
                };
                ir.ops[made.index() + 1..].iter().find(over).map(|op| op.pc)
            };
            end().unwrap_or(Pc(u32::MAX))
        })
    }

    /// One number for all functions with the same code on the same variables.
    fn likeness(&self, id: ProtoId) -> u64 {
        *self.known[id.index()].likeness.get_or_init(|| start::likeness(self.program.function(id), self.marks(id)))
    }

    fn slots(&self, id: ProtoId) -> &[u8] {
        self.known[id.index()].slots.get_or_init(|| {
            let variables = self.variables(id);
            // `local b = a` leaves one value with two names.
            let first = |(at, variable): (usize, &Option<Identity>)| {
                variable.and_then(|_| variables.iter().position(|other| other == variable)).unwrap_or(at) as u8
            };
            variables.iter().enumerate().map(first).collect()
        })
    }

    /// See [`Functions::ours`]: none until calls are back.
    fn functions(&self, id: ProtoId, again: bool) -> &[Option<(ProtoId, Pc)>] {
        if !again {
            return &[];
        }
        self.known[id.index()].functions.get_or_init(|| self.variables(id).iter().map(|variable| {
            let Some(Identity::Value(home, Held { value, epoch: 0 })) = *variable else { return None };
            let ir = &self.raw(home)?.ir;
            let maker = ir.op(ir.maker(value)?);
            maker.closure.known().then_some((home, maker.pc))
        }).collect())
    }

    /// Two upvalues have the same number if they are one variable.
    fn marks(&self, id: ProtoId) -> &[u64] {
        self.known[id.index()].marks.get_or_init(|| {
            let captures = self.site(id).map_or(&[][..], |site| {
                self.raw(site.home).map_or(&[], |home| home.ir.given(site.pc))
            });
            self.variables(id).iter().enumerate().map(|(slot, &variable)| match (variable, captures.get(slot)) {
                (Some(Identity::Value(home, held)), _) => mark([home.0, 0, held.value.0, held.epoch]),
                (Some(Identity::Cell(home, reg, opening)), _) => mark([home.0, 1, u32::from(reg.0), opening]),
                (None, Some(&Capture::Parent(slot))) => {
                    self.marks(self.site(id).expect("it has captures").home)[usize::from(slot)]
                }
                (None, _) => mark([id.0, 2, slot as u32, 0]),
            }).collect()
        })
    }

    fn shape(&self, id: ProtoId, side: &Side<'_>, again: bool) -> &Shape {
        self.known[id.index()].shapes[usize::from(again)].get_or_init(|| {
            let own = self.site(id).and_then(|site| {
                let home = self.raw(site.home)?;
                let made = home.ir.by_pc[site.pc.index()];
                Some(home.ir.given(site.pc).iter().map(|&of| match of {
                    // With calls put back values have other numbers.
                    Capture::Value(value) if !again => Some(start::before(home, value, home.before(made))),
                    Capture::Parent(_) => None,
                    _ => Some(Operand::Any),
                }).collect())
            });
            Box::new(Shape::new(side, self.functions(id, again), own.unwrap_or_default()))
        })
    }

    /// Where the caller has each variable the helper captures.
    fn places(&self, caller: ProtoId, side: &Side<'_>, helper: ProtoId) -> Option<Vec<Variable>> {
        let creation = self.site(helper)?;
        if creation.home == caller {
            let made = side.ir.by_pc[creation.pc.index()];
            return Some(side.ir.given(creation.pc).iter().map(|&capture| match capture {
                Capture::Value(value) => Variable::Value(side.read(value, side.before(made))),
                Capture::Shared(value) => Variable::Cell(side.ir.value(value).reg),
                Capture::Parent(slot) => Variable::Slot(self.slots(caller)[usize::from(slot)]),
                Capture::Hidden(_) => Variable::Unknown,
            }).collect());
        }
        if self.program.slots(helper).is_empty() {
            return Some(Vec::new());
        }
        let theirs = self.variables(caller);
        Some(self.variables(helper).iter().map(|&variable| {
            let slot = variable.and_then(|_| theirs.iter().position(|&other| other == variable));
            slot.map_or(Variable::Unknown, |slot| Variable::Slot(slot as u8))
        }).collect())
    }

    fn variables(&self, id: ProtoId) -> &[Option<Identity>] {
        self.known[id.index()].variables.get_or_init(|| {
            let count = self.program.slots(id).len();
            let Some((site, home)) = self.site(id).and_then(|site| Some((site, self.raw(site.home)?))) else {
                return vec![None; count];
            };
            let made = home.ir.by_pc[site.pc.index()];
            let at = home.before(made);
            let captures = home.ir.given(site.pc).iter();
            let variables = captures.map(|&capture| match capture {
                Capture::Value(value) => Some(Identity::Value(site.home, home.read(value, at))),
                Capture::Shared(value) => {
                    let reg = home.ir.value(value).reg;
                    Some(Identity::Cell(site.home, reg, home.opening(reg, at)))
                }
                Capture::Parent(slot) => self.variables(site.home)[usize::from(slot)],
                Capture::Hidden(_) => None,
            });
            // Code nothing leads to captures nothing.
            variables.chain(std::iter::repeat(None)).take(count).collect()
        })
    }

    // ---- the calls

    /// What stands for the copies, among the calls that are back already. None
    /// if one of those takes something from inside a copy that is no result.
    fn restored(&mut self, side: &Side<'_>, calls: &[Restored], copies: &[Copy<'_>]) -> Option<Vec<Restored>> {
        let ir = &side.ir;
        let mut all = Vec::with_capacity(calls.len() + copies.len());
        for copy in copies {
            let creation = self.site(copy.helper)?;
            let member = if self.has_name(copy.helper) { None } else { self.member(copy.helper) };
            let pc = member.map_or(creation.pc, |(table, ..)| table);
            let home = creation.home;
            let callee = if home == ir.proto() { Callee::Made(pc) } else { Callee::Outer { home, pc } };
            let start = ir.op(copy.found.start).pc;
            let unsaid = copy.found.arguments.iter().enumerate().filter(|(_, argument)| matches!(argument, Handed::Unsaid));
            let unsaid = unsaid.map(|(index, _)| Unsaid { helper: copy.helper, index, caller: ir.proto(), start });
            let arguments = self.handed(side, copies, copy)?;
            let helper = self.program.function(copy.helper);
            let filled = !helper.is_vararg
                && arguments.len() == usize::from(helper.num_parameters)
                && matches!(arguments.last(), Some(Place::Made { .. } | Place::Entered { .. }));
            all.push(Restored {
                helper: copy.helper,
                start,
                end: ir.op(copy.found.end).pc,
                callee,
                member: member.map(|member| member.1),
                arguments,
                results: copy.found.results.iter().map(|result| result.0).collect(),
                keeps: copy.found.keeps.clone(),
                held: self.held(side, copy),
                exact: copy.found.exact,
                filled,
            });
            self.unsaid.extend(unsaid);
        }
        for call in calls {
            let outer = all[..copies.len()].partition_point(|outer| outer.end <= call.start);
            if all[..copies.len()].get(outer).is_some_and(|outer| outer.start <= call.start) {
                continue;
            }
            let reader = ir.by_pc[call.start.index()];
            let arguments = side.handed(reader).into_iter().zip(&call.arguments);
            let arguments = arguments.map(|(argument, &before)| match argument {
                Handed::Value(value) => place(side, copies, value, reader),
                _ => Some(before),
            });
            all.push(Restored { arguments: arguments.collect::<Option<_>>()?, ..call.clone() });
        }
        all.sort_unstable_by_key(|call| call.start);
        Some(all)
    }

    /// See [`Restored::held`]. What a frame takes is moved there in any case.
    fn held(&self, side: &Side<'_>, copy: &Copy<'_>) -> Vec<u8> {
        let ir = &side.ir;
        let mut held = Vec::new();
        let mut places = None;
        let (start, end) = (copy.found.start, copy.found.end);
        // Without lines a copy starts with its first other operation.
        let block = ir.block(ir.op(start).block).ops.start;
        let first = (block..start.0).rev().take_while(|&op| side.alone(OpId(op))).last().unwrap_or(start.0);
        for op in (first..end.0).map(OpId).filter(|&op| ir.op(op).code == LOP_MOVE) {
            // Code nothing leads to writes no value.
            let Some(value) = ir.op(op).writes.range().next().map(|value| ValueId(value as u32)) else { continue };
            let reader = ir.value(value).reader;
            if !(start..end).contains(&reader) || ir.op(reader).code == LOP_RETURN || framed(ir, reader, value) {
                continue;
            }
            let from = ir.word(op).b;
            let places = places.get_or_insert_with(|| self.places(ir.proto(), side, copy.helper).unwrap_or_default());
            let slots = places.iter().enumerate().filter(|(_, place)| matches!(place, Variable::Cell(reg) if reg.0 == from));
            held.extend(slots.map(|(slot, _)| slot as u8));
        }
        held
    }

    /// The arguments by where their values are made. `copies`: all others.
    fn handed(&self, side: &Side<'_>, copies: &[Copy<'_>], copy: &Copy<'_>) -> Option<Vec<ssa::Place>> {
        copy.found.arguments.iter().map(|argument| match *argument {
            Handed::Value(value) => place(side, copies, value, copy.found.start),
            Handed::Constant(constant) => Some(match constant {
                Const::Nil => ssa::Place::Nil,
                Const::Boolean(value) => ssa::Place::Boolean(value),
                Const::Number(bits) => ssa::Place::Number(f64::from_bits(bits)),
                Const::Integer(value) => ssa::Place::Integer(value),
                Const::String(text) => ssa::Place::String(text),
                Const::Other(constant) => {
                    let of = |id: ProtoId| {
                        let at = self.program.function(id).constants.iter().position(|other| std::ptr::eq(other, constant))?;
                        Some(ssa::Place::Constant(id, at as u32))
                    };
                    of(side.ir.proto()).or_else(|| of(copy.helper))?
                }
            }),
            Handed::Unsaid => Some(ssa::Place::Unsaid),
            Handed::Nothing => Some(ssa::Place::Nothing),
        }).collect()
    }
}

/// A value of the caller by where it is made, for a call at `reader`. One made
/// in another copy has to be a result of that call.
fn place(side: &Side<'_>, copies: &[Copy<'_>], mut value: ValueId, reader: OpId) -> Option<ssa::Place> {
    let ir = &side.ir;
    loop {
        let &Value { reg, definition, .. } = ir.value(value);
        let (op, made) = match definition {
            Definition::Parameter => return Some(ssa::Place::Entered { pc: Pc(0), reg }),
            Definition::Result(op) => (op, true),
            Definition::Join { block, .. } => (OpId(ir.block(block).ops.start), false),
        };
        // Behind a loop that starts with the copy, its variable is a result.
        let result = |found: &Found<'_>| found.start < reader && found.results.iter().any(|result| result.1 == value);
        // They stand in order.
        let next = copies.get(copies.partition_point(|copy| copy.found.end <= op)).map(|copy| &copy.found);
        let of = next.filter(|found| op > found.start || op == found.start && (made || result(found)));
        let Some(found) = of else {
            let pc = ir.op(op).pc;
            return Some(if made { ssa::Place::Made { pc, reg } } else { ssa::Place::Entered { pc, reg } });
        };
        // It may have been moved to where the caller wants it.
        let landed = |of: ValueId| {
            of == value || of.known() && ir.maker(of).is_some_and(|maker| ir.op(maker).code == LOP_MOVE && ir.operands(maker)[0] == value)
        };
        if let Some(&(reg, _)) = found.results.iter().find(|result| landed(result.1)) {
            return Some(ssa::Place::Made { pc: ir.op(found.start).pc, reg });
        }
        // A copy of a value from outside.
        value = ir.operands(ir.maker(value).filter(|&maker| ir.op(maker).code == LOP_MOVE)?)[0];
    }
}

/// Whether a function only asks if its first argument counts as true.
fn is_flag(side: &Side<'_>) -> bool {
    let ir = &side.ir;
    ir.value(ValueId(0)).joined == 0
        && (0..ir.ops.len() as u32).map(OpId).all(|op| {
            let mut reads = ir.operands(op).iter().enumerate().filter(|(_, value)| value.0 == 0);
            match plain(ir.op(op).code) {
                LOP_JUMPIF | LOP_JUMPIFNOT | LOP_NOT => true,
                LOP_AND => reads.all(|(at, _)| at == 0),
                _ => reads.next().is_none(),
            }
        })
}

/// Whether an operation loads a constant for the plain call behind a fast path:
/// that has the line of whatever stood before.
fn fallback(side: &Side<'_>, op: OpId) -> bool {
    op.0 > 0 && {
        let before = side.ir.op(OpId(op.0 - 1));
        before.form == Form::Dead && matches!(before.code, LOP_FASTCALL2K | LOP_FASTCALL2 | LOP_FASTCALL3 | LOP_MOVE)
    }
}

/// Where the copy begins: a function that starts with loops starts with the
/// first operation of the outer one.
fn begin(side: &Side<'_>, op: OpId, loops: u32, after: OpId) -> Option<OpId> {
    let ir = &side.ir;
    let (mut at, mut start, mut left) = (op, op, loops);
    while left > 0 {
        let id = ir.op(at).block;
        if ir.block(id).ops.start == at.0
            && ir.entries(id).iter().any(|&edge| ir.edges[edge.index()].source >= id)
        {
            (start, left) = (at, left - 1);
        }
        if at <= after || !side.alone(OpId(at.0 - 1)) {
            break;
        }
        at.0 -= 1;
    }
    (start != op || loops == 0 || left == 0).then_some(start)
}

/// How many operations of a function only move values.
fn lone(side: &Side<'_>) -> usize {
    (0..side.ir.ops.len() as u32).filter(|&op| side.alone(OpId(op))).count()
}

fn each_line(lines: &[u32], mut visit: impl FnMut(u32)) {
    let mut before = 0;
    for &line in lines {
        if line != before && line != 0 {
            visit(line);
        }
        before = line;
    }
}
