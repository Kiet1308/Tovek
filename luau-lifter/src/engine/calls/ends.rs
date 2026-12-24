//! Where the caller goes on behind a copy, and what it keeps of it.
//!
//! Each way out of the function has a place in the caller, right behind the
//! last operation both have, and from there on code that only moves values.
//! The copy ends where all ways meet. Whatever a register holds there that the
//! copy made must be the same returned value on every way: that is a result.
//! A way out with fewer values gives nil for the rest, as the caller does.

use super::{
    compare::*,
    constant::{Const, Pool},
    side::{Ask, At, Held},
};
use crate::{engine::{decide::framed, ssa::*}, op_code::OpCode::*};

/// A register nothing reads.
pub(super) const NOTHING: Reg = Reg(u8::MAX);

#[derive(Clone, Copy, Debug)]
pub(super) enum Handed<'a> {
    Value(ValueId),
    Constant(Const<'a>),
    /// Nil, or `false` if other calls say `true` there.
    Unsaid,
    /// The function never looks at it.
    Nothing,
}

/// Code of the caller that does what the function does with these arguments.
#[derive(Clone, Debug)]
pub(super) struct Found<'a> {
    pub start: OpId,
    /// The operation behind it.
    pub end: OpId,
    pub arguments: Vec<Handed<'a>>,
    /// The register of each result and the value in it.
    pub results: Vec<(Reg, ValueId)>,
    /// Shared variables of the caller the function stores in.
    pub keeps: Vec<Reg>,
    pub exact: bool,
    /// An argument was worked out, not seen.
    pub assumed: bool,
    /// How many operations both have.
    pub size: usize,
}

/// What a way out passes before the caller does something else.
struct Trail {
    /// Each operation with the edges to it.
    ops: Vec<(OpId, u32)>,
}

struct Fit {
    end: OpId,
    results: Vec<(Reg, ValueId)>,
    keeps: Vec<Reg>,
}

