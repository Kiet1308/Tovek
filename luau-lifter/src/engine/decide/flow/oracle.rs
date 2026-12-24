//! Derives every edge of a function from its plan of control alone and
//! compares it with the graph: which way each test goes, what value it hands
//! on, where each statement leads. For the lab and the tests.

use super::*;

type Checked<T = ()> = Result<T, String>;

/// Where one outcome of a condition leads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum To {
    /// The block an operand begins with.
    Operand(u32),
    /// A place in the text.
    Label(u32),
    /// To this `return`, which is written there.
    Return(u32),
    /// To this join, with the value of the expression.
    Join(ValueId),
}

#[derive(Clone, Copy)]
struct Around {
    first: u32,
    exit: u32,
    behind: u32,
    again: u32,
}

struct Oracle<'x, 'a> {
    ir: &'x Ir<'a>,
    plan: &'x Plan,
    /// The choice that begins at each block.
    choices: Vec<ChoiceId>,
    /// The text gets here.
    used: Vec<bool>,
    seen: Vec<bool>,
    loops: usize,
    /// Exits on their way past code: the flag that is set, where the text goes
    /// on, where they have to get to.
    past: Vec<(VarId, u32, u32)>,
}

pub(in crate::engine) fn check(ir: &Ir<'_>, plan: &Plan) -> Checked {
    let count = ir.blocks.len();
    let mut choices = vec![ChoiceId::NONE; count];
    for (at, choice) in plan.choices.iter().enumerate() {
        if choice.kind == ChoiceKind::Whole {
            choices[ir.op(choice.head).block.index()] = ChoiceId(at as u32);
        }
    }
    if !plan.choices.is_sorted_by_key(|choice| choice.head) {
        return Err("choices out of order".into());
    }
    let mut oracle = Oracle { ir, plan, choices, used: vec![false; count + 1], seen: vec![false; count], loops: 0, past: Vec::new() };
    oracle.used[0] = true;
    oracle.list(0, count as u32, count as u32, None)?;
    if let Some(at) = (0..count).find(|&at| ir.blocks[at].live && !oracle.seen[at]) {
        return Err(format!("block {at} is left out"));
    }
    if oracle.loops != plan.loops.len() {
        return Err("a loop that is nowhere".into());
    }
    if let Some(&(_, at, to)) = oracle.past.iter().find(|&&(_, at, to)| !oracle.meets(at, to)) {
        return Err(format!("an exit to {to} ends at {at}"));
    }
    Ok(())
}

impl Oracle<'_, '_> {
    fn see(&mut self, first: u32, end: u32) -> Checked {
        for at in first..end {
            if std::mem::replace(&mut self.seen[at as usize], true) {
                return Err(format!("block {at} is written twice"));
            }
        }
        Ok(())
    }

    /// Whether every jump to a block says itself what stands there.
    fn silent(&self, at: u32) -> bool {
        let block = &self.ir.blocks[at as usize];
        !block.live
            || !self.used[at as usize] && {
                let last = self.ir.op(self.ir.end(BlockId(at)));
                let alone = self.ir.ops[block.ops.range()].iter().filter(|op| op.form != Form::Dead).count() == 1;
                alone && matches!(last.code, LOP_RETURN | LOP_JUMP) && self.plan.ends[at as usize] == End::Next
            }
    }

    /// The statement control gets to at a place of the text.
    fn onward(&self, mut at: u32, end: u32, next: u32) -> u32 {
        while at < end && !self.ir.blocks[at as usize].live {
            at += 1;
        }
        if at < end { at } else { next }
    }

    fn meets(&self, a: u32, b: u32) -> bool {
        let lands = |at| self.ir.lands(BlockId(at));
        a == b || lands(a) == lands(b) && lands(a) <= END
    }

    /// An edge that has to lead to a place of the text.
    fn leads(&mut self, edge: EdgeId, to: u32) -> Checked {
        let Edge { source, target, .. } = self.ir.edges[edge.index()];
        if !self.meets(target.0, to) {
            return Err(format!("edge {} -> {} is written as one to {to}", source.0, target.0));
        }
        self.used[to as usize] = true;
        Ok(())
    }

