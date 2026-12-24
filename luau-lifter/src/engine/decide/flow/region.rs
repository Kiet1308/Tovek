//! One walk over the blocks that says what each group of them is in the
//! source. The stretches that are still open lie on a stack, so an `elseif` as
//! long as you like is no deeper than any other.

use super::{group::{Exit, Goal, Whole}, tail::Skipped, *};

/// Where the jumps of a loop go.
#[derive(Clone, Copy)]
pub(super) struct Scope {
    /// What stands behind it.
    pub exit: u32,
    /// Where a `continue` goes, or [`NONE`].
    pub again: u32,
}

/// A stretch of blocks whose statements are one list.
#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub first: u32,
    pub end: u32,
    /// Where control goes on at the end.
    pub next: u32,
    /// The frame around it, and the blocks of the statement there that it is a
    /// part of.
    pub around: u32,
    pub from: u32,
    pub behind: u32,
    opener: OpId,
    /// Its place in [`Ranges`]; none until it is entered.
    pub range: u32,
    /// The innermost loop around it, and whether it is the body itself.
    pub lasting: u32,
    pub body: bool,
}

/// How control gets to a label.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    Next,
    Break,
    Continue,
    Return,
    /// No statement goes there.
    None,
}

impl Flow<'_, '_> {
    pub(super) fn regions(&mut self) -> Result<(), Fault> {
        let count = self.count();
        if count == 1 {
            self.ranges.ranges.push(Range {
                parent: 0,
                depth: 0,
                opener: OpId::NONE,
                first: BlockId(0),
                end: BlockId(1),
                around: None,
            });
            self.plan.ends[0] = End::Return;
            return Ok(());
        }
        let work = &mut *self.work;
        work.flat.clear();
        work.said.clear();
        self.find_alive(count);
        while let Err(fault) = self.walk(count) {
            if !std::mem::take(&mut self.work.again) {
                return Err(fault);
            }
            self.plan.choices.clear();
            self.plan.loops.clear();
            self.plan.tails.clear();
            self.plan.ends.fill(End::Next);
            self.ranges.ranges.clear();
            self.find_alive(count);
        }
        if !self.plan.tails.is_empty() {
            self.order();
        }
        Ok(())
    }

    fn find_alive(&mut self, count: u32) {
        let work = &mut *self.work;
        refill(&mut work.alive, count as usize + 1, count);
        for at in (0..count).rev() {
            let alive = self.ir.blocks[at as usize].live && !work.said.contains(&at);
            work.alive[at as usize] = if alive { at } else { work.alive[at as usize + 1] };
        }
        work.said.iter().for_each(|&at| self.plan.ends[at as usize] = End::Gone);
    }

    fn walk(&mut self, count: u32) -> Result<(), Fault> {
        let work = &mut *self.work;
        refill(&mut work.joins, count as usize + 1, false);
        refill(&mut work.reached, count as usize + 1, false);
        work.reached[0] = true;
        work.scopes.clear();
        work.flags.clear();
        work.skipped.clear();
        work.frames.clear();
        let function = Frame {
            first: 0,
            end: count,
            next: count,
            around: 0,
            from: 0,
            behind: count,
            opener: OpId::NONE,
            range: NONE,
            lasting: NONE,
            body: false,
        };
        work.frames.push(function);
        let (mut at, mut opened) = (0, 0);
        while let Some(&(mut top)) = self.work.frames.last() {
            if top.range == NONE {
                top.range = self.enter(top);
            }
            if !self.work.skipped.is_empty() && at < top.end && self.skips_from(at) {
                // Each way to a `return` or a `break` is one itself, and nothing falls
                // into it.
                if !self.work.reached[at as usize] && self.ir.lands(BlockId(at)) != at {
                    self.work.said.push(at);
                    self.work.again = true;
                    return Err(self.fault(at, "a jump past what nothing gets to"));
                }
                self.work.reached[at as usize] = true;
                continue;
            }
            if at < top.end {
                at = self.statement(at, &mut opened)?;
                continue;
            }
            if at > top.end {
                return Err(self.fault(top.first, "statements that cross each other"));
            }
            self.work.frames.pop();
            if top.body {
                // The jump back belongs to the loop.
                self.plan.ends[at as usize] = End::Step;
                self.ranges.of[at as usize] = top.range;
                at += 1;
            }
        }
        Ok(())
    }