impl<'a> Compare<'_, 'a, '_> {
    /// `lines`: the lines the function stands on, if lines tell code apart.
    pub(super) fn finish(&mut self, lines: Option<(u32, u32)>) -> Option<Found<'a>> {
        if self.now.exits.is_empty() || self.now.pairs.is_empty() && !self.bare {
            return None;
        }
        // A copy has all its code from the function, or from one that this one
        // calls and that was copied along.
        let (ours, theirs) = (&self.helper.ir, &self.caller.ir);
        let foreign = |&(our, their): &(OpId, OpId)| {
            let line = theirs.recorded(their);
            line != ours.recorded(our)
                && !matches!(theirs.op(their).form, Form::Restored(_))
                && !ours.lines.contains(&line)
        };
        if lines.is_some() && self.now.pairs.iter().any(foreign) {
            return None;
        }
        self.solve()?;
        let trails: Vec<Trail> = (0..self.now.exits.len()).map(|exit| self.trail(exit)).collect();
        let fit = match meeting(&trails) {
            Some(at) => self.fit_from(&trails, at, lines),
            None => self.fit_returns(&trails),
        }?;
        if self.now.pairs.is_empty() && fit.results.is_empty() && fit.keeps.is_empty() {
            return None;
        }
        self.solve()?;
        // Of moves alone nothing tells which constants there were.
        let arguments = self.settle_arguments(lines.is_some() && !self.now.pairs.is_empty())?;
        let count = fit.results.len();
        Some(Found {
            start: self.start,
            end: fit.end,
            arguments,
            results: fit.results,
            keeps: fit.keeps,
            exact: self.now.exits.iter().all(|exit| !exit.open && exit.values.len() == count),
            assumed: self.now.assumed,
            size: 0,
        })
    }

    fn trail(&mut self, exit: usize) -> Trail {
        let spot = self.now.exits[exit].spot;
        let mut ops = vec![(spot.place, spot.way)];
        let (mut op, mut way) = (spot.place, spot.way);
        while op != spot.next {
            let Some((behind, edge)) = self.caller.follow(op) else { break };
            if edge.known() {
                way = self.take(edge, way);
            }
            op = behind;
            ops.push((op, way));
        }
        Trail { ops }
    }

    /// The first place that fits, and further on over what puts more of the
    /// returned values where the caller wants them.
    fn fit_from(&mut self, trails: &[Trail], first: usize, lines: Option<(u32, u32)>) -> Option<Fit> {
        let caller = self.caller;
        let ops = &trails[0].ops;
        // Variables of the function that closures share end with it, on each
        // way or behind all of them.
        let ends = |op: OpId, reg: Reg| matches!(caller.ir.op(op).effect, Effect::Close(from) if from <= reg);
        let closing = self.now.opened.iter().any(|&(_, reg)| {
            trails.iter().any(|trail| {
                let mut own = trail.ops.iter().map(|op| op.0).take_while(|&op| op != ops[first].0);
                caller.shared(reg, caller.before(trail.ops[0].0)) && !own.any(|op| ends(op, reg))
            })
        });
        // Until then the closures see what the function left in them.
        for at in 0..self.now.left.len() {
            let (exit, reg, entry) = self.now.left[at];
            let &(op, way) = trails[exit].ops.iter().find(|&&(op, _)| ends(op, reg))?;
            let seen = self.content(reg, caller.before(op), way)?;
            self.unify(entry, seen)?;
        }
        // An item of a list is a value, if only nil.
        let item = lines.is_none() && caller.in_list(self.start);
        for fill in [false, true] {
            self.fill = fill;
            let mark = self.mark();
            let fit = self.furthest(trails, first, (lines, item), closing);
            if fit.as_ref().is_some_and(|fit| !item || !fit.results.is_empty()) {
                return fit;
            }
            self.undo(mark);
        }
        None
    }

    fn furthest(
        &mut self,
        trails: &[Trail],
        first: usize,
        (lines, item): (Option<(u32, u32)>, bool),
        mut closing: bool,
    ) -> Option<Fit> {
        let caller = self.caller;
        let ops = &trails[0].ops;
        let ends = |op: OpId, reg: Reg| matches!(caller.ir.op(op).effect, Effect::Close(from) if from <= reg);
        let mut best: Option<(usize, usize)> = None;
        for (at, &(op, _)) in ops.iter().enumerate().skip(first) {
            let moves = match caller.ir.op(op).code {
                LOP_MOVE | LOP_LOADK | LOP_LOADN | LOP_LOADB | LOP_LOADNIL => match lines {
                    Some((low, high)) => (low..=high).contains(&caller.ir.recorded(op)),
                    None => item || caller.ir.op(op).code != LOP_LOADNIL,
                },
                LOP_CLOSEUPVALS => closing,
                _ => caller.ir.op(op).form == Form::Dead,
            };
            // A copy of moves alone has at least one.
            if !closing && (at > first || !self.now.pairs.is_empty()) {
                let mark = self.mark();
                let fit = self.fit(trails, at);
                if !moves && best.is_none() {
                    return fit;
                }
                self.undo(mark);
                // A result is made in the function's own registers, and goes down to
                // where the caller wants it.
                let lands = at > first && {
                    let word = caller.ir.word(ops[at - 1].0);
                    word.code == LOP_MOVE && word.a < word.b
                };
                if let Some(fit) = fit
                    && best.is_none_or(|(_, count)| count < fit.results.len() + usize::from(lands))
                {
                    best = Some((at, fit.results.len()));
                }
            }
            if !moves {
                break;
            }
            closing &= !self.now.opened.iter().all(|pair| ends(op, pair.1));
        }
        self.fit(trails, best?.0)
    }

    /// Whether the copy can end at a place all ways pass.
    fn fit(&mut self, trails: &[Trail], at: usize) -> Option<Fit> {
        let caller = self.caller;
        let ir = &caller.ir;
        let meet = trails[0].ops[at].0;
        let ways: Vec<u32> = trails.iter().map(|trail| {
            trail.ops.iter().find(|op| op.0 == meet).expect("all ways pass it").1
        }).collect();
        let end = self.last_of(trails, |op| op == meet)?;
        self.closed(end, |op| trails.iter().any(|trail| trail.ops.iter().any(|other| other.0 == op)))?;

        let block = ir.op(meet).block;
        let begins = ir.block(block).ops.start == meet.0;
        let mut live = Vec::new();
        if begins {
            live.extend(ir.joins(block));
        }
        let inside = self.start.0..end.0;
        let made = ir.op(self.start).writes.start..ir.op(end).writes.start.max(ir.op(self.start).writes.start);
        let last_read = |value: ValueId| ir.value(value).reads != 0 && ir.value(value).reader >= end;
        let needed = |value: ValueId| {
            last_read(value)
                || ir.value(value).joined != 0
                    && caller.joins_of(value).any(|of| {
                        let start = ir.block(of).ops.start;
                        !inside.contains(&start) && !(begins && of == block)
                    })
        };
        live.extend(made.clone().map(ValueId).filter(|&value| needed(value)));
        let from = ir.op(self.start).block;
        for at in from.0..=ir.op(OpId(end.0.saturating_sub(1))).block.0 {
            let start = ir.block(BlockId(at)).ops.start;
            if start > self.start.0 || start == self.start.0 && self.looped {
                live.extend(ir.joins(BlockId(at)).filter(|&join| needed(join)));
            }
        }

        let mut results = Results::new(&self.now);
        let mut seen: Vec<Seen> = Vec::with_capacity(ways.len());
        for value in live {
            let reg = ir.value(value).reg;
            if self.cells.iter().any(|cell| cell.1 == reg) && caller.shared(reg, caller.before(meet)) {
                continue;
            }
            let raw = self.raw_along(value, ways[0]);
            if !self.inside(raw) && ways[1..].iter().all(|&way| self.raw_along(value, way) == raw) {
                continue;
            }
            let here = self.look(value, caller.before(meet));
            seen.clear();
            seen.extend(ways.iter().map(|&way| self.along(here, way)));
            results.place(self, reg, value, &seen)?;
        }
        for index in 0..results.count {
            if results.found[index].0 == NOTHING
                && let Some(value) = self.handed_back(index, end)
            {
                results.found[index] = (ir.value(value).reg, value);
            }
        }
        self.shown(end, meet, &ways, &mut results)?;
        let keeps = self.changed_cells(end, meet, &ways, &results)?;
        Some(Fit { end, results: results.done()?, keeps })
    }

    /// A result in a variable that only closures read is no value anything reads
    /// here.
    fn shown(&mut self, end: OpId, meet: OpId, ways: &[u32], results: &mut Results) -> Option<()> {
        let caller = self.caller;
        if !caller.shares() {
            return Some(());
        }
        let at = caller.before(meet);
        for value in &caller.ir.values[self.made_before(end)] {
            if self.foreign(value.reg, at, results) {
                let seen = ways.iter().map(|&way| self.content(value.reg, at, way)).collect::<Option<Vec<_>>>()?;
                results.place(self, value.reg, seen[0].raw, &seen)?;
            }
        }
        Some(())
    }

    /// The values the copy makes, up to where it ends.
    fn made_before(&self, end: OpId) -> std::ops::Range<usize> {
        let ir = &self.caller.ir;
        ir.op(self.start).writes.start as usize..ir.op(end).writes.start as usize
    }

    /// Whether closures see a register that the function has nothing to do with.
    fn foreign(&self, reg: Reg, at: At, results: &Results) -> bool {
        !self.cells.iter().any(|cell| cell.1 == reg)
            && !results.has(reg)
            && !self.now.opened.iter().any(|pair| pair.1 == reg)
            && self.caller.shared(reg, at)
    }

    /// An argument that the function returns: `{ sealed(make()) }` leaves it where
    /// it is, in its place in the list. A variable would be moved there.
    fn handed_back(&self, index: usize, end: OpId) -> Option<ValueId> {
        let ir = &self.caller.ir;
        let exits = 0..self.now.exits.len();
        let mut returned = exits.map(|exit| self.now.returned(exit, index).map(|entry| self.resolve(entry)));
        let first = returned.next()??;
        let Entry::Same(Held { value, epoch: 0 }) = first else { return None };
        // What meets where nothing reads it is none of the values.
        let Value { reg, reader, joined: 0, .. } = *ir.values.get(value.index())? else { return None };
        let made = ir.op(self.start).writes.start..ir.op(end).writes.start;
        (returned.all(|other| other == Some(first))
            && self.now.arguments.iter().any(|argument| argument.raw == value)
            && !self.inside(value)
            && reader.known()
            && reader >= end
            && framed(ir, reader, value)
            && made.map(|value| ir.values[value as usize].reg).all(|written| written != reg)
            && (end.0..=reader.0).flat_map(|op| ir.operands(OpId(op))).filter(|&&read| read == value).count() == 1)
            .then_some(value)
    }

    /// The operation behind all code of the copy, given where each way out
    /// stops being of it. From there on only jumps lead to such a place.
    fn last_of(&self, trails: &[Trail], stops: impl Fn(OpId) -> bool) -> Option<OpId> {
        let ir = &self.caller.ir;
        let jumps = |op: OpId| ir.op(op).code == LOP_JUMP || ir.op(op).form == Form::Dead;
        let mut end = self.now.end;
        // What ways pass before they meet may be a jump over other code.
        while end > self.start.0 + 1 && jumps(OpId(end - 1)) {
            end -= 1;
        }
        for trail in trails {
            let own = trail.ops.iter().map(|op| op.0).take_while(|&op| !stops(op));
            end = own.filter(|&op| !jumps(op)).map(|op| op.0 + 1).fold(end, u32::max);
        }
        let end = OpId(end);
        let (mut op, mut straight) = (end, true);
        for _ in 0..64 {
            if stops(op) {
                return Some(if straight { op } else { end });
            }
            if !jumps(op) {
                return None;
            }
            let (behind, _) = self.caller.follow(op)?;
            straight &= behind.0 == op.0 + 1;
            op = behind;
        }
        None
    }

    /// Every way ends with the same `return`, written out for each.
    fn fit_returns(&mut self, trails: &[Trail]) -> Option<Fit> {
        let caller = self.caller;
        let ir = &caller.ir;
        let ends: Vec<(OpId, u32)> = trails.iter().map(|trail| trail.ops[trail.ops.len() - 1]).collect();
        let given = |op: OpId| {
            let word = ir.word(op);
            (ir.op(op).code == LOP_RETURN && word.b != 0).then_some((word.b, if word.b == 1 { 0 } else { word.a }))
        };
        let first = given(ends[0].0)?;
        if ends.iter().any(|end| given(end.0) != Some(first)) {
            return None;
        }
        let end = self.last_of(trails, |op| given(op) == Some(first))?;
        self.closed(end, |op| trails.iter().any(|trail| trail.ops.iter().any(|other| other.0 == op)))?;
        let mut results = Results::new(&self.now);
        // A `return` that stands for a jump to `end` is no operation there.
        let last = ends.iter().map(|end| end.0).max()?;
        for index in 0..usize::from(first.0 - 1) {
            let value = ir.operands(last)[index];
            let raws: Vec<ValueId> =
                ends.iter().map(|&(op, way)| self.raw_along(ir.operands(op)[index], way)).collect();
            if raws.iter().all(|&raw| raw == raws[0] && !self.inside(raw)) {
                continue;
            }
            let seen: Vec<Seen> = ends.iter().map(|&(op, way)| {
                self.along(self.look(ir.operands(op)[index], caller.before(op)), way)
            }).collect();
            results.place(self, Reg(first.1 + index as u8), value, &seen)?;
        }
        for (at, &(op, way)) in ends.iter().enumerate() {
            self.stored(self.now.exits[at].spot.cells, caller.before(op), way)?;
        }
        let keeps = self.stored_cells(end);
        Some(Fit { end, results: results.done()?, keeps })
    }

    /// Control enters the code up to `end` at its start only, leaves it for
    /// places on a way out, and does nothing there the function does not.
    fn closed(&self, end: OpId, passed: impl Fn(OpId) -> bool) -> Option<()> {
        let ir = &self.caller.ir;
        let start = self.start;
        let within = |op: OpId| (start..end).contains(&op);
        let mut compared = vec![false; (end.0 - start.0) as usize];
        for &(_, op) in &self.now.pairs {
            *compared.get_mut((op.0.checked_sub(start.0)?) as usize)? = true;
        }
        for at in ir.op(start).block.0..=ir.op(OpId(end.0.saturating_sub(1))).block.0 {
            let id = BlockId(at);
            let block = ir.block(id);
            if !block.live {
                continue;
            }
            let from = block.ops.start.max(start.0);
            let to = block.ops.end.min(end.0);
            let more = |op: OpId| !self.caller.alone(op) && !passed(op) && !self.loads(op);
            if (from..to).any(|op| !compared[(op - start.0) as usize] && more(OpId(op))) {
                return None;
            }
            let entries = ir.entries(id);
            let outside = |&at: &usize| !within(ir.end(ir.edges[entries[at].index()].source));
            let mut outside = (0..entries.len()).filter(outside);
            if block.ops.start > start.0 && outside.next().is_some() {
                return None;
            }
            // A loop of the caller may begin where one of the copy does: then
            // both ways into the copy have to bring the same.
            if block.ops.start == start.0 && self.looped {
                let first = outside.next()?;
                if outside.any(|at| ir.joins(id).any(|join| ir.inputs(join)[at] != ir.inputs(join)[first])) {
                    return None;
                }
            }
            if block.ops.end <= end.0
                && ir.successors(id).iter().any(|edge| {
                    let target = OpId(ir.block(edge.target).ops.start);
                    !within(target) && target != end && !passed(target)
                })
            {
                return None;
            }
        }
        Some(())
    }

    /// The value in a register where a way to a join of it began.
    fn raw_along(&self, mut value: ValueId, mut way: u32) -> ValueId {
        let ir = &self.caller.ir;
        while let Some((edge, before)) = self.way(way) {
            let target = ir.edges[edge.index()].target;
            if matches!(ir.value(value).definition, Definition::Join { block, .. } if block == target) {
                value = ir.input(value, edge);
            }
            way = before;
        }
        value
    }

    /// The shared variables the copy stores in, once it is proven that they
    /// hold what the function stores.
    fn changed_cells(&mut self, end: OpId, meet: OpId, ways: &[u32], results: &Results) -> Option<Vec<Reg>> {
        let caller = self.caller;
        for (at, &way) in ways.iter().enumerate() {
            self.stored(self.now.exits[at].spot.cells, caller.before(meet), way)?;
        }
        // Closures would see a store that no function does.
        let made = &caller.ir.values[self.made_before(end)];
        if caller.shares() && made.iter().any(|value| self.foreign(value.reg, caller.before(meet), results)) {
            return None;
        }
        Some(self.stored_cells(end))
    }

    fn stored_cells(&self, end: OpId) -> Vec<Reg> {
        let ir = &self.caller.ir;
        let made = &ir.values[self.made_before(end)];
        let written = |reg: Reg| made.iter().any(|value| value.reg == reg);
        let mut stored: Vec<Reg> = self.cells.iter().map(|cell| cell.1).filter(|&reg| written(reg)).collect();
        // Calls that are back store in them as well, and a function of the
        // caller, handed over and called here, in others.
        for op in (self.start.0..end.0).map(OpId) {
            if let Form::Restored(at) = ir.op(op).form {
                stored.extend(&ir.restored[at as usize].keeps);
            }
        }
        stored
    }

    // ---- arguments

    /// Work out the arguments from what the compiler made of them, and prove
    /// all of it.
    fn solve(&mut self) -> Option<()> {
        for _ in 0..8 {
            let (mut open, mut found) = (false, false);
            for at in 0..self.now.equations.len() {
                let (fold, result) = self.now.equations[at];
                let mut unknown = 0;
                self.unknown(Entry::Folded(fold), &mut unknown);
                if unknown == 0 {
                    if self.evaluate(Entry::Folded(fold), None)? != result {
                        return None;
                    }
                } else if unknown.count_ones() == 1 {
                    let parameter = unknown.trailing_zeros() as u8;
                    let constant = match self.from_bits(parameter) {
                        Some(constant) => constant,
                        None => self.invert(Entry::Folded(fold), result, parameter)?,
                    };
                    self.unify(Entry::Parameter(parameter), constant_seen(constant))?;
                    found = true;
                } else {
                    open = true;
                }
            }
            if !found {
                return (!open).then_some(());
            }
        }
        None
    }

    /// The parameters an entry depends on whose arguments are not known.
    fn unknown(&self, entry: Entry<'a>, all: &mut u64) {
        match self.resolve(entry) {
            Entry::Parameter(at) => *all |= 1 << at,
            Entry::Folded(fold) => {
                let operands = self.now.folds[fold as usize].operands;
                operands.range().for_each(|at| self.unknown(self.now.entries[at], all));
            }
            _ => {}
        }
    }

    /// The constant an entry stands for, with one parameter given.
    fn evaluate(&mut self, entry: Entry<'a>, given: Option<(u8, Const<'a>)>) -> Option<Const<'a>> {
        self.steps = self.steps.checked_sub(1)?;
        match self.resolve(entry) {
            Entry::Own(constant) | Entry::Given(constant) => Some(constant),
            Entry::Parameter(at) => given.filter(|given| given.0 == at).map(|given| given.1),
            Entry::Folded(fold) => {
                let Folding { rule, operands } = self.now.folds[fold as usize];
                let operands: Option<Vec<_>> =
                    operands.range().map(|at| self.evaluate(self.now.entries[at], given)).collect();
                self.pool.fold(rule, &operands?)
            }
            _ => None,
        }
    }

    /// The argument whose bits the results show, several of them together.
    fn from_bits(&mut self, parameter: u8) -> Option<Const<'a>> {
        let of_it: Vec<(u32, Const)> = (self.now.equations.iter().copied()).filter(|&(fold, _)| {
            let mut unknown = 0;
            self.unknown(Entry::Folded(fold), &mut unknown);
            unknown == 1 << parameter
        }).collect();
        let (mut shown, mut bits) = (0, 0);
        for &(fold, result) in &of_it {
            let Some(result) = result.as_number().filter(|result| *result == f64::from(*result as u32)) else { continue };
            let mut part = (u32::MAX, result as u32);
            let mut entry = Entry::Folded(fold);
            while let Entry::Folded(fold) = entry {
                let Folding { rule, operands } = self.now.folds[fold as usize];
                let entries = self.now.entries[operands.range()].to_vec();
                let known: Vec<Option<Const>> = entries.iter().map(|&entry| self.evaluate(entry, None)).collect();
                let at = known.iter().position(Option::is_none)?;
                let Some(under) = Pool::uncover(rule, &known, at, part) else {
                    part = (0, 0);
                    break;
                };
                (entry, part) = (self.resolve(entries[at]), under);
            }
            shown |= part.0;
            bits |= part.0 & part.1;
        }
        let found = Const::number(f64::from(bits));
        let holds = shown != 0 && of_it.iter().all(|&(fold, result)| {
            self.evaluate(Entry::Folded(fold), Some((parameter, found))) == Some(result)
        });
        holds.then_some(found)
    }

    /// The argument that makes an entry this constant.
    fn invert(&mut self, entry: Entry<'a>, result: Const<'a>, parameter: u8) -> Option<Const<'a>> {
        let Entry::Folded(fold) = self.resolve(entry) else {
            return (self.resolve(entry) == Entry::Parameter(parameter)).then_some(result);
        };
        let Folding { rule, operands } = self.now.folds[fold as usize];
        let entries = self.now.entries[operands.range()].to_vec();
        let known: Vec<Option<Const>> = entries.iter().map(|&entry| self.evaluate(entry, None)).collect();
        let mut open = (0..known.len()).filter(|&at| known[at].is_none());
        if let (Some(at), None) = (open.next(), open.next())
            && let Some(value) = self.pool.invert(rule, &known, at, result)
        {
            let Some(number) = value.as_number() else { return self.invert(entries[at], value, parameter) };
            // The compiler rounded: the shortest number with the same result.
            let mut before = None;
            for digits in 0..17 {
                let Ok(short) = format!("{number:.digits$e}").parse::<f64>() else { break };
                if before.replace(short) == Some(short) {
                    continue;
                }
                if let Some(found) = self.invert(entries[at], Const::number(short + 0.0), parameter)
                    && self.evaluate(entry, Some((parameter, found))) == Some(result)
                {
                    return Some(found);
                }
            }
        }
        let words = [Const::Nil, Const::Boolean(true), Const::Boolean(false)];
        words.into_iter().chain((0..=64).map(|small| Const::number(f64::from(small)))).find(|&small| {
            self.evaluate(entry, Some((parameter, small))) == Some(result) && self.tests_hold(Some((parameter, small)))
        })
    }

    /// The arguments, with something for those that show nowhere. `invent`:
    /// also for one that is only compared.
    fn settle_arguments(&mut self, invent: bool) -> Option<Vec<Handed<'a>>> {
        // Where nil may as well be `false`.
        let mut unsaid = 0u64;
        for at in 0..self.now.arguments.len() as u8 {
            let bit = 1 << at;
            if self.resolve(Entry::Parameter(at)) != Entry::Parameter(at) || self.now.constant & bit == 0 {
                continue;
            }
            let (truthy, falsy) = (self.now.truthy & bit != 0, self.now.falsy & bit != 0);
            // What the compiler made of it alone, and nothing shows.
            let hidden: Vec<Entry> = (0..self.now.folds.len() as u32).map(Entry::Folded).filter(|&fold| {
                let mut all = 0;
                self.unknown(fold, &mut all);
                all == bit
            }).collect();
            // More of the function would be missing than there is: this is the
            // end of a copy whose start was not understood.
            if !truthy && !falsy && (!invent || hidden.len() > self.now.pairs.len()) {
                return None;
            }
            let mut tries = vec![Const::Nil, Const::Boolean(true), Const::Boolean(false)];
            let mut numbers = vec![Const::number(1.0), Const::number(0.0)];
            for test in 0..self.now.tests.len() {
                let operands = self.now.tests[test].operands;
                for entry in operands {
                    if let Some(near) = self.evaluate(entry, None).and_then(Const::as_number) {
                        numbers.extend([near + 1.0, near - 1.0].map(Const::number));
                        if operands.contains(&Entry::Parameter(at)) {
                            // What is compared with a number is one.
                            tries.clear();
                        }
                    }
                }
            }
            tries.extend(numbers);
            tries.extend(self.pool.intern(b""));
            tries.push(Const::Nil);
            let found = tries.into_iter().find(|&constant| {
                !(if constant.truth() { falsy } else { truthy })
                    && self.tests_hold(Some((at, constant)))
                    && hidden.iter().all(|&fold| self.evaluate(fold, Some((at, constant))).is_some())
            })?;
            let either = found == Const::Nil && falsy && self.tests_hold(Some((at, Const::Boolean(false))));
            unsaid |= u64::from(either) << at;
            self.now.invented |= found != Const::Nil;
            self.unify(Entry::Parameter(at), constant_seen(found))?;
        }
        if !self.tests_hold(None) {
            return None;
        }
        self.solve()?;
        // What the caller has no code for the compiler worked out, also where
        // nothing takes the result.
        if !(0..self.now.folds.len() as u32).all(|fold| self.evaluate(Entry::Folded(fold), None).is_some()) {
            return None;
        }
        let mut handed: Vec<Handed> = (0..self.now.arguments.len()).map(|at| {
            let argument = self.now.arguments[at];
            match self.resolve(argument.entry) {
                Entry::Same(_) => Handed::Value(argument.raw),
                _ if unsaid >> at & 1 != 0 => Handed::Unsaid,
                Entry::Own(constant) | Entry::Given(constant) => Handed::Constant(constant),
                _ => Handed::Nothing,
            }
        }).collect();
        while let Some(Handed::Nothing) = handed.last() {
            handed.pop();
        }
        Some(handed)
    }

    /// Whether the tests the compiler did go as assumed. Without one given,
    /// all of them have to be known.
    fn tests_hold(&mut self, given: Option<(u8, Const<'a>)>) -> bool {
        (0..self.now.tests.len()).all(|at| {
            let Tested { asks, operands: [a, b], truth } = self.now.tests[at];
            let a = self.evaluate(a, given);
            let b = if asks == Ask::Truth { Some(Const::Nil) } else { self.evaluate(b, given) };
            match (a, b) {
                (Some(a), Some(b)) => a.compare(asks, b) == Some(truth),
                _ => given.is_some(),
            }
        })
    }
}

