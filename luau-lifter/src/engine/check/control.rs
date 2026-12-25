//! The statements the plan describes, one after the other, and the jumps
//! between them. The walk has its own idea of where each statement ends: the
//! next block, the end of the arm, what stands behind a loop. Every way out of
//! a block is led to the place the statement there goes to, and that has to be
//! the block the bytecode jumps to, or an empty one on the way there. As every
//! edge is led on once and every block is part of one statement, the program
//! has the control flow of the bytecode and no other.

use super::{
    groups::{Exit, Goal},
    state::By,
    *,
};

/// Statements that stand between two places, one list of the source.
#[derive(Clone, Copy)]
pub(super) struct Frame {
    kind: Kind,
    /// The block behind them, and where control goes on from the last one.
    pub end: u32,
    next: u32,
    /// How many names were in scope before.
    scope: u32,
    /// The straight line at the start of the list, and where the walk is. They
    /// are one again as soon as every way from the start gets there.
    base: u32,
    line: u32,
    /// The last block something in the list goes to, and since the line began;
    /// [`NONE`] for a `return`.
    far: u32,
    since: u32,
    /// Something leaves here whatever happens: Luau lets nothing stand behind.
    over: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Function,
    /// The arm of an `if`, up to its `else`, and that up to what follows.
    Arm {
        split: u32,
        after: u32,
    },
    Else {
        after: u32,
    },
    Loop,
    /// `do ... end` up to the statement at this operation.
    Scope(OpId),
    /// Under a flag, up to a block.
    Guard(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The blocks before the body of a `while`.
    Test,
    Body,
    /// The blocks from the condition of a `repeat` on.
    Until,
    /// Behind the condition.
    Tested,
}

/// A loop that is open.
#[derive(Clone, Copy)]
pub(super) struct Round {
    at: Loop,
    stage: Stage,
    /// Where `break` and `continue` go.
    pub exit: u32,
    again: u32,
    /// The step that ends it, and its number.
    step: OpId,
    turn: u32,
    /// How many variables that are followed were there before it.
    slots: u32,
    /// What was assumed at its head: a run of [`Workspace::carried`], and the
    /// state there. No state yet: the head is still to come.
    carried: u32,
    state: u32,
    /// Something jumps to the condition of a `repeat`.
    continued: bool,
}

impl Checker<'_, '_> {
    pub(super) fn walk(&mut self) -> Proof {
        let count = self.ir.blocks.len() as u32;
        self.turns = 1;
        self.open_list(Kind::Function, count, count);
        for reg in 0..self.ir.parameters {
            let var = self.plan.variable[usize::from(reg)];
            let Some(about) = self.plan.vars.get(var.index()) else {
                self.count(VarId::NONE, OpId(0))?;
                continue;
            };
            if about.home != Home::Parameter {
                return self.fault(OpId(0), "a parameter that is declared elsewhere");
            }
            self.declare(var, OpId(0))?;
            let known = self.work.vars[var.index()];
            if !known.plain {
                self.work.now[known.slot as usize].holds = u32::from(reg);
            }
        }
        self.lead(0, By::Blocks(1, 0), ValueId::NONE);
        let mut at = 0;
        while let Some(&block) = self.work.alive.get(at as usize).filter(|&&block| block < count) {
            self.leave(block)?;
            at = self.block(block)?;
        }
        self.leave(count)
    }

    pub(super) fn top(&mut self) -> &mut Frame {
        self.work.frames.last_mut().expect("the function")
    }

    fn fresh(&mut self) -> u32 {
        self.lines += 1;
        self.lines
    }

    fn open_list(&mut self, kind: Kind, end: u32, next: u32) {
        let line = self.fresh();
        let scope = self.work.scope.len() as u32;
        self.work.frames.push(Frame { kind, end, next, scope, base: line, line, far: 0, since: 0, over: false });
    }

    /// Something in the innermost list goes to a block.
    pub(super) fn goes_to(&mut self, block: u32) {
        let top = self.top();
        (top.far, top.since) = (top.far.max(block), top.since.max(block));
    }

    /// The next statement of the list stands at a block.
    fn stand_at(&mut self, block: u32) {
        let Frame { far, since, base, line, .. } = *self.top();
        let line = match () {
            _ if far <= block => base,
            _ if since > block => self.fresh(),
            _ => line,
        };
        let top = self.top();
        (top.line, top.since) = (line, 0);
        (self.line, self.turn) = (line, self.work.rounds.last().map_or(1, |round| round.turn));
    }