    /// Open the largest stretch that exits skip from a block on.
    fn skips_from(&mut self, at: u32) -> bool {
        let around = self.work.frames.len() as u32 - 1;
        let here = |skipped: &Skipped| skipped.around == around && skipped.first == at;
        let largest = self.work.skipped.iter().enumerate().filter(|(_, skipped)| here(skipped)).max_by_key(|(_, skipped)| skipped.end);
        let Some((index, _)) = largest else { return false };
        let Skipped { first, end, next, .. } = self.work.skipped.swap_remove(index);
        // Those that end before it are part of it.
        for skipped in &mut self.work.skipped {
            if skipped.around == around && skipped.first == at {
                skipped.around += 1;
            }
        }
        let frame = self.top();
        let onward = self.onward(end, &frame);
        self.work.reached[onward as usize] = true;
        self.work.frames.push(Frame {
            first,
            end,
            next: if end == frame.end { next } else { onward },
            around,
            from: at,
            behind: end,
            opener: OpId(self.ir.blocks[at as usize].ops.start),
            range: NONE,
            lasting: frame.lasting,
            body: false,
        });
        true
    }

    /// Tails by where they begin, outer ones first. `if found then break end` skips
    /// nothing: it is behind all that ends there.
    fn order(&mut self) {
        let tails = &mut self.plan.tails;
        let mut order: Vec<u32> = (0..tails.len() as u32).collect();
        order.sort_by_key(|&at| {
            let tail = tails[at as usize];
            (tail.body, std::cmp::Reverse(tail.join), matches!(tail.how, How::Flag(_)), tail.tail)
        });
        let sorted: Vec<Tail> = order.iter().map(|&at| tails[at as usize]).collect();
        let place = |id: TailId| TailId(order.iter().position(|&at| at == id.0).expect("one of them") as u32);
        for end in &mut self.plan.ends {
            if let End::Leave { how: Leave::Past(id), .. } = end {
                *id = place(*id);
            }
        }
        *tails = sorted;
    }

    pub(super) fn fault(&self, block: u32, reason: &'static str) -> Fault {
        self.ir.op(self.end(block)).pc.fault(reason)
    }

    fn enter(&mut self, frame: Frame) -> u32 {
        let outer = self.work.frames[frame.around as usize].range;
        let ranges = &mut self.ranges.ranges;
        let (parent, depth) = if ranges.is_empty() { (0, 0) } else { (outer, ranges[outer as usize].depth + 1) };
        ranges.push(Range {
            parent,
            depth,
            opener: frame.opener,
            first: BlockId(frame.first),
            end: BlockId(frame.end + u32::from(frame.body)),
            around: frame.body.then_some(frame.lasting),
        });
        let range = ranges.len() as u32 - 1;
        self.work.frames.last_mut().expect("the frame").range = range;
        range
    }

    fn top(&self) -> Frame {
        *self.work.frames.last().expect("the function")
    }

    /// Where control goes on at `at`.
    fn onward(&self, at: u32, frame: &Frame) -> u32 {
        let alive = self.work.alive[at as usize];
        if alive < frame.end { alive } else { frame.next }
    }

    fn way(&self, to: u32, frame: &Frame) -> Way {
        if self.meets(to, frame.next) {
            return Way::Next;
        }
        if let Some(scope) = self.work.scopes.get(frame.lasting as usize) {
            if self.meets(to, scope.exit) || to == self.plan.loops[frame.lasting as usize].latch.0 + 1 {
                return Way::Break;
            }
            if scope.again != NONE && self.meets(to, scope.again) {
                return Way::Continue;
            }
        }
        if self.ir.lands(BlockId(to)) >= END { Way::Return } else { Way::None }
    }

