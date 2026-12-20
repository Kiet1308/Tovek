//! Evaluate the tree of a decision against the graph. Each test owns both of
//! its edges: an operand is entered by exactly the edges that make the source
//! evaluate it, and every edge that leaves carries what the source has there.

use super::super::{
    ir::*,
    plan::{Action, Decision, DecisionKind, Node, NodeId, RegionPlan, flow},
};
use crate::{instruction::Instruction, op_code::OpCode::*};

#[derive(Clone, Copy, Debug)]
enum Outcome {
    Tested(OpId, bool),
    Boolean(bool),
    Value(ValueId),
}

#[derive(Default)]
pub(super) struct Paths {
    yes: Vec<(EdgeId, Outcome)>,
    no: Vec<(EdgeId, Outcome)>,
    done: Vec<(EdgeId, Outcome)>,
    /// The last block of the group.
    pub last: usize,
}

fn unsafe_tree(pc: Pc) -> Issue {
    pc.issue(Refusal::Unsafe("decision_tree"))
}

/// The one target of a set of edges.
fn target(ir: &FunctionIr<'_>, edges: &[(EdgeId, Outcome)]) -> Option<BlockId> {
    let (&(first, _), rest) = edges.split_first()?;
    let target = ir.edges[first.index()].target;
    rest.iter()
        .all(|(edge, _)| ir.edges[edge.index()].target == target)
        .then_some(target)
}

impl Paths {
    /// Where a condition leads when it holds and when it does not.
    pub fn targets(&self, ir: &FunctionIr<'_>, pc: Pc) -> Result<(BlockId, BlockId), Issue> {
        if !self.done.is_empty() {
            return Err(unsafe_tree(pc));
        }
        match (target(ir, &self.yes), target(ir, &self.no)) {
            (Some(yes), Some(no)) if yes != no => Ok((yes, no)),
            _ => Err(unsafe_tree(pc)),
        }
    }

    /// Where control goes on whatever a condition gives.
    pub fn meet(&self, ir: &FunctionIr<'_>) -> Option<BlockId> {
        let (yes, no) = (target(ir, &self.yes)?, target(ir, &self.no)?);
        (self.done.is_empty() && yes == no).then_some(yes)
    }
}

/// The first operation a tree tests.
fn first(plan: &RegionPlan, mut node: NodeId) -> Option<OpId> {
    for _ in 0..=plan.nodes.len() {
        node = match *plan.nodes.get(node.index())? {
            Node::Test(id) => return Some(id),
            Node::Value { .. } => return None,
            Node::Not(a) | Node::And(a, _) | Node::Or(a, _) | Node::Select(a, ..) => a,
        };
    }
    None
}

/// A value the block goes on after may itself take several blocks.
fn advance(ir: &FunctionIr<'_>, plan: &RegionPlan, mut at: usize, block: usize) -> bool {
    while at < block {
        let last = ir.blocks[at].ops.end as usize - 1;
        let Action::Choose(index) = plan.steps[last].action else {
            return false;
        };
        match plan.decisions.get(index as usize) {
            Some(decision) if decision.kind == DecisionKind::Whole && decision.last.index() >= at => {
                at = decision.last.index() + 1;
            }
            _ => return false,
        }
    }
    at == block
}

