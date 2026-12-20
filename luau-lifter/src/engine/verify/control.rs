//! Reconstruct edges from lexical intervals independently of the planner.
//! Each non-empty interval is entered through its first block. Its last
//! statement must return or transfer to its prescribed continuation.
//! This makes the simple lexical scope test valid even with nested joins.

use super::super::{
    ir::*,
    plan::{Action, DecisionKind, Loop, LoopKind, NodeId, RegionPlan, Site, Transfer, flow},
};
use super::decisions::{self, Paths};
use crate::{instruction::Instruction, op_code::OpCode::*};

pub(super) struct Scopes {
    /// The end of the innermost interval around each block.
    end: Vec<u32>,
    /// The end of the interval each loop stands in.
    around: Vec<u32>,
    /// Blocks that only compute operands of a jump above or below them.
    within: Vec<bool>,
    /// The block whose straight line each block continues.
    home: Vec<u32>,
}

impl Scopes {
    pub(super) fn visible(&self, definition: BlockId, usage: BlockId) -> bool {
        definition == usage
            || (definition < usage && usage.0 < self.end[definition.index()])
    }

    /// A single block has no table.
    pub(super) fn within(&self, block: BlockId) -> bool {
        self.within.get(block.index()).copied().unwrap_or(false)
    }

    pub(super) fn straight(&self, a: BlockId, b: BlockId) -> bool {
        a == b || self.home[a.index()] == self.home[b.index()]
    }

    /// Luau allows 200 locals in scope at a time, and each takes one of the
    /// registers the expressions around it need as well.
    pub(super) fn check_pressure(
        &self,
        ir: &FunctionIr<'_>,
        plan: &RegionPlan,
    ) -> Result<(), Issue> {
        const LOCALS: i32 = 160;
        if plan.binding_count <= LOCALS as usize {
            return Ok(());
        }
        let size = ir.blocks.len();
        let mut change = vec![0i32; size + 1];
        for &site in &plan.sites {
            let (from, to) = match site {
                Site::Parameter => (0, size),
                Site::Loop(index) => (
                    plan.loops[index as usize].head.index(),
                    self.around[index as usize] as usize,
                ),
                Site::At(id) | Site::Before(id) => {
                    let block = ir.op(id).block.index();
                    let end = match plan.steps[id.index()].action {
                        Action::For { step, .. } if matches!(site, Site::At(_)) => step.index(),
                        _ => self.end.get(block).map_or(size, |&end| end as usize),
                    };
                    (block, end)
                }
            };
            change[from] += 1;
            change[to.max(from + 1)] -= 1;
        }
        let mut live = 0;
        for change in change {
            live += change;
            if live > LOCALS {
                return Err(Pc(0).issue(Refusal::Budget("bindings")));
            }
        }
        Ok(())
    }

    /// Whether a declaration reaches an operation.
    pub(super) fn declares(
        &self,
        ir: &FunctionIr<'_>,
        plan: &RegionPlan,
        site: Site,
        id: OpId,
    ) -> bool {
        let block = ir.op(id).block;
        match site {
            Site::Parameter => true,
            Site::At(op) => {
                let from = ir.op(op);
                if let Action::For { step, .. } = plan.steps[op.index()].action {
                    return from.block < block && block < step;
                }
                op <= id && self.visible(from.block, block)
            }
            Site::Before(op) => {
                let from = ir.op(op).block;
                from < block && self.visible(from, block)
            }
            Site::Loop(index) => {
                plan.loops[index as usize].head <= block && block.0 < self.around[index as usize]
            }
        }
    }
}

pub(super) fn check(ir: &FunctionIr<'_>, plan: &RegionPlan) -> Result<Scopes, Issue> {
    let size = ir.blocks.len();
    if size == 1 {
        let last = ir.blocks[0].ops.end as usize - 1;
        if plan.steps[last].action != Action::Return
            || !ir.edges.is_empty()
            || !plan.loops.is_empty()
            || !plan.decisions.is_empty()
        {
            return Err(ir.ops[last].pc.issue(Refusal::Unsafe("function_exit")));
        }
        return Ok(Scopes {
            end: Vec::new(),
            around: Vec::new(),
            within: Vec::new(),
            home: Vec::new(),
        });
    }
    let mut check = Check {
        ir,
        plan,
        scopes: Scopes {
            end: vec![0; size],
            around: vec![0; plan.loops.len()],
            within: vec![false; size],
            home: (0..size as u32).collect(),
        },
        opened: 0,
        decided: 0,
    };
    let first = ir.first_block();
    if first != 0 {
        if !matches!(ir.successors(BlockId(0)),[edge] if edge.kind==EdgeKind::Next && edge.target==BlockId(1))
        {
            return Err(Pc(0).issue(Refusal::Unsafe("initial_edge")));
        }
        check.scopes.end[0] = size as u32;
    }
    check.range(first, size, size, 0, None)?;
    if check.opened != plan.loops.len() || check.decided != plan.decisions.len() {
        return Err(Pc(0).issue(Refusal::Unsafe("unopened_region")));
    }
    Ok(check.scopes)
}