    /// The statement that begins at a block; where the next one does.
    fn statement(&mut self, at: u32, opened: &mut usize) -> Result<u32, Fault> {
        let frame = self.top();
        if self.work.back.get(*opened).is_some_and(|&(head, _)| head == at) {
            return self.lasting(at, opened, &frame);
        }
        self.ranges.of[at as usize] = frame.range;
        // What nothing reaches, and what every jump to it has said already.
        if !self.ir.blocks[at as usize].live || !self.work.reached[at as usize] {
            return Ok(at + 1);
        }
        let mut part = self.part(at, self.work.joins[at as usize]);
        if part.last >= frame.end {
            return Err(self.fault(at, "an expression that leaves its statement"));
        }
        if part.whole != NONE {
            let Whole { tree, output, last, join, given } = self.work.wholes[part.whole as usize];
            self.choice(at, Choice { head: self.end(at), tree, last: BlockId(last), output, kind: ChoiceKind::Whole });
            self.inside(at + 1, last, frame.range);
            self.work.joins[join as usize] = given;
            self.work.reached[join as usize] = true;
            self.plan.line[join as usize] = self.plan.line[at as usize];
            return Ok(last + 1);
        }
        if let Exit::Value { tree, edge, join, tests: true } = part.exit {
            // Several arms of an `if` that each store the variable.
            if !part.tall {
                self.choice(at, Choice { head: self.end(at), tree, last: BlockId(part.last), output: join, kind: ChoiceKind::Partial });
                self.inside(at + 1, part.last, frame.range);
                let end = self.goes(at, part.last, self.target(edge), &frame)?;
                if end != End::Next {
                    self.plan.ends[part.last as usize] = end;
                }
                return Ok(part.last + 1);
            }
            part = self.work.others[part.hope as usize];
        }
        if let Exit::Test { tree, yes, no } = part.exit {
            return self.branch(at, part.last, tree, [yes, no], &frame);
        }
        let last = self.end(at);
        let op = self.ir.op(last);
        if let Form::For { step, .. } = op.form {
            return self.counted(at, last, step, &frame);
        }
        let out = self.ir.blocks[at as usize].out;
        let end = match out.len() {
            0 => End::Return,
            1 => {
                let to = self.target(EdgeId(out.start));
                if self.entered_only(to, at, at) && to == self.onward(at + 1, &frame) && to < frame.end {
                    self.plan.line[to as usize] = self.plan.line[at as usize];
                }
                self.goes(at, at, to, &frame)?
            }
            _ => return Err(self.fault(at, "a step without its loop")),
        };
        self.plan.ends[at as usize] = end;
        Ok(at + 1)
    }

    /// What a jump that always goes is, behind the block `last`.
    fn goes(&mut self, at: u32, last: u32, to: u32, frame: &Frame) -> Result<End, Fault> {
        let onward = self.onward(last + 1, frame);
        if self.meets(to, onward) {
            self.work.reached[onward as usize] = true;
            return Ok(End::Next);
        }
        Ok(End::Leave { how: self.leaves(at, last, to, frame)?, test: NodeId::NONE })
    }

    /// The statement that goes to a label nothing falls to.
    fn leaves(&mut self, at: u32, last: u32, to: u32, frame: &Frame) -> Result<Leave, Fault> {
        Ok(match self.way(to, frame) {
            Way::Break => {
                let exit = self.work.scopes[frame.lasting as usize].exit;
                self.work.reached[exit as usize] = true;
                Leave::Break
            }
            Way::Continue => {
                let again = self.work.scopes[frame.lasting as usize].again;
                self.work.reached[again as usize] = true;
                Leave::Continue
            }
            Way::Return => Leave::Return(self.returned(to)),
            Way::Next | Way::None => self.passes(at, last, to)?,
        })
    }

    /// The `return` a label leads to.
    fn returned(&self, mut to: u32) -> OpId {
        while self.ir.op(self.end(to)).code != LOP_RETURN {
            to = self.target(EdgeId(self.ir.blocks[to as usize].out.start));
        }
        self.end(to)
    }

