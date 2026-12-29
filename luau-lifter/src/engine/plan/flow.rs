//! Compound conditions, conditional values and the lexical blocks around
//! them. Luau tests each operand of `and` and `or` in a block of its own. An
//! operand block that does nothing else folds into the test above it until a
//! group of blocks stands for one expression. What remains nests by the
//! ranges its jumps leave between them.
//!
//! This only proposes. The replay derives every edge and every joined value
//! from the finished plan again.

use super::constructors::{Builds, in_frame};
use super::{Action, Decision, DecisionKind, Loop, LoopKind, Node, NodeId, Site, Transfer};
use crate::{engine::ir::*, instruction::Instruction, op_code::OpCode::*};

/// Where a declaration is visible. The site is the statement that opens the
/// range in its parent.
#[derive(Clone, Copy, Debug)]
pub(super) struct Range {
    pub parent: u32,
    pub depth: u32,
    pub site: Site,
}

/// What a group of blocks left open reaches over one edge.
#[derive(Clone, Copy)]
struct Goal {
    edge: EdgeId,
    /// The join that takes the value the expression has on this edge.
    itself: Option<ValueId>,
}

#[derive(Clone, Copy)]
enum Exit {
    Test {
        head: OpId,
        tree: NodeId,
        yes: Goal,
        no: Goal,
    },
    /// Every path leaves for one join, each with a value for it. A lone
    /// block has no head: it may as well be a statement.
    Value {
        head: Option<OpId>,
        tree: NodeId,
        edge: EdgeId,
        join: ValueId,
    },
    Other,
}

/// A run of blocks entered only at the first.
#[derive(Clone, Copy)]
struct Part {
    last: u32,
    exit: Exit,
    /// Its operations are the operands of one expression and of nothing else.
    plain: bool,
    /// The last block to read a value computed in it.
    reach: u32,
}

/// The innermost loop around a statement.
#[derive(Clone, Copy)]
struct Around {
    exit: usize,
    /// Where `continue` jumps.
    again: Option<usize>,
    skippable: bool,
    /// The range of the body and the index of the loop, unless it is a `for`.
    body: u32,
    index: Option<usize>,
}

#[derive(Default)]
pub(super) struct Flow {
    pub nodes: Vec<Node>,
    pub decisions: Vec<Decision>,
    pub loops: Vec<Loop>,
    pub ranges: Vec<Range>,
    pub lexical: Vec<u32>,
    /// The block each one continues without a branch between them.
    pub home: Vec<BlockId>,
    /// What each jump does.
    pub actions: Vec<Option<Action>>,
    /// How many operations read each value, and the last of them.
    pub reads: Vec<(u32, OpId)>,
    /// The inputs of a join a decision carries in its tests, by value.
    pub spent: Vec<u32>,
    /// Values that exist only inside a decision.
    pub inner: Vec<bool>,
}

impl Flow {
    /// Whether a declaration in one range is visible in another.
    pub fn encloses(&self, outer: u32, mut range: u32) -> bool {
        while self.ranges[range as usize].depth > self.ranges[outer as usize].depth {
            range = self.ranges[range as usize].parent;
        }
        range == outer
    }

    /// The innermost range around both.
    pub fn common(&self, mut a: u32, mut b: u32) -> u32 {
        let depth = |range: u32| self.ranges[range as usize].depth;
        while a != b {
            if depth(a) >= depth(b) {
                a = self.ranges[a as usize].parent;
            } else {
                b = self.ranges[b as usize].parent;
            }
        }
        a
    }

    /// Whether two ranges are, or stand in, the two arms of one guard.
    pub fn exclusive(&self, mut a: u32, mut b: u32) -> bool {
        let depth = |range: u32| self.ranges[range as usize].depth;
        let (mut left, mut right) = (a, b);
        while a != b {
            if depth(a) >= depth(b) {
                left = a;
                a = self.ranges[a as usize].parent;
            } else {
                right = b;
                b = self.ranges[b as usize].parent;
            }
        }
        left != a
            && right != a
            && self.ranges[left as usize].site == self.ranges[right as usize].site
    }
}

struct Builder<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    lines: &'a [Option<u32>],
    /// Whether a line belongs to a helper whose copies are still compared.
    copied: &'a dyn Fn(u32) -> bool,
    builds: &'a Builds,
    flow: Flow,
    parts: Vec<Part>,
    joins: Vec<ValueId>,
    joins_at: Vec<u32>,
    /// Loop heads and their last blocks, outer loops first.
    back: Vec<(u32, u32)>,
    opened: usize,
    /// Registers captured by reference anywhere in the function.
    ref_captured: [bool; 256],
}

/// How many operations read each value, and the last of them.
pub(super) fn reads(ir: &FunctionIr<'_>) -> Vec<(u32, OpId)> {
    let mut reads = vec![(0, OpId(0)); ir.values.len()];
    for (i, op) in ir.ops.iter().enumerate() {
        for &value in &ir.reads[op.reads.indices()] {
            let (count, last) = &mut reads[value.index()];
            *count += 1;
            *last = OpId(i as u32);
        }
    }
    reads
}

pub(super) fn find(
    ir: &FunctionIr<'_>,
    reads: Vec<(u32, OpId)>,
    builds: &Builds,
    lines: &[Option<u32>],
    copied: &dyn Fn(u32) -> bool,
) -> Result<Flow, Issue> {
    let n = ir.blocks.len();
    let mut flow = Flow {
        ranges: vec![Range {
            parent: 0,
            depth: 0,
            site: Site::Parameter,
        }],
        lexical: vec![0; n],
        home: (0..n as u32).map(BlockId).collect(),
        reads,
        ..Flow::default()
    };
    if n == 1 {
        return Ok(flow);
    }
    flow.actions.resize(ir.ops.len(), None);
    flow.spent.resize(ir.values.len(), 0);
    flow.inner.resize(ir.values.len(), false);
    let mut ref_captured = [false; 256];
    for cell in &ir.cells {
        if let Cell::Local { reg, .. } = *cell {
            ref_captured[usize::from(reg.0)] = true;
        }
    }
    let mut builder = Builder {
        ir,
        lines,
        copied,
        builds,
        flow,
        parts: Vec::with_capacity(n),
        joins: Vec::new(),
        joins_at: Vec::new(),
        back: Vec::new(),
        opened: 0,
        ref_captured,
    };
    builder.index_joins();
    builder.group();
    builder.back_edges();
    builder.range(ir.first_block(), n, n, None, 0, 0)?;
    builder.finish();
    Ok(builder.flow)
}