    fn list(&mut self, mut at: u32, end: u32, next: u32, around: Option<Around>) -> Checked {
        while at < end {
            at = self.skipped(at, end, next, around, 0)?;
        }
        if at != end { Err(format!("a statement leaves its list at {end}")) } else { Ok(()) }
    }

    /// The code under a flag that begins at a block, or the statement there.
    /// `from`: the tails before are open.
    fn skipped(&mut self, at: u32, end: u32, next: u32, around: Option<Around>, from: usize) -> Checked<u32> {
        self.further(at, around);
        let tails = &self.plan.tails;
        let here = |tail: &Tail| tail.tail.0 == at && tail.join.0 <= end && !matches!(tail.how, How::Further(_));
        let Some(index) = (from..tails.len()).find(|&index| here(&tails[index])) else {
            return self.statement(at, end, next, around);
        };
        let Tail { join, how, .. } = tails[index];
        let (How::Flag(flag) | How::Further(flag)) = how;
        let behind = self.onward(join.0, end, next);
        for past in self.past.iter_mut().filter(|past| past.0 == flag && past.1 == at) {
            past.1 = behind;
        }
        // Whatever does not have the flag falls into it.
        let mut here = at;
        let mut inner = index + 1;
        while here < join.0 {
            here = self.skipped(here, join.0, behind, around, inner)?;
            inner = 0;
        }
        self.used[behind as usize] = true;
        if here == join.0 { Ok(here) } else { Err(format!("the tail at {at} has another end")) }
    }

    /// `if found then break end`.
    fn further(&mut self, at: u32, around: Option<Around>) {
        let Some(Around { exit, .. }) = around else { return };
        for tail in self.plan.tails.iter().filter(|tail| tail.tail.0 == at) {
            let How::Further(flag) = tail.how else { continue };
            for past in self.past.iter_mut().filter(|past| past.0 == flag && past.1 == at) {
                past.1 = exit;
                self.used[exit as usize] = true;
            }
        }
    }

