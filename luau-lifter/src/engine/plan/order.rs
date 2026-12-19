//! Choose operand order before the forward replay walks the expression tree.
//! A greater-than comparison uses the same VM operation as a less-than
//! comparison with exchanged registers. Their evaluation order can differ.

use super::{Action, Node, NodeId, RegionPlan, Site};
use crate::engine::{ir::*, verify::fastcall};
use crate::op_code::OpCode::*;

#[derive(Clone, Copy)]
struct Before {
    /// The last statement that ran.
    statement: Option<OpId>,
    /// Whether a function made before it is a local of its own. Without line
    /// info nothing would tell its inlined copies from code written alike.
    closures: bool,
}

impl RegionPlan {
    pub fn arrange(
        &mut self,
        ir: &FunctionIr<'_>,
        evaluation: Evaluation<'_>,
        lines: &[Option<u32>],
    ) -> Result<(), Issue> {
        for (i, op) in ir.ops.iter().enumerate() {
            let code = opcode(ir.instruction(OpId(i as u32)));
            let operands = &self.inputs[op.reads.indices()];
            if matches!(
                code,
                LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE
            ) && let &[left, right] = operands
                && let (Definition::Result(a), Definition::Result(b)) =
                    (ir.value(left).definition, ir.value(right).definition)
                && b < a
                && a.index() < i
                && self.steps[a.index()].action == Action::Inline
                && (self.steps[b.index()].action == Action::Inline
                    || self.steps[b.index()].declared)
                && self.straight(ir.op(a).block, op.block)
                && self.straight(ir.op(b).block, op.block)
                && ir.op(a).effect != Effect::Pure
                && ir.op(b).effect != Effect::Pure
            {
                self.steps[i].reversed_relation = true;
            }
        }
        self.settle(ir, evaluation, lines.iter().any(Option::is_some));
        Ok(())
    }

    /// `local x = a.b; f(g(), x)` reads its first field before the call. Keep
    /// the local where placing its value at the one use would reorder two
    /// observable operations, or read a variable after its next store. The
    /// replay checks the result on its own, so an order left unsettled only
    /// refuses the plan.
    fn settle(&mut self, ir: &FunctionIr<'_>, evaluation: Evaluation<'_>, lines_known: bool) {
        let mut walk = Walk {
            ir,
            evaluation,
            stores: self.stores(ir),
            root: OpId(0),
            path: Vec::new(),
            ran: Vec::new(),
            shared: self.shared(ir),
            before: Before {
                statement: None,
                closures: lines_known,
            },
        };
        let mut at = 0;
        // Each repair turns one more operation into a statement of its own.
        while at < ir.ops.len() {
            let root = OpId(at as u32);
            if self.deferred(root) {
                at += 1;
                continue;
            }
            walk.root = root;
            walk.path.clear();
            let ran = walk.ran.len();
            let found = match self.tree(root) {
                Some(tree) => walk.tree(self, tree),
                None => walk.early(self, root),
            };
            if let Some(early) = found {
                walk.ran.truncate(ran);
                walk.ran.retain(|&done| done < 2 * early.0);
                if let Action::Choose(index) = self.steps[early.index()].action {
                    self.store(self.decisions[index as usize].output, early);
                    at = early.index();
                    walk.before.statement = None;
                    continue;
                }
                if matches!(
                    self.steps[early.index()].action,
                    Action::Inline | Action::Build(_)
                ) && ir.op(early).writes.len() == 1
                {
                    self.bind(ir.op(early), early);
                    at = early.index();
                    walk.before.statement = None;
                    continue;
                }
            }
            if self.steps[at].action == Action::Bind
                && ir.ops[at]
                    .writes
                    .indices()
                    .any(|slot| self.bindings[slot].is_some_and(|binding| walk.shares(binding)))
            {
                walk.ran.push(2 * root.0 + 1);
            }
            walk.before.statement = Some(root);
            at += 1;
        }
    }

    /// The variables closures share, in order.
    fn shared(&self, ir: &FunctionIr<'_>) -> Vec<BindingId> {
        let mut shared = Vec::new();
        for site in &ir.closures {
            let mut reads = self.inputs(ir.op(site.op)).iter();
            for capture in &ir.captures[site.captures.indices()] {
                if !matches!(capture, Capture::Parent(_))
                    && let Some(read) = reads.next()
                    && matches!(capture, Capture::Reference(_))
                {
                    shared.extend(self.bindings[read.index()]);
                }
            }
        }
        shared.sort_unstable();
        shared.dedup();
        shared
    }

