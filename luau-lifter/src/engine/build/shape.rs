//! How statements look: which arm of an `if` stands first, what is a guard and
//! what nests, `elseif`, the kind of a loop, and what does not have to be
//! said. The plan has the control flow; here it only gets the form that reads
//! best among those that mean the same.
//!
//! A block is looked at once, when it closes. By then the blocks in it are
//! done, and a rule only looks at them and at the neighbours of a statement.
//! Where a rule moves statements out of an inner block, those are looked at
//! again in their new place, one after the other. So nothing walks a finished
//! function, and what is moved gets less nested each time.

#[cfg(test)]
mod again;
mod alike;
mod steps;
#[cfg(test)]
pub(super) mod tests;

use super::{select::*, *};
use alike::{Alike, LONE, find_repeats};
use steps::{find_steps, is_chain};

#[derive(Default)]
pub(in crate::engine) struct Scratch {
    /// Numbers are taken to be no NaN: `not (a < b)` is `a >= b`.
    pub no_nan: bool,
    /// The line of the header of the block that closes next, zero for the first
    /// of a script; [`UNKNOWN`] unless somebody tells.
    pub above: u32,
    pub select: select::Scratch,
    /// The arms of the `if`s among the drafts. Those of one are a run, the last
    /// one first: a chain of `elseif` grows at its front.
    arms: Vec<Arm>,
    /// The statements of the block that closes: those that came out of a block
    /// inside, still to look at, the next one last; and done.
    todo: Vec<Draft>,
    done: Vec<Draft>,
    /// Blocks still to walk.
    lists: Vec<List>,
    pub counts: Counts,
    /// Where the expressions of the function start.
    pub first: usize,
}

/// No line of the source.
const UNKNOWN: u32 = u32::MAX;
/// With more variables than this in a function nothing leaves a scope for a
/// wider one: Luau takes 200 at a time.
const ROOMY: usize = 150;
/// What a guard is worth in a loop when no line tells what the source had.
const GUARDED: u32 = 4;
/// So many `if`s one in the other, each the last statement of the one around,
/// are read as guards one after the other, whatever the lines say. A script of
/// thousands would nest deeper than Luau reads.
const NESTED: usize = 4;
/// So many tests of one thing in a row are a chain even where a line lies
/// between them.
const ROW: u32 = 4;
/// Beyond so many lines more even one statement is long.
const SHORT: u32 = 6;
/// Below as many parts a value and its default read well on one line.
const DEFAULT: u32 = 10;
/// Guards join up to so many tests, and up to that many nodes.
const JOINED: usize = 4;
const JOINED_NODES: u32 = 48;
/// The arms of one `if`.
const ARMS: u32 = 960;

impl Builder<'_, '_> {
    fn shaper(&mut self) -> Shaper<'_> {
        let Workspace { drafts, closed, shape, .. } = &mut *self.work;
        Shaper {
            tree: self.tree,
            drafts,
            closed,
            arms: &mut shape.arms,
            todo: &mut shape.todo,
            rest: 0..0,
            done: &mut shape.done,
            lists: &mut shape.lists,
            source: Some(Source { ir: self.ir, plan: self.plan, first: self.first, counts: &mut shape.counts }),
            first: shape.first,
            above: std::mem::replace(&mut shape.above, UNKNOWN),
            no_nan: shape.no_nan,
            roomy: self.plan.vars.len() <= ROOMY,
            full: self.plan.full,
            until: NONE,
        }
    }

    /// `if test then drafts[arm..other] else drafts[other..] end`.
    pub(super) fn close_if(&mut self, test: NodeId, head: OpId, arm: usize, other: usize) {
        let empty = arm == other;
        if empty && other == self.work.drafts.len() {
            return self.close_idle(test, head);
        }
        let test = self.condition(test, true);
        let line = self.line(head);
        if empty {
            self.shaper().unless(test, line, arm);
        } else {
            self.shaper().branch(test, line, arm, other);
        }
    }

    /// `if test then drafts[start..] end`, for a test no jump makes.
    pub(super) fn enclose_if(&mut self, test: Id, start: usize) {
        let end = self.work.drafts.len();
        self.shaper().branch(test, 0, start, end);
    }

    /// `if test then stmt end` for a statement that leaves.
    pub(super) fn close_leave(&mut self, stmt: Stmt, test: NodeId, head: OpId) {
        let test = self.condition(test, true);
        let line = self.line(head);
        let lines = if matches!(stmt, Stmt::Return(_)) { self.lines(head) } else { Lines::default() };
        self.begins(self.ir.op(self.op).end);
        let mut shaper = self.shaper();
        let start = shaper.drafts.len();
        let row = Row::later(lines);
        shaper.drafts.push(Draft { stmt, row, span: lines, size: 1, leaves: true });
        shaper.branch(test, line, start, start + 1);
    }

    /// A test both ways of which lead to the same place.
    pub(super) fn close_idle(&mut self, test: NodeId, head: OpId) {
        let test = self.condition(test, true);
        let line = self.line(head);
        self.begins(self.ir.op(self.op).end);
        self.shaper().idle(test, line, IDLE_DEPTH);
    }

    /// A loop that is no `for`, around `drafts[start..]`.
    pub(super) fn close_loop(&mut self, kind: LoopKind, start: usize) {
        let test = match kind {
            LoopKind::While { test, .. } | LoopKind::Repeat { test, .. } => self.condition(test, true),
            LoopKind::Forever => NONE,
            LoopKind::For => unreachable!("closed where its header is known"),
        };
        self.begins(self.ir.op(self.op).end);
        let mut shaper = self.shaper();
        match kind {
            LoopKind::While { .. } => shaper.enclose(start, Around::Loop, test, |body| Stmt::While { test, body }),
            LoopKind::Repeat { .. } => shaper.enclose(start, Around::Repeat, test, |body| Stmt::Repeat { body, until: test }),
            _ => shaper.forever(start),
        }
    }

    /// Moves `drafts[start..]` into the tree.
    pub(super) fn close_block(&mut self, start: usize, around: Around) -> List {
        if around == Around::Function {
            self.work.shape.above = self.tree.functions[self.function.index()].lines.first;
        }
        let mut shaper = self.shaper();
        let end = shaper.drafts.len();
        let body = shaper.close(start, end, around).list;
        shaper.drafts.truncate(start);
        if around == Around::Function {
            shaper.arms.clear();
        }
        body
    }
}

