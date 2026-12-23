//! Conditions and chosen values. A tree of `and`, `or`, `not` and `if then
//! else` says which operand is evaluated after which outcome, and what comes
//! out. So every way out of a test in the bytecode has one [`Goal`]: the next
//! operand, the end of the condition, or the value on its way to the join. The
//! tree is walked in the order of evaluation, which has to be the order of the
//! blocks, and every edge is compared with its goal.

use super::{state::Plain, *};

/// What an outcome of a test means in the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Goal {
    /// The operand with this number runs next.
    Operand(u32),
    /// The condition holds, or does not. Behind a `not` its value is not the
    /// one that was tested, but the boolean.
    Holds(bool, Option<bool>),
    /// The expression has the value of the operand that was tested.
    Value,
    /// The expression is this boolean: there is a `not` around the test.
    Truth(bool),
}

/// The value an expression has where a test ends it.
#[derive(Clone, Copy, Debug)]
pub(super) enum Given {
    Value(ValueId),
    Truth(bool),
}

/// A way out of a condition, whether it holds there, and its value.
#[derive(Clone, Copy)]
pub(super) struct Exit {
    pub edge: EdgeId,
    goal: Goal,
    pub holds: bool,
    given: Given,
}

#[derive(Clone, Copy)]
pub(super) enum Step {
    /// A node, and where it leads if it is true and if it is not.
    Node(NodeId, Goal, Goal),
    /// The operand with this number begins here.
    Begin(u32),
}

/// `not` turns the value around, but only what is still to be found out.
fn turned(goal: Goal, truth: bool) -> Goal {
    match goal {
        Goal::Value => Goal::Truth(truth),
        Goal::Holds(holds, None) => Goal::Holds(holds, Some(truth)),
        _ => goal,
    }
}

impl Checker<'_, '_> {
    /// Runs a condition or a chosen value whose first test ends the block
    /// `head`. A chosen value goes to `output`; the ways out of a condition are
    /// left in [`Workspace::exits`]. Gives the last block of it.
    pub(super) fn tree(&mut self, root: NodeId, ends: [Goal; 2], head: u32, output: ValueId) -> Proof<u32> {
        let around = self.line;
        let pc = self.ir.op(self.ir.end(BlockId(head))).pc;
        let (steps, labels) = (self.work.steps.len(), self.work.labels.len());
        let exits = self.work.exits.len();
        let mut last = NONE;
        self.work.steps.push(Step::Node(root, ends[0], ends[1]));
        while self.work.steps.len() > steps {
            let (node, yes, no) = match self.work.steps.pop().expect("a step") {
                Step::Node(node, yes, no) => (node, yes, no),
                Step::Begin(label) => {
                    last = self.trail(last, NONE)?;
                    self.work.labels[label as usize] = self.work.alive[last as usize + 1];
                    continue;
                }
            };
            // Every node runs once, so more of them go round in a circle.
            self.nodes += 1;
            let Some(&node) = self.plan.nodes.get(node.index()).filter(|_| self.nodes <= self.plan.nodes.len()) else {
                return self.wrong(pc, "a condition the plan does not have");
            };
            let work = &mut *self.work;
            let mut label = || {
                work.labels.push(NONE);
                work.labels.len() as u32 - 1
            };
            match node {
                Node::Not(of) => work.steps.push(Step::Node(of, turned(no, false), turned(yes, true))),
                Node::And(first, second) => {
                    let next = label();
                    work.steps.push(Step::Node(second, yes, no));
                    work.steps.push(Step::Begin(next));
                    work.steps.push(Step::Node(first, Goal::Operand(next), no));
                }
                Node::Or(first, second) => {
                    let next = label();
                    work.steps.push(Step::Node(second, yes, no));
                    work.steps.push(Step::Begin(next));
                    work.steps.push(Step::Node(first, yes, Goal::Operand(next)));
                }
                Node::Select(test, first, second) => {
                    let (then, other) = (label(), label());
                    work.steps.push(Step::Node(second, yes, no));
                    work.steps.push(Step::Begin(other));
                    work.steps.push(Step::Node(first, yes, no));
                    work.steps.push(Step::Begin(then));
                    work.steps.push(Step::Node(test, Goal::Operand(then), Goal::Operand(other)));
                }
                Node::Test(op) => {
                    if op.index() >= self.ir.ops.len() || self.ir.end(self.ir.op(op).block) != op {
                        return self.wrong(pc, "a test in the middle of a block");
                    }
                    last = self.reach(last, head, self.ir.op(op).block.0)?;
                    self.test(op, yes, no, output)?;
                }
                Node::Value { value, edge } => {
                    let Some(&Edge { source, .. }) = self.ir.edges.get(edge.index()) else {
                        return self.wrong(pc, "a value on no way");
                    };
                    if self.ir.block(source).out != Span::between(edge.index(), edge.index() + 1) {
                        return self.wrong(pc, "a value that is tested");
                    }
                    last = self.reach(last, head, source.0)?;
                    self.given(value, edge, yes, no, output)?;
                }
            }
        }
        // Each operand runs after exactly those outcomes that ask for it.
        let mut kept = exits;
        for at in exits..self.work.exits.len() {
            let Exit { edge, goal, .. } = self.work.exits[at];
            if let Goal::Operand(label) = goal {
                let to = self.ir.edges[edge.index()].target;
                if !self.ir.same(to, BlockId(self.work.labels[label as usize])) {
                    let source = self.ir.edges[edge.index()].source;
                    return self.fault(self.ir.end(source), "a test that asks for another operand");
                }
                self.led += 1;
            } else {
                self.work.exits[kept] = self.work.exits[at];
                kept += 1;
            }
        }
        self.work.exits.truncate(kept);
        self.work.labels.truncate(labels);
        self.line = around;
        Ok(last)
    }

