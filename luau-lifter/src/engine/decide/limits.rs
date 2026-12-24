//! Luau has room for 200 variables in scope. A function with more had blocks
//! that ended, as registers are a stack; nothing else is left of them. Where
//! too many would be in scope, the shortest stretches whose variables are not
//! used behind them are put into `do ... end`, and no more than are needed.

use super::{variables::Variables, *};
use crate::op_code::OpCode::*;
use std::{cmp::Reverse, collections::BinaryHeap};

/// The variables Luau has room for.
const ROOM: usize = 200;
/// The registers it has for them and what stands above them.
const REGISTERS: usize = 255;
/// Those of a loop that counts.
const LOOP: usize = 3;

/// A variable from its declaration to the end of the last statement that has
/// to do with it.
#[derive(Clone, Copy, Debug)]
struct Life {
    var: VarId,
    range: u32,
    start: OpId,
    end: OpId,
    /// It can stand in a block that begins with it.
    movable: bool,
}

/// The statement in front of a rest that a flag skips. A block that begins in
/// it ends in it: the question about the flag stands beside the statement.
#[derive(Clone, Copy, Debug)]
struct Cut {
    range: u32,
    first: OpId,
    /// Where the rest begins.
    rest: OpId,
}

impl Cut {
    fn of(ir: &Ir<'_>, ranges: &Ranges, tail: &Tail) -> Option<Self> {
        let begin = |block: BlockId| OpId(ir.block(block).ops.start);
        let own = Self { range: list(ranges, tail), first: begin(tail.body), rest: begin(tail.tail) };
        matches!(tail.how, How::Flag(_)).then_some(own)
    }

    fn parts(&self, first: &Life, last: OpId) -> bool {
        self.range == first.range && self.first <= first.start && first.start < self.rest && self.rest <= last
    }
}

/// The range a tail is a statement of: its body can begin with a loop.
fn list(ranges: &Ranges, tail: &Tail) -> u32 {
    let mut range = ranges.of[tail.body.index()];
    while ranges.ranges[range as usize].end <= tail.tail && ranges.ranges[range as usize].depth > 0 {
        range = ranges.ranges[range as usize].parent;
    }
    range
}

/// Put blocks around variables if a function has more than Luau has room for.
/// `size`: how many registers its bytecode uses.
pub(super) fn scopes(
    ir: &Ir<'_>,
    style: Style,
    size: u8,
    operands: &Operands,
    variables: &Variables,
    ranges: &Ranges,
    plan: &mut Plan,
) -> Result<(), Fault> {
    let flags = plan.tails.len();
    let size = usize::from(size);
    let room = ROOM.min(REGISTERS - size.min(REGISTERS));
    // Each name for nothing is one for a value.
    let most = plan.vars.len() + if ir.values.len() + flags > room { nameless(ir, ranges, plan).count() } else { 0 };
    plan.full = most + flags + LOOP > room;
    if most + flags <= room {
        return Ok(());
    }
    let mut lives = lives(ir, operands, variables, ranges, plan);
    // A name nothing reads takes room others need.
    let mut kept = unnamed(ir, operands, variables, plan).into_iter();
    lives.retain(|_| kept.next() == Some(true));
    lives.extend(nameless(ir, ranges, plan));
    // Outer ranges come first, and what they hold counts for the inner ones. The
    // parameters are there before the first statement.
    lives.sort_unstable_by_key(|life| (life.start, life.range, life.movable));
    let cuts: Vec<Cut> = plan.tails.iter().filter_map(|tail| Cut::of(ir, ranges, tail)).collect();
    let needs = needs(ir, ranges, plan);
    let mut most = fit(&lives, &needs, &cuts, ranges, flags, plan);
    if most > ROOM && style != Style::Readable {
        share(&mut lives, operands, ranges.ranges.len(), plan);
        most = fit(&lives, &needs, &cuts, ranges, flags, plan);
    }
    plan.full = most + LOOP > ROOM;
    // Not all of them need a register: Luau works constants out.
    let bare = |scopes: &[Scope]| crowded(&lives, &[], ranges, scopes, &mut vec![0; ranges.ranges.len()]) + flags;
    if most <= ROOM || bare(&plan.scopes) <= ROOM || fit(&lives, &[], &cuts, ranges, flags, plan) <= ROOM {
        return Ok(());
    }
    Err(Pc(0).fault("more variables at once than Luau has room for"))
}