/// Whether falling through a conditional jump means its comparison is false.
/// `a > b` is not the inverse of `a <= b`: NaN and metamethods differ.
pub(in crate::engine) fn falls_when_false(instruction: Instruction) -> Option<bool> {
    let Instruction::AD { op_code, aux, .. } = instruction else {
        return None;
    };
    Some(match op_code {
        LOP_JUMPIFNOT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => false,
        LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT => true,
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => aux >> 31 == 0,
        _ => return None,
    })
}

fn truth_test(instruction: Instruction) -> bool {
    matches!(opcode(instruction), LOP_JUMPIF | LOP_JUMPIFNOT)
}

fn op_may_observe_cell(op: &Op) -> bool {
    op.closure.is_some()
        || matches!(
            op.effect,
            Effect::Lookup
                | Effect::Store
                | Effect::Dynamic
                | Effect::Call
                | Effect::WriteCell(_)
                | Effect::Close(_)
                | Effect::FastPath
        )
}

pub(in crate::engine) fn loaded_boolean(ir: &FunctionIr<'_>, value: ValueId) -> Option<bool> {
    let Definition::Result(load) = ir.value(value).definition else {
        return None;
    };
    match ir.instruction(load) {
        Instruction::BC {
            op_code: LOP_LOADB,
            b,
            c: 0,
            ..
        } => Some(b != 0),
        _ => None,
    }
}

/// A void return, with nothing else in its block.
fn returns_nothing(ir: &FunctionIr<'_>, block: usize) -> bool {
    ir.blocks.get(block).is_some_and(|block| {
        block.ops.len() == 1
            && matches!(
                ir.instruction(OpId(block.ops.start)),
                Instruction::BC {
                    op_code: LOP_RETURN,
                    b: 1,
                    ..
                }
            )
    })
}

/// The block an empty jump leads to, or the end of the function where that
/// only returns. Luau threads a jump through the ones after it, so an arm can
/// leave several blocks at once, and makes one to a return a copy of it.
pub(in crate::engine) fn landing(ir: &FunctionIr<'_>, mut block: usize) -> usize {
    for _ in 0..ir.blocks.len() {
        let Some(here) = ir.blocks.get(block) else {
            break;
        };
        let (1, [edge]) = (here.ops.len(), ir.successors(BlockId(block as u32))) else {
            break;
        };
        if edge.kind != EdgeKind::Jump
            || edge.target.index() <= block
            || opcode(ir.instruction(OpId(here.ops.start))) == LOP_JUMPBACK
        {
            break;
        }
        block = edge.target.index();
    }
    if returns_nothing(ir, block) {
        ir.blocks.len()
    } else {
        block
    }
}