    /// Where control goes on if the statement before `at` is done.
    pub(super) fn onward(&mut self, at: u32) -> u32 {
        let next = self.work.alive[at as usize];
        let top = *self.top();
        if next < top.end { next } else { top.next }
    }

    /// The program goes to `to` where the bytecode takes an edge.
    fn go(&mut self, edge: EdgeId, to: u32, given: ValueId) -> Proof {
        let Edge { source, target, .. } = self.ir.edges[edge.index()];
        self.led += 1;
        let to = if self.work.guards.is_empty() { to } else { self.past_guards(to, self.ir.end(source))? };
        if target.0 == to {
            self.lead(to, By::Edge(edge), given);
            return Ok(());
        }
        let mut at = target.0;
        while at != to && self.ir.lands(BlockId(at)) != at && self.ir.block(BlockId(at)).out.len() == 1 {
            at = self.ir.successors(BlockId(at))[0].target.0;
        }
        if at == to {
            self.lead_over(edge, to, given);
            return Ok(());
        }
        // Both are, or lead over, empty blocks on the way to one place. Where
        // that is a `return` of values it has to be the very one: another one
        // may read other variables.
        let (lands, end) = (self.ir.lands(target), self.behind_empty(target.0));
        if lands != self.ir.lands(BlockId(to)) || lands > END && self.behind_empty(to) != end {
            return self.fault(self.ir.end(source), "a jump to another place");
        }
        if lands != END {
            self.lead_over(edge, end, given);
        }
        self.work.through.push(to);
        Ok(())
    }

    /// Where control goes on behind a block if there is nothing in it.
    fn behind_empty(&self, mut at: u32) -> u32 {
        while self.ir.lands(BlockId(at)) != at
            && let &[Edge { target, .. }] = self.ir.successors(BlockId(at))
            && target.0 > at
        {
            at = target.0;
        }
        at
    }

    /// An empty block that only ways to other empty ones were led through: what
    /// is written for it has to go on to the same place.
    fn empty(&mut self, at: u32) -> Proof {
        let last = self.ir.end(BlockId(at));
        let &[Edge { target, .. }] = self.ir.successors(BlockId(at)) else {
            return if self.plan.ends[at as usize] == End::Return {
                Ok(())
            } else {
                self.fault(last, "a `return` that is not written")
            };
        };
        let to = match self.plan.ends[at as usize] {
            End::Next => self.onward(at + 1),
            End::Leave { how: how @ (Leave::Break | Leave::Continue), test: NodeId::NONE } => self.target(how, last)?,
            _ => return self.fault(last, "a jump to another place"),
        };
        let same = self.ir.same(target, BlockId(to))
            && (self.ir.lands(target) <= END || self.behind_empty(to) == self.behind_empty(target.0));
        if same { Ok(()) } else { self.fault(last, "a jump to another place") }
    }

    /// Where `break` or `continue` goes.
    fn target(&mut self, how: Leave, at: OpId) -> Proof<u32> {
        let Some(round) = self.work.rounds.last_mut() else {
            return self.fault(at, "a jump out of no loop");
        };
        round.continued |= how == Leave::Continue;
        Ok(if how == Leave::Break { round.exit } else { round.again })
    }

    /// Ends the statements that do not reach into a block.
    fn leave(&mut self, block: u32) -> Proof {
        loop {
            let frame = *self.top();
            match frame.kind {
                Kind::Function => return Ok(()),
                Kind::Arm { split, after } => {
                    if block < split {
                        return Ok(());
                    }
                    self.close_list();
                    self.open_list(Kind::Else { after }, after, frame.next);
                }
                Kind::Else { after } => {
                    if block < after {
                        return Ok(());
                    }
                    self.close_list();
                }
                Kind::Guard(join) => {
                    if block < join {
                        return Ok(());
                    }
                    self.close_list();
                }
                Kind::Scope(last) => {
                    if self.at < last {
                        if block >= frame.end {
                            self.go_to_until(block, last)?;
                        }
                        return Ok(());
                    }
                    self.close_scope();
                }
                Kind::Loop => {
                    let round = *self.work.rounds.last().expect("the loop");
                    if let LoopKind::Repeat { from, .. } = round.at.kind
                        && round.stage == Stage::Body
                        && block >= from.0
                    {
                        self.round().stage = Stage::Until;
                        *self.top() = Frame { end: round.at.latch.0, next: round.at.latch.0, over: false, ..frame };
                    }
                    if block >= round.at.latch.0 {
                        self.forget(frame.scope);
                    }
                    if block <= round.at.latch.0 {
                        // The step stands behind the statements, whatever they do.
                        self.top().over &= block < round.at.latch.0;
                        return Ok(());
                    }
                    if round.stage == Stage::Test
                        || matches!(round.at.kind, LoopKind::Repeat { .. }) && round.stage != Stage::Tested
                    {
                        return self.fault(round.step, "a loop without its condition");
                    }
                    self.work.rounds.pop();
                    self.leave_loop(round.carried);
                    self.give_back(round.state);
                    // That it ends some time is taken for granted.
                    self.close_list();
                }
            }
        }
    }