    /// Goes on to the block an operand ends in. All between is part of it.
    fn reach(&mut self, last: u32, head: u32, to: u32) -> Proof<u32> {
        if last == NONE {
            if to != head {
                return self.fault(self.ir.end(BlockId(head)), "a condition that begins elsewhere");
            }
            return Ok(to);
        }
        // Something may leave behind the last operand, but behind no other.
        if last != head {
            self.operand_block(last)?;
        }
        self.lines += 1;
        self.line = self.lines;
        let mut at = self.work.alive[last as usize + 1];
        loop {
            if at > to {
                return self.fault(self.ir.end(BlockId(to)), "an operand that stands elsewhere");
            }
            if self.work.reached[at as usize] != NONE {
                return self.fault(self.ir.end(BlockId(at)), "a jump into an expression");
            }
            self.silent(at)?;
            self.cover(at);
            if at == to {
                return Ok(to);
            }
            at = self.pass(at)?;
        }
    }

    /// Goes past a block that is no test of the expression it is in: the first
    /// one of a value that is chosen inside, or one with nothing to say.
    pub(super) fn pass(&mut self, at: u32) -> Proof<u32> {
        let block = self.ir.block(BlockId(at));
        let next = self.work.alive[at as usize + 1];
        self.operand_block(at)?;
        if let Some(&id) = self.work.choices.get(at as usize).filter(|id| id.known()) {
            return self.skip(id);
        }
        // An empty one is a place that jumps were sent past already.
        let goes_on =
            block.out.len() == 1 && (block.lands != at || self.ir.successors(BlockId(at))[0].target.0 == next);
        if !goes_on {
            return self.fault(self.ir.end(BlockId(at)), "a jump inside an expression");
        }
        self.led += 1;
        Ok(next)
    }

    /// The plan has no statement at the end of a block that is part of an
    /// expression.
    pub(super) fn operand_block(&self, at: u32) -> Proof {
        if self.plan.ends[at as usize] == End::Operand {
            return Ok(());
        }
        self.fault(self.ir.end(BlockId(at)), "a statement inside an expression")
    }

    /// Goes past a chosen value that stands where it is read. Gives the block
    /// it is there in.
    pub(super) fn skip(&mut self, id: ChoiceId) -> Proof<u32> {
        let Choice { head, last, output, .. } = self.plan.choices[id.index()];
        let head = self.ir.op(head).block;
        let next = self.work.alive.get(last.index() + 1).copied().unwrap_or(NONE);
        let joins =
            matches!(self.ir.values[output.index()].definition, Definition::Join { block, .. } if block.0 == next);
        if self.plan.variable[output.index()].known() || !joins || last <= head {
            return self.fault(self.ir.end(head), "a chosen value that is not there where the program goes on");
        }
        for at in head.0 + 1..=last.0 {
            if self.ir.block(BlockId(at)).live {
                self.silent(at)?;
            }
        }
        Ok(next)
    }

    /// The empty blocks behind an operand that are part of the expression still,
    /// up to `end`: a condition can jump over a jump to where it goes on.
    pub(super) fn trail(&mut self, mut last: u32, end: u32) -> Proof<u32> {
        loop {
            let at = self.work.alive[last as usize + 1];
            let Some(block) = self.ir.blocks.get(at as usize).filter(|_| at <= end) else { return Ok(last) };
            if block.lands == at
                || block.out.len() != 1
                || self.plan.ends[at as usize] != End::Operand
                || self.work.reached[at as usize] != NONE
            {
                return Ok(last);
            }
            self.silent(at)?;
            self.led += 1;
            last = at;
        }
    }