const IDLE_DEPTH: u32 = 8;
const TAIL_DEPTH: u32 = 32;

/// A closed block and what is known of it.
#[derive(Clone, Copy, Debug, Default)]
struct Body {
    list: List,
    span: Lines,
    size: u32,
    leaves: bool,
}

/// What the rules work on: the tree so far and the statements of the blocks
/// that are open.
struct Shaper<'x> {
    tree: &'x mut Tree,
    drafts: &'x mut Vec<Draft>,
    /// Beside [`Tree::stmts`].
    closed: &'x mut Vec<Closed>,
    arms: &'x mut Vec<Arm>,
    todo: &'x mut Vec<Draft>,
    /// The drafts of the block that are still to look at, behind those.
    rest: std::ops::Range<usize>,
    done: &'x mut Vec<Draft>,
    lists: &'x mut Vec<List>,
    /// None for a tree without a plan.
    source: Option<Source<'x>>,
    first: usize,
    /// See [`Scratch::above`].
    above: u32,
    no_nan: bool,
    roomy: bool,
    /// See [`Plan::full`].
    full: bool,
    /// The condition that is still in the scope of the block that closes.
    until: Id,
}

/// Where the function comes from.
struct Source<'x> {
    ir: &'x Ir<'x>,
    plan: &'x Plan,
    /// The first variable of the plan in the tree.
    first: Local,
    counts: &'x mut Counts,
}

impl Source<'_> {
    /// Whether several stores fill a variable without a recorded name and one
    /// operation reads it.
    fn reads_once(&mut self, local: Local) -> bool {
        let Some(var) = local.0.checked_sub(self.first.0) else { return false };
        let Some(&Var { range, shared, invented, .. }) = self.plan.vars.get(var as usize) else { return false };
        !shared
            && !invented
            && self.ir.ranges.get(range.index()).is_none_or(|range| range.name == 0)
            && matches!(self.counts.of(self.ir, self.plan, VarId(var)), (2.., 1))
    }
}