/// The `_` of `local a, _, b = f()`, of the parameters and of loops: they are in
/// scope as long as the others of their block.
fn nameless<'a>(ir: &'a Ir<'_>, ranges: &'a Ranges, plan: &'a Plan) -> impl Iterator<Item = Life> + 'a {
    let life = |range, start, movable| Life { var: VarId::NONE, range, start, end: start, movable };
    let parameters = plan.variable[..usize::from(ir.parameters)].iter().filter(|var| !var.known());
    let results = ir.ops.iter().enumerate().flat_map(move |(at, op)| {
        let of = &plan.variable[op.writes.range()];
        let looped = matches!(op.form, Form::For { .. });
        let last = match plan.acts[at] {
            _ if looped => of.len(),
            Act::Store => of.iter().rposition(|var| var.known()).map_or(0, |last| last + 1),
            Act::Statement if !matches!(op.code, LOP_CALL | LOP_NAMECALL) => of.len().min(1),
            _ => 0,
        };
        let range = ranges.of.get(op.block.index() + usize::from(looped)).copied().unwrap_or(0);
        of[..last].iter().filter(|var| !var.known()).map(move |_| life(range, OpId(at as u32), !looped))
    });
    parameters.map(move |_| life(0, OpId(0), false)).chain(results)
}

/// A statement that needs more registers above the variables than Luau has
/// beside 200 of them: a long list of arguments, and the loops around it.
#[derive(Clone, Copy, Debug)]
struct Need {
    at: OpId,
    range: u32,
    /// How many variables fewer there can be.
    more: usize,
}

fn needs(ir: &Ir<'_>, ranges: &Ranges, plan: &Plan) -> Vec<Need> {
    let mut hidden: Vec<usize> = Vec::with_capacity(ranges.ranges.len());
    for range in &ranges.ranges {
        let around = if range.depth == 0 { 0 } else { hidden[range.parent as usize] };
        let counts = range.around.is_some_and(|around| plan.loops[around as usize].kind == LoopKind::For);
        // `for k in t` has room for a second variable.
        let single = counts && matches!(ir.op(range.opener).form, Form::For { numeric: false, .. }) && ir.op(range.opener).writes.len() == 1;
        hidden.push(around + if counts { LOOP } else { 0 } + usize::from(single));
    }
    // How many registers of its statement are taken where a value, the results
    // of a call or an operation inside a chosen value begins. A reader comes
    // behind all it reads.
    let mut values = vec![0; ir.values.len()];
    let mut packs = vec![0; ir.packs.len()];
    let mut inside = vec![0; ir.ops.len()];
    let mut needs = Vec::new();
    for (at, op) in ir.ops.iter().enumerate().rev() {
        let taken = inside[at].max(match plan.acts[at] {
            Act::Place if op.writes.is_empty() => packs[op.produces.index()],
            Act::Place | Act::Forward => values[op.writes.start as usize],
            Act::Literal(id) | Act::Entry(id) => {
                values[ir.op(plan.literals[id.index()].table).writes.start as usize] + 1
            }
            _ => 0,
        });
        // Arguments and items stand side by side, also those that are variables;
        // any other operation reads a variable where it is.
        let row = matches!(op.code, LOP_CALL | LOP_NAMECALL | LOP_RETURN | LOP_SETLIST | LOP_CONCAT)
            || matches!(op.form, Form::For { .. } | Form::Restored(_));
        // Luau stores the items of a list by sixteen.
        let most = if op.code == LOP_SETLIST { 17 } else { usize::MAX };
        let mut held = 0;
        for &read in plan.operands(op) {
            let named = plan.variable[read.index()].known();
            if !named {
                let taken = taken + held.min(most);
                values[read.index()] = taken;
                if let Some(choice) = plan.choices.get(plan.chosen[read.index()].index()) {
                    let last = ir.block(choice.last).ops.end as usize;
                    inside[choice.head.index()..last].iter_mut().for_each(|inside| *inside = taken.max(*inside));
                }
            }
            held += usize::from(row || !named);
        }
        let mut held = taken + held.min(most);
        if op.consumes.known() {
            packs[op.consumes.index()] = held;
        }
        held = match op.code {
            LOP_RETURN => held,
            // The results stand where the function and its arguments did.
            LOP_CALL if op.form == Form::Plain => held.max(taken + op.writes.len()),
            _ => held + 1,
        };
        let range = ranges.of[op.block.index()];
        let more = (held + hidden[range as usize]).saturating_sub(REGISTERS - ROOM);
        if more > 0 {
            needs.push(Need { at: OpId(at as u32), range, more });
        }
    }
    needs.reverse();
    needs
}