pub(super) fn follow(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    node: NodeId,
    at: usize,
    depth: u8,
) -> Result<Paths, Issue> {
    let pc = ir.ops[ir.blocks[at].ops.start as usize].pc;
    let bad = || unsafe_tree(pc);
    if depth > 48 {
        return Err(pc.issue(Refusal::Budget("decision_depth")));
    }
    let part = |node, at: BlockId| follow(ir, plan, node, at.index(), depth + 1);
    // The operand runs if and only if one of these edges is taken.
    let entered = |edges: &[(EdgeId, Outcome)]| {
        let block = target(ir, edges).ok_or_else(bad)?;
        let incoming = &ir.blocks[block.index()].incoming;
        if block.index() <= at
            || incoming.len() != edges.len()
            || !edges.iter().all(|(edge, _)| incoming.contains(edge))
        {
            return Err(bad());
        }
        Ok(block)
    };
    match *plan.nodes.get(node.index()).ok_or_else(bad)? {
        Node::Test(id) => {
            let op = ir.ops.get(id.index()).ok_or_else(bad)?;
            let block = op.block.index();
            let last = OpId(ir.blocks[block].ops.end - 1);
            let when_false = flow::falls_when_false(ir.instruction(id)).ok_or_else(bad)?;
            if id != last || !matches!(op.form, Form::Plain) || !advance(ir, plan, at, block) {
                return Err(bad());
            }
            let outgoing = ir.blocks[block].outgoing;
            let [taken, fall] = ir.successors(op.block) else {
                return Err(bad());
            };
            if taken.kind != EdgeKind::Taken || fall.kind != EdgeKind::Fallthrough {
                return Err(bad());
            }
            let (taken, fall) = (EdgeId(outgoing.start), EdgeId(outgoing.start + 1));
            let (yes, no) = if when_false {
                (taken, fall)
            } else {
                (fall, taken)
            };
            Ok(Paths {
                yes: vec![(yes, Outcome::Tested(id, true))],
                no: vec![(no, Outcome::Tested(id, false))],
                done: Vec::new(),
                last: block,
            })
        }
        Node::Value { value, edge } => {
            let source = ir.edges.get(edge.index()).ok_or_else(bad)?.source;
            if ir.blocks[source.index()].outgoing != Span::between(edge.index(), edge.index() + 1)
                || !advance(ir, plan, at, source.index())
            {
                return Err(bad());
            }
            Ok(Paths {
                done: vec![(edge, Outcome::Value(value))],
                last: source.index(),
                ..Paths::default()
            })
        }
        Node::Not(a) => {
            let Paths {
                yes, no, done, last,
            } = follow(ir, plan, a, at, depth + 1)?;
            if !done.is_empty() {
                return Err(bad());
            }
            let turn = |edges: Vec<(EdgeId, Outcome)>, truth| {
                edges
                    .into_iter()
                    .map(|(edge, _)| (edge, Outcome::Boolean(truth)))
                    .collect()
            };
            Ok(Paths {
                yes: turn(no, true),
                no: turn(yes, false),
                done,
                last,
            })
        }
        Node::And(a, b) => {
            let left = follow(ir, plan, a, at, depth + 1)?;
            if !left.done.is_empty() {
                return Err(bad());
            }
            let mut right = part(b, entered(&left.yes)?)?;
            right.no.extend(left.no);
            Ok(right)
        }
        Node::Or(a, b) => {
            let left = follow(ir, plan, a, at, depth + 1)?;
            if !left.done.is_empty() {
                return Err(bad());
            }
            let mut right = part(b, entered(&left.no)?)?;
            right.yes.extend(left.yes);
            Ok(right)
        }
        Node::Select(a, b, c) => {
            let test = follow(ir, plan, a, at, depth + 1)?;
            if !test.done.is_empty() {
                return Err(bad());
            }
            let then = part(b, entered(&test.yes)?)?;
            let mut other = part(c, entered(&test.no)?)?;
            other.yes.extend(then.yes);
            other.no.extend(then.no);
            other.done.extend(then.done);
            other.last = other.last.max(then.last);
            Ok(other)
        }
    }
}