    fn statement(&mut self, at: u32, end: u32, next: u32, around: Option<Around>) -> Checked<u32> {
        let (ir, plan) = (self.ir, self.plan);
        if let Some(lasting) = plan.loops.get(self.loops).filter(|lasting| lasting.head.0 == at && lasting.kind != LoopKind::For) {
            self.loops += 1;
            return self.lasting(at, end, next, *lasting);
        }
        if let Some(past) = self.past.iter().find(|past| past.1 == at && !self.meets(at, past.2)) {
            return Err(format!("an exit to {} ends at {at}", past.2));
        }
        if self.silent(at) {
            self.see(at, at + 1)?;
            return Ok(at + 1);
        }
        if !self.used[at as usize] {
            return Err(format!("nothing gets to block {at}"));
        }
        let out = ir.blocks[at as usize].out;
        match plan.ends[at as usize] {
            End::Operand | End::Header | End::Step => Err(format!("block {at} is no statement")),
            End::Choose(id) => {
                let choice = plan.choices[id.index()];
                let last = choice.last.0;
                self.see(at, last + 1)?;
                self.value(choice)?;
                if choice.kind == ChoiceKind::Whole {
                    let join = self.whole(choice)?;
                    self.used[join as usize] = true;
                } else if plan.ends[last as usize] == End::Operand {
                    let onward = self.onward(last + 1, end, next);
                    let to = self.home(choice.output);
                    if !self.meets(to, onward) {
                        return Err(format!("the choice at {at} does not go on"));
                    }
                    self.used[onward as usize] = true;
                } else {
                    let End::Leave { how, test: NodeId::NONE } = plan.ends[last as usize] else {
                        return Err(format!("the choice at {at} ends as something else"));
                    };
                    let onward = self.onward(last + 1, end, next);
                    self.leave(how, EdgeId(ir.blocks[last as usize].out.start), around, onward)?;
                }
                Ok(last + 1)
            }
            End::If { test, arm, split, after } => {
                let last = self.extent(test);
                if last + 1 != arm.0 || split < arm || after < split || after.0 > end {
                    return Err(format!("the arms of block {at} do not fit"));
                }
                self.see(at, arm.0)?;
                let behind = self.onward(after.0, end, next);
                let yes = self.onward(arm.0, split.0, behind);
                let no = self.onward(split.0, after.0, behind);
                self.kept(at, test, no)?;
                self.condition(test, at, To::Label(yes), To::Label(no))?;
                self.list(arm.0, split.0, behind, around)?;
                self.list(split.0, after.0, behind, around)?;
                Ok(after.0)
            }
            End::Leave { how, test } => {
                if !test.known() {
                    self.see(at, at + 1)?;
                    if out.len() != 1 {
                        return Err(format!("block {at} cannot leave"));
                    }
                    let onward = self.onward(at + 1, end, next);
                    self.leave(how, EdgeId(out.start), around, onward)?;
                    return Ok(at + 1);
                }
                let last = self.extent(test);
                self.see(at, last + 1)?;
                let onward = self.onward(last + 1, end, next);
                let yes = if let Leave::Past(id) = how {
                    let to = self.exit(last)?;
                    self.flagged(id, to, around, onward)?;
                    To::Return(to)
                } else {
                    let to = self.leaves(how, around)?;
                    self.kept(at, test, to)?;
                    if let Leave::Return(_) = how { To::Return(to) } else { To::Label(to) }
                };
                self.condition(test, at, yes, To::Label(onward))?;
                Ok(last + 1)
            }
            End::Idle(test) => {
                let last = self.extent(test);
                self.see(at, last + 1)?;
                let onward = self.onward(last + 1, end, next);
                self.condition(test, at, To::Label(onward), To::Label(onward))?;
                Ok(last + 1)
            }
            End::For => {
                let lasting = plan.loops[self.loops];
                self.loops += 1;
                let Form::For { step, .. } = ir.op(ir.end(BlockId(at))).form else { return Err("no header".into()) };
                if lasting.kind != LoopKind::For || lasting.head.0 != at + 1 || ir.op(step).block != lasting.latch || lasting.latch.0 >= end {
                    return Err(format!("the loop of block {at} is another"));
                }
                self.see(at, at + 1)?;
                self.body(at + 1, lasting.latch.0, end, next, lasting.latch.0, Some(EdgeId(out.start + 1)), Some(EdgeId(out.start)))
            }
            End::Return => {
                self.see(at, at + 1)?;
                if out.is_empty() { Ok(at + 1) } else { Err(format!("block {at} does not return")) }
            }
            End::Gone => {
                self.see(at, at + 1)?;
                Ok(at + 1)
            }
            End::Next => {
                self.see(at, at + 1)?;
                if out.len() != 1 {
                    return Err(format!("block {at} does not just go on"));
                }
                let onward = self.onward(at + 1, end, next);
                self.leads(EdgeId(out.start), onward)?;
                Ok(at + 1)
            }
        }
    }

    /// The body `first..latch`, entered over `enter`, left behind the loop over
    /// `done`.
    #[allow(clippy::too_many_arguments)]
    fn body(&mut self, first: u32, latch: u32, end: u32, next: u32, again: u32, enter: Option<EdgeId>, done: Option<EdgeId>) -> Checked<u32> {
        let exit = self.onward(latch + 1, end, next);
        let start = self.onward(first, latch, latch);
        if let Some(edge) = enter {
            self.leads(edge, start)?;
        }
        if let Some(edge) = done {
            self.leads(edge, exit)?;
        }
        self.list(first, latch, latch, Some(Around { first, exit, behind: latch + 1, again }))?;
        self.further(latch, Some(Around { first, exit, behind: latch + 1, again }));
        self.see(latch, latch + 1)?;
        let edges = self.ir.blocks[latch as usize].out.range();
        for edge in edges.map(|edge| EdgeId(edge as u32)) {
            let here = self.ir.edges[edge.index()];
            if here.kind != EdgeKind::Back {
                self.leads(edge, exit)?;
            }
        }
        if self.plan.ends[latch as usize] != End::Step { Err(format!("block {latch} is no step")) } else { Ok(latch + 1) }
    }

