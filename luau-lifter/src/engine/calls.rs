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
mod operation;
mod side;

use super::{
    program::Program,
    ssa::{self, *},
};
use crate::op_code::OpCode::*;
use compare::{Compare, Key, Scratch, Variable, key, load, operand, plain};
use constant::{Const, Pool};
use ends::{Found, Handed};
use side::{Held, Side};
use std::cell::{OnceCell, RefCell};

/// What the chunk gets back.
#[derive(Default)]
pub(in crate::engine) struct Recovered<'a> {
    calls: Vec<Vec<Restored>>,
    counts: Vec<u32>,
    /// Strings only an argument has, numbered on behind those of the chunk.
    pub texts: Vec<Box<str>>,
    raw: Vec<Option<Ir<'a>>>,
}

impl<'a> Recovered<'a> {
    /// The calls of a function in the order of its code.
    pub fn calls(&self, id: ProtoId) -> &[Restored] {
        self.calls.get(id.index()).map_or(&[], Vec::as_slice)
    }

    /// How many places call a function that Luau had copied it to.
    pub fn count(&self, id: ProtoId) -> u32 {
        self.counts.get(id.index()).copied().unwrap_or(0)
    }

    /// The function without any call put back, if it was built on the way.
    pub fn raw(&mut self, id: ProtoId) -> Option<Ir<'a>> {
        self.raw.get_mut(id.index())?.take()
    }
}

/// Larger functions are never copied.
const MOST_WORDS: usize = 4096;
const MOST_PARAMETERS: u8 = 64;
const MOST_UPVALUES: usize = 200;
/// How deep calls in calls are put back.
const DEPTH: usize = 6;

/// An operation a copy of a function can start with.
#[derive(Clone, Copy)]
struct Start<'a> {
    line: u32,
    key: Key,
    /// A constant it has whatever the arguments are.
    constant: Option<Const<'a>>,
    helper: ProtoId,
    /// Loops that start before it.
    loops: u32,
}

pub(in crate::engine) fn recover<'a>(program: &'a Program<'a>, work: &mut Workspace) -> Recovered<'a> {
    if !program.protos.iter().any(|proto| proto.shares_lines) || !program.lines_tell() || program.texts.environment {
        return Recovered::default();
    }
    let count = program.protos.len();
    let calls: Vec<OnceCell<Vec<Restored>>> = (0..count).map(|_| OnceCell::new()).collect();
    let raw: Vec<OnceCell<Option<Side<'a>>>> = (0..count).map(|_| OnceCell::new()).collect();
    let mut finder = Finder {
        program,
        work: RefCell::new(work),
        calls: &calls,
        raw: &raw,
        again: (0..count).map(|_| OnceCell::new()).collect(),
        variables: (0..count).map(|_| OnceCell::new()).collect(),
        pool: Pool::new(program),
        scratch: Scratch::default(),
    };
    finder.by_lines();
    let texts = finder.pool.texts;
    let calls: Vec<Vec<Restored>> = calls.into_iter().map(|calls| calls.into_inner().unwrap_or_default()).collect();
    let mut counts = vec![0; count];
    for call in calls.iter().flatten() {
        counts[call.helper.index()] += 1;
    }
    let raw = raw.into_iter().map(|side| Some(side.into_inner()??.ir)).collect();
    Recovered { calls, counts, texts, raw }
}

/// What an upvalue is, whichever function asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Identity {
    Value(ProtoId, Held),
    /// A register, and the last scope that ended in it before.
    Cell(ProtoId, Reg, u32),
}

struct Finder<'s, 'a, 'w> {
    program: &'a Program<'a>,
    work: RefCell<&'w mut Workspace>,
    calls: &'s [OnceCell<Vec<Restored>>],
    /// Functions as they are; none for one that cannot be built.
    raw: &'s [OnceCell<Option<Side<'a>>>],
    /// Functions with their calls put back.
    again: Vec<OnceCell<Option<Side<'s>>>>,
    variables: Vec<OnceCell<Vec<Option<Identity>>>>,
    pool: Pool<'s>,
    scratch: Scratch<'s>,
}

/// A copy that was found.
struct Copy<'s> {
    helper: ProtoId,
    found: Found<'s>,
}