    /// The first block with a part of the condition of a `repeat` can begin with
    /// statements of the body, and a `do` can go on up to one of them.
    fn go_to_until(&mut self, block: u32, last: OpId) -> Proof {
        let at = self.work.frames.iter().rposition(|frame| !matches!(frame.kind, Kind::Scope(_))).expect("the function");
        let round = self.work.rounds.last().filter(|_| self.work.frames[at].kind == Kind::Loop);
        if let Some(&Round { at: Loop { latch, kind: LoopKind::Repeat { from, .. }, .. }, stage: Stage::Body, .. }) = round
            && block == from.0
        {
            self.round().stage = Stage::Until;
            self.work.frames[at].over = false;
            for frame in &mut self.work.frames[at..] {
                (frame.end, frame.next) = (latch.0, latch.0);
            }
            let scopes = self.work.frames[at..].iter().filter_map(|frame| if let Kind::Scope(last) = frame.kind { Some(last) } else { None });
            if scopes.into_iter().all(|last| self.ends_above_until(last)) {
                return Ok(());
            }
        }
        self.fault(last, "a `do` that ends in another statement")
    }

    /// Whether this is above the condition of the `repeat` the walk is in, if it
    /// is in that: a statement stands there or behind it.
    fn ends_above_until(&self, last: OpId) -> bool {
        self.work.rounds.last().is_none_or(|round| match round.at.kind {
            LoopKind::Repeat { from, .. } if round.stage == Stage::Until => {
                let stands = |at: usize| !matches!(self.plan.acts[at], Act::Nothing | Act::Place | Act::Forward);
                self.ir.op(last).block == from && (last.index()..self.ir.block(from).ops.end as usize).any(stands)
            }
            _ => true,
        })
    }

    /// `if not found then` up to a block.
    pub(super) fn guarded(&mut self, join: u32) {
        let next = self.onward(join);
        self.open_list(Kind::Guard(join), join, next);
    }

    fn close_list(&mut self) {
        let frame = self.work.frames.pop().expect("a list");
        self.forget(frame.scope);
        self.goes_to(frame.far);
    }

    /// A `do` is no list of its own: what follows goes on where it is.
    fn close_scope(&mut self) {
        let Frame { scope, base, line, far, since, .. } = self.work.frames.pop().expect("a scope");
        self.forget(scope);
        let top = self.top();
        *top = Frame { base, line, far, since, ..*top };
    }

    fn top_loop(&mut self) -> bool {
        self.top().kind == Kind::Loop
    }

    fn round(&mut self) -> &mut Round {
        self.work.rounds.last_mut().expect("a loop")
    }

    /// Part of the statement that runs.
    pub(super) fn cover(&mut self, block: u32) {
        self.work.line[block as usize] = self.line;
        self.work.turn[block as usize] = self.turn;
    }

    /// How many operations of a block do something.
    fn acting_in(&self, ops: Span) -> u32 {
        self.ir.ops[ops.range()].iter().map(|op| u32::from(values::acts(op))).sum()
    }