#[derive(Clone, Copy)]
struct Owner {
    exit: usize,
    again: Option<usize>,
    /// The end of the body of a `repeat` loop and its back edge.
    until: Option<usize>,
}

struct Check<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
    scopes: Scopes,
    opened: usize,
    decided: usize,
}

impl Check<'_, '_> {
    /// Where control goes on at `at`, in an interval that falls off to `exit`.
    fn place(&self, at: usize, end: usize, exit: usize) -> usize {
        (at..end)
            .find(|&block| !self.ir.unreachable(BlockId(block as u32)))
            .unwrap_or(exit)
    }

    /// Only code nothing reaches follows in the interval.
    fn ends(&self, block: usize, end: usize) -> bool {
        (block + 1..end).all(|block| self.ir.unreachable(BlockId(block as u32)))
    }

    fn same(&self, a: usize, b: usize) -> bool {
        a == b || flow::landing(self.ir, a) == flow::landing(self.ir, b)
    }

    /// The blocks after the first only serve the condition.
    fn condition(
        &mut self,
        test: NodeId,
        block: usize,
        end: usize,
    ) -> Result<(Paths, usize, usize), Issue> {
        let last = self.ir.blocks[block].ops.end as usize - 1;
        let pc = self.ir.ops[last].pc;
        // The value of the condition itself, stored before the jump.
        if self.plan.kept(OpId(last as u32)).is_some() {
            if self.plan.decisions[self.decided].head.index() != last {
                return Err(pc.issue(Refusal::Unsafe("decision_owner")));
            }
            self.decided += 1;
        }
        let paths = decisions::follow(self.ir, self.plan, test, block, 0)?;
        // Only an `if` with nothing in it goes on at one place.
        let (yes, no) = match self.plan.steps[last].action {
            Action::Guard { arm, split, after, .. } if arm == split && split == after => {
                paths.meet(self.ir).map(|block| (block, block)).ok_or_else(|| pc.issue(Refusal::Unsafe("decision_tree")))?
            }
            _ => paths.targets(self.ir, pc)?,
        };
        self.group(block, paths.last, end, pc)?;
        Ok((paths, yes.index(), no.index()))
    }

    fn group(&mut self, first: usize, last: usize, end: usize, pc: Pc) -> Result<(), Issue> {
        if last >= end {
            return Err(pc.issue(Refusal::Unsafe("decision_range")));
        }
        for block in first + 1..=last {
            self.scopes.within[block] = true;
            self.scopes.end[block] = block as u32 + 1;
        }
        // Values inside a group can take several blocks of their own.
        for (index, decision) in self.plan.decisions.iter().enumerate().skip(self.decided) {
            let head = self.ir.op(decision.head).block.index();
            if head <= first || head > last {
                break;
            }
            self.decided = index + 1;
            self.joined(index, head)?;
        }
        Ok(())
    }

    /// The straight line goes on where a whole decision joins.
    fn joined(&mut self, index: usize, block: usize) -> Result<(), Issue> {
        let decision = &self.plan.decisions[index];
        let last = self.ir.op(decision.head);
        if self.plan.steps[decision.head.index()].action != Action::Choose(index as u32)
            || last.block.index() != block
            || OpId(self.ir.blocks[block].ops.end - 1) != decision.head
        {
            return Err(last.pc.issue(Refusal::Unsafe("decision_owner")));
        }
        if decision.kind == DecisionKind::Whole {
            self.scopes.home[decision.last.index() + 1] = self.scopes.home[block];
        }
        Ok(())
    }

