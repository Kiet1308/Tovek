//! Luau has room for 200 variables in scope. A function with more had blocks
//! that ended, as registers are a stack; nothing else is left of them. Where
//! too many would be in scope, the shortest stretches whose variables are not
//! used behind them are put into `do ... end`, and no more than are needed.

use super::{variables::Variables, *};
use crate::op_code::OpCode::*;

/// The variables Luau has room for.
const ROOM: usize = 200;
/// The registers it has for them and what stands above them.
const REGISTERS: usize = 255;

/// A variable from its declaration to the end of the last statement that has
/// to do with it.
#[derive(Clone, Copy, Debug)]
struct Life {
    range: u32,
    start: OpId,
    end: OpId,
    /// It can stand in a block that begins with it.
    movable: bool,
}

/// Put blocks around variables if a function has more than Luau has room for.
/// `size`: how many registers its bytecode uses.
pub(super) fn scopes(
    ir: &Ir<'_>,
    size: u8,
    operands: &Operands,
    variables: &Variables,
    ranges: &Ranges,
    plan: &mut Plan,
) -> Result<(), Fault> {
    let flags = plan.tails.len();
    let size = usize::from(size);
    if plan.vars.len() + flags <= ROOM.min(REGISTERS - size.min(REGISTERS)) {
        return Ok(());
    }
    // Two variables may have had one register, one after the other. What stood
    // above all of them, calls and lists, needs as much room as before.
    let mut taken = [false; 256];
    plan.vars.iter().for_each(|var| taken[usize::from(var.reg.0)] = true);
    let below = taken[..size.min(REGISTERS)].iter().filter(|&&taken| taken).count();
    let room = ROOM.min(REGISTERS + below - size.min(REGISTERS));
    let mut lives = lives(ir, operands, variables, ranges, plan);
    // A name nothing reads takes room others need.
    let mut kept = unnamed(ir, operands, variables, plan).into_iter();
    lives.retain(|_| kept.next() == Some(true));
    // Outer ranges come first, and what they hold counts for the inner ones.
    lives.sort_unstable_by_key(|life| (life.start, life.range));
    let mut held = vec![0usize; ranges.ranges.len()];
    let mut by_range = lives.clone();
    by_range.sort_by_key(|life| life.range);
    let mut most = 0;
    for longest in [4, 8, 16, 32, 64, 128, 256, usize::MAX] {
        plan.scopes.clear();
        let over = crowded(&lives, ranges, &plan.scopes, &mut held);
        if over + flags <= room {
            return Ok(());
        }
        for own in by_range.chunk_by(|a, b| a.range == b.range) {
            stretches(own, longest, &mut plan.scopes);
        }
        plan.scopes.sort_unstable_by_key(|scope| (scope.first, std::cmp::Reverse(scope.last)));
        most = crowded(&lives, ranges, &plan.scopes, &mut held) + flags;
        if most <= room {
            return Ok(());
        }
    }
    // Not all of them need a register: Luau works constants out.
    if most <= ROOM {
        return Ok(());
    }
    Err(Pc(0).fault("more variables at once than Luau has room for"))
}

/// Calls whose one result only has a name become calls for nothing. By
/// variable: whether it is still one.
fn unnamed(ir: &Ir<'_>, operands: &Operands, variables: &Variables, plan: &mut Plan) -> Vec<bool> {
    let mut kept = vec![true; plan.vars.len()];
    for (at, op) in ir.ops.iter().enumerate() {
        let value = op.writes.start as usize;
        if plan.acts[at] == Act::Store
            && op.writes.len() == 1
            && matches!(op.code, LOP_CALL | LOP_NAMECALL)
            && operands.of[value].uses == 0
            && ir.values[value].joined == 0
            && !operands.of[value].captured
            && !variables.takes_several(plan.variable[value])
        {
            kept[plan.variable[value].index()] = false;
            plan.variable[value] = VarId::NONE;
            plan.acts[at] = Act::Statement;
        }
    }
    kept
}

/// The largest number of variables in scope at once.
fn crowded(lives: &[Life], ranges: &Ranges, scopes: &[Scope], held: &mut [usize]) -> usize {
    held.fill(0);
    let mut most = 0;
    // The blocks open, each with its range and what that held before.
    let mut open: Vec<(OpId, u32, usize)> = Vec::new();
    let mut next = 0;
    for life in lives {
        while let Some(&(last, range, before)) = open.last()
            && last < life.start
        {
            held[range as usize] = before;
            open.pop();
        }
        while let Some(scope) = scopes.get(next).filter(|scope| scope.first <= life.start) {
            next += 1;
            open.push((scope.last, life.range, held[life.range as usize]));
        }
        held[life.range as usize] += 1;
        let mut count = 0;
        let mut range = life.range;
        loop {
            count += held[range as usize];
            if ranges.ranges[range as usize].depth == 0 {
                break;
            }
            range = ranges.ranges[range as usize].parent;
        }
        most = most.max(count);
    }
    most
}

/// Blocks for the variables of one range whose life is short: up to `longest`
/// others begin before it ends.
fn stretches(own: &[Life], longest: usize, scopes: &mut Vec<Scope>) {
    let end = own.iter().map(|life| life.end).max().unwrap_or(OpId(0));
    let mut at = 0;
    while at < own.len() {
        let first = &own[at];
        let (mut last, mut next) = (first.end, at + 1);
        let short = |life: &Life| {
            let from = own.partition_point(|other| other.start <= life.start);
            own.partition_point(|other| other.start <= life.end) - from < longest
        };
        let mut fits = first.movable && short(first);
        while fits && let Some(life) = own.get(next).filter(|life| life.start <= last) {
            fits = short(life);
            last = last.max(life.end);
            next += 1;
        }
        // What stands last in its block ends with it anyway.
        if fits && last < end {
            scopes.push(Scope { first: first.start, last });
        }
        at = if fits { next } else { at + 1 };
    }
}