    /// The statements of a block. Gives where the next ones begin.
    fn block(&mut self, at: u32) -> Proof<u32> {
        let block = *self.ir.block(BlockId(at));
        if !self.work.guards.is_empty() {
            self.begin_guard(at)?;
        }
        if !self.arrive(at)? {
            // Every jump here was written where it starts, so nobody sees what
            // stands here. Only a jump or a `return` can be left like that.
            if block.lands == at {
                return self.fault(OpId(block.ops.start), "statements nothing goes on to");
            }
            self.met += 1;
            self.acting += self.acting_in(block.ops);
            self.led += block.out.len() as u32;
            if self.work.through.contains(&at) {
                self.empty(at)?;
            }
            // What is written there has to be the last of its list even so.
            self.top().over |= !matches!(self.plan.ends[at as usize], End::Next | End::Operand);
            return Ok(at + 1);
        }
        if self.top().over {
            return self.fault(OpId(block.ops.start), "statements behind one that leaves");
        }
        if let Some(&Round { at: lasting, state: NONE, .. }) = self.work.rounds.last() {
            self.begin_loop(lasting)?;
        }
        self.stand_at(at);
        // What begins here, the outer first.
        loop {
            let lasting = self.plan.loops.get(self.next_loop).filter(|lasting| lasting.head.0 <= at);
            if let Some(tail) = self.plan.tails.get(self.next_tail)
                && tail.body.0 <= at
                && lasting.is_none_or(|lasting| tail.tail > lasting.latch)
            {
                self.open_tail()?;
                continue;
            }
            let Some(&lasting) = lasting else { break };
            if lasting.head.0 != at || lasting.kind == LoopKind::For {
                return self.fault(OpId(block.ops.start), "a loop that begins in the middle of a statement");
            }
            self.next_loop += 1;
            self.open_loop(lasting)?;
        }
        self.stand_at(at);
        self.cover(at);
        self.met += 1;
        let last = OpId(block.ops.end - 1);
        self.acting += self.acting_in(block.ops);
        for op in block.ops.range() {
            let id = OpId(op as u32);
            if id >= self.next_begin {
                self.at = id;
                self.begin(id)?;
            }
            if !matches!(self.plan.acts[op], Act::Nothing | Act::Place | Act::Forward) {
                self.at = id;
                self.statement(id)?;
            }
            if self.shares {
                self.passes(id)?;
            }
            if id != last && !self.plan.scopes.is_empty() {
                self.at = id;
                self.end_scopes();
            }
        }
        self.work.inner.clear();
        let next = self.end(at, last)?;
        self.at = self.at.max(last);
        self.end_scopes();
        Ok(next)
    }

    /// The `do` blocks and lone declarations above the statement at `op`.
    fn begin(&mut self, op: OpId) -> Proof {
        // One that ends in the blocks of a choice is over where that is read.
        while let Frame { kind: Kind::Scope(last), .. } = *self.top()
            && last < op
        {
            self.close_scope();
        }
        while let Some(&Scope { first, last }) = self.plan.scopes.get(self.next_scope).filter(|scope| scope.first <= op)
        {
            self.next_scope += 1;
            if first != op || last < op || !self.ends_above_until(last) {
                return self.fault(op, "a `do` that begins in another statement");
            }
            let scope = self.work.scope.len() as u32;
            let top = *self.top();
            self.work.frames.push(Frame { kind: Kind::Scope(last), scope, ..top });
        }
        self.declare_before(op)?;
        self.next_begin = match self.work.before.get(self.next_before) {
            _ if !self.plan.scopes.is_empty() => op,
            Some(&(next, _)) => next,
            None => OpId::NONE,
        };
        Ok(())
    }

    /// `local x` for all that is declared above the statement at `op`.
    fn declare_before(&mut self, op: OpId) -> Proof {
        while let Some(&(at, var)) = self.work.before.get(self.next_before).filter(|before| before.0 <= op) {
            self.next_before += 1;
            // Those above a loop are there already.
            if !self.work.vars[var.index()].declared {
                self.declare(var, at)?;
            }
        }
        Ok(())
    }

    fn end_scopes(&mut self) {
        while let Frame { kind: Kind::Scope(last), .. } = *self.top()
            && last <= self.at
        {
            self.close_scope();
        }
    }

    /// No statement can stand in the condition of a loop. That of a `repeat`
    /// can have some above it in its block, if nothing jumps to the condition.
    pub(super) fn may_stand(&mut self, op: OpId) -> Proof {
        match self.work.rounds.last() {
            Some(
                &Round { stage: Stage::Test | Stage::Tested, .. } | &Round { stage: Stage::Until, continued: true, .. },
            ) => self.fault(op, "a statement in the condition of a loop"),
            _ => Ok(()),
        }
    }

    // ---- loops