    fn choice(&mut self, at: u32, choice: Choice) {
        let id = ChoiceId(self.plan.choices.len() as u32);
        self.plan.choices.push(choice);
        if choice.kind == ChoiceKind::Whole {
            self.plan.chosen[choice.output.index()] = id;
        }
        if self.plan.ends[at as usize] == End::Next {
            self.plan.ends[at as usize] = End::Choose(id);
        }
    }

    /// Blocks in the middle of an expression, and the choices among them.
    fn inside(&mut self, first: u32, last: u32, range: u32) {
        for at in first..=last {
            self.plan.ends[at as usize] = End::Operand;
            self.ranges.of[at as usize] = range;
            let part = self.part(at, self.work.joins[at as usize]);
            if part.whole != NONE {
                let Whole { tree, output, last, join, given } = self.work.wholes[part.whole as usize];
                self.work.joins[join as usize] = given;
                self.plan.line[join as usize] = self.plan.line[at as usize];
                self.choice(at, Choice { head: self.end(at), tree, last: BlockId(last), output, kind: ChoiceKind::Whole });
            }
        }
    }

    /// An `if`, or a way out under a test.
    fn branch(&mut self, at: u32, last: u32, tree: NodeId, [yes, no]: [Goal; 2], frame: &Frame) -> Result<u32, Fault> {
        if let Some(arm) = self.empty_arm(at, last, tree, [yes, no], frame) {
            return Ok(arm);
        }
        let arm = last + 1;
        self.inside(at + 1, last, frame.range);
        let (falls, skip) = if self.target(yes.edge) == arm {
            (true, no)
        } else if self.target(no.edge) == arm {
            (false, yes)
        } else {
            return Err(self.fault(last, "a test neither way of which goes on"));
        };
        let split = self.target(skip.edge);
        if skip.carries.known() && last != at {
            let (head, last) = (self.end(at), BlockId(last));
            self.choice(at, Choice { head, tree, last, output: skip.carries, kind: ChoiceKind::Kept });
        }
        if split == arm {
            self.plan.ends[at as usize] = End::Idle(tree);
            self.work.reached[arm as usize] = true;
            return Ok(arm);
        }
        if let Some(lasting) = frame.body.then(|| self.plan.loops[frame.lasting as usize])
            && let LoopKind::Repeat { from, .. } = lasting.kind
            && arm == lasting.latch.0
            && at >= from.0
        {
            // Its exit is the yes: `until` says when the loop ends.
            let test = if falls { self.not(tree) } else { tree };
            let scope = self.work.scopes[frame.lasting as usize];
            self.plan.loops[frame.lasting as usize].kind = LoopKind::Repeat { test, from };
            self.plan.ends[at as usize] = End::Header;
            self.work.reached[scope.exit as usize] = true;
            return Ok(arm);
        }
        let next = self.meets(split, frame.next);
        if split >= frame.end && !next {
            let how = self.leaves(at, last, split, frame)?;
            let test = if falls { self.not(tree) } else { tree };
            self.plan.ends[at as usize] = End::Leave { how, test };
            self.work.reached[arm as usize] = true;
            return Ok(arm);
        }
        let test = if falls { tree } else { self.not(tree) };
        let (split, after) = if split < frame.end {
            (split, self.behind_else(arm, split, frame))
        } else {
            (frame.end, frame.end)
        };
        self.fork(at, arm, test, split, after, frame);
        Ok(arm)
    }

    /// `if test then arm..split else split..after end`.
    fn fork(&mut self, at: u32, arm: u32, test: NodeId, split: u32, after: u32, frame: &Frame) {
        self.plan.ends[at as usize] =
            End::If { test, arm: BlockId(arm), split: BlockId(split), after: BlockId(after) };
        let onward = self.onward(after, frame);
        let around = self.work.frames.len() as u32 - 1;
        let inner = Frame {
            first: arm,
            end: split,
            next: onward,
            around,
            from: at,
            behind: after,
            opener: self.end(at),
            range: NONE,
            lasting: frame.lasting,
            body: false,
        };
        self.work.reached[arm as usize] = true;
        if after > split {
            self.work.reached[split as usize] = true;
            self.work.frames.push(Frame { first: split, end: after, ..inner });
        } else {
            self.work.reached[onward as usize] = true;
        }
        self.work.frames.push(inner);
    }