impl<'s, 'a: 's> Finder<'s, 'a, '_> {
    fn raw(&self, id: ProtoId) -> Option<&'s Side<'a>> {
        self.raw[id.index()].get_or_init(|| {
            let ir = ssa::build(self.program, id, &[], &mut self.work.borrow_mut()).ok()?;
            Some(Side::new(self.program, ir))
        }).as_ref()
    }

    fn by_lines(&mut self) {
        let program = self.program;
        // The last function with code on each line.
        let mut last: Vec<u32> = Vec::new();
        let ids = || (0..program.protos.len() as u32).map(ProtoId);
        for id in ids() {
            each_line(program.lines(id), |line| {
                if last.len() <= line as usize {
                    last.resize(line as usize + 1, 0);
                }
                last[line as usize] = id.0;
            });
        }
        let mut starts = Vec::new();
        for id in ids().filter(|&id| self.eligible(id)) {
            let mut copied = false;
            each_line(program.lines(id), |line| copied |= last[line as usize] > id.0);
            if copied && let Some(side) = self.raw(id) {
                let first = starts.len();
                self.starts(side, id, &mut starts);
                let mut at = 0;
                starts.retain(|start: &Start| {
                    at += 1;
                    at <= first || last[start.line as usize] > id.0
                });
            }
        }
        if starts.is_empty() {
            return;
        }
        starts.sort_by_key(|start| start.line);
        // By line: where its functions are in `starts`.
        let mut of_line = last;
        of_line.fill(0);
        for start in &starts {
            of_line[start.line as usize] += 1;
        }
        let mut sum = 0;
        for count in &mut of_line {
            sum += std::mem::replace(count, sum);
        }
        of_line.push(sum);
        let on = |line: u32| &starts[of_line[line as usize] as usize..of_line[line as usize + 1] as usize];

        for id in ids().filter(|&id| program.proto(id).shares_lines) {
            let mut some = false;
            each_line(program.lines(id), |line| some |= on(line).iter().any(|start| start.helper < id));
            if some && let Some(side) = self.raw(id) {
                let copies = self.scan(id, side, on);
                if !copies.is_empty() {
                    let calls = self.restored(side, &copies);
                    self.calls[id.index()].set(calls).expect("each function once");
                }
            }
        }
    }

    /// Whether the compiler may have copied a function, and the copy can be
    /// told and called.
    fn eligible(&self, id: ProtoId) -> bool {
        let function = self.program.function(id);
        !function.is_vararg
            && function.num_parameters <= MOST_PARAMETERS
            && function.instructions.len() <= MOST_WORDS
            && self.program.made_once(id)
    }

    /// The operations a copy can start with, whatever its arguments are: those
    /// behind others that may leave nothing.
    fn starts(&self, side: &'s Side<'s>, helper: ProtoId, starts: &mut Vec<Start<'s>>) {
        let ir = &side.ir;
        let mut seen = vec![false; ir.ops.len()];
        let mut todo = vec![(OpId(0), 0)];
        let mut budget = 256;
        while let Some((op, loops)) = todo.pop() {
            budget -= 1;
            if budget == 0 {
                return;
            }
            if std::mem::replace(&mut seen[op.index()], true) {
                continue;
            }
            let code = plain(ir.op(op).code);
            let mut go = |edge: EdgeId, counted: bool| {
                let target = ir.edges[edge.index()].target;
                let begins = ir.entries(target).iter().any(|&edge| ir.edges[edge.index()].source >= target);
                todo.push((side.enter(edge), loops + u32::from(begins && counted)));
            };
            let mut absent = side.alone(op);
            if !absent {
                if code == LOP_RETURN {
                    continue;
                }
                let constant = match code {
                    LOP_GETTABLE | LOP_SETTABLE | LOP_JUMPIFEQ | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN
                    | LOP_JUMPXEQKS => match operand(side, op, 1) {
                        Err(constant) => Some(constant),
                        Ok(value) => load(side, side.read(value, side.before(op)).value),
                    },
                    _ => None,
                };
                starts.push(Start { line: ir.line(op), key: key(side, op), constant, helper, loops });
                let out = ir.block(ir.op(op).block).out;
                if side.question(op).is_some_and(|question| question.value.is_none()) {
                    out.range().for_each(|edge| go(EdgeId(edge as u32), true));
                    continue;
                }
                if code == LOP_FORNPREP {
                    go(EdgeId(out.start + 1), false);
                    continue;
                }
                absent = match code {
                    LOP_GETUPVAL | LOP_SETUPVAL | LOP_NOT | LOP_AND | LOP_OR | LOP_MINUS | LOP_LENGTH | LOP_CONCAT
                    | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_NAMECALL
                    | LOP_GETTABLE => true,
                    LOP_GETIMPORT | LOP_CALL => ir.op(op).builtin.is_some_and(Pool::folds),
                    _ => side.question(op).is_some(),
                };
            }
            if absent && let Some((next, edge)) = side.follow(op) {
                if edge.known() { go(edge, true) } else { todo.push((next, loops)) }
            }
        }
    }