    fn open_loop(&mut self, at: Loop) -> Proof {
        let Loop { head, latch, kind } = at;
        let step = self.ir.blocks.get(latch.index()).map_or(OpId::NONE, |_| self.ir.end(latch));
        self.may_stand(step)?;
        if !step.known() || self.ir.op(step).form != Form::Step || latch < head || latch.0 >= self.top().end {
            return self.fault(self.ir.end(head), "a loop that ends in another statement");
        }
        // Everything declared for the loop stands above it: by the name of its
        // step, or of an operation of its condition.
        let first = self.work.before.partition_point(|before| before.0 < step);
        for index in first.. {
            let Some(&(_, var)) = self.work.before.get(index).filter(|before| before.0 == step) else { break };
            self.declare(var, step)?;
        }
        let (stage, end, on) = match kind {
            LoopKind::While { body, .. } => {
                if !(head < body && body <= latch) {
                    return self.fault(step, "a loop without its condition");
                }
                self.declare_before(OpId(self.ir.block(body).ops.start - 1))?;
                (Stage::Test, body.0, latch.0)
            }
            LoopKind::Repeat { from, .. } => {
                if !(head <= from && from < latch) {
                    return self.fault(step, "a loop without its condition");
                }
                let on = self.work.alive[from.index()];
                if from == head { (Stage::Until, latch.0, on) } else { (Stage::Body, from.0, on) }
            }
            _ => (Stage::Body, latch.0, latch.0),
        };
        let exit = self.onward(latch.0 + 1);
        // If nothing goes round there is one turn, and no other to think of.
        let again = self.ir.block(latch).live;
        let line = self.top().line;
        let turn = if again {
            self.turns += 1;
            self.turns
        } else {
            self.work.rounds.last().map_or(1, |round| round.turn)
        };
        self.open_list(Kind::Loop, end, if end == latch.0 { end } else { on });
        if !again && matches!(kind, LoopKind::Forever | LoopKind::Repeat { .. }) {
            let top = self.top();
            (top.base, top.line) = (line, line);
        }
        self.work.rounds.push(Round {
            at,
            stage,
            exit,
            again: on,
            step,
            turn,
            slots: self.work.now.len() as u32,
            carried: 0,
            state: NONE,
            continued: false,
        });
        if kind == LoopKind::For { Ok(()) } else { self.begin_loop(at) }
    }

    /// The first turn begins.
    fn begin_loop(&mut self, Loop { head, latch, .. }: Loop) -> Proof {
        let carried = self.work.carried.len() as u32;
        let slots = self.round().slots;
        if self.ir.block(latch).live {
            self.enter_loop(head.0, latch.0, slots)?;
        }
        let state = self.hold_on();
        let round = self.round();
        (round.carried, round.state) = (carried, state);
        Ok(())
    }

    /// `for`: the header is the last operation of its block, the body begins
    /// with the next.
    fn header(&mut self, at: u32, header: OpId) -> Proof<u32> {
        let bad = "a header without its loop";
        let (Form::For { step, .. }, Some(&lasting)) = (self.ir.op(header).form, self.plan.loops.get(self.next_loop))
        else {
            return self.fault(header, bad);
        };
        let &[skip, enter] = self.ir.successors(BlockId(at)) else { return self.fault(header, bad) };
        let out = self.ir.block(BlockId(at)).out.start;
        if lasting.kind != LoopKind::For
            || lasting.head != enter.target
            || self.ir.op(step).block != lasting.latch
            || skip.kind != EdgeKind::Taken
        {
            return self.fault(header, bad);
        }
        self.next_loop += 1;
        self.depth = 0;
        self.run(header)?;
        let exit = self.onward(lasting.latch.0 + 1);
        self.go(EdgeId(out), exit, ValueId::NONE)?;
        self.open_loop(lasting)?;
        for value in self.ir.op(header).writes.range() {
            let var = self.plan.variable[value];
            if !var.known() {
                self.count(VarId::NONE, header)?;
                continue;
            }
            if self.plan.vars[var.index()].home != Home::Loop(header) {
                return self.fault(header, "a loop that counts in a variable of another place");
            }
            self.declare(var, header)?;
            let known = self.work.vars[var.index()];
            if !known.plain {
                self.work.now[known.slot as usize].holds = value as u32;
            }
        }
        let body = self.onward(lasting.head.0);
        self.go(EdgeId(out + 1), body, ValueId::NONE)?;
        Ok(at + 1)
    }

    /// The end of a turn.
    fn step(&mut self, at: u32, step: OpId) -> Proof<u32> {
        let Some(&round) = self.work.rounds.last().filter(|round| round.step == step) else {
            return self.fault(step, "a jump back without its loop");
        };
        let out = self.ir.block(BlockId(at)).out;
        for edge in out.range() {
            let id = EdgeId(edge as u32);
            let Edge { target, kind, .. } = self.ir.edges[edge];
            if kind != EdgeKind::Back {
                self.go(id, round.exit, ValueId::NONE)?;
                continue;
            }
            if target != round.at.head {
                return self.fault(step, "a loop that goes on elsewhere");
            }
            self.led += 1;
            self.go_round(id, round.carried, round.state)?;
        }
        Ok(at + 1)
    }