    fn lasting(&mut self, at: u32, end: u32, next: u32, lasting: Loop) -> Checked<u32> {
        let latch = lasting.latch.0;
        let back = self.ir.edges[self.ir.blocks[latch as usize].out.start as usize];
        if latch >= end || back.kind != EdgeKind::Back || back.target != lasting.head || !self.used[at as usize] {
            return Err(format!("the loop at {at} does not go round"));
        }
        match lasting.kind {
            LoopKind::While { test, body } => {
                if self.extent(test) + 1 != body.0 {
                    return Err(format!("the test at {at} is another"));
                }
                self.see(at, body.0)?;
                let exit = self.onward(latch + 1, end, next);
                let start = self.onward(body.0, latch, latch);
                self.condition(test, at, To::Label(start), To::Label(exit))?;
                self.body(body.0, latch, end, next, latch, None, None)
            }
            LoopKind::Repeat { test, from } => {
                let exit = self.onward(latch + 1, end, next);
                let around = Around { first: at, exit, behind: latch + 1, again: from.0 };
                let mut here = at;
                let first = self.first(test);
                loop {
                    if self.plan.ends[here as usize] == End::Header && here == first {
                        break;
                    }
                    if here >= latch {
                        return Err(format!("the test of the loop at {at} is nowhere"));
                    }
                    // A loop in this one can begin where it does itself.
                    here = self.skipped(here, latch, latch, Some(around), 0)?;
                }
                self.further(here, Some(around));
                if here < from.0 || !self.used[here as usize] || self.extent(test) + 1 != latch {
                    return Err(format!("the test of the loop at {at} stands elsewhere"));
                }
                self.see(here, latch + 1)?;
                self.condition(test, here, To::Label(exit), To::Label(latch))?;
                let source = |edge: &EdgeId| self.ir.edges[edge.index()].source.0;
                if !self.ir.entries(BlockId(latch)).iter().all(|edge| (here..latch).contains(&source(edge))) {
                    return Err(format!("a jump skips the test of the loop at {at}"));
                }
                Ok(latch + 1)
            }
            LoopKind::Forever => self.body(at, latch, end, next, latch, None, None),
            LoopKind::For => unreachable!("its header opens it"),
        }
    }

    fn leaves(&self, how: Leave, around: Option<Around>) -> Checked<u32> {
        match (how, around) {
            (Leave::Break, Some(around)) => Ok(around.exit),
            (Leave::Continue, Some(around)) => Ok(around.again),
            (Leave::Return(id), _) if self.ir.op(id).code == LOP_RETURN => Ok(self.ir.op(id).block.0),
            _ => Err("a way out of nothing".into()),
        }
    }

    fn leave(&mut self, how: Leave, edge: EdgeId, around: Option<Around>, onward: u32) -> Checked {
        let here = self.ir.edges[edge.index()].target.0;
        if let Leave::Past(id) = how {
            return self.flagged(id, here, around, onward);
        }
        let to = self.leaves(how, around)?;
        if let (Leave::Break, Some(around)) = (how, around)
            && here == around.behind
        {
            self.used[around.exit as usize] = true;
            return Ok(());
        }
        if let Leave::Return(_) = how {
            // The registers of this `return`, by whatever empty jumps.
            return if self.lands_at(here, to) { Ok(()) } else { Err(format!("another `return` than {to}")) };
        }
        self.leads(edge, to)
    }

    /// Where a test goes that does not go on to `last + 1`.
    fn exit(&self, last: u32) -> Checked<u32> {
        let mut to = self.ir.blocks[last as usize].out.range().map(|edge| self.ir.edges[edge].target.0).filter(|&to| to != last + 1);
        to.next().ok_or_else(|| format!("the test in {last} does not leave"))
    }

    /// An exit sets its flag; in a loop that begins below the tail it breaks.
    fn flagged(&mut self, id: TailId, to: u32, around: Option<Around>, onward: u32) -> Checked {
        let tail = self.plan.tails.get(id.index()).ok_or("an exit past nothing")?;
        let (How::Flag(flag) | How::Further(flag)) = tail.how;
        let place = match around {
            Some(around) if around.first >= tail.body.0 && around.behind <= tail.tail.0 => around.exit,
            _ => onward,
        };
        self.used[place as usize] = true;
        self.past.push((flag, place, to));
        Ok(())
    }

    fn lands_at(&self, mut at: u32, to: u32) -> bool {
        while at != to {
            let block = &self.ir.blocks[at as usize];
            if self.ir.op(self.ir.end(BlockId(at))).code != LOP_JUMP || self.ir.lands(BlockId(at)) == at {
                return false;
            }
            at = self.ir.edges[block.out.start as usize].target.0;
        }
        true
    }