    /// The last operation an expression evaluates.
    fn end(&self, ir: &FunctionIr<'_>, id: OpId) -> OpId {
        match self.steps[id.index()].action {
            Action::Choose(index) => {
                let last = self.decisions[index as usize].last;
                OpId(ir.blocks[last.index()].ops.end - 1)
            }
            Action::Build(last) => last,
            _ => id,
        }
    }

    /// (variable, operation) of each store into a variable that has several
    /// values, in that order.
    fn stores(&self, ir: &FunctionIr<'_>) -> Vec<(BindingId, OpId)> {
        let mut seen = vec![0u32; self.binding_count];
        for (binding, site) in self.sites.iter().enumerate() {
            seen[binding] = u32::from(*site == Site::Parameter);
        }
        let each = |visit: &mut dyn FnMut(BindingId, OpId)| {
            for (i, op) in ir.ops.iter().enumerate() {
                let id = OpId(i as u32);
                match self.steps[i].action {
                    Action::Bind => op
                        .writes
                        .indices()
                        .filter_map(|slot| self.bindings[slot])
                        .for_each(|binding| visit(binding, id)),
                    Action::Choose(index) => {
                        let output = self.decisions[index as usize].output;
                        if let Some(binding) = self.bindings[output.index()] {
                            visit(binding, self.end(ir, id));
                        }
                    }
                    Action::Guard { .. } | Action::Transfer { .. } => {
                        if let Some(decision) = self.kept(id)
                            && let Some(binding) = self.bindings[decision.output.index()]
                        {
                            visit(binding, id);
                        }
                    }
                    _ => {}
                }
            }
        };
        each(&mut |binding, _| seen[binding.index()] += 1);
        if seen.iter().all(|&stores| stores <= 1) {
            return Vec::new();
        }
        let mut stores = Vec::new();
        each(&mut |binding, id| {
            if seen[binding.index()] > 1 {
                stores.push((binding, id));
            }
        });
        stores.sort_unstable();
        stores
    }
}

/// The order in which one statement evaluates its operations.
struct Walk<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    evaluation: Evaluation<'a>,
    stores: Vec<(BindingId, OpId)>,
    root: OpId,
    /// The expressions around the current one, outermost first.
    path: Vec<OpId>,
    /// Every ordered operation so far, as twice its number and one, or twice
    /// the number of the one that read a variable a closure shares. A repair
    /// forgets the ones after it.
    ran: Vec<u32>,
    shared: Vec<BindingId>,
    before: Before,
}

impl Walk<'_, '_> {
    /// The operation that takes a value out of its register.
    fn taken(&self, value: ValueId, mut raw: ValueId, mut reader: OpId) -> OpId {
        while raw != value
            && let Definition::Result(copy) = self.ir.value(raw).definition
            && let &[source] = self.ir.operands(copy)
        {
            reader = copy;
            raw = source;
        }
        reader
    }

    fn shares(&self, binding: BindingId) -> bool {
        self.shared.binary_search(&binding).is_ok()
    }

    /// Note an ordered event, or find the expression to keep above a later one.
    fn order(&mut self, plan: &RegionPlan, at: u32) -> Result<(), Option<OpId>> {
        // One that ran in a statement before this, or in this one.
        let next = self.ran.partition_point(|&done| done <= at);
        if let Some(&later) = self.ran.get(next) {
            return Err(self.around(plan, OpId(later / 2)));
        }
        if self.ran.last() != Some(&at) {
            self.ran.push(at);
        }
        Ok(())
    }

    /// The largest expression around the current one that ended before `later`.
    fn around(&self, plan: &RegionPlan, later: OpId) -> Option<OpId> {
        self.path
            .iter()
            .copied()
            .find(|&id| id != self.root && plan.end(self.ir, id) < later)
    }

    fn tree(&mut self, plan: &RegionPlan, node: NodeId) -> Option<OpId> {
        match plan.nodes[node.index()] {
            Node::Test(id) => self.early(plan, id),
            Node::Not(a) => self.tree(plan, a),
            Node::And(a, b) | Node::Or(a, b) => {
                self.tree(plan, a).or_else(|| self.tree(plan, b))
            }
            Node::Select(a, b, c) => self
                .tree(plan, a)
                .or_else(|| self.tree(plan, b))
                .or_else(|| self.tree(plan, c)),
            Node::Value { value, .. } => self.read(plan, value),
        }
    }

    fn read(&mut self, plan: &RegionPlan, value: ValueId) -> Option<OpId> {
        if plan.bindings[value.index()].is_some() {
            return None;
        }
        match self.ir.value(value).definition {
            Definition::Result(source)
                if matches!(
                    plan.steps[source.index()].action,
                    Action::Inline | Action::Build(_)
                ) =>
            {
                self.early(plan, source)
            }
            Definition::Join { .. } => {
                let decision = plan.decision(value)?;
                self.path.push(decision.head);
                let found = self.tree(plan, decision.tree);
                if found.is_none() {
                    self.path.pop();
                }
                found
            }
            _ => None,
        }
    }

