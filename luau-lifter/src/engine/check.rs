//! The proof that a [`Plan`] says what the bytecode does. The program the plan
//! describes is run here once, statement by statement, in the order Luau
//! evaluates it: its own jumps, its own variables, its own temporaries. What it
//! does is held against the [`Ir`] at every step:
//!
//! * [`control`]: each way out of a block goes where the statement there sends
//!   it, and [`groups`]: a condition asks what the jumps ask;
//! * [`state`]: a variable that is read holds the value the operation read, on
//!   every way to that place;
//! * [`flags`]: what a jump past code skips is skipped by the program;
//! * [`values`]: what a script can notice happens once and in the order of the
//!   operations, and [`tables`]: so do the entries of a literal. Of most
//!   statements [`row`] tells that by where the operations stand;
//! * [`cells`]: a variable that closures share is the register they share, and
//!   is made anew exactly when Luau makes a new cell.
//!
//! Nothing here comes from [`super::decide`] but the types. A claim of the plan
//! is never taken for true: it is only what the printed program is read from.
//! All of it is one walk over the operations; an edge costs as much as there
//! are variables in scope that take more than one value.

mod cells;
mod control;
mod flags;
mod groups;
mod row;
mod state;
mod tables;
#[cfg(test)]
mod tests;
mod values;

use super::{decide::*, program::Program, ssa::*};
use crate::op_code::OpCode::*;

const NONE: u32 = u32::MAX;

/// So many variables can be in scope at once, and so many can a function take
/// from those around it.
const LOCALS: u32 = 200;
const UPVALUES: usize = 200;

/// Nested expressions are walked by recursion. Luau's parser gives up sooner.
const DEEPEST: u32 = 1000;

/// A value with the copies seen through.
#[derive(Clone, Copy)]
struct Copied {
    from: ValueId,
    /// The MOVE that took it out of its register; none if it is no copy.
    at: OpId,
}

/// What is known about a variable of the plan.
#[derive(Clone, Copy)]
struct Known {
    /// How many values it takes, and the first of them.
    values: u32,
    value: ValueId,
    /// The last operation or join that may store into it.
    stored: u32,
    /// The last closure that takes a copy of it.
    copied: u32,
    /// The last closure that shares it, and the register it shares.
    shared: u32,
    cell: Reg,
    declared: bool,
    /// Its one value is there from the declaration on: nothing to follow.
    plain: bool,
    /// Where [`Workspace::now`] has it, unless it is plain.
    slot: u32,
}

/// Storage that goes from function to function.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    // ---- by value
    copies: Vec<Copied>,
    // ---- by variable
    vars: Vec<Known>,
    /// Those declared alone, by the operation below.
    before: Vec<(OpId, VarId)>,
    // ---- by operation
    seen: Vec<bool>,
    // ---- by literal
    filled: Vec<row::Filled>,
    // ---- by block
    /// The straight line it is part of: two blocks with one number run both or
    /// none. 0 until it is known.
    line: Vec<u32>,
    /// The loop it is in; 1 is the function itself, 0 is not known yet.
    turn: Vec<u32>,
    /// The next block control gets to.
    alive: Vec<u32>,
    /// The first of the ways that lead there, an index into `ways`.
    reached: Vec<u32>,
    /// Whether the turn of a loop can go on from it to the next one; made for
    /// one loop at a time.
    round: Vec<bool>,
    /// The choice whose first test ends it. Empty without choices.
    choices: Vec<ChoiceId>,
    // ---- by edge
    /// Its place among the ways into its target. Empty without joins.
    place: Vec<u32>,
    // ---- in order
    ways: Vec<state::Way>,
    states: Vec<state::State>,
    kept: Vec<state::Slot>,
    kept_cells: Vec<cells::Cell>,
    stack: Vec<row::Waiting>,
    frames: Vec<control::Frame>,
    rounds: Vec<control::Round>,
    /// Beside [`Plan::tails`], as far as they began.
    guards: Vec<flags::Guard>,
    scope: Vec<VarId>,
    now: Vec<state::Slot>,
    cells: Vec<cells::Cell>,
    tokens: Vec<state::Token>,
    carried: Vec<(u32, u32)>,
    steps: Vec<groups::Step>,
    labels: Vec<u32>,
    exits: Vec<groups::Exit>,
    /// Empty blocks something was sent through that jumps to another one.
    through: Vec<u32>,
}

/// The program does something else. [`Checker::wrong`] has what: every operation
/// that runs gives a [`Proof`] back, so it has to fit into a register.
struct Wrong;

type Proof<T = ()> = Result<T, Wrong>;