    /// The operations of a block inside an expression say nothing by
    /// themselves.
    fn silent(&mut self, at: u32) -> Proof {
        // Those of a choice were looked at where the walk went past it.
        if std::mem::replace(&mut self.work.turn[at as usize], self.turn) != 0 {
            return Ok(());
        }
        let ops = self.ir.blocks[at as usize].ops;
        self.met += 1;
        self.begin_row(OpId(ops.start));
        self.here = OpId(ops.end - 1);
        let mut op = ops.start as usize;
        while op < ops.end as usize {
            if !self.shares {
                op = self.along(op, ops.end as usize);
                if op == ops.end as usize {
                    break;
                }
            }
            let id = OpId(op as u32);
            self.acting += u32::from(values::acts(self.ir.op(id)));
            if !matches!(self.plan.acts[op], Act::Nothing | Act::Forward) {
                self.gather(id);
            }
            let alone = match self.plan.acts[op] {
                Act::Nothing | Act::Place | Act::Forward => true,
                Act::Literal(literal) | Act::Entry(literal) => {
                    let table =
                        self.plan.literals.get(literal.index()).map(|literal| self.ir.op(literal.table).writes.start);
                    table.is_some_and(|table| !self.plan.variable[table as usize].known())
                }
                _ => false,
            };
            if !alone {
                return self.fault(id, "a statement inside an expression");
            }
            self.passes(id)?;
            op += 1;
        }
        Ok(())
    }

    /// The truth of the test when the jump is taken: of the operand, or of the
    /// comparison it asks for.
    fn taken_when(&self, op: OpId) -> Option<bool> {
        Some(match self.ir.op(op).code {
            LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLT | LOP_JUMPIFLE => true,
            LOP_JUMPIFNOT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE => false,
            LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => self.ir.word(op).aux >> 31 == 0,
            _ => return None,
        })
    }

    fn test(&mut self, op: OpId, yes: Goal, no: Goal, output: ValueId) -> Proof {
        let out = self.ir.block(self.ir.op(op).block).out;
        let (Some(taken), 2) = (self.taken_when(op), out.len()) else {
            return self.fault(op, "a condition that tests nothing");
        };
        self.perform(op)?;
        let tested =
            matches!(self.ir.op(op).code, LOP_JUMPIF | LOP_JUMPIFNOT).then(|| self.plan.operands(self.ir.op(op))[0]);
        for (edge, truth) in [(out.start, taken), (out.start + 1, !taken)] {
            let edge = EdgeId(edge);
            let goal = if truth { yes } else { no };
            let given = match (goal, tested) {
                (Goal::Truth(truth) | Goal::Holds(_, Some(truth)), _) => Given::Truth(truth),
                (_, Some(value)) => Given::Value(value),
                (_, None) => Given::Truth(truth),
            };
            self.ends(edge, goal, given, output)?;
        }
        Ok(())
    }

    /// An operand is done, and control leaves over an edge.
    fn ends(&mut self, edge: EdgeId, goal: Goal, given: Given, output: ValueId) -> Proof {
        match goal {
            Goal::Value | Goal::Truth(_) => {
                self.led += 1;
                self.brings(edge, output, given)
            }
            Goal::Operand(_) => Ok(self.work.exits.push(Exit { edge, goal, holds: false, given })),
            Goal::Holds(holds, _) => Ok(self.work.exits.push(Exit { edge, goal, holds, given })),
        }
    }

    /// A value that ends the expression without a test of it.
    fn given(&mut self, value: ValueId, edge: EdgeId, yes: Goal, no: Goal, output: ValueId) -> Proof {
        let end = self.ir.end(self.ir.edges[edge.index()].source);
        // Where the truth of it matters, it has to be known.
        let goal = if yes == no {
            yes
        } else {
            match self.truth(value) {
                Some(true) => yes,
                Some(false) => no,
                None => return self.fault(end, "a value whose truth nothing tests"),
            }
        };
        if let Goal::Truth(_) | Goal::Holds(_, Some(_)) = goal {
            return self.fault(end, "a value that is turned around by nothing");
        }
        self.ends(edge, goal, Given::Value(value), output)?;
        let var = self.plan.variable[value.index()];
        if !var.known() {
            return if self.here == end && self.is_row(value, end) { Ok(()) } else { self.place(value, end) };
        }
        self.look(var, value, end)?;
        // It was taken out of its register by the copy to the join.
        let raw = match self.ir.values.get(output.index()).map(|output| output.definition) {
            Some(Definition::Join { block, .. }) if self.ir.edges[edge.index()].target == block => {
                self.ir.input(output, edge)
            }
            _ => value,
        };
        self.notice(var, raw, end)
    }