    // ---- the end of a block

    /// What the last operation of a block does to control. Gives where the walk
    /// goes on.
    fn end(&mut self, at: u32, last: OpId) -> Proof<u32> {
        self.settled_cells(last)?;
        let out = self.ir.block(BlockId(at)).out;
        match self.plan.ends[at as usize] {
            End::Step => self.step(at, last),
            End::For => {
                self.may_stand(last)?;
                self.header(at, last)
            }
            End::Return => {
                if self.ir.op(last).code != LOP_RETURN {
                    return self.fault(last, "a `return` that is none");
                }
                self.may_stand(last)?;
                self.closed_cells(last)?;
                self.depth = 0;
                self.run(last)?;
                self.goes_to(NONE);
                self.top().over = true;
                Ok(at + 1)
            }
            // In front of the test of a loop it is part of an expression.
            End::Choose(_) | End::Operand if let Some(id) = self.choice_at(at) => {
                let testing = self.work.rounds.last().is_some_and(|round| round.stage == Stage::Test);
                if self.plan.ends[at as usize] != if testing { End::Operand } else { End::Choose(id) } {
                    return self.fault(last, "a choice that is not written where it begins");
                }
                if !self.plan.variable[self.plan.choices[id.index()].output.index()].known() {
                    let next = self.skip(id)?;
                    let list = self.work.frames.iter().rev().find(|frame| !matches!(frame.kind, Kind::Scope(_)));
                    let looped = list.is_some_and(|list| list.kind == Kind::Loop);
                    let end = match self.work.rounds.last() {
                        // Nothing is between the statements of a `repeat` and its
                        // condition if nothing continues there.
                        Some(round) if looped && round.stage == Stage::Body && !round.continued => round.at.latch.0,
                        _ => self.top().end,
                    };
                    if next >= end {
                        return self.fault(last, "a chosen value nothing can read");
                    }
                    self.inner_cells(None);
                    self.lead(next, By::Blocks(at, next - 1), ValueId::NONE);
                    return Ok(next);
                }
                self.may_stand(last)?;
                self.choosing = id;
                let end = self.choose(id, at)?;
                self.choosing = ChoiceId::NONE;
                self.at = self.ir.end(BlockId(end));
                self.inner_cells(None);
                self.after_choice(id, at, end)
            }
            End::Next => {
                if out.len() != 1 {
                    return self.fault(last, "a test the program does not have");
                }
                let next = self.onward(at + 1);
                self.go(EdgeId(out.start), next, ValueId::NONE)?;
                Ok(at + 1)
            }
            End::Leave { how, test } => {
                self.may_stand(last)?;
                if test.known() {
                    let (end, kept) = self.condition(test, at)?;
                    let next = self.onward(end + 1);
                    self.split(kept, |checker, edge, holds, given| {
                        if holds { checker.way_out(how, edge, end + 1, given) } else { checker.go(edge, next, given) }
                    })?;
                    return Ok(end + 1);
                }
                if out.len() != 1 {
                    return self.fault(last, "a test the program does not have");
                }
                self.way_out(how, EdgeId(out.start), at + 1, ValueId::NONE)?;
                self.leaves(how);
                Ok(at + 1)
            }
            End::Idle(test) => {
                self.may_stand(last)?;
                let (end, kept) = self.condition(test, at)?;
                let next = self.onward(end + 1);
                self.split(kept, |checker, edge, _, given| checker.go(edge, next, given))?;
                Ok(end + 1)
            }
            End::If { test, arm, split, after } => {
                self.may_stand(last)?;
                self.arms(at, test, arm.0, split.0, after.0)
            }
            End::Header => self.condition_of_loop(at),
            End::Operand | End::Choose(_) => self.fault(last, "a part of no expression"),
            End::Gone => self.fault(last, "statements nothing goes on to"),
        }
    }

