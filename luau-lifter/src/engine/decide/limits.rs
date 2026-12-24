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
    /// Declared above `start`, outside any `do` block that starts there.
    outside: bool,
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
    plan.full = plan.vars.len() + flags + LOOP > room;
    if plan.vars.len() + flags <= room {
        return Ok(());
    }
    // Two variables may have had one register, one after the other. What stood
    // above all of them, calls and lists, needs as much room as before.
    let mut taken = [false; 256];
    plan.vars.iter().for_each(|var| taken[usize::from(var.reg.0)] = true);
    let below = taken[..size.min(REGISTERS)].iter().filter(|&&taken| taken).count();
    let room = ROOM.min(REGISTERS + below - size.min(REGISTERS));
    let (mut lives, ends) = lives(ir, operands, variables, ranges, plan);
    // A name nothing reads takes room others need.
    let mut kept = unnamed(ir, operands, variables, plan).into_iter();
    lives.retain(|_| kept.next() == Some(true));
    // Outer ranges come first, and what they hold counts for the inner ones.
    lives.sort_unstable_by_key(|life| (life.start, !life.outside, life.range));
    let mut most = fit(&lives, ranges, room.saturating_sub(flags), plan) + flags;
    if most > room && matches!(style, Style::Tight | Style::Plain) {
        share(&mut lives, operands, ranges.ranges.len(), plan);
        most = fit(&lives, ranges, room.saturating_sub(flags), plan) + flags;
    }
    if most > room && matches!(style, Style::Hoisted | Style::Plain) {
        most = hoist_and_fit(ir, ranges, &ends, &mut lives, room.saturating_sub(flags), plan) + flags;
    }
    plan.full = most + LOOP > room;
    // Not all of them need a register: Luau works constants out.
    if most <= ROOM {
        return Ok(());
    }
    Err(Pc(0).fault("more variables at once than Luau has room for"))
}