impl Shaper<'_> {
    // ---- an `if`

    /// `if test then else drafts[start..] end`.
    fn unless(&mut self, test: Id, line: u32, start: usize) {
        let end = self.drafts.len();
        // `elseif x == 3 then` with nothing below it, on the way to `x == 4`.
        if self.is_one_if(start)
            && let Stmt::If { arms, other } = self.drafts[start].stmt
            && (arms.len > 1 || !other.is_empty())
            && alike(self.tree, test, self.arms[arms.range().end - 1].test)
        {
            return self.branch(test, line, start, start);
        }
        let test = negate(self.tree, test, Use::Test, self.no_nan);
        self.branch(test, line, start, end);
    }

    /// `if test then drafts[arm..other] else drafts[other..] end`.
    fn branch(&mut self, mut test: Id, line: u32, arm: usize, mut other: usize) {
        let mut header = lines_in(self.tree, test);
        header.include(Lines::at(line));
        let leaves = |shaper: &Self, other: usize| other > arm && shaper.drafts[other - 1].leaves;
        if other == self.drafts.len() && self.joins_inner(test, header, line, arm) {
            return;
        }
        if other > arm && other < self.drafts.len() && !leaves(self, other) {
            // The positive test first, unless that puts a short arm below a
            // long one.
            if is_denied(self.tree, test)
                && !self.is_one_if(other)
                && {
                    let (own, alternative) = (self.size(arm..other), self.size(other..self.drafts.len()));
                    alternative <= 8 || alternative <= 2 * own
                }
            {
                test = negate(self.tree, test, Use::Test, self.no_nan);
                self.drafts[arm..].rotate_left(other - arm);
                other = arm + self.drafts.len() - other;
            }
        }
        if other < self.drafts.len() && leaves(self, other) && self.roomy {
            // What follows an arm that leaves needs no `else`.
            self.above = header.last;
            let then = self.close(arm, other, Around::Arm);
            self.drafts[arm] = self.one_arm(test, line, header, then);
            self.drafts.drain(arm + 1..other);
            return;
        }
        // The arms behind this one: the `if`s the `else` begins with.
        let end = self.drafts.len();
        let mut taken = other;
        let mut alternative = List::EMPTY;
        let mut last = if other > arm { self.drafts[other - 1].span.last } else { header.last };
        while taken < end {
            let Draft { stmt: Stmt::If { arms, other: behind }, span, .. } = self.drafts[taken] else { break };
            if taken + 1 == end {
                alternative = behind;
                taken = end;
                break;
            }
            // `else if a then return end` stands apart from `elseif a then
            // return else` by a line. Tests of one thing are a chain anyway.
            let below = span.known() && last != 0 && span.first > last + 1;
            let below = below && !alike(self.tree, test, self.arms[arms.range().end - 1].test);
            if !behind.is_empty() || below || !self.arms_leave(arms) {
                break;
            }
            last = span.last;
            taken += 1;
        }
        let rest = if taken < end { Some(self.close(taken, end, Around::Arm)) } else { None };
        self.above = header.last;
        let then = self.close(arm, other, Around::Arm);
        let mut span = self.with_end(header, then);
        let mut size = 1 + then.size;
        let mut leaves = then.leaves;
        for draft in &self.drafts[other..taken] {
            span.include(draft.span);
            size += draft.size;
            leaves &= draft.leaves;
        }
        if let Some(rest) = rest {
            alternative = rest.list;
            span.include(self.with_end(header, rest));
            size += rest.size;
            leaves &= rest.leaves;
        }
        let run = self.run(other, taken);
        // `elseif not a then break else .. end` is `elseif a then .. else break`.
        // Luau sends only the test of the second one straight out of the loop.
        if rest.is_some()
            && let Some(last) = self.arms.get_mut(run)
            && last.body.len == 1
            && (matches!(self.tree.block(last.body), [Stmt::Break | Stmt::Continue]) || is_negative(self.tree, last.test))
        {
            last.test = negate(self.tree, last.test, Use::Test, self.no_nan);
            std::mem::swap(&mut last.body, &mut alternative);
        }
        self.arms.push(Arm { test, body: then.list, line });
        let arms = List { start: run as u32, len: (self.arms.len() - run) as u32 };
        self.drafts.truncate(arm);
        self.drafts.push(Draft {
            stmt: Stmt::If { arms, other: alternative },
            row: Row::later(Lines::default()),
            span,
            size,
            leaves: leaves && !alternative.is_empty(),
        });
    }

    /// `if a then if b then .. end end` is `if a and b then .. end`.
    fn joins_inner(&mut self, test: Id, header: Lines, line: u32, arm: usize) -> bool {
        let &[Draft { stmt: Stmt::If { arms, other: List::EMPTY }, .. }] = &self.drafts[arm..] else { return false };
        if arms.len != 1 {
            return false;
        }
        let inner = self.arms[arms.start as usize].test;
        let first = match self.tree.expr(inner) {
            Expr::And(list) => self.tree.list(list)[0],
            _ => inner,
        };
        // What was tested a moment ago need not be tested again.
        let known = is_plain(self.tree, test) && self.tree.expr(first) == self.tree.expr(test);
        let test = if known { inner } else { join(self.tree, true, &[test, inner]) };
        let arm_of_both = &mut self.arms[arms.start as usize];
        arm_of_both.test = test;
        arm_of_both.line = line;
        let draft = &mut self.drafts[arm];
        draft.span.include(header);
        true
    }

    fn is_one_if(&self, at: usize) -> bool {
        at + 1 == self.drafts.len() && matches!(self.drafts[at].stmt, Stmt::If { .. })
    }

    fn size(&self, range: std::ops::Range<usize>) -> u32 {
        self.drafts[range].iter().map(|draft| draft.size).sum()
    }

    /// The arms of the `if`s `drafts[from..to]` as one run on top of the
    /// others, where it starts.
    fn run(&mut self, from: usize, to: usize) -> usize {
        if to == from + 1
            && let Stmt::If { arms, .. } = self.drafts[from].stmt
            && arms.range().end == self.arms.len()
        {
            return arms.start as usize;
        }
        let start = self.arms.len();
        for at in (from..to).rev() {
            let Stmt::If { arms, .. } = self.drafts[at].stmt else { unreachable!("only an `if` has arms") };
            self.arms.extend_from_within(arms.range());
        }
        start
    }

    /// Control never goes on behind any arm of an `if`.
    fn arms_leave(&self, arms: List) -> bool {
        self.arms[arms.range()].iter().all(|arm| self.leaves(arm.body))
    }

    fn leaves(&self, body: List) -> bool {
        body.last().is_some_and(|last| self.closed[last].leaves)
    }

    fn one_arm(&mut self, test: Id, line: u32, header: Lines, then: Body) -> Draft {
        let span = self.with_end(header, then);
        self.arms.push(Arm { test, body: then.list, line });
        let arms = List { start: self.arms.len() as u32 - 1, len: 1 };
        let row = Row::later(Lines::default());
        Draft { stmt: Stmt::If { arms, other: List::EMPTY }, row, span, size: then.size + 1, leaves: false }
    }

    /// The lines from a header to the `end` below its body, which has one of
    /// its own unless all stands on the line of the header.
    fn with_end(&self, header: Lines, body: Body) -> Lines {
        let mut span = header;
        span.include(body.span);
        if body.span.last > header.last {
            // Nothing tells the line of a jump at the end either.
            let last = self.tree.stmts[body.list.range().end - 1];
            span.last += 1 + u32::from(body.list.len > 1 && matches!(last, Stmt::Break | Stmt::Continue));
        }
        span
    }

    /// Runs `test` for what it does alone.
    fn idle(&mut self, test: Id, line: u32, deep: u32) {
        let mut test = test;
        loop {
            test = match self.tree.expr(test) {
                Expr::Unary { op: Unary::Not, value } => value,
                Expr::One(value) => value,
                // Comparing with a literal runs nothing.
                Expr::Binary { op: Binary::Equal | Binary::NotEqual, left, right } if is_literal(self.tree, right) => left,
                _ => break,
            };
        }
        let lines = Lines::at(line);
        match self.tree.expr(test) {
            _ if is_plain(self.tree, test) => {}
            Expr::Call { .. } | Expr::Method { .. } => {
                let row = Row::later(lines);
                self.drafts.push(Draft { stmt: Stmt::Call(test), row, span: lines, size: 1, leaves: false });
            }
            // `a and f()` calls it `if a`.
            Expr::And(list) | Expr::Or(list) if deep != 0 => {
                let and = matches!(self.tree.expr(test), Expr::And(_));
                let last = self.tree.args[list.range().end - 1];
                let first = if list.len == 2 {
                    self.tree.args[list.start as usize]
                } else {
                    let rest = List { start: list.start, len: list.len - 1 };
                    add(self.tree, if and { Expr::And(rest) } else { Expr::Or(rest) })
                };
                let start = self.drafts.len();
                self.idle(last, line, deep - 1);
                if self.drafts.len() == start {
                    return self.idle(first, line, deep - 1);
                }
                let first = if and { first } else { negate(self.tree, first, Use::Test, self.no_nan) };
                self.branch(first, line, start, start + 1);
            }
            _ => {
                let draft = self.one_arm(test, line, lines, Body::default());
                self.drafts.push(draft);
            }
        }
    }

    // ---- loops

    /// A loop around `drafts[start..]`; `test` is its condition.
    fn enclose(&mut self, start: usize, around: Around, test: Id, stmt: impl FnOnce(List) -> Stmt) {
        let end = self.drafts.len();
        let header = if test == NONE { Lines::default() } else { lines_in(self.tree, test) };
        if around == Around::Loop && header.known() {
            self.above = header.last;
        }
        if around == Around::Repeat {
            self.until = test;
        }
        let body = self.close(start, end, around);
        self.drafts.truncate(start);
        let mut span = header;
        span.include(if around == Around::Loop { self.with_end(header, body) } else { body.span });
        let row = Row::later(Lines::default());
        self.drafts.push(Draft { stmt: stmt(body.list), row, span, size: body.size + 1, leaves: false });
    }

    /// `while true do drafts[start..] end`, or the loop it is with a test at
    /// its start or its end.
    fn forever(&mut self, start: usize) {
        if let Some(test) = self.breaks(start) {
            self.drafts.remove(start);
            let test = negate(self.tree, test, Use::Test, self.no_nan);
            return self.enclose(start, Around::Loop, test, |body| Stmt::While { test, body });
        }
        let last = self.drafts.len().max(start + 1) - 1;
        if last > start
            && let Some(until) = self.breaks(last)
            && self.never_continues(start, last)
        {
            self.drafts.pop();
            return self.enclose(start, Around::Repeat, until, |body| Stmt::Repeat { body, until });
        }
        let test = add(self.tree, Expr::True);
        self.enclose(start, Around::Loop, NONE, |body| Stmt::While { test, body });
    }

    /// The test of `if test then break end`.
    fn breaks(&self, at: usize) -> Option<Id> {
        let Stmt::If { arms, other: List::EMPTY } = self.drafts.get(at)?.stmt else { return None };
        let &[Arm { test, body, .. }] = &self.arms[arms.range()] else { return None };
        (self.tree.block(body) == [Stmt::Break]).then_some(test)
    }

    /// No `continue` of this loop stands in `drafts[from..to]`: in a `repeat` it
    /// would run the test.
    fn never_continues(&mut self, from: usize, to: usize) -> bool {
        self.lists.clear();
        let visit = |stmt: Stmt, arms: &[Arm], lists: &mut Vec<List>| {
            match stmt {
                Stmt::Continue => return false,
                Stmt::Do(body) => lists.push(body),
                Stmt::If { other, .. } => {
                    lists.push(other);
                    lists.extend(arms.iter().map(|arm| arm.body));
                }
                _ => {}
            }
            true
        };
        for draft in &self.drafts[from..to] {
            let arms = if let Stmt::If { arms, .. } = draft.stmt { &self.arms[arms.range()] } else { &[] };
            if !visit(draft.stmt, arms, self.lists) {
                return false;
            }
        }
        while let Some(list) = self.lists.pop() {
            for &stmt in self.tree.block(list) {
                let arms = if let Stmt::If { arms, .. } = stmt { &self.tree.arms[arms.range()] } else { &[] };
                if !visit(stmt, arms, self.lists) {
                    return false;
                }
            }
        }
        true
    }

    // ---- a block

    /// Moves `drafts[start..end]` into the tree; they stay on the stack for the
    /// caller to take off.
    fn close(&mut self, start: usize, end: usize, around: Around) -> Body {
        let (mut last, mut branches) = (start, false);
        for draft in &self.drafts[start..end] {
            last += 1;
            branches |= matches!(draft.stmt, Stmt::If { .. });
            // Nothing runs behind a statement that leaves.
            if draft.leaves {
                break;
            }
        }
        if around == Around::Function && last > start && self.drafts[last - 1].stmt == Stmt::Return(List::EMPTY) {
            last -= 1;
        }
        if !branches {
            return self.write(start..last, false);
        }
        let arms = self.arms.len();
        self.done.clear();
        {
            self.todo.clear();
            self.rest = start..last;
            self.settle(around);
            self.arms.truncate(arms);
            if around == Around::Function
                && let Some(&Draft { stmt: Stmt::If { arms, mut other }, .. }) = self.done.last()
            {
                self.ends_anyway(arms, &mut other, TAIL_DEPTH);
                self.done.last_mut().expect("the `if`").stmt = Stmt::If { arms, other };
            }
        }
        self.write(0..self.done.len(), true)
    }

    /// Takes the `return` off the arms of an `if` nothing stands behind; one
    /// that is all of its arm says what the test is for.
    fn ends_anyway(&mut self, arms: List, other: &mut List, deep: u32) {
        for at in arms.range() {
            let mut body = self.tree.arms[at].body;
            self.returns_anyway(&mut body, deep);
            self.tree.arms[at].body = body;
        }
        self.returns_anyway(other, deep);
    }

    fn returns_anyway(&mut self, body: &mut List, deep: u32) {
        if body.len > 1 && self.tree.block(*body).last() == Some(&Stmt::Return(List::EMPTY)) {
            body.len -= 1;
        }
        if deep != 0
            && let Some(last) = body.last()
            && let Stmt::If { arms, mut other } = self.tree.stmts[last]
        {
            self.ends_anyway(arms, &mut other, deep - 1);
            self.tree.stmts[last] = Stmt::If { arms, other };
        }
    }

    /// Writes down statements that are done, or drafts nothing had to be done to.
    fn write(&mut self, range: std::ops::Range<usize>, done: bool) -> Body {
        let mut body = Body { list: List { start: self.tree.stmts.len() as u32, len: range.len() as u32 }, ..Body::default() };
        // Without lines only a look at them tells.
        let mut again = self.tree.expr_lines.is_empty() && range.len() >= LONE && !self.full;
        let mut chains = false;
        for &Draft { stmt, row, span, size, leaves } in &if done { &*self.done } else { &*self.drafts }[range] {
            // A line that comes back is one of a loop Luau wrote out.
            again |= span.known() && span.first <= body.span.last && !self.full;
            body.span.include(span);
            body.size += size;
            body.leaves = leaves;
            chains |= is_chain(self.tree, stmt);
            self.tree.say_with(stmt, row);
            self.closed.push(Closed { span, size, leaves });
        }
        let above = std::mem::replace(&mut self.above, UNKNOWN);
        let until = std::mem::replace(&mut self.until, NONE);
        if again && let Some(list) = find_repeats(self.tree, self.closed, body.list, above, until) {
            body.list = list;
            body.size = self.closed[list.range()].iter().map(|closed| closed.size).sum();
        }
        if chains && !self.full && let Some(list) = find_steps(self.tree, self.closed, body.list, until) {
            body.list = list;
            body.size = self.closed[list.range()].iter().map(|closed| closed.size).sum();
        }
        body
    }

    /// The next statement to look at.
    fn next(&mut self) -> Option<Draft> {
        self.todo.pop().or_else(|| self.rest.next().map(|at| self.drafts[at]))
    }

    /// Whether there are no more of them.
    fn is_last(&self) -> bool {
        self.todo.is_empty() && self.rest.is_empty()
    }

    /// Looks at every statement of the block in order. The arms of those
    /// that are done lie in the tree, the way the printer reads them.
    fn settle(&mut self, around: Around) {
        // The last one done is an `if` without `else`, all arms of which leave.
        let mut open = false;
        let mut deep = false;
        while let Some(draft) = self.next() {
            let Stmt::If { mut arms, other } = draft.stmt else {
                let arms_return = !open && self.returns_in_arms(draft);
                if !arms_return && !(open && self.returns_test(draft)) {
                    self.done.push(draft);
                }
                open = arms_return;
                continue;
            };
            if arms.len > 1 {
                self.joins_arms(&mut arms);
            }
            if !other.is_empty()
                && (self.stores_test(draft, arms, other)
                    || self.shares_end(draft, arms, other)
                    || self.leaves_else(draft, arms, other, around))
            {
                continue;
            }
            if arms.len == 1 && other.is_empty() {
                if self.keeps_itself(draft, arms) || open && self.joins_guard(draft, arms) {
                    continue;
                }
                if self.is_default(draft, arms) {
                    open = false;
                    continue;
                }
                if around == Around::Loop && self.is_last() {
                    deep = deep || self.nests(arms);
                    if self.guards_rest(draft, arms, deep) {
                        continue;
                    }
                }
            }
            let leaves = self.arms_leave(arms);
            if open && self.is_elseif(draft, arms) {
                self.write_arms(arms);
                let last = self.done.last_mut().expect("the `if` above");
                let Stmt::If { arms: all, other: rest } = &mut last.stmt else { unreachable!("an open one is an `if`") };
                all.len += arms.len;
                *rest = other;
                last.span.include(draft.span);
                last.size += draft.size;
                last.leaves = draft.leaves;
            } else {
                let start = self.tree.arms.len() as u32;
                self.write_arms(arms);
                self.done.push(Draft { stmt: Stmt::If { arms: List { start, len: arms.len }, other }, ..draft });
            }
            open = leaves && other.is_empty();
        }
    }

    /// Neighbours that do the same are one arm for both tests. Takes the others
    /// out of the run.
    fn joins_arms(&mut self, arms: &mut List) {
        let mut kept = arms.start as usize;
        for at in arms.range().skip(1) {
            // The last arm stands first.
            let (later, arm) = (self.arms[kept], self.arms[at]);
            let same = later.body.len == arm.body.len
                && later.body.len == 1
                && Alike::new(self.tree).statements(later.body.start as usize, arm.body.start as usize)
                && self.reads_as_one(arm.test, later.test);
            if same {
                let test = join(self.tree, false, &[arm.test, later.test]);
                self.arms[kept] = Arm { test, ..arm };
            } else {
                kept += 1;
                self.arms[kept] = arm;
            }
        }
        arms.len = kept as u32 + 1 - arms.start;
    }

    /// Two tests joined with `or` are not too much for one.
    fn reads_as_one(&self, first: Id, second: Id) -> bool {
        let count = |id| if let Expr::Or(list) = self.tree.expr(id) { list.len as usize } else { 1 };
        count(first) + count(second) <= JOINED
            && nodes(self.tree, first, JOINED_NODES) + nodes(self.tree, second, JOINED_NODES) <= JOINED_NODES
    }

    fn write_arms(&mut self, arms: List) {
        match self.arms[arms.range()] {
            [arm] => self.tree.arms.push(arm),
            ref all => self.tree.arms.extend(all.iter().rev()),
        }
    }

    /// Puts the statements of a closed block back to be looked at.
    fn reopen(&mut self, body: List) {
        for at in body.range().rev() {
            let Closed { span, size, leaves } = self.closed[at];
            let mut stmt = self.tree.stmts[at];
            if let Stmt::If { arms, .. } = &mut stmt {
                let start = self.arms.len() as u32;
                self.arms.extend(self.tree.arms[arms.range()].iter().rev());
                arms.start = start;
            }
            self.todo.push(Draft { stmt, row: self.tree.stmt_lines[at], span, size, leaves });
        }
    }

    /// `if a == b then x = true else x = false end` is `x = a == b`.
    fn stores_test(&mut self, draft: Draft, arms: List, other: List) -> bool {
        let Arm { test, body, .. } = self.arms[arms.start as usize];
        if arms.len != 1 {
            return false;
        }
        let tree = &*self.tree;
        let (&[Stmt::Assign { targets, values }], &[Stmt::Assign { targets: same, values: otherwise }]) =
            (tree.block(body), tree.block(other))
        else {
            return false;
        };
        let (&[target], &[same]) = (tree.list(targets), tree.list(same)) else { return false };
        let (&[value], &[otherwise]) = (tree.list(values), tree.list(otherwise)) else { return false };
        let holds = match (tree.expr(value), tree.expr(otherwise)) {
            (Expr::True, Expr::False) => true,
            (Expr::False, Expr::True) => false,
            _ => return false,
        };
        // Nothing of the target may be evaluated before the test.
        let Expr::Local(local) = tree.expr(target) else { return false };
        if tree.expr(same) != Expr::Local(local) || holds && !is_boolean(tree, test) {
            return false;
        }
        let value = if holds { test } else { negate(self.tree, test, Use::Value, self.no_nan) };
        let values = List { start: self.tree.args.len() as u32, len: 1 };
        self.tree.args.push(value);
        if let Some(Draft { stmt: Stmt::Declare { names, values: none @ List::EMPTY }, row, span, .. }) = self.done.last_mut()
            && self.tree.bindings[names.range()] == [local]
            && !may_read(self.tree, value, local)
        {
            *none = values;
            *row = Row::later(row.own);
            span.include(draft.span);
        } else {
            self.todo.push(Draft { stmt: Stmt::Assign { targets, values }, row: Row::later(draft.row.own), size: 1, ..draft });
        }
        true
    }

    /// `if a == b then return true end` and `return false` are
    /// `return a == b`. The last of several guards that return the same stays
    /// one.
    fn returns_test(&mut self, draft: Draft) -> bool {
        let Stmt::Return(last) = draft.stmt else { return false };
        let tree = &*self.tree;
        // The last arm of an `if` that returns one value, and the value.
        let guard = |draft: &Draft| {
            let Stmt::If { arms, .. } = draft.stmt else { return None };
            let Arm { test, body, .. } = tree.arms[arms.range().end - 1];
            let &[Stmt::Return(values)] = tree.block(body) else { return None };
            if let &[value] = tree.list(values) { Some((arms.len, test, tree.expr(value))) } else { None }
        };
        let [above @ .., Draft { span, size, .. }] = &self.done[..] else { return false };
        let (span, size) = (*span, *size);
        let (Some((1, test, first)), &[last]) = (self.done.last().and_then(guard), tree.list(last)) else { return false };
        if above.last().and_then(guard).is_some_and(|(.., value)| value == first) {
            return false;
        }
        let value = match (first, tree.expr(last)) {
            (Expr::True, Expr::False) if is_boolean(tree, test) => test,
            (Expr::False, Expr::True) if denies_well(tree, test, self.no_nan) => {
                negate(self.tree, test, Use::Value, self.no_nan)
            }
            _ => return false,
        };
        let values = List { start: self.tree.args.len() as u32, len: 1 };
        self.tree.args.push(value);
        let both = self.done.last_mut().expect("the `if` above");
        let row = Row::later(lines_in(self.tree, value));
        *both = Draft { stmt: Stmt::Return(values), row, span, size: size - 1, leaves: true };
        true
    }

    /// `local v  if a then v = 1 else v = 2 end  return v` returns in the
    /// arms, where no value has to be cut to one for that.
    fn returns_in_arms(&mut self, draft: Draft) -> bool {
        let tree = &*self.tree;
        let Stmt::Return(returned) = draft.stmt else { return false };
        let &[returned] = tree.list(returned) else { return false };
        let Expr::Local(local) = tree.expr(returned) else { return false };
        let Some(&Draft { stmt: Stmt::If { arms, other }, .. }) = self.done.last() else { return false };
        if other.is_empty() || !self.source.as_mut().is_some_and(|source| source.reads_once(local)) {
            return false;
        }
        let bare = |draft: &Draft| matches!(draft.stmt, Stmt::Declare { names, values: List::EMPTY } if tree.bindings[names.range()] == [local]);
        let Some(declared) = self.done.iter().rposition(bare) else { return false };
        let mut stores = Vec::new();
        for body in tree.arms[arms.range()].iter().map(|arm| arm.body).chain([other]) {
            let Some(last) = body.last() else { return false };
            if self.closed[last].leaves {
                continue;
            }
            let Stmt::Assign { targets, values } = tree.stmts[last] else { return false };
            let (&[target], &[value]) = (tree.list(targets), tree.list(values)) else { return false };
            let one = match tree.expr(value) {
                Expr::Call { marks, .. } => marks.single,
                Expr::Method { .. } | Expr::VarArg => false,
                _ => true,
            };
            if tree.expr(target) != Expr::Local(local) || !one {
                return false;
            }
            stores.push((last, values));
        }
        // A jump to the `return` is one more, and says the variable as well.
        let said = tree.exprs[self.first..].iter().filter(|&&expr| expr == Expr::Local(local)).count();
        if said != stores.len() + 1 {
            return false;
        }
        for (at, values) in stores {
            self.tree.say_instead(at, Stmt::Return(values));
            self.closed[at].leaves = true;
        }
        self.done.remove(declared);
        let chain = self.done.last_mut().expect("the `if`");
        chain.stmt = Stmt::If { arms, other: List::EMPTY };
        self.reopen(other);
        true
    }

    /// The statements all arms end with stand once behind the `if`.
    fn shares_end(&mut self, draft: Draft, arms: List, other: List) -> bool {
        let run = &self.arms[arms.range()];
        let shortest = run.iter().map(|arm| arm.body.len).min().unwrap_or(0).min(other.len);
        let longest = run.iter().map(|arm| arm.body.len).max().unwrap_or(0).max(other.len);
        // Of two arms one may be left without anything, of a chain none.
        let most = if arms.len == 1 { shortest.min(longest - 1) } else { shortest.saturating_sub(1) };
        let mut alike = Alike::new(self.tree);
        let mut count = 0;
        while count < most {
            let at = other.range().end - 1 - count as usize;
            if self.closed[at].leaves
                || !run.iter().all(|arm| alike.statements(at, arm.body.range().end - 1 - count as usize))
            {
                break;
            }
            count += 1;
        }
        if count == 0 {
            return false;
        }
        let shared = List { start: other.start + other.len - count, len: count };
        self.reopen(shared);
        let moved: u32 = self.closed[shared.range()].iter().map(|closed| closed.size).sum();
        let mut other = List { len: other.len - count, ..other };
        for arm in &mut self.arms[arms.range()] {
            arm.body.len -= count;
        }
        if let first = &mut self.arms[arms.start as usize]
            && first.body.is_empty()
        {
            first.test = negate(self.tree, first.test, Use::Test, self.no_nan);
            std::mem::swap(&mut first.body, &mut other);
        }
        let size = draft.size - moved * (arms.len + 1);
        self.todo.push(Draft { stmt: Stmt::If { arms, other }, size, leaves: false, ..draft });
        true
    }

    /// `if c then .. else return end` is `if not c then return end` and the arm
    /// behind it.
    fn leaves_else(&mut self, draft: Draft, arms: List, other: List, around: Around) -> bool {
        if other.len != 1 || !self.leaves(other) {
            return false;
        }
        let way = self.tree.stmts[other.start as usize];
        let last = self.is_last();
        // Control goes there anyway.
        if last && (around == Around::Function && way == Stmt::Return(List::EMPTY) || around == Around::Loop && way == Stmt::Continue) {
            self.todo.push(Draft { stmt: Stmt::If { arms, other: List::EMPTY }, size: draft.size - 1, leaves: false, ..draft });
            return true;
        }
        let Arm { test, body, line } = self.arms[arms.start as usize];
        if arms.len != 1
            || draft.size < 4
            || !self.roomy
            || self.leaves(body)
            || !negates_well(self.tree, test, self.no_nan)
            || !matches!(way, Stmt::Return(_) | Stmt::Break | Stmt::Continue)
        {
            return false;
        }
        self.reopen(body);
        self.guard(test, line, other);
        true
    }

    /// Puts `if not test then way end` before what is still to look at.
    fn guard(&mut self, test: Id, line: u32, way: List) {
        let header = lines_in(self.tree, test);
        let test = negate(self.tree, test, Use::Test, self.no_nan);
        let draft = self.one_arm(test, line, header, Body { list: way, span: Lines::default(), size: 1, leaves: true });
        self.todo.push(draft);
    }

    /// `x = a` and `if x then x = b end` are `x = a and b`, `if not x` makes it
    /// `a or b`.
    fn keeps_itself(&mut self, draft: Draft, arms: List) -> bool {
        let Some(&Draft { stmt: above, span, .. }) = self.done.last() else { return false };
        // On lines of its own the default of something long stays there.
        let apart = span.known() && draft.span.known() && draft.span.first != span.last;
        let Arm { test, body, .. } = self.arms[arms.start as usize];
        let (and, tested) = match self.tree.expr(test) {
            Expr::Unary { op: Unary::Not, value } => (false, value),
            _ => (true, test),
        };
        let Expr::Local(local) = self.tree.expr(tested) else { return false };
        let &[Stmt::Assign { targets, values }] = self.tree.block(body) else { return false };
        let (&[target], &[value]) = (self.tree.list(targets), self.tree.list(values)) else { return false };
        if self.tree.expr(target) != Expr::Local(local) {
            return false;
        }
        let first = match above {
            Stmt::Declare { names, values } if self.tree.bindings[names.range()] == [local] => values,
            // A closure may read the variable while the second value is made.
            Stmt::Assign { targets, values }
                if is_plain(self.tree, value)
                    && matches!(self.tree.list(targets), &[target] if self.tree.expr(target) == Expr::Local(local)) =>
            {
                values
            }
            _ => return false,
        };
        let &[first] = self.tree.list(first) else { return false };
        let long = |id| nodes(self.tree, id, DEFAULT) == DEFAULT;
        if may_read(self.tree, value, local) || apart && (long(first) || long(value)) {
            return false;
        }
        let value = join(self.tree, and, &[first, value]);
        let values = List { start: self.tree.args.len() as u32, len: 1 };
        self.tree.args.push(value);
        let above = self.done.last_mut().expect("the store above");
        match &mut above.stmt {
            Stmt::Declare { values: own, .. } | Stmt::Assign { values: own, .. } => *own = values,
            _ => unreachable!("one of the two stores"),
        }
        above.row = Row::later(above.row.own);
        true
    }

    /// `if not x then x = e end` on one line is `x = x or e`. But the code of a call
    /// that was put back runs in `x` itself, and beside it for `x or e`: a closure
    /// that looks meanwhile sees another value.
    fn is_default(&mut self, draft: Draft, arms: List) -> bool {
        let Arm { test, body, line } = self.arms[arms.start as usize];
        let tree = &*self.tree;
        let Expr::Unary { op: Unary::Not, value: tested } = tree.expr(test) else { return false };
        let &[Stmt::Assign { targets, values }] = tree.block(body) else { return false };
        let (&[target], &[value]) = (tree.list(targets), tree.list(values)) else { return false };
        let store = self.closed[body.start as usize].span;
        let Expr::Local(local) = tree.expr(tested) else { return false };
        let copied = matches!(tree.expr(value), Expr::Call { marks, .. } if marks.restored);
        if copied && tree.locals[local.index()].captured
            || tree.expr(target) != tree.expr(tested)
            || store.known() && store.first != line
        {
            return false;
        }
        let value = join(self.tree, false, &[tested, value]);
        let values = List { start: self.tree.args.len() as u32, len: 1 };
        self.tree.args.push(value);
        let lines = self.tree.lines_at(body.start as usize);
        self.done.push(Draft { stmt: Stmt::Assign { targets, values }, row: Row::later(lines), size: 1, ..draft });
        true
    }

    /// Two tests that go the same way are one, where no line tells that the
    /// source had two.
    fn joins_guard(&mut self, draft: Draft, arms: List) -> bool {
        let Some(&Draft { stmt: Stmt::If { arms: above, .. }, span, .. }) = self.done.last() else { return false };
        if span.known() || draft.span.known() || above.len != 1 {
            return false;
        }
        let above = above.start as usize;
        let (first, second) = (self.tree.arms[above], self.arms[arms.start as usize]);
        let (&[way], &[same]) = (self.tree.block(first.body), self.tree.block(second.body)) else { return false };
        if way != same || !matches!(way, Stmt::Break | Stmt::Continue) {
            return false;
        }
        if !self.reads_as_one(first.test, second.test) {
            return false;
        }
        self.tree.arms[above].test = join(self.tree, false, &[first.test, second.test]);
        true
    }

    /// Whether an `if` behind one all arms of which leave is its `elseif`.
    fn is_elseif(&self, draft: Draft, arms: List) -> bool {
        let Some(&Draft { stmt: Stmt::If { arms: above, .. }, span, .. }) = self.done.last() else { return false };
        // Luau reads no more than a thousand arms of one `if`.
        if above.len + arms.len > ARMS {
            return false;
        }
        let known = span.known() && draft.span.known();
        // No room for an `end` between them.
        if known && draft.span.first <= span.last && span.first != span.last {
            return true;
        }
        let first = |arms: List| self.arms[arms.range().end - 1].test;
        let tested = first(arms);
        let last = self.tree.arms[above.range().end - 1];
        if !alike(self.tree, last.test, tested) {
            return false;
        }
        // One line between them is an `end`, or blank above the `elseif`.
        let between = |span: Lines, body: List, next: Lines| {
            if self.closes(body) { 0 } else { next.first.saturating_sub(span.last) }
        };
        if !known || between(span, last.body, draft.span) == 0 {
            return true;
        }
        if between(span, last.body, draft.span) > 1 {
            return false;
        }
        let mut row = above.len + arms.len;
        let mut last = draft;
        for &next in self.todo.iter().rev().chain(&self.drafts[self.rest.clone()]) {
            let (Stmt::If { arms: own, .. }, Stmt::If { arms, .. }) = (last.stmt, next.stmt) else { break };
            let body = self.arms[own.start as usize].body;
            if row >= ROW || !self.arms_leave(own) || between(last.span, body, next.span) > 1 || !alike(self.tree, tested, first(arms)) {
                break;
            }
            row += arms.len;
            last = next;
        }
        row >= ROW
    }

    /// Whether brackets may stand on lines of their own at the end of a block:
    /// nothing tells their number.
    fn closes(&self, body: List) -> bool {
        body.last().is_some_and(|last| {
            let Closed { span, .. } = self.closed[last];
            span.first != span.last && matches!(self.tree.stmts[last], Stmt::Return(_) | Stmt::Call(_))
        })
    }

    /// Whether there are [`NESTED`] of them, the first one still open.
    fn nests(&self, arms: List) -> bool {
        let mut body = self.arms[arms.start as usize].body;
        (1..NESTED).all(|_| match body.last().map(|last| self.tree.stmts[last]) {
            Some(Stmt::If { arms, other: List::EMPTY }) if arms.len == 1 => {
                body = self.tree.arms[arms.start as usize].body;
                true
            }
            _ => false,
        })
    }

    /// The last `if` of the body of a loop: its test, or the first parts of it,
    /// as guards, and what they guard behind them. `deep`: whatever the lines
    /// say, unless little is left.
    fn guards_rest(&mut self, draft: Draft, arms: List, deep: bool) -> bool {
        let Arm { test, body, line } = self.arms[arms.start as usize];
        if body.is_empty() || self.leaves(body) {
            return false;
        }
        // A short statement below its test needs no guard, unless that says
        // what is not so.
        let Closed { span, .. } = self.closed[body.start as usize];
        let denied = matches!(self.tree.expr(test), Expr::Unary { op: Unary::Not, value }
            if matches!(self.tree.expr(value), Expr::And(_) | Expr::Or(_)));
        // `not (a <= b)` is no way to say `a > b`; what goes on then is.
        let compared = |id| matches!(self.tree.expr(id), Expr::Unary { op: Unary::Not, value }
            if matches!(self.tree.expr(value), Expr::Binary { .. }));
        let unordered = |tests: &[Id]| {
            tests.iter().any(|&id| compared(id))
                && tests.iter().all(|&id| compared(id) || negates_well(self.tree, id, self.no_nan))
        };
        let all = match self.tree.expr(test) {
            Expr::And(list) => self.tree.list(list),
            _ => &[test],
        };
        if draft.size <= 2 && !denied && !unordered(all) && span.last - span.first <= SHORT {
            return false;
        }
        let known = draft.span.known();
        let one = [test];
        let mut guards = Vec::new();
        let mut from = 0;
        let count;
        {
            let operands = match self.tree.expr(test) {
                Expr::And(list) if known => self.tree.list(list),
                _ => &one,
            };
            count = operands.len();
            let long = draft.size > GUARDED && negates_well(self.tree, test, self.no_nan);
            if deep && (long || self.nests(arms)) {
                guards.push(0..count);
                from = count;
            } else if known {
                // `continue` and `end` take two lines between a test and what
                // follows it.
                let mut above = 0;
                for (at, &operand) in operands.iter().enumerate() {
                    let next = match operands.get(at + 1) {
                        Some(&next) => lines_in(self.tree, next).first,
                        None => self.closed[body.start as usize].span.first,
                    };
                    let bare = match self.tree.expr(operand) {
                        Expr::Unary { op: Unary::Not, value } => value,
                        _ => operand,
                    };
                    // A name has no line, the jump has.
                    let named = count == 1 && matches!(self.tree.expr(bare), Expr::Local(_));
                    let own = if named { line } else { lines_in(self.tree, operand).last };
                    above = own.max(above);
                    // A call put back has no line that tells: as the last part it
                    // stands on that of the one before.
                    let last = if at + 1 == count { above } else { own };
                    if last != 0 && next > last + 2 {
                        guards.push(from..at + 1);
                        from = at + 1;
                    }
                }
                if above == 0 && long {
                    guards.push(0..count);
                    from = count;
                }
            } else if long {
                guards.push(0..1);
                from = 1;
            }
            if from < count && unordered(if known { &operands[from..] } else { all }) {
                guards.push(from..count);
                from = count;
            }
        }
        if guards.is_empty() {
            return false;
        }
        let operands = |tree: &Tree, range: std::ops::Range<usize>| match tree.expr(test) {
            Expr::And(list) if known => tree.list(list)[range].to_vec(),
            _ => vec![test],
        };
        let part = |tree: &mut Tree, range: std::ops::Range<usize>| {
            let all = operands(tree, range);
            if let [one] = all[..] { one } else { join(tree, true, &all) }
        };
        if from == count {
            self.reopen(body);
        } else {
            let test = part(self.tree, from..count);
            let header = lines_in(self.tree, test);
            let body = Body { list: body, span: draft.span, size: draft.size - 1, leaves: false };
            let rest = self.one_arm(test, line, header, body);
            self.todo.push(rest);
        }
        let way = List { start: self.tree.stmts.len() as u32, len: 1 };
        self.tree.say(Stmt::Continue, Lines::default());
        self.closed.push(Closed { span: Lines::default(), size: 1, leaves: true });
        for range in guards.into_iter().rev() {
            let test = part(self.tree, range);
            self.guard(test, line, way);
        }
        true
    }
}

/// Both compare one thing with something: `x.kind == 1`, `x.kind == 2`.
fn alike(tree: &Tree, a: Id, b: Id) -> bool {
    scrutinee(tree, a).zip(scrutinee(tree, b)).is_some_and(|(a, b)| Alike::new(tree).values(a, b))
}

/// `x.kind` of `x.kind == 1 or ..`.
fn scrutinee(tree: &Tree, test: Id) -> Option<Id> {
    let test = match tree.expr(test) {
        Expr::Or(list) => tree.list(list)[0],
        _ => test,
    };
    match tree.expr(test) {
        Expr::Binary { op: Binary::Equal, left, right }
            if is_plain(tree, right) || matches!(tree.expr(right), Expr::Global(_) | Expr::Field { .. }) =>
        {
            Some(left)
        }
        _ => None,
    }
}