/// Find the blocks that are needed, shorter ones first, for no more variables
/// at once than there is room for. If none of a length are enough, short ones
/// stand inside longer ones; if that is not either, the longest are left. Gives
/// how many variables there still are.
fn fit(lives: &[Life], needs: &[Need], cuts: &[Cut], ranges: &Ranges, flags: usize, plan: &mut Plan) -> usize {
    const LENGTHS: [usize; 8] = [4, 8, 16, 32, 64, 128, 256, usize::MAX];
    let alone = LENGTHS.map(|longest| (longest, false));
    let inside = LENGTHS.map(|longest| (longest, longest != LENGTHS[0]));
    let mut held = vec![0usize; ranges.ranges.len()];
    let mut by_range = lives.to_vec();
    by_range.sort_by_key(|life| life.range);
    plan.scopes.clear();
    let mut most = crowded(lives, needs, ranges, &plan.scopes, &mut held) + flags;
    for (longest, joins) in alone.into_iter().chain(inside).chain([(usize::MAX, false)]) {
        if most <= ROOM {
            break;
        }
        if !joins {
            plan.scopes.clear();
        }
        for own in by_range.chunk_by(|a, b| a.range == b.range) {
            stretches(own, cuts, longest, &mut plan.scopes);
        }
        plan.scopes.sort_unstable_by_key(|scope| (scope.first, Reverse(scope.last)));
        plan.scopes.dedup();
        most = crowded(lives, needs, ranges, &plan.scopes, &mut held) + flags;
    }
    most
}