/// Which returned value each register takes.
struct Results {
    /// The most any way out gives.
    count: usize,
    found: Vec<(Reg, ValueId)>,
    /// Registers that hold nil on every way, whatever is returned.
    more: Vec<(Reg, ValueId)>,
}

impl<'a> State<'a> {
    /// What a way out gives, if so many.
    fn returned(&self, exit: usize, index: usize) -> Option<Entry<'a>> {
        self.exits[exit].values.range().nth(index).map(|at| self.entries[at])
    }
}

impl Results {
    fn new(state: &State<'_>) -> Self {
        let count = state.exits.iter().map(|exit| exit.values.len()).max().unwrap_or(0);
        Self { count, found: vec![(NOTHING, ValueId::NONE); count], more: Vec::new() }
    }

    fn has(&self, reg: Reg) -> bool {
        self.found.iter().chain(&self.more).any(|result| result.0 == reg)
    }

    /// Find the value a register holds, given what it holds on each way.
    fn place<'a>(&mut self, compare: &mut Compare<'_, 'a, '_>, reg: Reg, value: ValueId, seen: &[Seen<'a>]) -> Option<()> {
        if self.has(reg) {
            return Some(());
        }
        // `return f()` gives what the caller asks for: no nil behind the values.
        let open = compare.now.exits.iter().filter(|exit| exit.open);
        let told = open.map(|exit| exit.values.len()).min().unwrap_or(usize::MAX);
        for index in 0..self.count {
            if self.found[index].0 != NOTHING || index >= told {
                continue;
            }
            let mark = compare.mark();
            let same = seen.iter().enumerate().all(|(exit, &seen)| {
                compare.unify(compare.now.returned(exit, index).unwrap_or(Entry::Own(Const::Nil)), seen).is_some()
            });
            if same {
                self.found[index] = (reg, value);
                return Some(());
            }
            compare.undo(mark);
        }
        // `f(), nil` is as likely as a second result. A loop takes three.
        let ir = &compare.caller.ir;
        let looped = || {
            // None if only closures read it.
            let reader = ir.values.get(value.index()).and_then(|value| ir.ops.get(value.reader.index()));
            reader.is_some_and(|op| matches!(op.code, LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT))
        };
        // On the line of the `return`, and not of what stands before, it is
        // what that left. A function that gives nothing is nil where a value is
        // asked for, and any statement behind it has a line of its own.
        let returned = || seen.iter().zip(&compare.now.exits).all(|(seen, exit)| {
            let Some(maker) = ir.maker(seen.held.value).filter(|maker| maker.0 > 0) else { return false };
            let (line, helper) = (ir.recorded(maker), &compare.helper.ir);
            line != 0
                && if self.count == 0 {
                    helper.lines.contains(&line)
                } else {
                    line != ir.recorded(OpId(maker.0 - 1)) && line == helper.recorded(exit.end)
                }
        });
        if self.count < told && (compare.fill || looped() || returned()) && seen.iter().all(|seen| seen.constant == Some(Const::Nil)) {
            self.more.push((reg, value));
            return Some(());
        }
        None
    }

    fn done(mut self) -> Option<Vec<(Reg, ValueId)>> {
        if !self.more.is_empty() {
            self.more.sort_unstable();
            self.found.append(&mut self.more);
        }
        while self.found.last().is_some_and(|result| result.0 == NOTHING) {
            self.found.pop();
        }
        Some(self.found)
    }
}

/// Where the first way out meets all others.
fn meeting(trails: &[Trail]) -> Option<usize> {
    let (first, others) = trails.split_first()?;
    let meets = |other: &Trail| first.ops.iter().position(|op| other.ops.iter().any(|other| other.0 == op.0));
    others.iter().try_fold(0, |at, other| Some(at.max(meets(other)?)))
}