    fn truth(&self, value: ValueId) -> Option<bool> {
        match self.constant(value) {
            Some(Plain::Nil) => return Some(false),
            Some(Plain::Boolean(truth)) => return Some(truth),
            _ => {}
        }
        match self.ir.value(value).kind {
            Kind::Nil => Some(false),
            Kind::Unknown | Kind::Boolean => None,
            _ => Some(true),
        }
    }

    /// The way leads to the join, and what it takes there is this value.
    fn brings(&mut self, edge: EdgeId, output: ValueId, given: Given) -> Proof {
        let there = self.taken(edge, output)?;
        let right = match given {
            Given::Value(value) => self.alike(there, value),
            Given::Truth(truth) => self.constant(there) == Some(Plain::Boolean(truth)),
        };
        if right {
            return Ok(());
        }
        self.fault(self.ir.end(self.ir.edges[edge.index()].source), "a chosen value that is another one")
    }

    fn taken(&mut self, edge: EdgeId, output: ValueId) -> Proof<ValueId> {
        match self.ir.values.get(output.index()).map(|output| output.definition) {
            Some(Definition::Join { block, .. }) => self.over(output, edge, block.0, ValueId::NONE),
            _ => self.fault(self.ir.end(self.ir.edges[edge.index()].source), "a value for no join"),
        }
    }

    // ---- choices

    /// The choice with its first test at the end of this block.
    pub(super) fn choice_at(&self, block: u32) -> Option<ChoiceId> {
        self.work.choices.get(block as usize).copied().filter(|id| id.known())
    }

    /// A joined value where it is read: all that leads to the join comes from
    /// the blocks of its choice.
    pub(super) fn chosen(&mut self, value: ValueId, reader: OpId) -> Proof {
        let id = self.plan.chosen[value.index()];
        let Some(&Choice { head, tree, last, output, .. }) = self.plan.choices.get(id.index()) else {
            return self.fault(reader, "a joined value that stands nowhere");
        };
        let block = self.ir.op(head).block;
        let inside = |edge: &EdgeId| (block..=last).contains(&self.ir.edges[edge.index()].source);
        let Definition::Join { block: join, .. } = self.ir.value(value).definition else { unreachable!("a join") };
        if output != value || !self.ir.entries(join).iter().all(inside) {
            return self.fault(reader, "a joined value that other ways bring too");
        }
        // Its first test has to run whenever the reader does.
        if self.work.line[block.index()] != self.line || self.work.turn[block.index()] != self.turn {
            return self.fault(reader, "a chosen value that is read under another condition");
        }
        if self.work.seen[head.index()] {
            return self.fault(reader, "a chosen value that is read twice");
        }
        self.depth += 1;
        let ends = self.tree(tree, [Goal::Value; 2], block.0, value)?;
        let ends = self.trail(ends, last.0)?;
        self.depth -= 1;
        if ends != last.0 {
            return self.fault(head, "a choice that ends elsewhere");
        }
        self.operand_block(ends)
    }

    /// `x = a and b` as a statement. Gives the block it ends in.
    pub(super) fn choose(&mut self, id: ChoiceId, head: u32) -> Proof<u32> {
        let Choice { head: test, tree, last, output, .. } = self.plan.choices[id.index()];
        self.at = test;
        self.depth = 0;
        let ends = self.tree(tree, [Goal::Value; 2], head, output)?;
        let ends = self.trail(ends, last.0)?;
        if ends != last.0 {
            return self.fault(test, "a choice that ends elsewhere");
        }
        self.name(output, test)?;
        self.store(output, self.ir.end(last))?;
        Ok(ends)
    }

    /// `x = a and b` and a test of `x` in the same blocks, whose ways out are
    /// known: the value goes to its join on one outcome. What the other leaves
    /// in `x` nobody reads.
    pub(super) fn kept(&mut self, id: ChoiceId, last: u32) -> Proof {
        let Choice { head, last: ends, output, kind, .. } = self.plan.choices[id.index()];
        let Some(&Value { definition: Definition::Join { block, .. }, .. }) = self.ir.values.get(output.index()) else {
            return self.fault(head, "a value for no join");
        };
        if kind != ChoiceKind::Kept || ends.0 != last || !self.plan.variable[output.index()].known() {
            return self.fault(head, "a test of another value than the one that is kept");
        }
        for at in 0..self.work.exits.len() {
            let Exit { edge, given, .. } = self.work.exits[at];
            if self.ir.edges[edge.index()].target == block {
                self.brings(edge, output, given)?;
            }
        }
        self.name(output, head)?;
        self.store(output, self.ir.end(ends))
    }
}
