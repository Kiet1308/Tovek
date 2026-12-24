//! Blocks that together are one expression. Luau has one template for a
//! condition: jump away when the truth of an operand decides, else fall into
//! the next operand; and one for a value: the same, with each operand put into
//! the register of the result, right before its test. So from the last block to
//! the first, a block folds with what stands below it as long as that holds
//! only operands. A part is read by the one part above it alone, so this is
//! linear.

use super::{*, NONE};

/// Luau reads no more than a thousand operands in one condition. More of them
/// were several conditions with one place to go to.
const OPERANDS: u32 = 960;

/// A way out of a part.
#[derive(Clone, Copy)]
pub(super) struct Goal {
    pub edge: EdgeId,
    /// The join it leads to that takes the value the expression has on it.
    pub carries: ValueId,
}

impl Goal {
    fn plain(edge: EdgeId) -> Self {
        Self { edge, carries: ValueId::NONE }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Exit {
    /// Goes on in some other way, or is more than an expression.
    Other,
    Test { tree: NodeId, yes: Goal, no: Goal },
    /// Every way leads to one join, with a value for it. Without a test it may
    /// as well be a statement.
    Value { tree: NodeId, edge: EdgeId, join: ValueId, tests: bool },
    /// Some ways have the value already, the others go on to compute it.
    Partial(Partial),
}

/// `test and value` with the rest to come, `value` for the ways that have it.
/// A longer one is one tree in `test`, and `value` is none.
#[derive(Clone, Copy)]
pub(super) struct Partial {
    test: NodeId,
    value: NodeId,
    edge: EdgeId,
    join: ValueId,
    rest: EdgeId,
    /// The truth all values have that are there already, if known.
    truth: Option<bool>,
    /// The line of the test and the value, 0 if unknown, or none if it is not
    /// the same.
    line: u32,
}

/// A run of blocks entered only at the first.
#[derive(Clone, Copy)]
pub(super) struct Part {
    pub last: u32,
    pub exit: Exit,
    /// Its operations are operands of one expression and nothing else.
    pub plain: bool,
    /// It has an `if` expression the source wrote on several lines, or without
    /// a line to tell, one that `and` and `or` cannot say.
    pub tall: bool,
    /// The last block that reads a value made in it.
    pub reach: u32,
    /// The first block with a table it fills.
    needs: u32,
    /// The choice at its start whose value the rest goes on with.
    pub whole: u32,
    /// The same block entered with the value of a choice, if that makes a
    /// difference; in [`Workspace::others`].
    pub given: u32,
    /// There too: for a condition the value it may become if what is above
    /// brings the rest, for a tall value its condition alone.
    pub hope: u32,
    /// A value made in the first block that a test further down hands on.
    owes: ValueId,
    /// What it takes for granted about what stands above: the join of its block
    /// is the output of a choice; what its test hands on, a boolean or a table
    /// that was still being filled, was made right before that.
    wants: ValueId,
    loaded: OpId,
    /// The test that hands on what `loaded` made.
    by: OpId,
}


/// A choice that is the only way to its join.
#[derive(Clone, Copy)]
pub(super) struct Whole {
    pub tree: NodeId,
    pub output: ValueId,
    pub last: u32,
    /// The block of the join, where the rest goes on.
    pub join: u32,
    /// The part behind it is [`Part::given`].
    pub given: bool,
}

impl Flow<'_, '_> {
    pub(super) fn group(&mut self) {
        let ir = self.ir;
        let count = ir.blocks.len();
        let work = &mut *self.work;
        work.others.clear();
        work.wholes.clear();
        work.back.clear();
        refill(&mut work.barrier, count + 1, false);
        work.barrier[count] = true;
        for (at, block) in ir.blocks.iter().enumerate() {
            let step = ir.op(OpId(block.ops.end - 1));
            if step.form == Form::Step {
                let head = ir.edges[block.out.start as usize].target;
                // Nothing goes round, and Luau sent a jump to its last `return`
                // from outside: not a loop any more.
                let entered = |inside: usize| {
                    ir.entries(BlockId(inside as u32)).iter().any(|edge| ir.edges[edge.index()].source < head)
                };
                if !block.live && (head.index() + 1..at).any(entered) {
                    continue;
                }
                work.barrier[at] = true;
                work.barrier[head.index()] = true;
                if step.code == LOP_JUMPBACK && ir.block(head).live {
                    work.back.push((head.0, at as u32));
                }
            }
        }
        work.back.sort_unstable_by_key(|&(head, latch)| (head, std::cmp::Reverse(latch)));
        work.parts.clear();
        work.parts.resize(count, Part::of(0));
        refill(&mut work.starts, count, 0);
        for block in (0..count as u32).rev() {
            if !ir.blocks[block as usize].live {
                self.work.parts[block as usize] = Part::of(block);
                self.work.starts[block as usize] = block;
                continue;
            }
            let part = self.single(block, true);
            let mut part = self.grow(block, part, true);
            if part.wants.known() || part.loaded.known() {
                let given = self.other(part);
                let alone = self.single(block, false);
                part = self.grow(block, alone, false);
                part.given = given;
            }
            self.work.parts[block as usize] = part;
            self.work.starts[part.last as usize] = block;
        }
    }

    fn other(&mut self, part: Part) -> u32 {
        self.work.others.push(part);
        self.work.others.len() as u32 - 1
    }

    /// The part a block starts, or the one it is as the join of a choice.
    pub(super) fn part(&self, block: u32, joined: bool) -> Part {
        let part = self.work.parts[block as usize];
        if joined && part.given != NONE { self.work.others[part.given as usize] } else { part }
    }

    /// One block on its own. `given`: it may be the join of a choice.
    pub(super) fn single(&mut self, block: u32, given: bool) -> Part {
        let ir = self.ir;
        let mut part = Part::of(block);
        let last = self.end(block);
        let op = ir.op(last);
        let out = ir.blocks[block as usize].out;
        // The one value that goes along with an edge.
        let mut goes = ValueId::NONE;
        if out.len() == 2 && op.form == Form::Plain {
            let (taken, fall) = (EdgeId(out.start), Goal::plain(EdgeId(out.start + 1)));
            let mut jumps = jumps_when(ir, last);
            let mut tree = self.node(Node::Test(last));
            let mut taken = Goal::plain(taken);
            let found = if matches!(op.code, LOP_JUMPIF | LOP_JUMPIFNOT) {
                self.tested(block, last, given)
            } else {
                self.loaded(block, last, given, jumps)
            };
            if let Some(Carried { join, value, wants, loaded, truth }) = found {
                taken.carries = join;
                goes = value;
                (part.wants, part.loaded, part.by) = (wants, loaded, last);
                if truth != jumps {
                    (jumps, tree) = (truth, self.not(tree));
                }
            }
            let (yes, no) = if jumps { (taken, fall) } else { (fall, taken) };
            part.exit = Exit::Test { tree, yes, no };
        } else if out.len() == 1 && op.form != Form::Step {
            let edge = EdgeId(out.start);
            if let Some((join, value)) = self.brought(block, edge, given) {
                goes = value;
                if ir.maker(value).is_none() {
                    part.wants = value;
                }
                let tree = self.node(Node::Value { value, edge });
                part.exit = Exit::Value { tree, edge, join, tests: false };
            }
        }
        if !matches!(part.exit, Exit::Other) {
            self.look(block, goes, &mut part);
        }
        part
    }

    /// Whether a value is only there to be tested once and go along.
    fn handed(&self, id: ValueId, uses: u32) -> bool {
        self.ir.value(id).joined == 1 && self.operands.of[id.index()].uses == uses && !self.operands.of[id.index()].forced
    }

    /// The joins an edge leads to, each with the value it takes over it.
    fn brings(&self, edge: EdgeId) -> impl Iterator<Item = (ValueId, ValueId)> + '_ {
        let ir = self.ir;
        let to = ir.edges[edge.index()].target;
        let entries = ir.entries(to);
        // Without a second way in there is nothing to join.
        let joins = (entries.len() > 1).then(|| ir.joins(to)).into_iter().flatten();
        let mut at = None;
        joins.map(move |join| {
            let at = *at.get_or_insert_with(|| entries.binary_search(&edge).expect("an edge into the block"));
            (join, ir.inputs(join)[at])
        })
    }

    /// The join that takes a value over an edge.
    fn join(&self, edge: EdgeId, value: ValueId) -> Option<ValueId> {
        self.brings(edge).find(|&(_, brought)| brought == value).map(|(join, _)| join)
    }

    /// An operand that is the result if it decides is put into the register of
    /// the result right before the test. The test of a variable that was there
    /// before hands on nothing.
    fn tested(&self, block: u32, test: OpId, given: bool) -> Option<Carried> {
        let ir = self.ir;
        let value = ir.operands(test)[0];
        if !self.handed(value, 1) {
            return None;
        }
        let (mut wants, mut loaded) = (ValueId::NONE, OpId::NONE);
        match ir.value(value).definition {
            Definition::Result(maker) if given && ir.op(maker).block.0 < block => {
                // A table with a choice among its entries.
                let start = ir.blocks[block as usize].ops.start;
                if !matches!(self.plan.acts[maker.index()], Act::Literal(_)) || !self.only_operands(start..test.0, test) {
                    return None;
                }
                loaded = maker;
            }
            Definition::Result(maker) => {
                let between = maker.0 + 1..test.0;
                // A table ends with its last entry, lines below.
                let (near, end) = match self.plan.acts[maker.index()] {
                    Act::Literal(literal) => (self.only_operands(between, test), self.plan.literals[literal.index()].last),
                    _ => (between.into_iter().all(|at| self.plan.acts[at as usize] == Act::Nothing), maker),
                };
                if ir.op(maker).block.0 != block || !near {
                    return None;
                }
                // `local x = f()` and below it `if not x then x = g() end`.
                if self.line(end) < self.line(test) && self.line(end) != 0 {
                    return None;
                }
            }
            Definition::Join { block: at, .. } if given && at.0 == block && self.alone(block) => wants = value,
            _ => return None,
        }
        let join = self.join(EdgeId(ir.blocks[block as usize].out.start), value)?;
        Some(Carried { join, value, wants, loaded, truth: jumps_when(ir, test) })
    }

    /// Whether a block holds nothing but its last operation.
    pub(super) fn alone(&self, block: u32) -> bool {
        let ops = self.ir.blocks[block as usize].ops;
        self.ir.ops[ops.start as usize..ops.end as usize - 1].iter().all(|op| op.form == Form::Dead)
    }

    /// A comparison that is the result if it decides has its boolean loaded
    /// right before its operands.
    fn loaded(&self, block: u32, test: OpId, given: bool, jumps: bool) -> Option<Carried> {
        let ir = self.ir;
        let taken = EdgeId(ir.blocks[block as usize].out.start);
        let load = |value: ValueId| {
            let truth = self.boolean(value).filter(|_| self.handed(value, 0))?;
            Some((ir.maker(value)?, truth))
        };
        let (join, value, (load, truth)) =
            self.brings(taken).find_map(|(join, value)| Some((join, value, load(value)?)))?;
        let equal = !matches!(ir.op(test).code, LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE);
        if truth != jumps && !equal {
            return None;
        }
        let from = ir.op(load).block.0;
        let loaded = if from == block {
            if !self.only_operands(load.0 + 1..test.0, test) || self.declares(load, test) {
                return None;
            }
            OpId::NONE
        } else if given && from < block && self.only_operands(ir.blocks[block as usize].ops.start..test.0, test) {
            load
        } else {
            return None;
        };
        Some(Carried { join, value, wants: ValueId::NONE, loaded, truth })
    }

    /// `local x = true` on a line of its own above `if a == b then`. An operand
    /// further down in a chain is loaded on the line of the one before.
    fn declares(&self, load: OpId, test: OpId) -> bool {
        let line = self.line(load);
        line != 0 && line < self.line(test) && (load.0 == 0 || self.line(OpId(load.0 - 1)) != line)
    }

    /// Whether all of these make values that something up to `test` reads once.
    fn only_operands(&self, ops: std::ops::Range<u32>, test: OpId) -> bool {
        let ir = self.ir;
        ops.into_iter().all(|at| match self.plan.acts[at as usize] {
            Act::Nothing | Act::Entry(_) => true,
            Act::Store | Act::Statement => false,
            _ => ir.ops[at as usize].writes.range().all(|value| {
                self.operands.of[value].uses == 1 && self.operands.of[value].reader <= test
            }),
        })
    }

    /// The value a block computes last and the join that takes it.
    fn brought(&self, block: u32, edge: EdgeId, given: bool) -> Option<(ValueId, ValueId)> {
        let ir = self.ir;
        if self.target(edge) <= block {
            return None;
        }
        let ops = ir.blocks[block as usize].ops;
        let made = ops.range().rev().map(|at| OpId(at as u32)).find(|&id| self.plan.acts[id.index()] != Act::Nothing);
        let value = match made {
            Some(mut id) => {
                if let Act::Entry(literal) = self.plan.acts[id.index()] {
                    id = self.plan.literals[literal.index()].table;
                }
                let writes = ir.op(id).writes;
                if writes.len() != 1 {
                    return None;
                }
                ValueId(writes.start)
            }
            None if given => {
                // Passes on what the choice above has computed.
                let mut joins = ir.joins(BlockId(block)).filter(|&join| self.handed(join, 0));
                return joins.find_map(|value| Some((self.join(edge, value)?, value)));
            }
            None => return None,
        };
        if !self.handed(value, 0) {
            return None;
        }
        Some((self.join(edge, value)?, value))
    }

    /// Whether a block only computes operands of its own end, or `goes`, the
    /// value that leaves with an edge; and which blocks it depends on.
    fn look(&self, block: u32, goes: ValueId, part: &mut Part) {
        let ir = self.ir;
        if self.operands.cut[block as usize] {
            return;
        }
        let ops = ir.blocks[block as usize].ops.range();
        let tests = matches!(part.exit, Exit::Test { .. });
        for at in ops.start..ops.end - usize::from(tests) {
            let op = &ir.ops[at];
            match self.plan.acts[at] {
                Act::Nothing if matches!(op.effect, Effect::Close(_)) => return,
                Act::Nothing => continue,
                Act::Entry(literal) => {
                    let table = self.plan.literals[literal.index()].table;
                    part.needs = part.needs.min(ir.op(table).block.0);
                    continue;
                }
                Act::Literal(literal) => {
                    part.reach = part.reach.max(ir.op(self.plan.literals[literal.index()].last).block.0);
                }
                Act::Place | Act::Forward => {}
                _ => return,
            }
            for id in op.writes.range() {
                if id == goes.index() {
                    continue;
                }
                if self.operands.of[id].forced {
                    return;
                }
                if ir.values[id].joined == 1 && (op.code == LOP_LOADB || matches!(self.plan.acts[at], Act::Literal(_))) && !part.owes.known() {
                    part.owes = ValueId(id as u32);
                    continue;
                }
                if self.operands.of[id].uses != 1 || ir.values[id].joined != 0 {
                    return;
                }
                part.reach = part.reach.max(ir.op(self.operands.of[id].reader).block.0);
            }
        }
        part.plain = true;
    }

    /// Fold what stands below into a part as long as that goes.
    fn grow(&mut self, block: u32, mut part: Part, given: bool) -> Part {
        let mut best = part;
        loop {
            let next = part.last + 1;
            if let Exit::Value { tests, edge, .. } = part.exit {
                // Behind a constant that decides, Luau leaves operands nothing runs. The
                // end of a loop that never goes round is none of them.
                let join = self.target(edge);
                if tests
                    && self.ir.blocks[next as usize..join as usize].iter().all(|block| !block.live)
                    && !self.work.barrier[next as usize..=join as usize].contains(&true)
                    && self.entered_only(join, block, part.last)
                {
                    return self.go_on(block, part, join, given);
                }
                break;
            }
            if self.work.barrier[next as usize] || !self.entered_only(next, block, part.last) {
                break;
            }
            let below = self.work.parts[next as usize];
            if below.last - block > OPERANDS && self.is_long(&below) {
                break;
            }
            let mut folded = self.fold(&part, &below, next);
            if folded.is_none() && below.hope != NONE {
                let hope = self.work.others[below.hope as usize];
                folded = self.fold(&part, &hope, next);
            }
            let Some(folded) = folded else { break };
            if let Exit::Test { .. } = part.exit {
                best = part;
            }
            part = folded;
            // An arm without statements: what follows is no operand.
            if part.last == next && self.skips(next) {
                break;
            }
        }
        match part.exit {
            Exit::Partial(_) => {
                best.hope = self.other(part);
                return best;
            }
            Exit::Value { tests: true, .. } if part.tall => part.hope = self.other(best),
            _ => {}
        }
        part
    }

    /// Whether a condition has all the operands one can have.
    fn is_long(&self, part: &Part) -> bool {
        let Exit::Test { tree, .. } = part.exit else { return false };
        let (mut open, mut count) = (vec![tree], 0);
        while let Some(node) = open.pop()
            && count < OPERANDS
        {
            match self.plan.nodes[node.index()] {
                Node::Test(_) | Node::Value { .. } => count += 1,
                Node::Not(a) => open.push(a),
                Node::And(a, b) | Node::Or(a, b) => open.extend([a, b]),
                Node::Select(a, b, c) => open.extend([a, b, c]),
            }
        }
        count == OPERANDS
    }

    /// Every way into the join comes from this choice: its value stands in the
    /// block that goes on from there.
    fn go_on(&mut self, block: u32, part: Part, next: u32, given: bool) -> Part {
        let Exit::Value { tree, join: output, .. } = part.exit else { unreachable!("a choice") };
        let mut below = self.work.parts[next as usize];
        let (mut loaded, mut by) = (part.loaded, part.by);
        let mut owes = part.owes;
        let mut fits = false;
        if below.given != NONE {
            let other = self.work.others[below.given as usize];
            fits = (!other.wants.known() || other.wants == output)
                && (!other.loaded.known() || {
                    let from = self.ir.op(other.loaded).block.0;
                    let above = from < block && given && !loaded.known();
                    if above {
                        (loaded, by) = (other.loaded, other.by);
                    }
                    let first = if above { self.ir.blocks[block as usize].ops.start } else { other.loaded.0 + 1 };
                    (above || from == block) && self.only_operands(first..self.end(block).0, other.by)
                });
            if fits {
                below = other;
                if owes.known() && self.ir.maker(owes) == Some(other.loaded) {
                    owes = ValueId::NONE;
                }
            } else {
                (loaded, by) = (part.loaded, part.by);
            }
        }
        self.work.wholes.push(Whole { tree, output, last: part.last, join: next, given: fits });
        let whole = self.work.wholes.len() as u32 - 1;
        let value = self.ir.value(output);
        let read = if fits && below.wants == output {
            next
        } else if self.operands.of[output.index()].uses == 1 && value.joined == 0 {
            self.ir.op(self.operands.of[output.index()].reader).block.0
        } else {
            NONE
        };
        let tall = part.tall && !self.pending(self.end(block), output);
        let over = |below: Part| Part {
            plain: part.plain && below.plain && !below.owes.known() && read != NONE && !self.operands.of[output.index()].forced,
            tall: tall || below.tall,
            reach: part.reach.max(below.reach).max(if read == NONE { 0 } else { read }),
            needs: part.needs.min(below.needs),
            whole,
            given: NONE,
            hope: NONE,
            owes,
            wants: part.wants,
            loaded,
            by,
            ..below
        };
        let mut all = over(below);
        if below.hope != NONE {
            let hope = over(self.work.others[below.hope as usize]);
            all.hope = self.other(hope);
        }
        all
    }

    /// One part with the one below it, `next` its first block.
    fn fold(&mut self, part: &Part, below: &Part, next: u32) -> Option<Part> {
        match part.exit {
            Exit::Test { tree, yes, no } => {
                let truth = match (self.target(yes.edge) == next, self.target(no.edge) == next) {
                    (true, false) => true,
                    (false, true) => false,
                    _ => return None,
                };
                let other = if truth { no } else { yes };
                if self.skips(next) {
                    // An empty arm, or an operand that is constant.
                    let onward = Goal::plain(EdgeId(self.ir.blocks[next as usize].out.start));
                    if self.target(other.edge) != next + 1 {
                        return None;
                    }
                    let (yes, no) = if truth { (onward, no) } else { (yes, onward) };
                    return Some(Part { last: next, exit: Exit::Test { tree, yes, no }, ..*part });
                }
                if !below.fits(next) {
                    return None;
                }
                let exit = match below.exit {
                    Exit::Other => return None,
                    // What a value on its way to a join is compared with would else need a flag.
                    Exit::Test { yes, no, .. } if below.tall && !yes.carries.known() && !no.carries.known() => return None,
                    Exit::Test { tree: right, yes, no } => {
                        self.both(tree, right, truth, other, [yes, no], below.last + 1)?
                    }
                    Exit::Value { tree: value, edge, join, .. } => {
                        if other.carries == join {
                            if !self.brings_same(other.edge, edge, join)
                                || below.tall && !self.pending(self.end(part.last), join)
                            {
                                return None;
                            }
                            let tree = self.node(if truth { Node::And(tree, value) } else { Node::Or(tree, value) });
                            Exit::Value { tree, edge, join, tests: true }
                        } else if !other.carries.known()
                            && self.target(other.edge) == below.last + 1
                            && self.target(edge) != below.last + 1
                        {
                            let test = if truth { tree } else { self.not(tree) };
                            let line = self.line(self.end(part.last));
                            let line = if self.stands_on(next, line) { line } else { NONE };
                            Exit::Partial(Partial { test, value, edge, join, rest: other.edge, truth: self.truth(value), line })
                        } else {
                            return None;
                        }
                    }
                    Exit::Partial(right) => {
                        let right = self.composed(right)?;
                        let sure = right.truth?;
                        let decides = other.carries == right.join && self.brings_same(other.edge, right.edge, right.join);
                        if decides {
                            if truth == sure {
                                return None;
                            }
                        } else if other.carries.known()
                            || self.target(other.edge) != self.target(right.rest)
                            || !self.brings_same(other.edge, right.rest, ValueId::NONE)
                        {
                            return None;
                        }
                        // Where all that is there is true, the rest follows on
                        // `or`: this has to be false to get there.
                        let left = if decides || truth == sure { tree } else { self.not(tree) };
                        let test = self.node(if sure == decides { Node::Or(left, right.test) } else { Node::And(left, right.test) });
                        Exit::Partial(Partial { test, ..right })
                    }
                };
                Some(self.over(part, below, exit))
            }
            Exit::Partial(left) => {
                if self.target(left.rest) != next || !below.fits(next) {
                    return None;
                }
                let exit = match below.exit {
                    Exit::Value { tree, edge, join, .. } => {
                        if join != left.join || !self.brings_same(left.edge, edge, join) {
                            return None;
                        }
                        let tree = self.node(match (left.value.known(), left.truth) {
                            (true, _) => Node::Select(left.test, left.value, tree),
                            (_, Some(true)) => Node::Or(left.test, tree),
                            _ => Node::And(left.test, tree),
                        });
                        Exit::Value { tree, edge, join, tests: true }
                    }
                    Exit::Partial(right) => {
                        let (left, right) = (self.composed(left)?, self.composed(right)?);
                        if right.join != left.join || left.truth != right.truth || !self.brings_same(left.edge, right.edge, left.join) {
                            return None;
                        }
                        let test = self.node(if left.truth? { Node::Or(left.test, right.test) } else { Node::And(left.test, right.test) });
                        Exit::Partial(Partial { test, ..right })
                    }
                    Exit::Test { tree, yes, no } => {
                        let left = self.composed(left)?;
                        let sure = left.truth?;
                        let (done, rest) = if sure { (yes, no) } else { (no, yes) };
                        if done.carries != left.join || !self.brings_same(left.edge, done.edge, left.join) {
                            return None;
                        }
                        let test = self.node(if sure { Node::Or(left.test, tree) } else { Node::And(left.test, tree) });
                        Exit::Partial(Partial { test, edge: done.edge, rest: rest.edge, ..left })
                    }
                    Exit::Other => return None,
                };
                let mut all = self.over(part, below, exit);
                if let Exit::Value { .. } = exit
                    && left.value.known()
                {
                    // Without a line to tell, only what `and` and `or` can say.
                    all.tall |= if left.line == 0 { left.truth != Some(true) } else { !self.stands_on(next, left.line) };
                }
                Some(all)
            }
            _ => None,
        }
    }

    fn over(&self, part: &Part, below: &Part, exit: Exit) -> Part {
        Part {
            last: below.last,
            exit,
            plain: part.plain && below.plain,
            tall: part.tall || below.tall,
            reach: part.reach.max(below.reach),
            needs: part.needs.min(below.needs),
            ..*part
        }
    }

    /// Two tests that share an exit are `and` or `or`. `truth`: of the first,
    /// to get to the second; `other` is its other exit, `after` the block behind
    /// the second.
    fn both(&mut self, left: NodeId, right: NodeId, truth: bool, other: Goal, exits: [Goal; 2], after: u32) -> Option<Exit> {
        let shared = self.target(other.edge);
        let when = if self.target(exits[0].edge) == shared {
            true
        } else if self.target(exits[1].edge) == shared {
            false
        } else {
            return None;
        };
        let (met, rest) = if when { (exits[0], exits[1]) } else { (exits[1], exits[0]) };
        let same = other.carries.known() && other.carries == met.carries;
        if !same && (other.carries.known() || met.carries.known()) {
            return None;
        }
        if !self.brings_same(other.edge, met.edge, if same { met.carries } else { ValueId::NONE }) {
            return None;
        }
        let met = Goal { edge: met.edge, carries: if same { met.carries } else { ValueId::NONE } };
        // The rest is `left == truth and right ~= when`; or the shared exit is
        // `left ~= truth or right == when`. A value that goes along is that of
        // an operand, so that operand stands as it is.
        let all = if rest.carries.known() || same {
            if same && truth == when {
                return None;
            }
            !when
        } else {
            truth != when && truth || truth == when && self.target(rest.edge) == after
        };
        let (left, right) = if all {
            (if truth { left } else { self.not(left) }, if when { self.not(right) } else { right })
        } else {
            (if truth { self.not(left) } else { left }, if when { right } else { self.not(right) })
        };
        Some(if all {
            Exit::Test { tree: self.node(Node::And(left, right)), yes: rest, no: met }
        } else {
            Exit::Test { tree: self.node(Node::Or(left, right)), yes: met, no: rest }
        })
    }

    /// A partial value as one tree: what is there already where it is true, or
    /// where it is false, the rest to come on the other side.
    fn composed(&mut self, mut partial: Partial) -> Option<Partial> {
        if partial.value.known() {
            partial.test = if partial.truth? {
                self.node(Node::And(partial.test, partial.value))
            } else {
                let otherwise = self.not(partial.test);
                self.node(Node::Or(otherwise, partial.value))
            };
            partial.value = NodeId::NONE;
        }
        Some(partial)
    }

    /// Whether a block is only a jump forwards.
    pub(super) fn skips(&self, block: u32) -> bool {
        let ir = self.ir;
        let (op, out) = (ir.op(self.end(block)), ir.blocks[block as usize].out);
        op.code == LOP_JUMP && self.target(EdgeId(out.start)) > block && self.alone(block)
    }

    /// The boolean an operation loads and goes on.
    fn boolean(&self, value: ValueId) -> Option<bool> {
        let load = self.ir.maker(value)?;
        match self.ir.word(load) {
            // Of a call that was put back this is only the first word.
            Word { b, .. } if self.ir.op(load).code == LOP_LOADB => Some(b != 0),
            _ => None,
        }
    }

    /// Whether two edges into one block bring every join but one the same.
    fn brings_same(&self, a: EdgeId, b: EdgeId, except: ValueId) -> bool {
        self.target(a) == self.target(b)
            && self.brings(a).zip(self.brings(b)).all(|((join, a), (_, b))| join == except || a == b)
    }

    /// The truth a value is known to have, whatever way it is computed.
    fn truth(&self, node: NodeId) -> Option<bool> {
        match self.plan.nodes[node.index()] {
            Node::Value { value, .. } => match self.ir.value(value).kind {
                Kind::Nil => Some(false),
                Kind::Number | Kind::String | Kind::Table | Kind::Function => Some(true),
                Kind::Boolean => self.boolean(value),
                Kind::Unknown => None,
            },
            Node::Or(_, last) => self.truth(last).filter(|&truth| truth),
            Node::And(_, last) => self.truth(last).filter(|&truth| !truth),
            Node::Select(_, a, b) => self.truth(a).filter(|&truth| self.truth(b) == Some(truth)),
            _ => None,
        }
    }

    fn line(&self, id: OpId) -> u32 {
        self.ir.line(id)
    }

    /// Whether a block begins on a line, as far as one can tell.
    fn stands_on(&self, block: u32, line: u32) -> bool {
        let mut ops = self.ir.blocks[block as usize].ops.range().map(|at| OpId(at as u32));
        let first = ops.find(|&id| self.plan.acts[id.index()] != Act::Nothing || self.end(block) == id);
        first.map(|id| self.line(id)).is_none_or(|first| first == 0 || first == line)
    }

    /// Whether an operand beside a joined value, or the table it goes into, was
    /// there before the tests from `head` on: no statement can start in between.
    fn pending(&self, head: OpId, mut value: ValueId) -> bool {
        let ir = self.ir;
        for _ in 0..8 {
            if !value.known() || self.operands.of[value.index()].uses != 1 || ir.value(value).joined > 1 {
                return false;
            }
            let reader = self.operands.of[value.index()].reader;
            if ir.value(value).joined == 1 {
                // Tested, and handed on to the join behind.
                if !matches!(ir.op(reader).code, LOP_JUMPIF | LOP_JUMPIFNOT) {
                    return false;
                }
                value = self.join(EdgeId(ir.block(ir.op(reader).block).out.start), value).unwrap_or(ValueId::NONE);
                continue;
            }
            if let Act::Entry(literal) = self.plan.acts[reader.index()] {
                return self.plan.literals[literal.index()].table < head;
            }
            let operands = ir.operands(reader);
            let Some(index) = operands.iter().position(|&operand| operand == value) else { return false };
            if ir.copies_operand(reader, index) {
                return operands[..index].iter().any(|&operand| ir.maker(operand).is_some_and(|maker| maker < head) && self.operands.of[operand.index()].uses == 1);
            }
            let writes = ir.op(reader).writes;
            if writes.len() != 1 {
                return false;
            }
            value = ValueId(writes.start);
        }
        false
    }
}

/// A value that goes over the taken edge of a test.
struct Carried {
    join: ValueId,
    value: ValueId,
    wants: ValueId,
    loaded: OpId,
    /// The truth of the operand on that edge.
    truth: bool,
}

impl Part {
    fn of(block: u32) -> Self {
        Self {
            last: block,
            exit: Exit::Other,
            plain: false,
            tall: false,
            reach: block,
            needs: block,
            whole: NONE,
            given: NONE,
            hope: NONE,
            owes: ValueId::NONE,
            wants: ValueId::NONE,
            loaded: OpId::NONE,
            by: OpId::NONE,
        }
    }

    /// Whether it is all operands of its own exit, `first` its first block.
    pub(super) fn fits(&self, first: u32) -> bool {
        self.plain && !self.owes.known() && self.reach <= self.last && self.needs >= first
    }
}