/// A decision hands the join exactly the value its expression has on every
/// edge it leaves by. `spent` counts the joined values that need no
/// definition of their own.
pub(super) fn check(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    decision: &Decision,
    sources: &[ValueId],
    spent: &mut [u32],
) -> Result<(), Issue> {
    let head = ir.ops.get(decision.head.index()).ok_or_else(|| unsafe_tree(Pc(0)))?;
    let bad = || unsafe_tree(head.pc);
    let Some(&Value {
        definition: Definition::Join { block, inputs },
        ..
    }) = ir.values.get(decision.output.index())
    else {
        return Err(bad());
    };
    if first(plan, decision.tree) != Some(decision.head) {
        return Err(bad());
    }
    let paths = follow(ir, plan, decision.tree, head.block.index(), 0)?;
    let leaving: Vec<_> = paths.yes.iter().chain(&paths.no).chain(&paths.done).collect();
    if paths.last != decision.last.index()
        || (decision.kind == DecisionKind::Whole)
            != (leaving.len() == ir.blocks[block.index()].incoming.len()
                && block.index() == paths.last + 1)
        || decision.kind != DecisionKind::Whole && plan.bindings[decision.output.index()].is_none()
    {
        return Err(bad());
    }
    if decision.kind == DecisionKind::Kept {
        // One outcome goes to the join with the value. The guard there tests
        // the same tree, so the other finds it stored and reads it no more.
        let tested = match plan.tree(decision.head).map(|node| plan.nodes[node.index()]) {
            Some(Node::Not(inner)) => inner == decision.tree,
            _ => false,
        } || plan.tree(decision.head) == Some(decision.tree);
        let joins = |edges: &[(EdgeId, Outcome)]| target(ir, edges) == Some(block);
        if !tested || !paths.done.is_empty() || joins(&paths.yes) == joins(&paths.no) {
            return Err(bad());
        }
    }
    for &&(edge, outcome) in &leaving {
        if decision.kind == DecisionKind::Kept && ir.edges[edge.index()].target != block {
            continue;
        }
        let input = ir.incoming[inputs.indices()]
            .iter()
            .find(|input| input.edge == edge)
            .ok_or_else(bad)?;
        let carried = match outcome {
            Outcome::Value(value) => {
                if sources[input.value.index()] != value {
                    return Err(bad());
                }
                continue;
            }
            Outcome::Boolean(truth) => flow::loaded_boolean(ir, input.value) == Some(truth),
            Outcome::Tested(id, truth) => {
                if matches!(opcode(ir.instruction(id)), LOP_JUMPIF | LOP_JUMPIFNOT) {
                    ir.operands(id) == [input.value]
                } else {
                    flow::loaded_boolean(ir, input.value) == Some(truth)
                }
            }
        };
        if !carried {
            return Err(bad());
        }
        spent[input.value.index()] += 1;
    }
    Ok(())
}

/// Rebuild the boolean loaded on each edge. The front end has already
/// checked that neither load has an external entry.
pub(super) fn comparison(ir: &FunctionIr<'_>, id: OpId, test: Comparison) -> Result<(), Issue> {
    let op = ir.op(id);
    let bad = || op.pc.issue(Refusal::Unsafe("comparison_result"));
    let pc = op.pc.index();
    let negate = flow::falls_when_false(ir.instruction(id)).ok_or_else(bad)?;
    let Instruction::AD { d, .. } = ir.instruction(id) else {
        return Err(bad());
    };
    if op.end.index() != pc + 4
        || (pc + 1).checked_add_signed(d as isize) != Some(pc + 3)
        || op.writes.len() != 1
        || ir.values[op.writes.start as usize].reg != test.result
    {
        return Err(bad());
    }
    for (at, jump_taken) in [(pc + 2, false), (pc + 3, true)] {
        let Instruction::BC {
            op_code: LOP_LOADB,
            a,
            b,
            c,
            ..
        } = ir.code[at]
        else {
            return Err(bad());
        };
        let condition = jump_taken == negate;
        if ir.by_pc[at] != id
            || Reg(a) != test.result
            || at + 1 + usize::from(c) != op.end.index()
            || b != u8::from(condition != test.negate)
        {
            return Err(bad());
        }
    }
    Ok(())
}