impl<'code> Builder<'_, 'code> {
    fn index_joins(&mut self) {
        let mut counts = vec![0u32; self.ir.blocks.len() + 1];
        let of = |value: &Value| match value.definition {
            Definition::Join { block, .. } => Some(block.index()),
            _ => None,
        };
        for block in self.ir.values.iter().filter_map(of) {
            counts[block + 1] += 1;
        }
        for i in 1..counts.len() {
            counts[i] += counts[i - 1];
        }
        self.joins
            .resize(*counts.last().unwrap() as usize, ValueId(0));
        let mut next = counts.clone();
        for (i, value) in self.ir.values.iter().enumerate() {
            if let Some(block) = of(value) {
                self.joins[next[block] as usize] = ValueId(i as u32);
                next[block] += 1;
            }
        }
        self.joins_at = counts;
    }

    fn joins(&self, block: usize) -> &[ValueId] {
        &self.joins[self.joins_at[block] as usize..self.joins_at[block + 1] as usize]
    }

    /// The join that takes a value made for it over this edge. Other variables
    /// may meet in the same block.
    fn join(&self, edge: EdgeId, made: impl Fn(ValueId) -> bool) -> Option<ValueId> {
        let mut found = None;
        for &join in self.joins(self.target(edge)) {
            if made(self.argument(join, edge)?) && found.replace(join).is_some() {
                return None;
            }
        }
        found
    }

    fn argument(&self, join: ValueId, edge: EdgeId) -> Option<ValueId> {
        let Definition::Join { inputs, .. } = self.ir.value(join).definition else {
            return None;
        };
        self.ir.incoming[inputs.indices()]
            .iter()
            .find(|argument| argument.edge == edge)
            .map(|argument| argument.value)
    }

    fn target(&self, edge: EdgeId) -> usize {
        self.ir.edges[edge.index()].target.index()
    }

    /// Both edges bring the same values to every other join of their block.
    fn same_arguments(&self, a: EdgeId, b: EdgeId, except: Option<ValueId>) -> bool {
        self.joins(self.target(a)).iter().all(|&join| {
            Some(join) == except || self.argument(join, a) == self.argument(join, b)
        })
    }

    fn entered_from(&self, block: usize, first: usize, last: usize) -> bool {
        self.ir.blocks[block].incoming.iter().all(|edge| {
            let source = self.ir.edges[edge.index()].source.index();
            first <= source && source <= last
        })
    }

    /// Folding `x = a; if x then x = b end` into `x = a and b` delays writing
    /// `x` until after `b` finishes. When `x`'s register is captured by
    /// reference and `a` is computed in `first..=part_last` directly into that
    /// register, any call, lookup, metamethod or closure in `next..=inner_last`
    /// could observe `x` before the deferred store.
    fn defers_captured_store(
        &self,
        first: usize,
        part_last: usize,
        join: ValueId,
        edge: EdgeId,
        next: usize,
        inner_last: usize,
    ) -> bool {
        let reg = self.ir.value(join).reg;
        if !self.ref_captured[usize::from(reg.0)] {
            return false;
        }
        let Some(kept) = self.argument(join, edge) else {
            return false;
        };
        if self.ir.value(kept).reg != reg {
            return false;
        }
        let written_here = match self.ir.value(kept).definition {
            Definition::Result(id) => {
                let block = self.ir.op(id).block.index();
                first <= block && block <= part_last
            }
            Definition::Join { block, .. } => {
                let block = block.index();
                first <= block && block <= part_last
            }
            _ => false,
        };
        if !written_here {
            return false;
        }
        for block in next..=inner_last {
            for i in self.ir.blocks[block].ops.indices() {
                let id = OpId(i as u32);
                if op_may_observe_cell(self.ir.op(id))
                    || self
                        .ir
                        .operands(id)
                        .iter()
                        .any(|&read| self.ir.value(read).reg == reg)
                {
                    return true;
                }
            }
        }
        false
    }

    fn terminator(&self, block: usize) -> OpId {
        OpId(self.ir.blocks[block].ops.end - 1)
    }

    fn line(&self, id: OpId) -> Option<u32> {
        self.lines
            .get(self.ir.op(id).pc.index())
            .copied()
            .flatten()
    }

    fn node(&mut self, node: Node) -> NodeId {
        self.flow.nodes.push(node);
        NodeId(self.flow.nodes.len() as u32 - 1)
    }

    /// `a or b or c` groups from the left.
    fn chain(&mut self, all: bool, left: NodeId, right: NodeId) -> NodeId {
        match (all, self.flow.nodes[right.index()]) {
            (true, Node::And(a, b)) => {
                let left = self.chain(true, left, a);
                self.node(Node::And(left, b))
            }
            (false, Node::Or(a, b)) => {
                let left = self.chain(false, left, a);
                self.node(Node::Or(left, b))
            }
            (true, _) => self.node(Node::And(left, right)),
            (false, _) => self.node(Node::Or(left, right)),
        }
    }

    fn not(&mut self, node: NodeId) -> NodeId {
        match self.flow.nodes[node.index()] {
            Node::Not(inner) => inner,
            _ => self.node(Node::Not(node)),
        }
    }

    /// One block on its own.
    fn part(&mut self, block: usize) -> Part {
        let ir = self.ir;
        let mut part = Part {
            last: block as u32,
            exit: Exit::Other,
            plain: false,
            reach: block as u32,
        };
        if ir.blocks[block].ops.len() == 0 || ir.unreachable(BlockId(block as u32)) {
            return part;
        }
        let last = self.terminator(block);
        let instruction = ir.instruction(last);
        let outgoing = ir.blocks[block].outgoing;
        let jumps = matches!(ir.op(last).form, Form::Plain);
        if jumps && let Some(when_false) = falls_when_false(instruction) {
            let (taken, fall) = (EdgeId(outgoing.start), EdgeId(outgoing.start + 1));
            let (yes, no) = if when_false {
                (taken, fall)
            } else {
                (fall, taken)
            };
            let mut tree = self.node(Node::Test(last));
            let mut goals = [yes, no].map(|edge| Goal { edge, itself: None });
            if truth_test(instruction) {
                let tested = ir.operands(last)[0];
                for goal in &mut goals {
                    goal.itself = self.join(goal.edge, |value| value == tested);
                }
            } else {
                // A comparison that may be the result loads its boolean first.
                let near = |value: ValueId| {
                    matches!(ir.value(value).definition, Definition::Result(load)
                        if ir.op(load).block.index() == block)
                };
                let flags = [(0, true), (1, false)].map(|(at, truth)| {
                    let edge = goals[at].edge;
                    let boolean = |value| loaded_boolean(ir, value).is_some();
                    let join = self
                        .join(edge, boolean)
                        .or_else(|| self.join(edge, |value| near(value) && boolean(value)))?;
                    let flag = loaded_boolean(ir, self.argument(join, edge)?)?;
                    Some((flag == truth, join))
                });
                match flags {
                    [None, None] => {}
                    [Some((false, _)), None | Some((false, _))] | [None, Some((false, _))] => {
                        tree = self.not(tree);
                        goals.swap(0, 1);
                        for (goal, flag) in goals.iter_mut().zip([flags[1], flags[0]]) {
                            goal.itself = flag.map(|(_, join)| join);
                        }
                    }
                    _ => {
                        for (goal, flag) in goals.iter_mut().zip(flags) {
                            goal.itself = flag.and_then(|(same, join)| same.then_some(join));
                        }
                    }
                }
            }
            part.exit = Exit::Test {
                head: last,
                tree,
                yes: goals[0],
                no: goals[1],
            };
        } else if let [edge] = ir.successors(BlockId(block as u32))
            && edge.target.index() > block
            && let edge = EdgeId(outgoing.start)
            && let Some(join) = self.join(edge, |_| true).or_else(|| {
                self.join(edge, |value| {
                    matches!(ir.value(value).definition, Definition::Result(id)
                        if ir.op(id).block.index() == block)
                })
            })
            && let Some(value) = self.argument(join, edge)
        {
            let tree = self.node(Node::Value { value, edge });
            part.exit = Exit::Value {
                head: None,
                tree,
                edge,
                join,
            };
        }
        if let Some(reach) = self.plain(block, &part.exit) {
            part.plain = true;
            part.reach = reach;
        }
        part
    }

    /// Whether a block only computes the operands of its own exit, and the
    /// last block that reads one of them.
    fn plain(&self, block: usize, exit: &Exit) -> Option<u32> {
        let ir = self.ir;
        let last = self.terminator(block);
        let mut reach = block as u32;
        for i in ir.blocks[block].ops.indices() {
            let id = OpId(i as u32);
            let op = ir.op(id);
            if id == last
                && matches!(op.form, Form::Plain)
                && (op.effect == Effect::Control
                    || falls_when_false(ir.instruction(id)).is_some())
            {
                // A return or a back edge is no operand.
                return matches!(exit, Exit::Test { .. } | Exit::Value { .. }).then_some(reach);
            }
            // Part of a constructor in the same block.
            if self
                .builds
                .field(ir, id)
                .is_some_and(|build| ir.op(build.table).block.index() == block)
            {
                continue;
            }
            if matches!(
                op.effect,
                Effect::Store | Effect::WriteCell(_) | Effect::Close(_) | Effect::Control
            ) {
                return None;
            }
            match op.produces.map(|pack| ir.packs[pack.index()].demand) {
                Some(Demand::Discard | Demand::Fixed(_)) => return None,
                Some(Demand::Open) => continue,
                Some(Demand::One) | None => {}
            }
            if op.writes.len() == 0 {
                continue;
            }
            if op.writes.len() != 1 {
                return None;
            }
            let value = ValueId(op.writes.start);
            let (reads, reader) = self.flow.reads[value.index()];
            let joined = ir.value(value).uses - reads;
            let (reads, reader) = match self.builds.of(id) {
                Some(build) => (u32::from(build.reader.is_some()), build.reader.unwrap_or(id)),
                None => (reads, reader),
            };
            match (reads, joined) {
                (1, 0) => reach = reach.max(ir.op(reader).block.0),
                // `x = value or ...` tests the value it may keep.
                (1, 1)
                    if reader == last
                        && matches!(exit, Exit::Test { yes, no, .. } if yes.itself.is_some() || no.itself.is_some()) => {}
                (0, 1) if matches!(*exit, Exit::Value { tree, .. }
                    if matches!(self.flow.nodes[tree.index()], Node::Value { value: v, .. } if v == value)) =>
                    {}
                (0, 1..) if loaded_boolean(ir, value).is_some() => {}
                _ => return None,
            }
        }
        // Falls into its join.
        matches!(exit, Exit::Value { .. }).then_some(reach)
    }

    /// Whether a join takes the boolean of a comparison over an edge, rather
    /// than one the variable had already: that of a comparison is loaded among
    /// the tests in `first..=last` and goes nowhere but where they lead.
    fn loaded_among(&self, join: ValueId, edge: EdgeId, first: usize, last: usize) -> bool {
        let Some(value) = self.argument(join, edge) else {
            return false;
        };
        if loaded_boolean(self.ir, value).is_none() {
            return true;
        }
        // Several joins can take it where one jump was threaded past another.
        let given = self
            .ir
            .incoming
            .iter()
            .filter(|input| {
                let source = self.ir.edges[input.edge.index()].source.index();
                input.value == value && first <= source && source <= last
            })
            .count();
        // `x and true or false` tests the constant itself.
        let (read, reader) = self.flow.reads[value.index()];
        let tested = read == 0
            || read == 1 && (first..=last).contains(&self.ir.op(reader).block.index());
        tested
            && given + read as usize == self.ir.value(value).uses as usize
            && matches!(self.ir.value(value).definition, Definition::Result(load)
                if self.ir.op(load).block.index() >= first)
    }

    /// Luau ends `a and b == c` with the boolean of the comparison, loaded on
    /// both ways out. `x = false; if b == c then x = true end` reads the same
    /// alone. It is an operand where the tests above keep their own value.
    fn last_operand(&self, first: usize, head: OpId, join: ValueId) -> bool {
        let Definition::Join { inputs, .. } = self.ir.value(join).definition else {
            return false;
        };
        let mut above = false;
        for input in &self.ir.incoming[inputs.indices()] {
            let source = self.ir.edges[input.edge.index()].source.index();
            if source >= first || self.ir.blocks[source].ops.len() == 0 {
                continue;
            }
            let test = self.terminator(source);
            let instruction = self.ir.instruction(test);
            if !matches!(self.ir.op(test).form, Form::Plain)
                || falls_when_false(instruction).is_none()
            {
                continue;
            }
            let operand = if truth_test(instruction) {
                self.ir.operands(test) == [input.value]
            } else {
                self.line(test) == self.line(head)
            };
            if !operand {
                return false;
            }
            above = true;
        }
        above
    }

    /// What an expression over these tests gives is always a boolean.
    fn boolean(&self, node: NodeId) -> bool {
        match self.flow.nodes[node.index()] {
            Node::Test(id) => !truth_test(self.ir.instruction(id)),
            Node::Not(_) => true,
            Node::And(a, b) | Node::Or(a, b) => self.boolean(a) && self.boolean(b),
            Node::Value { value, .. } => {
                loaded_boolean(self.ir, value).is_some()
                    || matches!(self.ir.value(value).definition, Definition::Result(id)
                        if matches!(self.ir.op(id).form, Form::Boolean(_))
                            || opcode(self.ir.instruction(id)) == LOP_NOT)
            }
            Node::Select(_, b, c) => self.boolean(b) && self.boolean(c),
        }
    }

    /// The other target of both tests is where an `else` starts: the body
    /// before it jumps past it.
    fn starts_else(&self, block: usize) -> bool {
        let Some(before) = block.checked_sub(1) else {
            return false;
        };
        matches!(self.ir.successors(BlockId(before as u32)), [edge]
            if edge.kind == EdgeKind::Jump && edge.target.index() > block)
    }

    /// Fold each block with the ones below it. Those are done already: an
    /// inner expression stands before the one around it is read.
    fn group(&mut self) {
        let n = self.ir.blocks.len();
        let blank = Part {
            last: 0,
            exit: Exit::Other,
            plain: false,
            reach: 0,
        };
        self.parts.resize(n, blank);
        for block in (0..n).rev() {
            let mut part = self.part(block);
            while self.fold(block, &mut part) {}
            self.parts[block] = part;
        }
        for block in 0..n {
            self.flow.home[block] = self.flow.home[self.flow.home[block].index()];
        }
    }

    fn fold(&mut self, first: usize, part: &mut Part) -> bool {
        let next = part.last as usize + 1;
        match part.exit {
            Exit::Other | Exit::Value { head: None, .. } => false,
            Exit::Value {
                head: Some(head),
                tree,
                edge,
                join: output,
            } => {
                // Every way into the join comes from here: the value stands
                // in the block that goes on from it.
                let join = self.target(edge);
                if join != next || !self.entered_from(join, first, part.last as usize) {
                    return false;
                }
                self.flow.decisions.push(Decision {
                    head,
                    tree,
                    last: BlockId(part.last),
                    output,
                    kind: DecisionKind::Whole,
                });
                self.flow.home[join] = self.ir.op(head).block;
                let after = self.parts[join];
                let (reads, reader) = self.flow.reads[output.index()];
                let passed = reads == 0
                    && matches!(after.exit, Exit::Value { head: None, tree, .. }
                        if matches!(self.flow.nodes[tree.index()], Node::Value { value, .. } if value == output));
                // `(if c then a else b) or d` tests the value and may keep it.
                let kept = reads == 1
                    && matches!(after.exit, Exit::Test { head, yes, no, .. } if head == reader
                        && [yes, no].iter().any(|goal| goal.itself
                            .is_some_and(|join| self.argument(join, goal.edge) == Some(output))));
                part.plain &= after.plain
                    && self.ir.value(output).uses == 1 + u32::from(kept)
                    && (reads == 1 || passed);
                part.reach = part.reach.max(after.reach);
                if reads == 1 {
                    part.reach = part.reach.max(self.ir.op(reader).block.0);
                }
                part.last = after.last;
                part.exit = after.exit;
                true
            }
            Exit::Test {
                head,
                tree,
                yes,
                no,
            } => {
                if next >= self.ir.blocks.len()
                    || !self.entered_from(next, first, part.last as usize)
                {
                    return false;
                }
                let truth = match (self.target(yes.edge) == next, self.target(no.edge) == next) {
                    (true, false) => true,
                    (false, true) => false,
                    _ => return false,
                };
                let other = if truth { no } else { yes };
                let inner = self.parts[next];
                if !inner.plain || inner.reach > inner.last {
                    return false;
                }
                match inner.exit {
                    Exit::Other => false,
                    Exit::Test {
                        head: second,
                        tree: right,
                        yes: right_yes,
                        no: right_no,
                    } => {
                        let shared = self.target(other.edge);
                        let (met, rest, when) = if self.target(right_yes.edge) == shared {
                            (right_yes, right_no, true)
                        } else if self.target(right_no.edge) == shared {
                            (right_no, right_yes, false)
                        } else {
                            return false;
                        };
                        let carried = other.itself.filter(|_| other.itself == met.itself);
                        if !self.same_arguments(other.edge, met.edge, carried) {
                            return false;
                        }
                        if let Some(join) = carried
                            && self.defers_captured_store(
                                first,
                                part.last as usize,
                                join,
                                other.edge,
                                next,
                                inner.last as usize,
                            )
                        {
                            return false;
                        }
                        let follows = self.target(rest.edge) == inner.last as usize + 1;
                        // A test above leads into the body as well: no `if` of
                        // its own stands around it.
                        let alone = || self.entered_from(inner.last as usize + 1, first, inner.last as usize);
                        if carried.is_none()
                            && follows
                            && !self.starts_else(shared)
                            && alone()
                            && if self.line(head).is_some_and(self.copied) {
                                // The call stands on an unknown line: only
                                // what is computed above the second test is a
                                // statement of its own.
                                self.line(OpId(self.ir.blocks[next].ops.start)).is_some_and(
                                    |first| {
                                        Some(first) < self.line(second) && !(self.copied)(first)
                                    },
                                )
                            } else {
                                self.line(head) != self.line(second)
                            }
                        {
                            return false;
                        }
                        // Reached only when both hold, or when either does.
                        // The value of the last operand is the one the last edge
                        // takes along: it stays as it is.
                        let (both, negated) = match (truth, when) {
                            (truth, when) if rest.itself.is_some() => (!when, [truth == when, false]),
                            (true, false) => (true, [false, false]),
                            (false, true) => (false, [false, false]),
                            _ if carried.is_some() => return false,
                            (true, true) if follows => (true, [false, true]),
                            (true, true) => (false, [true, false]),
                            (false, false) if follows => (true, [true, false]),
                            (false, false) => (false, [false, true]),
                        };
                        let left = if negated[0] { self.not(tree) } else { tree };
                        let right = if negated[1] { self.not(right) } else { right };
                        let (tree, yes, no) = if both {
                            (self.chain(true, left, right), rest, met)
                        } else {
                            (self.chain(false, left, right), met, rest)
                        };
                        part.exit = Exit::Test {
                            head,
                            tree,
                            yes,
                            no,
                        };
                        part.plain &= inner.plain;
                        part.reach = part.reach.max(inner.reach);
                        part.last = inner.last;
                        true
                    }
                    Exit::Value {
                        tree: value,
                        edge,
                        join,
                        ..
                    } if other.itself == Some(join)
                        && self.target(other.edge) == self.target(edge)
                        && self.same_arguments(other.edge, edge, Some(join)) =>
                    {
                        if self.defers_captured_store(
                            first,
                            part.last as usize,
                            join,
                            other.edge,
                            next,
                            inner.last as usize,
                        ) {
                            return false;
                        }
                        // `if not x then x = y end` on lines of its own.
                        let tested = self.ir.value(self.ir.operands(head)[0]);
                        if truth_test(self.ir.instruction(head))
                            && tested.reg == self.ir.value(join).reg
                            && let Some(above) = self.line(head)
                            && !(self.copied)(above)
                        {
                            let stored = match tested.definition {
                                Definition::Result(id)
                                    if self.ir.op(id).block == self.ir.op(head).block =>
                                {
                                    // A value on the line of its test may yet be
                                    // the first operand.
                                    self.line(id).is_some_and(|line| line < above)
                                }
                                _ => true,
                            };
                            let below = self
                                .line(OpId(self.ir.blocks[next].ops.start))
                                .is_some_and(|line| line > above);
                            if stored && below {
                                return false;
                            }
                        }
                        if !self.loaded_among(join, other.edge, first, inner.last as usize) {
                            return false;
                        }
                        // `local x = true` above `if a == b then x = y end`.
                        if let Some(above) = self.line(head)
                            && !(self.copied)(above)
                            && !truth_test(self.ir.instruction(head))
                            && let Some(kept) = self.argument(join, other.edge)
                            && loaded_boolean(self.ir, kept).is_some()
                            && let Definition::Result(load) = self.ir.value(kept).definition
                            && self.line(load).is_some_and(|line| line < above)
                        {
                            return false;
                        }
                        if let Node::Value { value, .. } = self.flow.nodes[value.index()]
                            && loaded_boolean(self.ir, value) == Some(truth)
                            && !truth_test(self.ir.instruction(head))
                            && !self.last_operand(first, head, join)
                        {
                            return false;
                        }
                        let tree = self.chain(truth, tree, value);
                        part.exit = Exit::Value {
                            head: Some(head),
                            tree,
                            edge,
                            join,
                        };
                        part.plain &= inner.plain;
                        part.reach = part.reach.max(inner.reach);
                        part.last = inner.last;
                        true
                    }
                    Exit::Value {
                        tree: value,
                        edge,
                        join,
                        ..
                    } => {
                        let third = inner.last as usize + 1;
                        if self.target(other.edge) != third
                            || third == self.target(edge)
                            || !self.entered_from(third, first, part.last as usize)
                        {
                            return false;
                        }
                        let alternative = self.parts[third];
                        let Exit::Value {
                            tree: otherwise,
                            edge: other_edge,
                            join: other_join,
                            ..
                        } = alternative.exit
                        else {
                            return false;
                        };
                        if !alternative.plain
                            || alternative.reach > alternative.last
                            || other_join != join
                            || !self.same_arguments(other_edge, edge, Some(join))
                            || !self.pending(head, join)
                                && !self.one_line(head, tree, [next, third], [value, otherwise], truth)
                        {
                            return false;
                        }
                        let condition = if truth { tree } else { self.not(tree) };
                        let tree = self.node(Node::Select(condition, value, otherwise));
                        part.exit = Exit::Value {
                            head: Some(head),
                            tree,
                            edge,
                            join,
                        };
                        part.plain &= inner.plain && alternative.plain;
                        part.reach = part.reach.max(inner.reach).max(alternative.reach);
                        part.last = alternative.last;
                        true
                    }
                }
            }
        }
    }

    /// Whether an operand stands in the frame of what reads a joined value
    /// since before the branches, or the value is a field of a constructor
    /// made before them. No statement can start in between.
    fn pending(&self, head: OpId, join: ValueId) -> bool {
        let (reads, reader) = self.flow.reads[join.index()];
        let reg = self.ir.value(join).reg;
        let field = || self.builds.field(self.ir, reader).is_some_and(|build| build.table < head)
            && self.ir.operands(reader).last() == Some(&join);
        reads == 1
            && self.ir.value(join).uses == 1
            && (field() || in_frame(self.ir, reader)
            && self.ir.operands(reader).iter().any(|&operand| {
                let operand = self.ir.value(operand);
                operand.uses == 1
                    && operand.reg < reg
                    && matches!(operand.definition, Definition::Result(id) if id < head)
            }))
    }

    /// Two arms that store one value each are an expression only where the
    /// source has them on the line of the test. A copy of a helper keeps its
    /// statements, as the helper does, where `and` and `or` cannot say it.
    fn one_line(
        &self,
        head: OpId,
        test: NodeId,
        [then, otherwise]: [usize; 2],
        [value, alternative]: [NodeId; 2],
        truth: bool,
    ) -> bool {
        let line = self.line(head);
        if line.is_some_and(self.copied) {
            // `a == b and c` gives false, `a ~= b or c` gives true.
            let short = |node: NodeId, when: bool| {
                matches!(self.flow.nodes[node.index()], Node::Value { value, .. }
                    if loaded_boolean(self.ir, value) == Some(when))
            };
            return self.truthy(value)
                || self.truthy(alternative)
                || self.boolean(test)
                    && (short(alternative, false) || short(value, true))
                    && (truth || !matches!(self.flow.nodes[test.index()], Node::Not(_)));
        }
        let start = |block: usize| self.line(OpId(self.ir.blocks[block].ops.start));
        start(then) == line && start(otherwise) == line
    }

    /// Whether an arm is never nil or false, so that `and` and `or` can say it.
    fn truthy(&self, node: NodeId) -> bool {
        match self.flow.nodes[node.index()] {
            Node::Value { value, .. } => {
                matches!(self.ir.value(value).definition, Definition::Result(id)
                if matches!(opcode(self.ir.instruction(id)), LOP_LOADN | LOP_LOADK | LOP_LOADKX)
                    || loaded_boolean(self.ir, value) == Some(true))
            }
            Node::Or(_, last) => self.truthy(last),
            _ => false,
        }
    }

    fn open(&mut self, parent: u32, site: Site) -> u32 {
        let depth = self.flow.ranges[parent as usize].depth + 1;
        self.flow.ranges.push(Range {
            parent,
            depth,
            site,
        });
        self.flow.ranges.len() as u32 - 1
    }

    fn enter(&mut self, first: usize, last: usize, range: u32) {
        self.flow.lexical[first..=last].fill(range);
    }

    /// Name the statement that ends each block of `at..end`. Falling off the
    /// end reaches `next`.
    fn range(
        &mut self,
        mut at: usize,
        end: usize,
        next: usize,
        around: Option<Around>,
        range: u32,
        depth: u8,
    ) -> Result<(), Issue> {
        let ir = self.ir;
        if depth > 48 {
            return Err(Pc(0).issue(Refusal::Budget("arm_depth")));
        }
        while at < end {
            if let Some(&(head, latch)) = self.back.get(self.opened)
                && head as usize == at
            {
                self.opened += 1;
                at = self.looping(at, latch as usize, end, next, range, depth)?;
                continue;
            }
            if ir.unreachable(BlockId(at as u32)) {
                at += 1;
                continue;
            }
            let part = self.parts[at];
            let last = part.last as usize;
            let id = self.terminator(last);
            let pc = ir.op(id).pc;
            let unsupported = |reason| Err(pc.issue(Refusal::Unsupported(reason)));
            if last >= end {
                return unsupported("crossing_branch");
            }
            self.enter(at, last, range);
            let ends = self.ends(last + 1, end);
            let falls = self.place(last + 1, end, next);
            let reaches = |target: usize, place: usize| {
                target == place || landing(ir, target) == landing(ir, place)
            };
            let leaves = |target: usize| {
                around.and_then(|around| {
                    if reaches(target, around.exit) {
                        Some(Transfer::Break)
                    } else if around.again.is_some_and(|again| reaches(target, again)) {
                        Some(Transfer::Continue)
                    } else {
                        None
                    }
                })
            };
            let Exit::Test {
                head,
                tree,
                yes,
                no,
            } = part.exit
            else {
                if let Exit::Value {
                    head: Some(head),
                    tree,
                    join: output,
                    ..
                } = part.exit
                {
                    self.flow.decisions.push(Decision {
                        head,
                        tree,
                        last: BlockId(part.last),
                        output,
                        kind: DecisionKind::Partial,
                    });
                }
                if let Form::For(pair) = ir.op(id).form {
                    let step = ir.op(ir.by_pc[pair.step.index()]).block.index();
                    if step <= last || step >= end {
                        return unsupported("for_range");
                    }
                    let body = self.open(range, Site::Before(id));
                    let around = Around {
                        exit: self.place(step + 1, end, next),
                        again: (ir.blocks[step].ops.len() == 1).then_some(step),
                        skippable: self.skippable(last, step),
                        body,
                        index: None,
                    };
                    self.range(last + 1, step, step, Some(around), body, depth + 1)?;
                    self.enter(step, step, body);
                    at = step + 1;
                    continue;
                }
                match ir.successors(BlockId(last as u32)) {
                    [] if ends => {}
                    [] => return unsupported("code_after_return"),
                    [edge] => {
                        let target = edge.target.index();
                        let action = if target <= last {
                            if target != next || !ends {
                                return unsupported("back_edge");
                            }
                            Action::Back
                        } else if reaches(target, falls) {
                            Action::Omit
                        } else if ends
                            && let Some(kind) = leaves(target)
                        {
                            Action::Transfer { kind, test: None }
                        } else {
                            return unsupported("jump_target");
                        };
                        if matches!(edge.kind, EdgeKind::Jump) {
                            self.flow.actions[id.index()] = Some(action);
                        }
                    }
                    _ => return unsupported("branch_topology"),
                }
                at = last + 1;
                continue;
            };
            let arm = last + 1;
            let (test, skipped) = if self.target(yes.edge) == arm {
                (tree, no)
            } else if self.target(no.edge) == arm {
                (self.not(tree), yes)
            } else {
                return unsupported("branch_layout");
            };
            let skip = self.target(skipped.edge);
            // A single tested value is a version of the variable already.
            if let Some(output) = skipped.itself
                && !matches!(self.flow.nodes[tree.index()], Node::Test(_))
                && self.loaded_among(output, skipped.edge, at, last)
            {
                self.flow.decisions.push(Decision {
                    head,
                    tree,
                    last: BlockId(part.last),
                    output,
                    kind: DecisionKind::Kept,
                });
            }
            if skip <= last {
                return unsupported("conditional_back_edge");
            }
            if let Some(around) = around {
                // `repeat ... until` tests right above its back edge. Where
                // the body jumps to that back edge too, it goes round again
                // without the test, which no `continue` of a `repeat` does:
                // that runs the test. The test's own branches may.
                if let Some(index) = around.index
                    && around.body == range
                    && arm + 1 == end
                    && ir.blocks[arm].ops.len() == 1
                    && ir.blocks[arm].incoming.iter()
                        .all(|edge| (at..=last).contains(&ir.edges[edge.index()].source.index()))
                    && reaches(skip, around.exit)
                {
                    let until = self.not(test);
                    self.flow.loops[index].kind = LoopKind::Repeat;
                    self.flow.actions[head.index()] = Some(Action::Until(until));
                    at = arm;
                    continue;
                }
                // No arm ends where a nested `continue` goes. One statement
                // reads better within the test than below a `continue`.
                let brief = || {
                    let acts = |op: &&Op| {
                        matches!(op.effect, Effect::Store | Effect::Call | Effect::WriteCell(_))
                    };
                    arm + 1 == end
                        && ir.ops[ir.blocks[arm].ops.indices()].iter().filter(acts).count() <= 1
                };
                let kind = leaves(skip).filter(|&kind| {
                    kind == Transfer::Break
                        || skip > end && !reaches(skip, next)
                        || around.skippable && (arm >= end || !brief())
                });
                if let Some(kind) = kind
                    && (arm < end || reaches(arm, next))
                {
                    let leaves = self.not(test);
                    self.flow.actions[head.index()] = Some(Action::Transfer {
                        kind,
                        test: Some(leaves),
                    });
                    at = arm;
                    continue;
                }
            }
            let mut split = if skip <= end {
                skip
            } else if reaches(skip, next) {
                end
            } else {
                return unsupported("arm_target");
            };
            if split == end && !reaches(skip, next) {
                return unsupported("arm_target");
            }
            // `if a == b then end`: Luau falls into the arm it does not have.
            if split == arm && skip == arm {
                let falls = matches!(ir.edges[yes.edge.index()].kind, EdgeKind::Fallthrough);
                let test = if falls { tree } else { self.not(tree) };
                let arm = BlockId(arm as u32);
                self.flow.actions[head.index()] = Some(Action::Guard { test, arm, split: arm, after: arm });
                at = split;
                continue;
            }
            if split <= arm {
                return unsupported("empty_arm");
            }
            let mut after = split;
            // The jump past the `else` stands last in the arm, though nothing
            // may reach it.
            let leaving = self.terminator(split - 1);
            if split < end {
                let past = |target: usize| {
                    if target <= end {
                        target
                    } else if reaches(target, next) {
                        end
                    } else {
                        split
                    }
                };
                if let [edge] = ir.successors(BlockId(split as u32 - 1))
                    && edge.kind == EdgeKind::Jump
                    && edge.target.index() > split
                    && leaves(edge.target.index()) != Some(Transfer::Break)
                {
                    after = past(edge.target.index());
                } else if let Some(target) = self.jumps_past(arm, split).filter(|&target| leaves(target).is_none())
                    && past(target) > split
                {
                    after = past(target);
                    if self.returns_past(head, leaving, next) {
                        self.flow.actions[leaving.index()] = Some(Action::ImplicitReturn);
                    }
                } else if self.returns_past(head, leaving, next) {
                    self.flow.actions[leaving.index()] = Some(Action::ImplicitReturn);
                    after = end;
                }
            }
            split = split.min(end);
            self.flow.actions[head.index()] = Some(Action::Guard {
                test,
                arm: BlockId(arm as u32),
                split: BlockId(split as u32),
                after: BlockId(after as u32),
            });
            let joined = self.place(after, end, next);
            let then = self.open(range, Site::Before(head));
            self.range(arm, split, joined, around, then, depth + 1)?;
            if after > split {
                let otherwise = self.open(range, Site::Before(head));
                self.range(split, after, joined, around, otherwise, depth + 1)?;
            }
            at = after;
        }
        Ok(())
    }

    /// Only code nothing reaches stands in `at..end`.
    fn ends(&self, at: usize, end: usize) -> bool {
        (at..end).all(|block| self.ir.unreachable(BlockId(block as u32)))
    }

    /// Where control goes on at `at`, in an interval that falls off to `next`.
    fn place(&self, at: usize, end: usize, next: usize) -> usize {
        (at..end)
            .find(|&block| !self.ir.unreachable(BlockId(block as u32)))
            .unwrap_or(next)
    }

    /// Where the blocks of `arm..split`, the last of which returns, jump to past
    /// the `else` at `split`: the end of the `if`.
    fn jumps_past(&self, arm: usize, split: usize) -> Option<usize> {
        let ir = self.ir;
        if !ir.successors(BlockId(split as u32 - 1)).is_empty() {
            return None;
        }
        (arm..split)
            .filter(|&block| !ir.unreachable(BlockId(block as u32)))
            .flat_map(|block| ir.successors(BlockId(block as u32)))
            .map(|edge| edge.target.index())
            .filter(|&target| target > split)
            .max()
    }

    /// A void return on the line of the statement before it is the jump out of
    /// an `if` in tail position: what follows is its `else`.
    fn returns_past(&self, head: OpId, leaving: OpId, next: usize) -> bool {
        let ir = self.ir;
        let block = &ir.blocks[ir.op(leaving).block.index()];
        let Some(before) = leaving.0.checked_sub(1).map(OpId) else {
            return false;
        };
        let last = ir.op(leaving).block;
        if ir.unreachable(last) {
            // What stands above it leaves by itself: no `return` of the source.
            return landing(ir, next) == ir.blocks.len() && returns_nothing(ir, last.index());
        }
        landing(ir, next) == ir.blocks.len()
            && matches!(
                ir.instruction(leaving),
                Instruction::BC {
                    op_code: LOP_RETURN,
                    b: 1,
                    ..
                }
            )
            && (block.ops.len() >= 2 || matches!(ir.op(before).form, Form::Advance))
            && self.line(leaving).filter(|&line| line > 0).is_some_and(|line| {
                // An `if` on one line has its `else` there as well.
                let below = ir.op(OpId(leaving.0 + 1)).block;
                self.line(before) == Some(line)
                    && (self.line(head) != Some(line)
                        || self.line(OpId(ir.blocks[below.index()].ops.start)) == Some(line))
            })
    }

    /// An early `continue` reads better than nesting the rest of a body that
    /// also breaks out of the loop.
    fn skippable(&self, head: usize, step: usize) -> bool {
        self.ir.blocks.get(step + 1).is_some_and(|after| {
            after.incoming.iter().any(|edge| {
                let edge = self.ir.edges[edge.index()];
                edge.kind == EdgeKind::Taken
                    && head < edge.source.index()
                    && edge.source.index() < step
            })
        })
    }

    fn back_edges(&mut self) {
        for edge in &self.ir.edges {
            if edge.kind == EdgeKind::Jump && edge.target <= edge.source {
                self.back.push((edge.target.0, edge.source.0));
            }
        }
        self.back
            .sort_unstable_by_key(|&(head, latch)| (head, std::cmp::Reverse(latch)));
    }

    /// Everything from the block a back edge reaches to the one it leaves.
    fn looping(
        &mut self,
        head: usize,
        latch: usize,
        end: usize,
        next: usize,
        range: u32,
        depth: u8,
    ) -> Result<usize, Issue> {
        let ir = self.ir;
        let exit = latch + 1;
        let pc = ir.op(OpId(ir.blocks[head].ops.start)).pc;
        if latch >= end {
            return Err(pc.issue(Refusal::Unsupported("loop_range")));
        }
        let index = self.flow.loops.len();
        self.flow.loops.push(Loop {
            head: BlockId(head as u32),
            latch: BlockId(latch as u32),
            kind: LoopKind::Forever,
        });
        let body = self.open(range, Site::Loop(index as u32));
        let mut around = Around {
            exit: self.place(exit, end, next),
            again: (ir.blocks[latch].ops.len() == 1).then_some(latch),
            skippable: self.skippable(head, latch),
            body,
            index: Some(index),
        };
        let nested = self
            .back
            .get(self.opened)
            .is_some_and(|&(next, _)| next as usize == head);
        let part = self.parts[head];
        let first = part.last as usize + 1;
        if !nested
            && part.plain
            && part.reach <= part.last
            && first <= latch
            && let Exit::Test {
                head: test,
                tree,
                yes,
                no,
            } = part.exit
            && let (condition, skip) = if self.target(yes.edge) == first {
                (tree, self.target(no.edge))
            } else {
                (self.not(tree), self.target(yes.edge))
            }
            && landing(ir, skip) == landing(ir, around.exit)
            // `repeat until c` tests above its back edge and nothing else.
            && (first < latch || ir.blocks[latch].ops.len() > 1 || self.line(test) == self.line(self.terminator(latch)))
        {
            self.flow.loops[index].kind = LoopKind::While {
                body: BlockId(first as u32),
            };
            self.flow.actions[test.index()] = Some(Action::Header(condition));
            self.enter(head, part.last as usize, range);
            around.index = None;
            self.range(first, exit, head, Some(around), body, depth + 1)?;
        } else {
            self.range(head, exit, head, Some(around), body, depth + 1)?;
        }
        Ok(exit)
    }

    /// Read once, but for the stores of its own fields.
    fn single(&self, value: ValueId) -> bool {
        let value_uses = self.ir.value(value).uses;
        value_uses == 1
            || matches!(self.ir.value(value).definition, Definition::Result(id)
                if self.builds.of(id).is_some())
    }

    /// Account for the joined values the tests of a decision carry.
    fn finish(&mut self) {
        let ir = self.ir;
        let mut decisions = std::mem::take(&mut self.flow.decisions);
        decisions.sort_unstable_by_key(|decision| decision.head);
        let mut leaves = Vec::new();
        for decision in &decisions {
            let Definition::Join { inputs, .. } = ir.value(decision.output).definition else {
                unreachable!()
            };
            let first = ir.op(decision.head).block;
            for input in &ir.incoming[inputs.indices()] {
                let source = ir.edges[input.edge.index()].source;
                if first <= source && source <= decision.last {
                    self.flow.spent[input.value.index()] += 1;
                }
            }
            if decision.kind != DecisionKind::Kept {
                leaves.push(decision.tree);
            }
            while let Some(node) = leaves.pop() {
                match self.flow.nodes[node.index()] {
                    Node::Test(_) => {}
                    Node::Not(a) => leaves.push(a),
                    Node::And(a, b) | Node::Or(a, b) => leaves.extend([a, b]),
                    Node::Select(a, b, c) => leaves.extend([a, b, c]),
                    Node::Value { value, edge } => {
                        self.flow.spent[value.index()] -= 1;
                        self.flow.inner[value.index()] = self.single(value)
                            && matches!(ir.value(value).definition, Definition::Result(id)
                                if ir.op(id).block == ir.edges[edge.index()].source);
                    }
                }
            }
            for input in &ir.incoming[inputs.indices()] {
                let source = ir.edges[input.edge.index()].source;
                let spent = self.flow.spent[input.value.index()];
                if first <= source
                    && source <= decision.last
                    && spent > 0
                    && ir.value(input.value).uses - spent
                        <= u32::from(self.flow.reads[input.value.index()].0 == 1)
                {
                    self.flow.inner[input.value.index()] = true;
                }
            }
        }
        self.flow.decisions = decisions;
    }
}