fn lives(ir: &Ir<'_>, operands: &Operands, variables: &Variables, ranges: &Ranges, plan: &Plan) -> Vec<Life> {
    let count = ir.ops.len();
    // By operation: the statement of its own range it is in ends there.
    let mut ends: Vec<OpId> = (0..count as u32).map(OpId).collect();
    let mut opened = vec![OpId::NONE; ranges.ranges.len()];
    for assignment in &plan.multiples {
        let stores = &plan.stores[assignment.stores.range()];
        let last = stores.iter().copied().max().expect("two stores or more");
        stores.iter().for_each(|store| ends[store.index()] = last);
    }
    // An operand is read where its statement stands.
    for at in (0..count).rev() {
        let op = &ir.ops[at];
        let reader = match plan.acts[at] {
            Act::Literal(id) | Act::Entry(id) => {
                let literal = plan.literals[id.index()];
                let table = ir.op(literal.table).writes.start as usize;
                if literal.last.index() != at {
                    literal.last
                } else if plan.variable[table].known() {
                    continue;
                } else {
                    operands.of[table].reader
                }
            }
            Act::Place if op.writes.is_empty() => ir.packs[op.produces.index()].consumer,
            Act::Place | Act::Forward => operands.of[op.writes.start as usize].reader,
            _ => continue,
        };
        if reader.known() {
            ends[at] = ends[at].max(ends[reader.index()]);
        }
    }
    let mut cover = |first: OpId, last: OpId, range: u32| {
        for at in first.index()..=last.index() {
            if ranges.of[ir.ops[at].block.index()] == range {
                ends[at] = ends[at].max(last);
            }
        }
    };
    let end = |block: BlockId| OpId(ir.block(block).ops.end - 1);
    for choice in &plan.choices {
        cover(choice.head, end(choice.last), ranges.of[ir.op(choice.head).block.index()]);
    }
    for (at, range) in ranges.ranges.iter().enumerate().skip(1) {
        // The first operation of the statement, and the last of all its arms.
        let last = end(BlockId(range.end.0 - 1));
        let first = match range.around {
            Some(around) if ir.op(range.opener).form == Form::Step => {
                OpId(ir.block(plan.loops[around as usize].head).ops.start)
            }
            _ => range.opener,
        };
        opened[at] = first;
        cover(first, last, range.parent);
    }
    for tail in &plan.tails {
        let first = OpId(ir.block(tail.body).ops.start);
        cover(first, end(BlockId(tail.join.0 - 1)), ranges.of[tail.body.index()]);
    }
    let lift = |mut op: OpId, range: u32| {
        let mut inner = ranges.of[ir.op(op).block.index()];
        while inner != range && ranges.ranges[inner as usize].depth > 0 {
            op = opened[inner as usize];
            inner = ranges.ranges[inner as usize].parent;
        }
        // A statement inside a longer one of the same range.
        let mut last = ends[op.index()];
        while ends[last.index()] > last && ranges.of[ir.op(last).block.index()] == range {
            last = ends[last.index()];
        }
        last
    };
    let mut lives: Vec<Life> = Vec::with_capacity(plan.vars.len());
    for (at, var) in plan.vars.iter().enumerate() {
        let (range, start, movable) = match var.home {
            Home::Parameter => (0, OpId(0), false),
            Home::Loop(header) => (ranges.of[ir.op(header).block.index() + 1], header, false),
            Home::At(op) => (variables.range(at), op, true),
            Home::Before(op) => {
                (variables.range(at), op, ir.ops.get(op.index()).is_some_and(|op| op.form != Form::Step))
            }
        };
        lives.push(Life { range, start, end: start, movable });
    }
    let mut touch = |var: VarId, op: OpId| {
        if let Some(life) = lives.get_mut(var.index()) {
            life.end = life.end.max(lift(op, life.range));
        }
    };
    for (at, op) in ir.ops.iter().enumerate() {
        let id = OpId(at as u32);
        plan.operands(op).iter().for_each(|&read| touch(plan.variable[read.index()], id));
        op.writes.range().for_each(|value| touch(plan.variable[value], id));
    }
    for (at, value) in ir.values.iter().enumerate().skip(ir.joins as usize) {
        if let Definition::Join { block, .. } = value.definition {
            touch(plan.variable[at], OpId(ir.block(block).ops.start));
        }
    }
    for choice in &plan.choices {
        touch(plan.variable[choice.output.index()], choice.head);
    }
    for (at, op) in ir.ops.iter().enumerate() {
        if let Form::Restored(call) = op.form
            && let Callee::Made(pc) = ir.restored[call as usize].callee
        {
            touch(plan.variable[ir.op(ir.by_pc[pc.index()]).writes.start as usize], OpId(at as u32));
        }
    }
    // One that calls put back name in the functions inside can be called by
    // every closure made behind it.
    for &Named { pc, .. } in ir.called.iter().filter(|named| !named.here) {
        let var = plan.variable[ir.op(ir.by_pc[pc.index()]).writes.start as usize];
        let range = lives.get(var.index()).map_or(0, |life| life.range);
        let inside = |site: &&Site| ranges.encloses(range, ranges.of[ir.op(site.op).block.index()]);
        if let (Some(life), Some(site)) = (lives.get_mut(var.index()), ir.closures.iter().rev().find(inside)) {
            life.end = life.end.max(lift(site.op, range));
        }
    }
    lives
}