    /// Runs the condition of a statement. Gives the last block of it, and the
    /// join of the value that is stored on the way, if there is one.
    fn condition(&mut self, test: NodeId, at: u32) -> Proof<(u32, ValueId)> {
        self.work.exits.clear();
        self.depth = 0;
        let id = self.choice_at(at);
        self.choosing = id.unwrap_or(ChoiceId::NONE);
        let (yes, no) = (Goal::Holds(true, None), Goal::Holds(false, None));
        let Some(id) = id else {
            let end = self.tree(test, [yes, no], at, ValueId::NONE)?;
            let end = self.trail(end, NONE)?;
            if end != at {
                self.operand_block(end)?;
            }
            return Ok((end, ValueId::NONE));
        };
        // The value that is stored is the one of the tree, not of its `not`.
        let tree = self.plan.choices[id.index()].tree;
        let ends = match self.plan.nodes.get(test.index()) {
            _ if test == tree => [yes, no],
            Some(&Node::Not(of)) if of == tree => [no, yes],
            _ => return self.fault(self.ir.end(BlockId(at)), "a test of another value than the one that is kept"),
        };
        let end = self.tree(tree, ends, at, ValueId::NONE)?;
        let end = self.trail(end, NONE)?;
        self.operand_block(end)?;
        self.kept(id, end)?;
        self.choosing = ChoiceId::NONE;
        Ok((end, self.plan.choices[id.index()].output))
    }

    /// Leads the ways out of a condition on. A value that was stored goes to
    /// its join; on the other ways nobody may read it.
    fn split(
        &mut self,
        kept: ValueId,
        mut lead: impl FnMut(&mut Self, EdgeId, bool, ValueId) -> Proof,
    ) -> Proof {
        let join = |checker: &Self, edge: EdgeId| {
            matches!(checker.ir.value(kept).definition, Definition::Join { block, .. }
                if block == checker.ir.edges[edge.index()].target)
        };
        self.at = self
            .at
            .max(self.work.exits.last().map_or(OpId(0), |exit| self.ir.end(self.ir.edges[exit.edge.index()].source)));
        for joined in [true, false] {
            if !joined {
                if !kept.known() {
                    break;
                }
                self.lose(self.plan.variable[kept.index()]);
            }
            for at in 0..self.work.exits.len() {
                let Exit { edge, holds, .. } = self.work.exits[at];
                let goes = kept.known() && join(self, edge);
                if !kept.known() || goes == joined {
                    self.inner_cells(Some(self.ir.edges[edge.index()].source.0));
                    lead(self, edge, holds, if goes { kept } else { ValueId::NONE })?;
                }
            }
        }
        Ok(())
    }

    fn arms(&mut self, at: u32, test: NodeId, arm: u32, split: u32, after: u32) -> Proof<u32> {
        let (end, kept) = self.condition(test, at)?;
        let begins = self.work.alive[end as usize + 1];
        let top = *self.top();
        if !(end < arm && arm <= split && split <= after && after <= top.end) || self.work.alive[arm as usize] != begins
        {
            return self.fault(self.ir.end(BlockId(at)), "an `if` that ends in another statement");
        }
        let behind = self.onward(after);
        let other = self.work.alive[split as usize];
        let yes = if begins < split { begins } else { behind };
        let no = if other < after { other } else { behind };
        self.split(kept, |checker, edge, holds, given| checker.go(edge, if holds { yes } else { no }, given))?;
        self.open_list(Kind::Arm { split, after }, split, behind);
        Ok(end + 1)
    }

    /// The condition of the innermost loop.
    fn condition_of_loop(&mut self, at: u32) -> Proof<u32> {
        let last = self.ir.end(BlockId(at));
        let inside = self.top_loop();
        let Some(&round) = self.work.rounds.last().filter(|_| inside) else {
            return self.fault(last, "a condition of no loop");
        };
        match (round.at.kind, round.stage) {
            (LoopKind::While { test, body }, Stage::Test) => {
                let (end, kept) = self.condition(test, at)?;
                if kept.known() || self.work.alive[end as usize + 1] != self.work.alive[body.index()] {
                    return self.fault(last, "a condition that ends elsewhere");
                }
                let line = self.fresh();
                let latch = round.at.latch.0;
                let top = self.top();
                *top = Frame { end: latch, next: latch, base: line, line, far: 0, since: 0, ..*top };
                let begins = self.onward(body.0);
                self.split(kept, |checker, edge, holds, given| {
                    checker.go(edge, if holds { begins } else { round.exit }, given)
                })?;
                self.round().stage = Stage::Body;
                Ok(end + 1)
            }
            (LoopKind::Repeat { test, .. }, Stage::Until) => {
                let (end, kept) = self.condition(test, at)?;
                if kept.known() {
                    self.may_stand(last)?;
                }
                let next = self.onward(end + 1);
                self.split(kept, |checker, edge, holds, given| {
                    checker.go(edge, if holds { round.exit } else { next }, given)
                })?;
                self.round().stage = Stage::Tested;
                Ok(end + 1)
            }
            _ => self.fault(last, "a condition of no loop"),
        }
    }