    fn operand(
        &mut self,
        plan: &RegionPlan,
        id: OpId,
        input: ValueId,
        raw: ValueId,
        copied: bool,
    ) -> Option<OpId> {
        let Some(binding) = plan.bindings[input.index()] else {
            return self.read(plan, input);
        };
        // The variable has its next value by the time this runs.
        let next = self
            .stores
            .partition_point(|&store| store <= (binding, id));
        if id < self.root
            && let Some(&(stored, later)) = self.stores.get(next)
            && stored == binding
            && later < self.root
        {
            return self.around(plan, later);
        }
        if copied && self.shares(binding) {
            let taken = self.taken(input, raw, id);
            if let Err(found) = self.order(plan, 2 * taken.0) {
                return found;
            }
        }
        None
    }

    /// The first operation the statement at `root` would evaluate after a
    /// later one: the largest expression around it that ended before that one.
    fn early(&mut self, plan: &RegionPlan, id: OpId) -> Option<OpId> {
        if self.path.len() > 48 {
            return None;
        }
        self.path.push(id);
        let ir = self.ir;
        let op = ir.op(id);
        let step = plan.steps[id.index()];
        let reads = op.reads.indices();
        let reads = match step.action {
            Action::For { packed: true, .. } => {
                if let Some(found) = self.early(plan, OpId(id.0 - 1)) {
                    return Some(found);
                }
                reads.end..reads.end
            }
            Action::Field => reads.start + 1..reads.end,
            // A closure reads no value of what it shares.
            _ if op.closure.is_some() => reads.end..reads.end,
            _ => reads,
        };
        // See the replay's `late`.
        let late = !reads.is_empty()
            && step.fastcall.is_some_and(|marker| fastcall::known(ir.instruction(marker)));
        let split = reads.start + usize::from(late || step.reversed_relation);
        let copied = |index: usize| ir.copies_operand(id, index - op.reads.start as usize);
        // `AND` and `OR` take a value the source had in a local: written in
        // its place, it would run only where the left side asks for it.
        let lazy = matches!(opcode(ir.instruction(id)), LOP_AND | LOP_OR).then_some(reads.start + 1);
        for index in split..reads.end {
            let ran = self.ran.len();
            if let Some(found) = self.operand(plan, id, plan.inputs[index], ir.reads[index], copied(index)) {
                return Some(found);
            }
            if lazy == Some(index)
                && plan.bindings[plan.inputs[index].index()].is_none()
                && self.ran[ran..].iter().any(|&at| at % 2 == 1 && ir.op(OpId(at / 2)).effect.acts())
            {
                return match ir.value(plan.inputs[index]).definition {
                    Definition::Result(source) => Some(source),
                    _ => plan.decision(plan.inputs[index]).map(|decision| decision.head),
                };
            }
        }
        if let Some(tail) = step.tail
            && let Some(found) = self.early(plan, ir.packs[tail.index()].producer)
        {
            return Some(found);
        }
        for index in reads.start..split {
            if let Some(found) = self.operand(plan, id, plan.inputs[index], ir.reads[index], copied(index)) {
                return Some(found);
            }
        }
        // A variable in its register is read once the other operands are there.
        if !self.shared.is_empty() {
            for index in reads {
                if !copied(index)
                    && let input = plan.inputs[index]
                    && plan.bindings[input.index()].is_some_and(|binding| self.shares(binding))
                    && let taken = self.taken(input, ir.reads[index], id)
                    && let Err(found) = self.order(plan, 2 * taken.0)
                {
                    return found;
                }
            }
        }
        // Made before another statement ran: no operand of this one, although
        // nothing could tell when it was made.
        if op.effect == Effect::Allocate
            && (op.closure.is_none() || self.before.closures)
            && let Some(statement) = self.before.statement.filter(|&statement| statement > id)
        {
            return self.around(plan, statement);
        }
        if self.evaluation.ordered(op.effect) {
            if let Err(found) = self.order(plan, 2 * id.0 + 1) {
                return found;
            }
        }
        if let Action::Build(last) = step.action {
            for field in (id.0 + 1..=last.0).map(OpId) {
                if plan.steps[field.index()].action == Action::Field
                    && plan.receivers[field.index()] == Some(id)
                    && let Some(found) = self.early(plan, field)
                {
                    return Some(found);
                }
            }
        }
        self.path.pop();
        None
    }
}