    /// Every copy in a function, from its start on.
    fn scan<'l>(&mut self, id: ProtoId, side: &'s Side<'s>, on: impl Fn(u32) -> &'l [Start<'s>]) -> Vec<Copy<'s>>
    where
        's: 'l,
    {
        let ir = &side.ir;
        let mut copies: Vec<Copy<'s>> = Vec::new();
        let mut op = OpId(0);
        while op.index() < ir.ops.len() {
            let here = op;
            op.0 += 1;
            let starts = on(ir.line(here));
            if starts.is_empty() || side.alone(here) || !ir.block(ir.op(here).block).live {
                continue;
            }
            let own = key(side, here);
            let mut best: Option<Copy<'s>> = None;
            let mut tried = ProtoId::NONE;
            for start in starts.iter().filter(|start| start.key == own && start.helper < id) {
                if start.helper == tried || !fits(side, here, start) || !self.visible(id, side, start.helper, here) {
                    continue;
                }
                tried = start.helper;
                let Some(helper) = self.raw(start.helper) else { continue };
                let after = copies.last().map_or(OpId(0), |copy| copy.found.end);
                let Some(first) = begin(side, here, start.loops, after) else { continue };
                let Some(found) = self.compare((id, side), (start.helper, helper), first) else { continue };
                // Of copies as long the outermost function, which comes last.
                if best.as_ref().is_none_or(|best| best.found.end <= found.end) {
                    best = Some(Copy { helper: start.helper, found });
                }
            }
            if let Some(copy) = best
                && self.handed(side, &copies, &copy).is_some()
            {
                op = copy.found.end;
                copies.push(copy);
            }
        }
        copies
    }

    fn compare(
        &mut self,
        (caller, side): (ProtoId, &'s Side<'s>),
        (helper, ours): (ProtoId, &'s Side<'s>),
        start: OpId,
    ) -> Option<Found<'s>> {
        let places = self.places(caller, side, helper)?;
        let parameters = u32::from(ours.ir.parameters);
        let written = ours.ir.values[parameters as usize..].iter().fold(0u64, |written, value| {
            if u32::from(value.reg.0) < parameters { written | 1 << value.reg.0 } else { written }
        });
        let mut compare = Compare::new(&mut self.pool, (ours, written, &places), (side, start), &mut self.scratch);
        let lines = &ours.ir.lines;
        let span = (lines.iter().copied().filter(|&line| line != 0).min(), lines.iter().copied().max());
        let lines = span.0.zip(span.1);
        let found = compare.run(|compare| compare.finish(lines));
        compare.recycle(&mut self.scratch);
        found.map(|found| found.0)
    }

    // ---- names of values across functions

    /// Whether a function can be called at a place: it is made on every way
    /// there. A function that is never stored in anything but its variable
    /// stays what it is.
    fn visible(&self, caller: ProtoId, side: &Side<'_>, helper: ProtoId, op: OpId) -> bool {
        let Some(&creation) = self.program.creation(helper) else { return false };
        let made = |side: &Side<'_>, pc: Pc| Some(side.ir.by_pc[pc.index()]).filter(|&op| side.ir.op(op).pc == pc);
        if creation.home == caller {
            return made(side, creation.pc).is_some_and(|made| side.dominates(made, op));
        }
        let mut inner = caller;
        loop {
            let Some(&site) = self.program.creation(inner) else { return false };
            if site.home <= inner {
                return false;
            }
            if site.home == creation.home {
                let Some(home) = self.raw(site.home) else { return false };
                return made(home, creation.pc).zip(made(home, site.pc)).is_some_and(|(made, site)| home.dominates(made, site));
            }
            inner = site.home;
        }
    }