/// No blocks part `b = f(a)`, `c = f(b)`, ...: there a variable takes over one
/// that is read for the last time in its own statement or above. Closures may
/// look at theirs later.
fn share(lives: &mut Vec<Life>, operands: &Operands, ranges: usize, plan: &mut Plan) {
    let mut held = vec![false; plan.vars.len()];
    for (value, &var) in plan.variable.iter().enumerate().filter(|(_, var)| var.known()) {
        held[var.index()] |= operands.of[value].captured || plan.vars[var.index()].shared;
    }
    let mut own: Vec<VarId> = (0..plan.vars.len() as u32).map(VarId).collect();
    // The lives that go on, with where the last variable in each began; by
    // range those that can be taken over, the one that ends first on top.
    let mut kept: Vec<(Life, OpId)> = Vec::with_capacity(lives.len());
    let mut free = vec![BinaryHeap::new(); ranges];
    for &life in &*lives {
        if !life.var.known() {
            kept.push((life, life.start));
            continue;
        }
        let at = life.var.index();
        let stored = matches!(plan.vars[at].home, Home::At(op) if plan.acts[op.index()] == Act::Store);
        if held[at] || !stored {
            kept.push((life, life.start));
            continue;
        }
        let free = &mut free[life.range as usize];
        let before = free.peek().map_or(kept.len(), |&Reverse((_, before))| before);
        let before = match kept.get_mut(before) {
            // Two results of one call are two variables.
            Some((taken, since)) if taken.end <= life.start && *since < life.start => {
                free.pop();
                own[at] = taken.var;
                (taken.end, *since) = (life.end, life.start);
                before
            }
            _ => {
                kept.push((life, life.start));
                kept.len() - 1
            }
        };
        free.push(Reverse((life.end, before)));
    }
    plan.variable.iter_mut().filter(|var| var.known()).for_each(|var| *var = own[var.index()]);
    *lives = kept.into_iter().map(|(life, _)| life).collect();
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

/// The largest number of variables in scope at once, and of those that take
/// the room of one.
fn crowded(lives: &[Life], needs: &[Need], ranges: &Ranges, scopes: &[Scope], held: &mut [usize]) -> usize {
    held.fill(0);
    let mut most = 0;
    // The blocks open, each with its range and what that held before.
    let mut open: Vec<(OpId, u32, usize)> = Vec::new();
    let close = |held: &mut [usize], open: &mut Vec<(OpId, u32, usize)>, at: OpId| {
        while let Some(&(last, range, before)) = open.last()
            && last < at
        {
            held[range as usize] = before;
            open.pop();
        }
    };
    let count = |held: &[usize], mut range: u32| {
        let mut count = held[range as usize];
        while ranges.ranges[range as usize].depth > 0 {
            range = ranges.ranges[range as usize].parent;
            count += held[range as usize];
        }
        count
    };
    let (mut next, mut need) = (0, 0);
    let behind = Life { var: VarId::NONE, range: 0, start: OpId::NONE, end: OpId::NONE, movable: false };
    for life in lives.iter().chain([&behind]) {
        // A variable is not there yet in the statement that makes it.
        while let Some(&Need { at, range, more }) = needs.get(need).filter(|need| need.at <= life.start) {
            need += 1;
            close(held, &mut open, at);
            most = most.max(count(held, range) + more);
        }
        if !life.start.known() {
            break;
        }
        close(held, &mut open, life.start);
        while let Some(scope) = scopes.get(next).filter(|scope| scope.first < life.start || scope.first == life.start && life.movable) {
            next += 1;
            open.push((scope.last, life.range, held[life.range as usize]));
        }
        held[life.range as usize] += 1;
        most = most.max(count(held, life.range));
    }
    most
}

/// Blocks for the variables of one range whose life is short: up to `longest`
/// others begin before it ends.
fn stretches(own: &[Life], cuts: &[Cut], longest: usize, scopes: &mut Vec<Scope>) {
    let end = own.iter().map(|life| life.end).max().unwrap_or(OpId(0));
    // Those behind that begin before all above them have ended go along into
    // the block. For each: the first that does not, and where the block ends;
    // and how many from there on live too long.
    let mut along = vec![(0, OpId(0)); own.len()];
    let mut long = vec![0; own.len() + 1];
    for (at, life) in own.iter().enumerate().rev() {
        let begun = |op: OpId| own.partition_point(|other| other.start <= op);
        long[at] = long[at + 1] + usize::from(begun(life.end) - begun(life.start) >= longest);
        let (mut next, mut last) = (at + 1, life.end);
        while own.get(next).is_some_and(|life| life.start <= last) {
            last = last.max(along[next].1);
            next = along[next].0;
        }
        along[at] = (next, last);
    }
    let mut at = 0;
    while let Some(first) = own.get(at) {
        let (next, last) = along[at];
        // `local a, b = f()`: one statement goes into the block with all it declares.
        let whole = at.checked_sub(1).is_none_or(|above| own[above].start < first.start || !own[above].movable);
        let fits = first.movable && whole && long[at] == long[next] && !cuts.iter().any(|cut| cut.parts(first, last));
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
    // By range: where the statement of the range around it ends that has it inside.
    let mut over = vec![OpId(0); ranges.ranges.len()];
    let mut cover = |first: OpId, last: OpId, range: u32| {
        let mut at = first.index();
        while at <= last.index() {
            let mut inner = ranges.of[ir.ops[at].block.index()];
            if inner == range || !ranges.encloses(range, inner) {
                ends[at] = if inner == range { ends[at].max(last) } else { ends[at] };
                at += 1;
                continue;
            }
            while ranges.ranges[inner as usize].parent != range {
                inner = ranges.ranges[inner as usize].parent;
            }
            let end = ranges.ranges[inner as usize].end;
            over[inner as usize] = over[inner as usize].max(last);
            at = ir.block(BlockId(end.0 - 1)).ops.end as usize;
        }
    };
    let end = |block: BlockId| OpId(ir.block(block).ops.end - 1);
    for choice in &plan.choices {
        let output = choice.output.index();
        let mut last = end(choice.last);
        // One without a variable is part of the statement that reads it.
        let reader = operands.of[output].reader;
        if reader.known() && !plan.variable[output].known() {
            last = last.max(reader);
        }
        cover(choice.head, last, ranges.of[ir.op(choice.head).block.index()]);
    }
    for range in ranges.ranges.iter().skip(1) {
        // The first operation of the statement, and the last of all its arms.
        let last = end(BlockId(range.end.0 - 1));
        let first = match range.around {
            Some(around) if ir.op(range.opener).form == Form::Step => {
                OpId(ir.block(plan.loops[around as usize].head).ops.start)
            }
            _ => range.opener,
        };
        cover(first, last, range.parent);
    }
    // No block ends in the condition of a `repeat`, which sees all of the body.
    for lasting in &plan.loops {
        let LoopKind::Repeat { from, .. } = lasting.kind else { continue };
        let ops = ir.block(from).ops.range();
        let says = |at: &usize| !matches!(plan.acts[*at], Act::Nothing | Act::Place | Act::Forward);
        let first = ops.clone().rev().find(says).map_or(ops.start, |at| at + 1);
        cover(OpId(first as u32), end(lasting.latch), ranges.of[from.index()]);
    }
    for tail in &plan.tails {
        let from = if matches!(tail.how, How::Flag(_)) { tail.tail } else { tail.body };
        cover(OpId(ir.block(from).ops.start), end(BlockId(tail.join.0 - 1)), list(ranges, tail));
    }
    let lift = |op: OpId, range: u32| {
        let mut inner = ranges.of[ir.op(op).block.index()];
        let mut last = ends[op.index()];
        while inner != range && ranges.ranges[inner as usize].depth > 0 {
            last = over[inner as usize];
            inner = ranges.ranges[inner as usize].parent;
        }
        // A statement inside a longer one of the same range.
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
        lives.push(Life { var: VarId(at as u32), range, start, end: start, movable });
    }
    let mut touch = |var: VarId, op: OpId| {
        if let Some(life) = lives.get_mut(var.index()) {
            life.end = life.end.max(lift(op, life.range));
        }
    };
    for (at, op) in ir.ops.iter().enumerate() {
        let id = OpId(at as u32);
        if operands.reads(ir, id, op) {
            plan.operands(op).iter().for_each(|&read| touch(plan.variable[read.index()], id));
        }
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
    for (_, made) in ir.named().filter(|(named, _)| !named.here) {
        let var = plan.variable[ir.op(made).writes.start as usize];
        let range = lives.get(var.index()).map_or(0, |life| life.range);
        let inside = |site: &&Site| ranges.encloses(range, ranges.of[ir.op(site.op).block.index()]);
        if let (Some(life), Some(site)) = (lives.get_mut(var.index()), ir.closures.iter().rev().find(inside)) {
            life.end = life.end.max(lift(site.op, range));
        }
    }
    // Outer ones come first. What began above the statement is there behind the rest.
    for tail in &plan.tails {
        let Some(Cut { range, first, .. }) = Cut::of(ir, ranges, tail) else { continue };
        let last = end(BlockId(tail.join.0 - 1));
        for life in lives.iter_mut().filter(|life| life.range == range && life.start < first && life.end >= first) {
            life.end = life.end.max(last);
        }
    }
    lives
}

#[cfg(test)]
mod tests {
    use super::*;

    fn life(var: u32, start: u32, end: u32) -> Life {
        Life { var: VarId(var), range: 0, start: OpId(start), end: OpId(end), movable: true }
    }

    #[test]
    fn a_block_holds_all_that_begins_before_it_ends() {
        let mut scopes = Vec::new();
        let own = [life(0, 1, 90), life(1, 2, 5), life(2, 4, 8), life(3, 9, 9), life(4, 20, 30), life(5, 30, 40)];
        stretches(&own, &[], 4, &mut scopes);
        let scopes: Vec<_> = scopes.iter().map(|scope| (scope.first.0, scope.last.0)).collect();
        assert_eq!(scopes, [(2, 8), (9, 9), (20, 40)]);
    }

    #[test]
    fn no_block_begins_in_a_statement_and_ends_in_the_rest_a_flag_skips() {
        let mut scopes = Vec::new();
        let own = [life(0, 1, 90), life(1, 2, 3), life(2, 4, 12), life(3, 5, 6), life(4, 10, 11), life(5, 20, 30)];
        let cut = Cut { range: 0, first: OpId(2), rest: OpId(10) };
        stretches(&own, &[cut], 4, &mut scopes);
        let scopes: Vec<_> = scopes.iter().map(|scope| (scope.first.0, scope.last.0)).collect();
        assert_eq!(scopes, [(2, 3), (5, 6), (10, 11), (20, 30)]);
    }

    #[test]
    fn a_variable_takes_over_one_that_its_own_statement_reads_last() {
        let vars = [(0, 5), (5, 9), (5, 9), (9, 12)];
        let mut plan = Plan {
            variable: (0..4).map(VarId).collect(),
            vars: (vars.iter().zip(0..))
                .map(|(&(start, _), reg)| Var {
                    home: Home::At(OpId(start)),
                    reg: Reg(reg),
                    range: RangeId::NONE,
                    shared: false,
                    invented: false,
                })
                .collect(),
            acts: vec![Act::Store; 20],
            ..Plan::default()
        };
        let operands = Operands { of: vec![Reading::NONE; 4], ..Operands::default() };
        let mut lives: Vec<_> = vars.iter().zip(0..).map(|(&(start, end), var)| life(var, start, end)).collect();
        share(&mut lives, &operands, 1, &mut plan);
        // Two results of one call stay two variables.
        assert_eq!(plan.variable, [0, 0, 2, 0].map(VarId));
        assert_eq!(lives.iter().map(|life| (life.start.0, life.end.0)).collect::<Vec<_>>(), [(0, 12), (5, 9)]);
    }
}