    fn range(
        &mut self,
        mut block: usize,
        end: usize,
        exit: usize,
        depth: u8,
        owner: Option<Owner>,
    ) -> Result<(), Issue> {
        if depth > 48 {
            return Err(Pc(0).issue(Refusal::Budget("arm_depth")));
        }
        while block < end {
            if let Some(&around) = self.plan.loops.get(self.opened)
                && around.head.index() == block
            {
                block = self.looping(around, end, exit, depth)?;
                continue;
            }
            if self.ir.unreachable(BlockId(block as u32)) {
                block += 1;
                continue;
            }
            self.scopes.end[block] = end as u32;
            let last = OpId(self.ir.blocks[block].ops.end - 1);
            let pc = self.ir.op(last).pc;
            let bad = || pc.issue(Refusal::Unsupported("branch_topology"));
            let edges = self.ir.successors(BlockId(block as u32));
            let action = self.plan.steps[last.index()].action;
            match action {
                Action::Choose(index) => {
                    let decision = *self.plan.decisions.get(index as usize).ok_or_else(bad)?;
                    if index as usize != self.decided || decision.head != last {
                        return Err(pc.issue(Refusal::Unsafe("decision_owner")));
                    }
                    self.decided += 1;
                    self.group(block, decision.last.index(), end, pc)?;
                    self.joined(index as usize, block)?;
                    let after = decision.last.index() + 1;
                    let Definition::Join { block: join, .. } =
                        self.ir.value(decision.output).definition
                    else {
                        return Err(bad());
                    };
                    let natural = self.place(after, end, exit);
                    if match decision.kind {
                        DecisionKind::Whole => after == end,
                        DecisionKind::Partial => !self.same(join.index(), natural),
                        DecisionKind::Kept => true,
                    }
                    {
                        return Err(bad());
                    }
                    block = after;
                    continue;
                }
                Action::For { step, packed } => {
                    if step.index() <= block
                        || step.index() >= end
                        || (step.index() + 1 == end && !self.same(end, exit))
                    {
                        return Err(bad());
                    }
                    super::loops::check(self.ir, self.plan, last, step, packed)?;
                    let done = self.place(step.index() + 1, end, exit);
                    // Without a trip the loop is left here.
                    if !matches!(edges, [skip, _] if self.same(skip.target.index(), done)) {
                        return Err(bad());
                    }
                    let owner = Owner {
                        exit: done,
                        again: (self.ir.blocks[step.index()].ops.len() == 1)
                            .then_some(step.index()),
                        until: None,
                    };
                    self.scopes.end[step.index()] = step.0 + 1;
                    self.range(block + 1, step.index(), step.index(), depth + 1, Some(owner))?;
                    block = step.index() + 1;
                    continue;
                }
                Action::Guard {
                    test,
                    arm,
                    split,
                    after,
                } => {
                    let (paths, yes, no) = self.condition(test, block, end)?;
                    let (arm, split, after) = (arm.index(), split.index(), after.index());
                    // Both ways go on behind an `if` with nothing in it.
                    let empty = arm == split && split == after && no == arm;
                    if arm != paths.last + 1
                        || yes != arm
                        || !((arm < split || empty) && split <= after && after <= end)
                    {
                        return Err(bad());
                    }
                    let next = self.place(after, end, exit);
                    if after == split && !self.same(no, next) || after != split && no != split {
                        return Err(bad());
                    }
                    self.range(arm, split, next, depth + 1, owner)?;
                    self.range(split, after, next, depth + 1, owner)?;
                    block = after;
                    continue;
                }
                Action::Transfer { kind, test } => {
                    let owner = owner.ok_or_else(bad)?;
                    let dest = match kind {
                        Transfer::Break => owner.exit,
                        Transfer::Continue => owner.again.ok_or_else(bad)?,
                    };
                    if let Some(test) = test {
                        let (paths, yes, no) = self.condition(test, block, end)?;
                        if !self.same(yes, dest)
                            || no != paths.last + 1
                            || no == end && !self.same(no, exit)
                        {
                            return Err(pc.issue(Refusal::Unsafe("loop_exit_edge")));
                        }
                        block = no;
                    } else {
                        if !matches!(edges, [jump] if jump.kind == EdgeKind::Jump
                            && self.same(jump.target.index(), dest)
                            && self.ends(block, end))
                        {
                            return Err(pc.issue(Refusal::Unsafe("loop_exit_edge")));
                        }
                        block += 1;
                    }
                    continue;
                }
                Action::Until(test) => {
                    let owner = owner.ok_or_else(bad)?;
                    let latch = owner.until.ok_or_else(bad)?;
                    let (paths, yes, no) = self.condition(test, block, end)?;
                    if !self.same(yes, owner.exit)
                        || no != latch
                        || paths.last + 1 != latch
                        || latch + 1 != end
                    {
                        return Err(pc.issue(Refusal::Unsafe("loop_exit_edge")));
                    }
                    block = latch;
                    continue;
                }
                Action::Header(_) => return Err(bad()),
                _ => {}
            }
            let ends = self.ends(block, end);
            let next = self.place(block + 1, end, exit);
            match (action, edges) {
                (Action::Back, [edge])
                    if edge.kind == EdgeKind::Jump
                        && ends
                        && edge.target.index() == exit
                        && exit <= block => {}
                (Action::Back, _) => return Err(bad()),
                (Action::Return, []) if ends => {}
                (Action::ImplicitReturn, []) if ends => {
                    let empty = |id| {
                        matches!(
                            self.ir.instruction(id),
                            Instruction::BC {
                                op_code: LOP_RETURN,
                                b: 1,
                                ..
                            }
                        )
                    };
                    let terminal =
                        exit == self.ir.blocks.len()
                            || self.ir.blocks.get(exit).is_some_and(|next| {
                                next.ops.len() == 1 && empty(OpId(next.ops.start))
                            });
                    if !terminal || !empty(last) {
                        return Err(pc.issue(Refusal::Unsafe("discarded_arm_results")));
                    }
                }
                (_, [edge])
                    if matches!(edge.kind, EdgeKind::Next | EdgeKind::Jump)
                        && edge.target.index() > block
                        && self.same(edge.target.index(), next) => {}
                _ => return Err(bad()),
            }
            block += 1;
        }
        Ok(())
    }