struct Checker<'x, 'a> {
    ir: &'x Ir<'a>,
    plan: &'x Plan,
    work: &'x mut Workspace,
    // ---- where the walk is
    /// The operation of the statement that runs.
    at: OpId,
    /// The operations since the last statement, and the one the walk over the
    /// block is at.
    row: row::Row,
    here: OpId,
    /// The straight line and the loop it is in.
    line: u32,
    turn: u32,
    /// Lines and loops given out so far.
    lines: u32,
    turns: u32,
    depth: u32,
    /// When something was done last that a script can notice, and when a
    /// variable was read last that others change. Both by [`values::when`].
    clock: state::Clock,
    /// The variable the closure at hand is stored in and holds itself.
    own: VarId,
    /// The choice that is being stored in a variable.
    choosing: ChoiceId,
    next_before: usize,
    /// The first operation above which something may begin or end.
    next_begin: OpId,
    next_scope: usize,
    next_loop: usize,
    next_tail: usize,
    next_join: u32,
    /// The state `now` is, if it was kept and nothing changed since.
    state: u32,
    /// Something is shared with closures.
    shares: bool,
    /// Nodes of conditions that ran.
    nodes: usize,
    // ---- to compare at the end
    /// Operations that do something: how many there are in the blocks the walk
    /// was at, and how many ran.
    acting: u32,
    acted: u32,
    /// Blocks that control gets to: how many there are, and how many of them the
    /// walk was at.
    live: u32,
    met: u32,
    /// Ways out of blocks: how many there are and how many led on.
    leaving: u32,
    led: u32,
    wrong: std::cell::Cell<Fault>,
}

/// Accepts a plan if the program it describes does what the function does.
pub(in crate::engine) fn check(
    program: &Program<'_>,
    ir: &Ir<'_>,
    plan: &Plan,
    work: &mut Workspace,
) -> Result<(), Fault> {
    let fits = plan.reads.len() == ir.reads.len()
        && plan.variable.len() == ir.values.len()
        && plan.chosen.len() == ir.values.len()
        && plan.acts.len() == ir.ops.len()
        && plan.reversed.len() == ir.ops.len()
        && plan.ends.len() == ir.blocks.len();
    if !fits {
        return Err(Pc(0).fault("the plan of another function"));
    }
    let mut checker = Checker {
        ir,
        plan,
        work,
        at: OpId(0),
        row: row::Row::from(OpId(0)),
        here: OpId(0),
        line: 0,
        turn: 0,
        lines: 0,
        turns: 0,
        depth: 0,
        clock: state::Clock::default(),
        own: VarId::NONE,
        choosing: ChoiceId::NONE,
        next_before: 0,
        next_begin: OpId(0),
        next_scope: 0,
        next_loop: 0,
        next_tail: 0,
        next_join: ir.joins,
        state: NONE,
        shares: false,
        nodes: 0,
        acting: 0,
        acted: 0,
        live: 0,
        met: 0,
        leaving: 0,
        led: 0,
        wrong: std::cell::Cell::new(Pc(0).fault("")),
    };
    checker.proven(program).map_err(|Wrong| checker.wrong.get())
}

impl Checker<'_, '_> {
    fn proven(&mut self, program: &Program<'_>) -> Proof {
        self.upvalues(program)?;
        self.prepare()?;
        self.walk()?;
        self.finish()
    }

    fn fault<T>(&self, op: OpId, reason: &'static str) -> Proof<T> {
        self.wrong(self.ir.ops.get(op.index()).map_or(Pc(0), |op| op.pc), reason)
    }

    #[cold]
    fn wrong<T>(&self, pc: Pc, reason: &'static str) -> Proof<T> {
        self.wrong.set(pc.fault(reason));
        Err(Wrong)
    }

    /// A call put back names its function, which may be a variable further out
    /// that this function did not have before.
    fn upvalues(&self, program: &Program<'_>) -> Proof {
        if self.ir.restored.is_empty() {
            return Ok(());
        }
        let mut outer: Vec<_> = (self.ir.restored.iter())
            .filter_map(|call| match call.callee {
                Callee::Outer { home, pc } => Some((home, pc)),
                _ => None,
            })
            .collect();
        outer.sort_unstable();
        outer.dedup();
        if program.slots(self.ir.proto()).len() + outer.len() > UPVALUES {
            return self.wrong(Pc(0), "more variables from outside than a function can have");
        }
        Ok(())
    }