/// Find the blocks that are needed, shorter ones first, for no more than `room`
/// variables at once. Gives how many there still are.
fn fit(lives: &[Life], ranges: &Ranges, room: usize, plan: &mut Plan) -> usize {
    let mut held = vec![0usize; ranges.ranges.len()];
    let mut by_range = lives.to_vec();
    by_range.sort_by_key(|life| life.range);
    plan.scopes.clear();
    let mut most = crowded(lives, ranges, &plan.scopes, &mut held);
    for longest in [4, 8, 16, 32, 64, 128, 256, usize::MAX] {
        if most <= room {
            break;
        }
        plan.scopes.clear();
        for own in by_range.chunk_by(|a, b| a.range == b.range) {
            stretches(own, longest, &mut plan.scopes);
        }
        plan.scopes.sort_unstable_by_key(|scope| (scope.first, Reverse(scope.last)));
        most = crowded(lives, ranges, &plan.scopes, &mut held);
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
        while let Some(scope) = scopes.get(next).filter(|scope| {
            scope.first < life.start || (scope.first == life.start && !life.outside)
        }) {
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
        let fits = first.movable && long[at] == long[next];
        // What stands last in its block ends with it anyway.
        if fits && last < end {
            scopes.push(Scope { first: first.start, last });
        }
        at = if fits { next } else { at + 1 };
    }
}

/// When plain `do` blocks leave too many dead variables in scope because a
/// longer-lived variable starts inside a short stretch (`local res; do local a = ...;
/// res = f(a) end`), hoist the escaping variables above the `do` block and close
/// the short-lived ones inside it.
fn hoist_and_fit(
    ir: &Ir<'_>,
    ranges: &Ranges,
    ends: &[OpId],
    lives: &mut Vec<Life>,
    room: usize,
    plan: &mut Plan,
) -> usize {
    let mut held = vec![0usize; ranges.ranges.len()];
    let mut by_range = lives.clone();
    by_range.sort_by_key(|life| (life.range, life.start, !life.outside));

    let chunks: Vec<(u32, &[Life])> = by_range
        .chunk_by(|a, b| a.range == b.range)
        .map(|own| (own[0].range, own))
        .collect();
    let mut chosen_longest = vec![0usize; chunks.len()]; // 0 = no hoist (plain stretches)
    let mut per_scopes: Vec<Vec<Scope>> = vec![Vec::new(); chunks.len()];
    let mut per_hoists: Vec<Vec<(VarId, OpId)>> = vec![Vec::new(); chunks.len()];

    let eval = |per_scopes: &[Vec<Scope>],
                per_hoists: &[Vec<(VarId, OpId)>],
                held: &mut [usize]|
     -> (usize, Vec<Scope>, Vec<Life>) {
        let mut all_scopes: Vec<Scope> = per_scopes.iter().flat_map(|s| s.iter().copied()).collect();
        all_scopes.sort_unstable_by_key(|scope| (scope.first, Reverse(scope.last)));
        let mut trial_lives = lives.clone();
        let any_hoist = per_hoists.iter().any(|h| !h.is_empty());
        if any_hoist {
            let mut hoist_at = vec![OpId::NONE; plan.vars.len()];
            for hs in per_hoists {
                for &(var, op) in hs {
                    hoist_at[var.index()] = op;
                }
            }
            for life in &mut trial_lives {
                let op = hoist_at[life.var.index()];
                if op.known() {
                    life.start = op;
                    life.outside = true;
                }
            }
            trial_lives.sort_unstable_by_key(|life| (life.start, !life.outside, life.range));
        }
        let most = crowded(&trial_lives, ranges, &all_scopes, held);
        (most, all_scopes, trial_lives)
    };

    // Start from the best uniform threshold across all ranges.
    let mut best_most = crowded(lives, ranges, &plan.scopes, &mut held);
    let mut best_scopes = plan.scopes.clone();
    let mut best_hoists: Vec<(VarId, OpId)> = Vec::new();
    let mut best_lives: Option<Vec<Life>> = None;

    const CANDIDATES: [usize; 9] = [2, 4, 8, 16, 32, 64, 128, 256, usize::MAX];
    let mut best_uniform = 0usize;
    for longest in CANDIDATES {
        if best_most <= room {
            break;
        }
        for (ci, &(_, own)) in chunks.iter().enumerate() {
            per_scopes[ci].clear();
            per_hoists[ci].clear();
            stretches_hoist(ir, ranges, ends, &plan.tails, own, longest, None, &mut per_scopes[ci], &mut per_hoists[ci]);
        }
        let (most, sc, tl) = eval(&per_scopes, &per_hoists, &mut held);
        if most < best_most {
            best_most = most;
            best_uniform = longest;
            best_scopes = sc;
            best_hoists = per_hoists.iter().flat_map(|h| h.iter().copied()).collect();
            best_lives = Some(tl);
        }
    }

    // If still above `room`, tune `longest` independently per large range (outer
    // ranges can use wider scopes to flush dead locals before entering crowded
    // inner ranges, while crowded inner ranges keep tight scopes).
    if best_most > room && best_uniform != 0 {
        chosen_longest.fill(best_uniform);
        for (ci, &(_, own)) in chunks.iter().enumerate() {
            per_scopes[ci].clear();
            per_hoists[ci].clear();
            stretches_hoist(ir, ranges, ends, &plan.tails, own, best_uniform, None, &mut per_scopes[ci], &mut per_hoists[ci]);
        }
        let mut big: Vec<usize> = chunks
            .iter()
            .enumerate()
            .filter(|(_, (_, own))| own.len() >= 4)
            .map(|(ci, _)| ci)
            .collect();
        big.sort_by_key(|&ci| Reverse(chunks[ci].1.len()));
        for &ci in &big {
            if best_most <= room {
                break;
            }
            let own = chunks[ci].1;
            let saved_sc = per_scopes[ci].clone();
            let saved_h = per_hoists[ci].clone();
            let mut best_ci_sc = saved_sc;
            let mut best_ci_h = saved_h;
            for longest in CANDIDATES {
                if longest == chosen_longest[ci] {
                    continue;
                }
                per_scopes[ci].clear();
                per_hoists[ci].clear();
                stretches_hoist(ir, ranges, ends, &plan.tails, own, longest, None, &mut per_scopes[ci], &mut per_hoists[ci]);
                let (most, sc, tl) = eval(&per_scopes, &per_hoists, &mut held);
                if most < best_most {
                    best_most = most;
                    chosen_longest[ci] = longest;
                    best_ci_sc = per_scopes[ci].clone();
                    best_ci_h = per_hoists[ci].clone();
                    best_scopes = sc;
                    best_hoists = per_hoists.iter().flat_map(|h| h.iter().copied()).collect();
                    best_lives = Some(tl);
                }
            }
            per_scopes[ci] = best_ci_sc;
            per_hoists[ci] = best_ci_h;
        }
        // If still slightly above `room`, flush dead locals strictly before the
        // crowding peak in its ancestor ranges.
        for _ in 0..4 {
            if best_most <= room {
                break;
            }
            let Some(ref tl) = best_lives else { break };
            let (peak_op, peak_r) = peak_site(tl, ranges, &best_scopes);
            let mut improved = false;
            let mut r = peak_r;
            loop {
                if let Some(ci) = chunks.iter().position(|&(cr, _)| cr == r) {
                    let own = chunks[ci].1;
                    let saved_sc = per_scopes[ci].clone();
                    let saved_h = per_hoists[ci].clone();
                    let mut best_ci_sc = saved_sc;
                    let mut best_ci_h = saved_h;
                    for longest in [chosen_longest[ci], 8, 16, 32, 64, usize::MAX] {
                        per_scopes[ci].clear();
                        per_hoists[ci].clear();
                        stretches_hoist(
                            ir,
                            ranges,
                            ends,
                            &plan.tails,
                            own,
                            longest,
                            Some(peak_op),
                            &mut per_scopes[ci],
                            &mut per_hoists[ci],
                        );
                        let (most, sc, tl2) = eval(&per_scopes, &per_hoists, &mut held);
                        if most < best_most {
                            best_most = most;
                            best_ci_sc = per_scopes[ci].clone();
                            best_ci_h = per_hoists[ci].clone();
                            best_scopes = sc;
                            best_hoists = per_hoists.iter().flat_map(|h| h.iter().copied()).collect();
                            best_lives = Some(tl2);
                            improved = true;
                            if best_most <= room {
                                break;
                            }
                        }
                    }
                    per_scopes[ci] = best_ci_sc;
                    per_hoists[ci] = best_ci_h;
                    if best_most <= room {
                        break;
                    }
                }
                if ranges.ranges[r as usize].depth == 0 {
                    break;
                }
                r = ranges.ranges[r as usize].parent;
            }
            if !improved {
                break;
            }
        }
    }

    if let Some(new_lives) = best_lives {
        plan.scopes = best_scopes;
        *lives = new_lives;
        if !best_hoists.is_empty() {
            for &(var, op) in &best_hoists {
                plan.vars[var.index()].home = Home::Above(op);
            }
            // Keep multi-target assignments valid: `local` takes all targets or none.
            for assignment in &plan.multiples {
                let stores = &plan.stores[assignment.stores.range()];
                let last = stores.iter().copied().max().expect("two stores or more");
                let var_of = |plan: &Plan, store: OpId| {
                    let made = ir.op(store).writes;
                    (!made.is_empty()).then(|| plan.variable[made.start as usize])
                };
                let all_at = stores.iter().all(|&store| {
                    var_of(plan, store).is_some_and(|var| {
                        matches!(plan.vars[var.index()].home, Home::At(at) if at == last || at == store)
                    })
                });
                if !all_at {
                    for &store in stores {
                        if let Some(var) = var_of(plan, store)
                            && matches!(plan.vars[var.index()].home, Home::At(at) if at == last || at == store)
                        {
                            plan.vars[var.index()].home = Home::Before(last);
                        }
                    }
                }
            }
        }
    }
    best_most
}

fn peak_site(lives: &[Life], ranges: &Ranges, scopes: &[Scope]) -> (OpId, u32) {
    let mut held = vec![0usize; ranges.ranges.len()];
    let mut open: Vec<(OpId, u32, usize)> = Vec::new();
    let mut next = 0;
    let mut peak = (OpId(0), 0u32);
    let mut most = 0;
    for life in lives {
        while let Some(&(last, range, before)) = open.last()
            && last < life.start
        {
            held[range as usize] = before;
            open.pop();
        }
        while let Some(scope) = scopes.get(next).filter(|scope| {
            scope.first < life.start || (scope.first == life.start && !life.outside)
        }) {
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
        if count > most {
            most = count;
            peak = (life.start, life.range);
        }
    }
    peak
}

fn stretches_hoist(
    ir: &Ir<'_>,
    ranges: &Ranges,
    ends: &[OpId],
    tails: &[Tail],
    own: &[Life],
    longest: usize,
    cutoff: Option<OpId>,
    scopes: &mut Vec<Scope>,
    hoists: &mut Vec<(VarId, OpId)>,
) {
    let end = own.iter().map(|life| life.end).max().unwrap_or(OpId(0));
    let begun = |op: OpId| own.partition_point(|other| other.start <= op);
    let can_hoist = |life: &Life| {
        life.movable
            && !life.outside
            && ranges.of[ir.op(life.start).block.index()] == life.range
            && ir.op(life.start).code != LOP_NEWCLASS
    };
    let stmt_end = |op: OpId, range: u32| {
        let mut last = ends[op.index()];
        while ends[last.index()] > last && ranges.of[ir.op(last).block.index()] == range {
            last = ends[last.index()];
        }
        last
    };

    let mut at = 0;
    while at < own.len() {
        let first_op = own[at].start;
        let first_blk = ir.op(first_op).block;
        let limit = match cutoff {
            Some(c) if first_op < c => c.min(end),
            _ => end,
        };
        let is_short_from = |life: &Life, base_begun: usize| {
            life.end < limit && begun(life.end).saturating_sub(base_begun) < longest
        };
        let base_begun = begun(first_op);
        let mut grp_end = at + 1;
        while grp_end < own.len() && own[grp_end].start == first_op {
            grp_end += 1;
        }
        // A `do` block must not open between a skipped tail's opening (`body`)
        // and its guard start (`tail`), or `begin_guard` sees a deeper frame.
        let in_tail_prefix = tails.iter().any(|t| t.body <= first_blk && first_blk <= t.tail);
        let mut init_last: Option<OpId> = None;
        let mut ok_start = !in_tail_prefix;
        for life in &own[at..grp_end] {
            if !ok_start || life.outside {
                ok_start = false;
                break;
            }
            if is_short_from(life, base_begun) {
                if !life.movable {
                    ok_start = false;
                    break;
                }
                init_last = Some(init_last.map_or(life.end, |l| l.max(life.end)));
            } else if !can_hoist(life) {
                ok_start = false;
                break;
            }
        }
        let Some(mut last) = init_last.filter(|_| ok_start) else {
            at = grp_end;
            continue;
        };

        let mut cand_hoists: Vec<usize> = Vec::new();
        let mut dying = 0usize;
        let mut abort = false;
        let mut j = at;
        while j < own.len() && own[j].start <= last {
            let life = &own[j];
            if is_short_from(life, base_begun) {
                last = last.max(life.end);
                dying += 1;
            } else if life.end <= last {
                dying += 1;
            } else if can_hoist(life) {
                let se = stmt_end(life.start, life.range);
                if se >= limit {
                    abort = true;
                    break;
                }
                last = last.max(se);
                cand_hoists.push(j);
            } else {
                abort = true;
                break;
            }
            // If this `do` spans a skipped tail's `body`, extend past its `join`.
            let last_blk = ir.op(last).block;
            for t in tails {
                if first_blk <= t.body && t.body <= last_blk && last_blk < t.join {
                    let tend = OpId(ir.block(BlockId(t.join.0 - 1)).ops.end - 1);
                    if tend >= limit {
                        abort = true;
                        break;
                    }
                    last = last.max(tend);
                }
            }
            if abort {
                break;
            }
            j += 1;
        }

        if !abort && dying > 0 && last < limit {
            for &idx in &cand_hoists {
                if own[idx].end > last {
                    hoists.push((own[idx].var, first_op));
                }
            }
            scopes.push(Scope { first: first_op, last });
            at = j;
            continue;
        }
        at = grp_end;
    }
}

fn lives(
    ir: &Ir<'_>,
    operands: &Operands,
    variables: &Variables,
    ranges: &Ranges,
    plan: &Plan,
) -> (Vec<Life>, Vec<OpId>) {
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
    // An unnamed choice is evaluated inline where its consumer reads it, so
    // any variable read inside the choice stays live until that consumer.
    drop(cover);
    for choice in plan.choices.iter().rev() {
        let range = ranges.of[ir.op(choice.head).block.index()];
        let mut last = end(choice.last);
        if !plan.variable[choice.output.index()].known() {
            let mut reader = operands.of[choice.output.index()].reader;
            if reader.known() {
                let mut inner = ranges.of[ir.op(reader).block.index()];
                while inner != range && ranges.ranges[inner as usize].depth > 0 {
                    reader = opened[inner as usize];
                    inner = ranges.ranges[inner as usize].parent;
                }
                if inner == range {
                    let mut rlast = ends[reader.index()];
                    while ends[rlast.index()] > rlast && ranges.of[ir.op(rlast).block.index()] == range {
                        rlast = ends[rlast.index()];
                    }
                    last = last.max(rlast);
                }
            }
        }
        for at in choice.head.index()..=last.index() {
            if ranges.of[ir.ops[at].block.index()] == range {
                ends[at] = ends[at].max(last);
            }
        }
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
        let (range, start, movable, outside) = match var.home {
            Home::Parameter => (0, OpId(0), false, false),
            Home::Loop(header) => (ranges.of[ir.op(header).block.index() + 1], header, false, false),
            Home::At(op) => (variables.range(at), op, true, false),
            Home::Before(op) => {
                (variables.range(at), op, ir.ops.get(op.index()).is_some_and(|op| op.form != Form::Step), false)
            }
            Home::Above(op) => (variables.range(at), op, false, true),
        };
        lives.push(Life { var: VarId(at as u32), range, start, end: start, movable, outside });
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
    (lives, ends)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn life(var: u32, start: u32, end: u32) -> Life {
        Life { var: VarId(var), range: 0, start: OpId(start), end: OpId(end), movable: true, outside: false }
    }

    #[test]
    fn a_block_holds_all_that_begins_before_it_ends() {
        let mut scopes = Vec::new();
        let own = [life(0, 1, 90), life(1, 2, 5), life(2, 4, 8), life(3, 9, 9), life(4, 20, 30), life(5, 30, 40)];
        stretches(&own, 4, &mut scopes);
        let scopes: Vec<_> = scopes.iter().map(|scope| (scope.first.0, scope.last.0)).collect();
        assert_eq!(scopes, [(2, 8), (9, 9), (20, 40)]);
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

    fn dummy_op(block: u32) -> Op {
        Op {
            pc: Pc(0),
            end: Pc(0),
            block: BlockId(block),
            code: LOP_CALL,
            effect: Effect::Call,
            form: Form::Plain,
            reads: Span::default(),
            writes: Span::default(),
            produces: PackId::NONE,
            consumes: PackId::NONE,
            closure: SiteId::NONE,
            builtin: None,
        }
    }

    fn dummy_block(start: u32, end: u32) -> Block {
        Block {
            ops: Span { start, end },
            out: Span::default(),
            into: Span::default(),
            joins: Span::default(),
            live: true,
            lands: 0,
        }
    }

    #[test]
    fn hoisting_escaping_variable_closes_short_lived_neighbors_in_do_block() {
        let mut ir = Ir::default();
        ir.blocks = vec![dummy_block(0, 6)];
        ir.ops = (0..6).map(|_| dummy_op(0)).collect();
        let ranges = Ranges {
            ranges: vec![Range {
                parent: 0,
                depth: 0,
                opener: OpId(0),
                first: BlockId(0),
                end: BlockId(1),
                around: None,
            }],
            of: vec![0],
        };
        let ends: Vec<OpId> = (0..6).map(OpId).collect();
        let own = [life(0, 0, 2), life(1, 1, 5), life(2, 2, 3), life(3, 5, 5)];

        let mut plain = Vec::new();
        stretches(&own, 4, &mut plain);
        assert!(plain.is_empty(), "escaping local blocks plain do-block: {plain:?}");

        let mut scopes = Vec::new();
        let mut hoists = Vec::new();
        stretches_hoist(&ir, &ranges, &ends, &[], &own, 4, None, &mut scopes, &mut hoists);
        assert_eq!(scopes.iter().map(|s| (s.first.0, s.last.0)).collect::<Vec<_>>(), [(0, 3)]);
        assert_eq!(hoists, [(VarId(1), OpId(0))]);
    }

    #[test]
    fn stretches_hoist_does_not_open_inside_skipped_tail_prefix() {
        let mut ir = Ir::default();
        ir.blocks = vec![dummy_block(0, 2), dummy_block(2, 4), dummy_block(4, 6)];
        ir.ops = vec![dummy_op(0), dummy_op(0), dummy_op(1), dummy_op(1), dummy_op(2), dummy_op(2)];
        let ranges = Ranges {
            ranges: vec![Range {
                parent: 0,
                depth: 0,
                opener: OpId(0),
                first: BlockId(0),
                end: BlockId(3),
                around: None,
            }],
            of: vec![0, 0, 0],
        };
        let ends: Vec<OpId> = (0..6).map(OpId).collect();
        let tails = [Tail { body: BlockId(0), tail: BlockId(1), join: BlockId(2), how: How::Flag(VarId(0)) }];
        let own = [life(0, 0, 1), life(1, 2, 3), life(2, 5, 5)];

        let mut scopes = Vec::new();
        let mut hoists = Vec::new();
        stretches_hoist(&ir, &ranges, &ends, &tails, &own, 4, None, &mut scopes, &mut hoists);
        assert!(scopes.is_empty(), "must not open inside [body..=tail]: {scopes:?}");
    }

    #[test]
    fn unnamed_choice_keeps_its_operand_in_scope_until_its_reader() {
        use crate::engine::input::Input;
        const PLANS: &[u8] = include_bytes!("../../../tests/fixtures/wrong_plans.luaubc");
        let Ok(Input::Program(input)) = Input::read(PLANS, 1, Default::default()) else { panic!("a chunk") };
        let id = (0..input.chunk.functions.len())
            .rev()
            .find(|&id| {
                let name = input.chunk.functions[id].function_name;
                name != 0 && input.chunk.string_table[name - 1] == b"lesser"
            })
            .expect("lesser");
        let program = Program::new(&input.chunk, 1, false);
        let ir = crate::engine::ssa::build(&program, ProtoId(id as u32), &[], &mut Default::default()).expect("ir");
        let mut work = Workspace::default();
        let plan = decide(&program, &ir, Style::Readable, &mut work).expect("plan");
        let (computed, _) = lives(&ir, &work.operands, &work.variables, &work.ranges, &plan);
        let call = OpId(ir.ops.iter().position(|op| op.code == LOP_CALL).expect("call") as u32);
        let ret = OpId(ir.ops.iter().position(|op| op.code == LOP_RETURN).expect("return") as u32);
        let a_var = plan.variable[ir.op(call).writes.start as usize];
        let a_life = computed.iter().find(|life| life.var == a_var).expect("life of a");
        assert!(
            a_life.end >= ret,
            "operand of unnamed choice must stay live through its reader: end={:?}, ret={:?}",
            a_life.end,
            ret
        );
    }
}