    /// `if a then elseif b then ... end`: the arm is only the jump past the rest,
    /// which the test was sent over. As long as another test follows it stays an
    /// arm of the chain.
    fn empty_arm(&mut self, at: u32, last: u32, tree: NodeId, [yes, no]: [Goal; 2], frame: &Frame) -> Option<u32> {
        if last == at || !self.skips(last) {
            return None;
        }
        let split = last + 1;
        let falls = self.target(yes.edge) == split;
        let to = self.target(if falls { no.edge } else { yes.edge });
        let below = self.part(split, false);
        let Exit::Test { yes, no, .. } = below.exit else { return None };
        if to <= split || to >= frame.end && !self.meets(to, frame.next) || !below.fits(split) {
            return None;
        }
        // That test is all the rest: what it skips goes to the end of it.
        let other = self.target(if self.target(yes.edge) == below.last + 1 { no.edge } else { yes.edge });
        let before = self.ir.blocks.get(other as usize - 1).filter(|block| block.live && block.out.len() == 1);
        if other != to && before.is_none_or(|block| self.target(EdgeId(block.out.start)) != to) {
            return None;
        }
        let after = if to < frame.end { to } else { frame.end };
        self.inside(at + 1, last - 1, frame.range);
        let test = if falls { self.not(tree) } else { tree };
        self.fork(at, last, test, split, after, frame);
        Some(last)
    }

    /// Where the statements behind an `if` with the arm `arm..split` begin. The
    /// arm ends with a jump past its `else`, if the source has one. If the arm
    /// always leaves, what follows needs none.
    fn behind_else(&self, arm: u32, split: u32, frame: &Frame) -> u32 {
        // No statement in the arm can go to an `else` of the test above it.
        if self.entered(split, arm, split) || self.work.flat.contains(&split) {
            return split;
        }
        let ir = self.ir;
        let last = &ir.blocks[split as usize - 1];
        let again = self.work.scopes.get(frame.lasting as usize).map_or(NONE, |scope| scope.again);
        let ends = |to: u32| {
            // To a statement of this list it is no way out, even if that is a
            // `return` or the test of a `repeat`.
            (split + 1..frame.end).contains(&to)
                || to > split && to != again && matches!(self.way(to, frame), Way::Next | Way::None)
        };
        let to = match &ir.edges[last.out.range()] {
            [edge] if last.live && ends(edge.target.0) => Some(edge.target.0),
            // It leaves, or may do so; but a jump from inside past what follows
            // goes past an `else`, all the more to a place no statement leads to.
            _ => {
                let edges = ir.blocks[arm as usize].out.start as usize..last.out.end as usize;
                let (mut next, mut none) = (None, None);
                for edge in ir.edges[edges].iter().filter(|edge| edge.target.0 > split && ir.block(edge.source).live) {
                    match self.way(edge.target.0, frame) {
                        Way::Next => next = next.max(Some(edge.target.0)),
                        Way::None => none = none.max(Some(edge.target.0)),
                        _ => {}
                    }
                }
                none.or(next)
            }
        };
        match to {
            Some(to) if to < frame.end => to,
            Some(to) if self.meets(to, frame.next) => frame.end,
            _ => split,
        }
    }

    /// A `for`, its header the last operation of this block.
    fn counted(&mut self, at: u32, header: OpId, step: OpId, frame: &Frame) -> Result<u32, Fault> {
        let latch = self.ir.op(step).block.0;
        if latch >= frame.end {
            return Err(self.fault(at, "a loop that ends in another statement"));
        }
        self.plan.ends[at as usize] = End::For;
        let exit = self.onward(latch + 1, frame);
        self.work.reached[exit as usize] = true;
        self.open(at, at + 1, latch, header, Scope { exit, again: latch }, LoopKind::For);
        Ok(at + 1)
    }