    // ---- leaving

    /// Something leaves whatever happens. Past code it does so by a `break`, or
    /// it only sets the flag.
    fn leaves(&mut self, how: Leave) {
        let goes_on = matches!(how, Leave::Past(id) if !self.breaks(id));
        self.top().over |= !goes_on;
    }

    /// `break`, `continue` or `return` where the bytecode takes an edge. `next`:
    /// the block behind the statement.
    fn way_out(&mut self, how: Leave, edge: EdgeId, next: u32, given: ValueId) -> Proof {
        let source = self.ir.end(self.ir.edges[edge.index()].source);
        match how {
            Leave::Break | Leave::Continue => {
                let to = self.target(how, source)?;
                self.go(edge, to, given)
            }
            Leave::Return(id) => {
                self.goes_to(NONE);
                self.led += 1;
                self.returns(id, edge, given)
            }
            Leave::Past(id) => {
                let next = self.onward(next);
                let to = self.exit_past(id, source, next)?;
                self.go(edge, to, given)?;
                self.reset_flag(id);
                Ok(())
            }
        }
    }

    /// A `return` written where the bytecode jumps to one: it gives what the
    /// shared one gives when control comes over this edge.
    fn returns(&mut self, id: OpId, edge: EdgeId, given: ValueId) -> Proof {
        let source = self.ir.end(self.ir.edges[edge.index()].source);
        let shared = self.ir.ops.get(id.index()).filter(|op| op.code == LOP_RETURN && !op.consumes.known());
        let Some(&Op { block, reads, .. }) = shared.filter(|op| self.ir.lands(op.block) != op.block.0) else {
            return self.fault(source, "a `return` that does more than return");
        };
        // Where nothing is returned there is nothing to compare but the way.
        if reads.is_empty() {
            return if self.ir.same(self.ir.edges[edge.index()].target, block) {
                Ok(())
            } else {
                self.fault(source, "a jump to another place")
            };
        }
        for index in reads.range() {
            let wanted = self.over(self.ir.reads[index], edge, block.0, given)?;
            let written = self.plan.reads[index];
            let var = self.plan.variable[written.index()];
            if !var.known() {
                if !self.is_fixed(written) || !self.alike(written, wanted) {
                    return self.fault(source, "a `return` of another value");
                }
                continue;
            }
            self.look(var, wanted, source)?;
            self.notice(var, wanted, source)?;
        }
        Ok(())
    }

    /// Control goes on behind a chosen value that was stored.
    fn after_choice(&mut self, id: ChoiceId, first: u32, last: u32) -> Proof<u32> {
        let Choice { output, .. } = self.plan.choices[id.index()];
        let Definition::Join { block, .. } = self.ir.value(output).definition else { unreachable!("a join") };
        let source = self.ir.end(BlockId(last));
        let by = By::Blocks(first, last);
        let to = match self.plan.ends[last as usize] {
            End::Leave { how, test: NodeId::NONE } => match how {
                Leave::Break | Leave::Continue => self.target(how, source)?,
                Leave::Return(op) => {
                    // The join is all it can read of its own.
                    self.goes_to(NONE);
                    if self.ir.ops.get(op.index()).is_none_or(|op| op.block != block || op.code != LOP_RETURN)
                        || self.ir.lands(block) == block.0
                    {
                        return self.fault(source, "a `return` that does more than return");
                    }
                    for index in self.ir.op(op).reads.range() {
                        let written = self.plan.reads[index];
                        let var = self.plan.variable[written.index()];
                        if !var.known() {
                            if !self.is_fixed(written) {
                                return self.fault(source, "a `return` of another value");
                            }
                            continue;
                        }
                        self.look(var, written, source)?;
                        self.notice(var, written, source)?;
                    }
                    self.top().over = true;
                    return Ok(last + 1);
                }
                Leave::Past(id) => {
                    let next = self.onward(last + 1);
                    self.exit_past(id, source, next)?
                }
            },
            End::Operand => self.onward(last + 1),
            _ => return self.fault(source, "a statement inside an expression"),
        };
        if let End::Leave { how, .. } = self.plan.ends[last as usize] {
            self.leaves(how);
        }
        let to = self.past_guards(to, source)?;
        if to != block.0 {
            return self.fault(source, "a jump to another place");
        }
        self.lead(to, by, output);
        if let End::Leave { how: Leave::Past(id), .. } = self.plan.ends[last as usize] {
            self.reset_flag(id);
        }
        Ok(last + 1)
    }
}