    /// See through the copies, and count what each variable takes.
    fn prepare(&mut self) -> Proof {
        let (ir, plan) = (self.ir, self.plan);
        let work = &mut *self.work;
        macro_rules! anew {
            ($($name:ident: $value:expr, $count:expr;)+) => {$( work.$name.clear(); work.$name.resize($count, $value); )+};
        }
        let blocks = ir.blocks.len();
        anew! {
            vars: Known {
                values: 0, value: ValueId::NONE, stored: 0, copied: NONE, shared: NONE, cell: Reg(0), declared: false,
                plain: false, slot: NONE,
            }, plan.vars.len();
            seen: false, ir.ops.len();
            filled: row::Filled::default(), plan.literals.len();
            line: 0, blocks;
            turn: 0, blocks;
            alive: blocks as u32, blocks + 1;
            reached: NONE, blocks + 1;
        }
        macro_rules! emptied {
            ($($name:ident),+) => {$( work.$name.clear(); )+};
        }
        emptied!(
            copies, before, choices, place, ways, states, kept, kept_cells, frames, rounds, guards, scope, now, cells,
            tokens, carried, stack, steps, labels, exits, through
        );
        if ir.joins as usize != ir.values.len() {
            work.place.resize(ir.edges.len(), 0);
            for block in &ir.blocks {
                for (at, edge) in ir.into[block.into.range()].iter().enumerate() {
                    work.place[edge.index()] = at as u32;
                }
            }
        }
        work.copies.extend((0..ir.values.len() as u32).map(|value| Copied { from: ValueId(value), at: OpId::NONE }));
        for (at, block) in ir.blocks.iter().enumerate().rev() {
            work.alive[at] = if block.live { at as u32 } else { work.alive[at + 1] };
            self.leaving += if block.live { block.out.len() as u32 } else { 0 };
            self.live += u32::from(block.live);
        }
        for (at, act) in plan.acts.iter().enumerate() {
            let op = &ir.ops[at];
            if *act == Act::Forward && op.form != Form::Dead && ir.block(op.block).live {
                if op.code != LOP_MOVE {
                    return self.wrong(op.pc, "no copy to see through");
                }
                let from = work.copies[ir.reads[op.reads.start as usize].index()];
                work.copies[op.writes.start as usize] =
                    if from.at.known() { from } else { Copied { from: from.from, at: OpId(at as u32) } };
            }
        }
        // Every copy stands above all that reads it.
        let another = |(read, seen): (&ValueId, &ValueId)| work.copies[read.index()].from != *seen;
        if let Some(read) = ir.reads.iter().zip(&plan.reads).position(another) {
            let reader = ir.ops.iter().find(|op| op.reads.contains(read)).map_or(Pc(0), |op| op.pc);
            return self.wrong(reader, "an operand that is another value");
        }
        for (at, (value, &var)) in ir.values.iter().zip(&plan.variable).enumerate() {
            if !var.known() || work.copies[at].at.known() {
                continue;
            }
            let Some(known) = work.vars.get_mut(var.index()) else {
                return self.wrong(Pc(0), "a variable the plan does not have");
            };
            let stored = match value.definition {
                Definition::Parameter => 0,
                Definition::Result(op) => match plan.acts[op.index()] {
                    Act::Literal(id) => plan.literals.get(id.index()).map_or(0, |literal| literal.last.0),
                    _ => op.0,
                },
                Definition::Join { block, .. } => ir.block(block).ops.start,
            };
            known.stored = known.stored.max(stored);
            known.values += 1;
            if known.values == 1 {
                known.value = ValueId(at as u32);
            }
        }
        for (at, var) in plan.vars.iter().enumerate() {
            let known = &mut work.vars[at];
            known.plain = known.values == 1
                && match (var.home, ir.value(known.value).definition) {
                    (Home::At(_), _) => true,
                    (Home::Parameter, Definition::Parameter) => true,
                    (Home::Loop(header), Definition::Result(op)) => header == op,
                    _ => false,
                };
            if let Home::Before(op) = var.home {
                work.before.push((op, VarId(at as u32)));
            }
        }
        work.before.sort_unstable();
        for tail in &plan.tails {
            // Nothing jumps out of a stretch behind its end.
            if let (How::Flag(flag) | How::Further(flag), Some(end)) = (tail.how, ir.blocks.get(tail.tail.index()))
                && let Some(known) = work.vars.get_mut(flag.index())
            {
                known.stored = known.stored.max(end.ops.start);
            }
        }
        if !plan.choices.is_empty() {
            work.choices.resize(blocks, ChoiceId::NONE);
            for (at, choice) in plan.choices.iter().enumerate() {
                let Some(head) = ir.ops.get(choice.head.index()) else {
                    return self.wrong(Pc(0), "a choice without a test");
                };
                let there = &mut work.choices[head.block.index()];
                if there.known() || ir.end(head.block) != choice.head {
                    return self.wrong(head.pc, "a choice that begins with no test of its own");
                }
                *there = ChoiceId(at as u32);
            }
        }
        if !ir.captures.is_empty() || !ir.called.is_empty() {
            self.captures()?;
        }
        Ok(())
    }

    /// Everything that is there was said, once.
    fn finish(&mut self) -> Proof {
        let guarded = self.work.guards.iter().all(|guard| guard.begun);
        if self.next_loop != self.plan.loops.len()
            || self.next_tail != self.plan.tails.len()
            || !guarded
            || self.next_scope != self.plan.scopes.len()
        {
            return self.wrong(Pc(0), "a loop or a `do` that stands nowhere");
        }
        if self.acted != self.acting || self.met != self.live {
            let missing = |&at: &usize| {
                let op = &self.ir.ops[at];
                values::acts(op) && self.ir.block(op.block).live && !self.work.seen[at]
            };
            let first = (0..self.ir.ops.len()).find(missing).map_or(OpId::NONE, |at| OpId(at as u32));
            return self.fault(first, "an operation the program leaves out");
        }
        if self.led != self.leaving {
            return self.wrong(Pc(0), "a jump the program leaves out");
        }
        Ok(())
    }
}