    /// The body `first..latch` of a loop, a statement from `from` on.
    fn open(&mut self, from: u32, first: u32, latch: u32, opener: OpId, scope: Scope, kind: LoopKind) {
        let head = if let LoopKind::While { .. } = kind { from } else { first };
        self.plan.loops.push(Loop { head: BlockId(head), latch: BlockId(latch), kind });
        self.work.scopes.push(scope);
        self.work.reached[first as usize] = true;
        let around = self.work.frames.len() as u32 - 1;
        self.work.frames.push(Frame {
            first,
            end: latch,
            next: latch,
            around,
            from,
            behind: latch + 1,
            opener,
            range: NONE,
            lasting: self.plan.loops.len() as u32 - 1,
            body: true,
        });
    }

    /// A loop that ends with a jump back.
    fn lasting(&mut self, at: u32, opened: &mut usize, frame: &Frame) -> Result<u32, Fault> {
        let latch = self.work.back[*opened].1;
        *opened += 1;
        if latch >= frame.end {
            return Err(self.fault(latch, "a loop that ends in another statement"));
        }
        let exit = self.onward(latch + 1, frame);
        let mut scope = Scope { exit, again: latch };
        let opener = self.end(latch);
        // Of several loops that begin here the test is that of the innermost.
        let inner = self.work.back.get(*opened).is_none_or(|&(head, _)| head != at);
        if inner && let Some((test, body, first)) = self.stays(at, latch, exit) {
            self.inside(at, body - 1, frame.range);
            self.plan.ends[first as usize] = End::Header;
            self.work.reached[exit as usize] = true;
            self.open(at, body, latch, opener, scope, LoopKind::While { test, body: BlockId(body) });
            return Ok(body);
        }
        let mut kind = LoopKind::Forever;
        if let Some((from, plain)) = self.until(latch, exit) {
            scope.again = if plain { from } else { NONE };
            kind = LoopKind::Repeat { test: NodeId::NONE, from: BlockId(from) };
        }
        self.open(at, at, latch, opener, scope, kind);
        Ok(at)
    }

    /// The condition of a `while` that starts at `at`: when it goes on, the first
    /// block of the body, and the block of the first test.
    fn stays(&mut self, at: u32, latch: u32, exit: u32) -> Option<(NodeId, u32, u32)> {
        let part = self.part(at, false);
        let body = part.last + 1;
        let Exit::Test { tree, yes, no } = part.exit else { return None };
        if !part.fits(at) || part.tall || body > latch || yes.carries.known() || no.carries.known() {
            return None;
        }
        let falls = self.target(yes.edge) == body;
        let skip = self.target(if falls { no.edge } else { yes.edge });
        // With an empty body `repeat until c` reads better than `while not c do end`.
        if skip == body || skip != latch + 1 && !self.meets(skip, exit) || body == latch && !falls {
            return None;
        }
        let mut first = at;
        let mut joined = false;
        while let Some(whole) = self.work.wholes.get(self.part(first, joined).whole as usize) {
            (first, joined) = (whole.join, whole.given);
        }
        Some((if falls { tree } else { self.not(tree) }, body, first))
    }

    /// The first block of the condition of a `repeat`, and whether it holds
    /// nothing else. No jump may skip the test: a `continue` runs it.
    fn until(&self, latch: u32, exit: u32) -> Option<(u32, bool)> {
        let mut from = self.work.starts[latch as usize - 1];
        let mut part = self.part(from, false);
        while !part.fits(from)
            && let Some(whole) = self.work.wholes.get(part.whole as usize)
        {
            from = whole.join;
            part = self.part(from, whole.given);
        }
        let Exit::Test { yes, no, .. } = part.exit else { return None };
        let (a, b) = (self.target(yes.edge), self.target(no.edge));
        let skip = if a == latch { b } else { a };
        let carries = yes.carries.known() || no.carries.known();
        ((a == latch) != (b == latch)
            && (skip == latch + 1 || self.meets(skip, exit))
            && !(carries && from != latch - 1)
            && self.entered_only(latch, from, latch - 1))
        .then_some((from, part.fits(from) && !carries))
    }
}