    /// Where the caller has each variable the helper captures.
    fn places(&self, caller: ProtoId, side: &Side<'_>, helper: ProtoId) -> Option<Vec<Variable>> {
        let creation = self.program.creation(helper)?;
        if creation.home == caller {
            let made = side.ir.by_pc[creation.pc.index()];
            return Some(side.captures(made).iter().map(|&capture| match capture {
                Capture::Value(value) => Variable::Value(side.read(value, side.before(made))),
                Capture::Shared(value) => Variable::Cell(side.ir.value(value).reg),
                Capture::Parent(slot) => Variable::Slot(slot),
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
        self.variables[id.index()].get_or_init(|| {
            self.program.slots(id).iter().map(|slot| {
                let root = slot.root?;
                let home = self.raw(root.home)?;
                let made = home.ir.by_pc[root.pc.index()];
                let index = root.pc.0 - home.ir.op(made).pc.0 - 1;
                Some(match *home.captures(made).get(index as usize)? {
                    Capture::Value(value) => Identity::Value(root.home, home.read(value, home.before(made))),
                    Capture::Shared(_) => Identity::Cell(root.home, root.reg, home.opening(root.reg, home.before(made))),
                    Capture::Parent(_) => return None,
                })
            }).collect()
        })
    }

    // ---- the calls

    fn restored(&self, side: &Side<'_>, copies: &[Copy<'_>]) -> Vec<Restored> {
        let ir = &side.ir;
        copies.iter().enumerate().map(|(at, copy)| {
            let creation = self.program.creation(copy.helper).expect("it is made somewhere");
            let callee = if creation.home == ir.proto() {
                Callee::Made(creation.pc)
            } else {
                Callee::Outer { home: creation.home, pc: creation.pc }
            };
            Restored {
                helper: copy.helper,
                start: ir.op(copy.found.start).pc,
                end: ir.op(copy.found.end).pc,
                callee,
                arguments: self.handed(side, &copies[..at], copy).expect("asked before"),
                results: copy.found.results.iter().map(|result| result.0).collect(),
                keeps: copy.found.keeps.clone(),
                exact: copy.found.exact,
            }
        }).collect()
    }

    /// The arguments by where their values are made.
    fn handed(&self, side: &Side<'_>, before: &[Copy<'_>], copy: &Copy<'_>) -> Option<Vec<ssa::Place>> {
        copy.found.arguments.iter().map(|argument| match *argument {
            Handed::Value(value) => place(side, before, value),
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
            Handed::Unsaid | Handed::Nothing => Some(ssa::Place::Nil),
        }).collect()
    }
}

/// A value of the caller by where it is made. One made in a copy before has to
/// be a result of that call.
fn place(side: &Side<'_>, before: &[Copy<'_>], mut value: ValueId) -> Option<ssa::Place> {
    let ir = &side.ir;
    loop {
        let &Value { reg, definition, .. } = ir.value(value);
        let (op, made) = match definition {
            Definition::Parameter => return Some(ssa::Place::Entered { pc: Pc(0), reg }),
            Definition::Result(op) => (op, true),
            Definition::Join { block, .. } => (OpId(ir.block(block).ops.start), false),
        };
        let of = before.iter().map(|copy| &copy.found).find(|found| {
            op < found.end && (op > found.start || made && op == found.start)
        });
        let Some(found) = of else {
            let pc = ir.op(op).pc;
            return Some(if made { ssa::Place::Made { pc, reg } } else { ssa::Place::Entered { pc, reg } });
        };
        if let Some(&(reg, _)) = found.results.iter().find(|result| result.1 == value) {
            return Some(ssa::Place::Made { pc: ir.op(found.start).pc, reg });
        }
        // A copy of a value from outside.
        value = ir.operands(ir.maker(value).filter(|&maker| ir.op(maker).code == LOP_MOVE)?)[0];
    }
}

/// Whether an operation of the caller has the constant of the function's.
fn fits(side: &Side<'_>, op: OpId, start: &Start<'_>) -> bool {
    let Some(constant) = start.constant else { return true };
    let is = |index| match operand(side, op, index) {
        Err(other) => other == constant,
        Ok(value) => load(side, side.read(value, side.before(op)).value) == Some(constant),
    };
    is(1) || side.question(op).is_some() && is(0)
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

fn each_line(lines: &[u32], mut visit: impl FnMut(u32)) {
    let mut before = 0;
    for &line in lines {
        if line != before && line != 0 {
            visit(line);
        }
        before = line;
    }
}