    fn home(&self, join: ValueId) -> u32 {
        match self.ir.value(join).definition {
            Definition::Join { block, .. } => block.0,
            _ => u32::MAX,
        }
    }

    /// The join of a choice nothing else gets to.
    fn whole(&mut self, choice: Choice) -> Checked<u32> {
        let (first, join) = (self.ir.op(choice.head).block.0, choice.last.0 + 1);
        let source = |edge: &EdgeId| self.ir.edges[edge.index()].source.0;
        let here = |edge: &EdgeId| (first..join).contains(&source(edge));
        if self.home(choice.output) != join || !self.ir.entries(BlockId(join)).iter().all(here) {
            return Err(format!("something else gets to {join}"));
        }
        if self.plan.line[join as usize] != self.plan.line[first as usize] {
            return Err(format!("{join} does not go on from {first}"));
        }
        Ok(join)
    }

    fn value(&mut self, choice: Choice) -> Checked {
        if self.extent(choice.tree) != choice.last.0 {
            return Err(format!("a choice ends at {} and not at {}", self.extent(choice.tree), choice.last.0));
        }
        let to = To::Join(choice.output);
        self.expression(choice.tree, self.ir.op(choice.head).block.0, true, to, to, false)
    }

    /// The value of a condition that one of its ways takes along to `to`.
    fn kept(&mut self, at: u32, test: NodeId, to: u32) -> Checked {
        let of = |choice: &&Choice| choice.kind == ChoiceKind::Kept && self.ir.op(choice.head).block.0 == at;
        let Some(&Choice { tree, output, .. }) = self.plan.choices.iter().find(of) else { return Ok(()) };
        let home = self.home(output);
        if home != to && !self.lands_at(home, to) {
            return Err(format!("the value kept at {at} goes to {home}"));
        }
        // The arm is the `yes` of the test, or its `no` for a way out.
        let other = To::Operand(self.extent(test) + 1);
        let turned = test != tree;
        let leaves = matches!(self.plan.ends[at as usize], End::Leave { .. });
        let (yes, no) = if turned != leaves { (To::Join(output), other) } else { (other, To::Join(output)) };
        self.expression(tree, at, false, yes, no, false)
    }

    fn first(&self, mut node: NodeId) -> u32 {
        loop {
            node = match self.plan.nodes[node.index()] {
                Node::Test(op) => return self.ir.op(op).block.0,
                Node::Value { edge, .. } => return self.ir.edges[edge.index()].source.0,
                Node::Not(a) | Node::And(a, _) | Node::Or(a, _) | Node::Select(a, _, _) => a,
            }
        }
    }

    /// The last block of an expression.
    fn extent(&self, mut node: NodeId) -> u32 {
        loop {
            node = match self.plan.nodes[node.index()] {
                Node::Test(op) => {
                    let mut last = self.ir.op(op).block.0;
                    // An operand that was constant left its jump.
                    while self.plan.ends.get(last as usize + 1) == Some(&End::Operand) && self.skips(last + 1) {
                        last += 1;
                    }
                    return last;
                }
                Node::Value { edge, .. } => return self.ir.edges[edge.index()].source.0,
                Node::Not(a) | Node::And(_, a) | Node::Or(_, a) | Node::Select(_, _, a) => a,
            }
        }
    }

    fn skips(&self, at: u32) -> bool {
        let block = &self.ir.blocks[at as usize];
        let mut ops = self.ir.ops[block.ops.range()].iter().filter(|op| op.form != Form::Dead);
        ops.next().is_some_and(|op| op.code == LOP_JUMP) && ops.next().is_none()
    }

    fn condition(&mut self, node: NodeId, start: u32, yes: To, no: To) -> Checked {
        self.expression(node, start, false, yes, no, false)
    }