    /// A back edge leaves the last block for the first. Nothing else enters
    /// the body from below, and only a break or a failed condition leaves it.
    fn looping(
        &mut self,
        around: Loop,
        end: usize,
        exit: usize,
        depth: u8,
    ) -> Result<usize, Issue> {
        let (head, latch) = (around.head.index(), around.latch.index());
        let pc = self.ir.ops[self.ir.blocks[head].ops.start as usize].pc;
        let bad = || pc.issue(Refusal::Unsupported("loop_protocol"));
        let done = latch + 1;
        if latch < head || done > end {
            return Err(bad());
        }
        self.scopes.around[self.opened] = end as u32;
        self.opened += 1;
        let jump = OpId(self.ir.blocks[latch].ops.end - 1);
        if self.plan.steps[jump.index()].action != Action::Back {
            return Err(bad());
        }
        let alone = self.ir.blocks[latch].ops.len() == 1;
        let left = self.place(done, end, exit);
        let mut owner = Owner {
            exit: left,
            again: alone.then_some(latch),
            until: None,
        };
        let body = match around.kind {
            LoopKind::Forever => head,
            LoopKind::Repeat => {
                if !alone {
                    return Err(bad());
                }
                owner.until = Some(latch);
                head
            }
            LoopKind::While { body } => {
                let last = self.ir.blocks[head].ops.end as usize - 1;
                // A value of several blocks may stand before the first test.
                let mut at = head;
                let mut test = last;
                while let Action::Choose(index) = self.plan.steps[test].action
                    && let Some(decision) = self.plan.decisions.get(index as usize)
                    && decision.kind == DecisionKind::Whole
                    && decision.last.index() < latch
                {
                    if index as usize != self.decided {
                        return Err(bad());
                    }
                    self.decided += 1;
                    self.group(at, decision.last.index(), end, pc)?;
                    self.joined(index as usize, at)?;
                    self.scopes.within[at] = true;
                    self.scopes.end[at] = at as u32 + 1;
                    at = decision.last.index() + 1;
                    test = self.ir.blocks[at].ops.end as usize - 1;
                }
                let Action::Header(tree) = self.plan.steps[test].action else {
                    return Err(bad());
                };
                let (paths, yes, no) = self.condition(tree, at, end)?;
                if yes != body.index()
                    || body.index() != paths.last + 1
                    || body.index() > latch
                    || !self.same(no, left)
                {
                    return Err(bad());
                }
                // The whole header runs again before every trip.
                self.scopes.within[at] = true;
                self.scopes.end[at] = at as u32 + 1;
                body.index()
            }
        };
        self.range(body, done, head, depth + 1, Some(owner))?;
        if matches!(around.kind, LoopKind::Repeat)
            && !(head..latch).any(|block| {
                matches!(
                    self.plan.steps[self.ir.blocks[block].ops.end as usize - 1].action,
                    Action::Until(_)
                ) && self.scopes.end[block] == done as u32
            })
        {
            return Err(bad());
        }
        Ok(done)
    }
}