    /// `first`: a choice that begins at `start` is this expression itself.
    fn expression(&mut self, node: NodeId, start: u32, first: bool, yes: To, no: To, turned: bool) -> Checked {
        match self.plan.nodes[node.index()] {
            Node::Not(a) => self.expression(a, start, first, no, yes, !turned),
            Node::And(a, b) => {
                let middle = self.extent(a) + 1;
                self.expression(a, start, first, To::Operand(middle), no, turned)?;
                self.expression(b, middle, false, yes, no, turned)
            }
            Node::Or(a, b) => {
                let middle = self.extent(a) + 1;
                self.expression(a, start, first, yes, To::Operand(middle), turned)?;
                self.expression(b, middle, false, yes, no, turned)
            }
            Node::Select(a, b, c) => {
                let (then, otherwise) = (self.extent(a) + 1, self.extent(b) + 1);
                self.expression(a, start, first, To::Operand(then), To::Operand(otherwise), false)?;
                self.expression(b, then, false, yes, no, turned)?;
                self.expression(c, otherwise, false, yes, no, turned)
            }
            Node::Test(op) => {
                let block = self.ir.op(op).block;
                if self.operand(start, first)? != block.0 {
                    return Err(format!("the operand at {start} is not that of {}", block.0));
                }
                let out = self.ir.blocks[block.index()].out;
                if out.len() != 2 || self.ir.end(block) != op {
                    return Err(format!("no test in {}", block.0));
                }
                let when = jumps_when(self.ir, op);
                for (edge, truth) in [(EdgeId(out.start), when), (EdgeId(out.start + 1), !when)] {
                    let to = if truth { yes } else { no };
                    self.outcome(op, edge, to, truth != turned)?;
                }
                Ok(())
            }
            Node::Value { value, edge } => {
                let source = self.ir.edges[edge.index()].source.0;
                if self.operand(start, first)? != source || turned {
                    return Err(format!("the value of {source} stands elsewhere"));
                }
                let known = match self.ir.value(value).kind {
                    Kind::Nil => Some(false),
                    Kind::Unknown => None,
                    Kind::Boolean => self.boolean(value),
                    _ => Some(true),
                };
                let to = match (yes, no) {
                    (To::Join(a), To::Join(b)) if a == b => a,
                    (To::Join(a), _) if known == Some(true) => a,
                    (_, To::Join(b)) if known == Some(false) => b,
                    _ => return Err(format!("the value of {source} is not tested")),
                };
                if self.home(to) != self.ir.edges[edge.index()].target.0 || self.ir.input(to, edge) != value {
                    return Err(format!("the value of {source} goes to another join"));
                }
                Ok(())
            }
        }
    }

    /// From the start of an operand over the choices in it to its end.
    fn operand(&mut self, mut at: u32, first: bool) -> Checked<u32> {
        while !first && self.choices[at as usize].known() {
            let choice = self.plan.choices[self.choices[at as usize].index()];
            self.value(choice)?;
            at = self.whole(choice)?;
        }
        Ok(at)
    }

    fn boolean(&self, value: ValueId) -> Option<bool> {
        match self.ir.word(self.ir.maker(value)?) {
            Word { code: LOP_LOADB, b, .. } => Some(b != 0),
            _ => None,
        }
    }

    fn outcome(&mut self, test: OpId, mut edge: EdgeId, to: To, truth: bool) -> Checked {
        let ir = self.ir;
        let mut target = ir.edges[edge.index()].target.0;
        let place = match to {
            To::Operand(at) | To::Label(at) | To::Return(at) => at,
            To::Join(join) => self.home(join),
        };
        // Over the jump a constant operand left.
        while target != place && self.plan.ends.get(target as usize) == Some(&End::Operand) && self.skips(target) {
            edge = EdgeId(ir.blocks[target as usize].out.start);
            target = ir.edges[edge.index()].target.0;
        }
        match to {
            To::Operand(at) if at == target => Ok(()),
            To::Label(at) => self.leads(edge, at),
            To::Return(at) if self.lands_at(target, at) => Ok(()),
            To::Join(join) if self.home(join) == target => {
                let value = ir.input(join, edge);
                let truthy = matches!(ir.op(test).code, LOP_JUMPIF | LOP_JUMPIFNOT);
                if truthy && ir.operands(test)[0] == value || !truthy && self.boolean(value) == Some(truth) {
                    Ok(())
                } else {
                    Err(format!("the test in {} hands on another value", ir.op(test).block.0))
                }
            }
            _ => Err(format!("the test in {} goes to {target}", ir.op(test).block.0)),
        }
    }
}
