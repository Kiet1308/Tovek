//! What the jumps were in the source. Luau writes blocks in the order of the
//! source and gives every loop one stretch entered at its head, so the
//! statements nest as the jumps leave them room to.
//!
//! First [`group`] finds the blocks that together compute one condition or one
//! value, by the templates the compiler has for `and`, `or` and `if then else`.
//! Then [`region`] walks the blocks once, outer statements first, and says for
//! each group where its ways lead: an arm, the next statement, out of a loop,
//! a `return`. Shape comes first; a line only chooses between two shapes the
//! bytecode allows both, and never puts a statement into a condition.
//! [`tail`] has the jumps past code, which only copies of functions make.

use super::*;
use crate::{instruction::Word, op_code::OpCode::*};

mod group;
pub(in crate::engine) mod oracle;
mod region;
mod tail;
#[cfg(test)]
mod tests;

const NONE: u32 = u32::MAX;

/// Storage that goes from function to function.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    // ---- by block
    parts: Vec<group::Part>,
    /// The first block of the largest part that ends at each.
    starts: Vec<u32>,
    /// The first block at or behind each that control reaches.
    alive: Vec<u32>,
    /// A loop begins here, or this is the step of one: no part of an expression.
    barrier: Vec<bool>,
    /// Entered as the join of the choice above it.
    joins: Vec<bool>,
    /// Some statement goes on here; if none does, every jump to it was written
    /// where it starts.
    reached: Vec<bool>,
    // ---- in order
    /// Parts for a block some way depends on what stands above it.
    others: Vec<group::Part>,
    wholes: Vec<group::Whole>,
    /// First and last block of each loop that ends with a jump back.
    back: Vec<(u32, u32)>,
    /// Beside [`Plan::loops`].
    scopes: Vec<region::Scope>,
    frames: Vec<region::Frame>,
    // ---- jumps past code
    /// The list of statements, the end of the statement in it with the exits,
    /// and where they want to go: one flag each.
    flags: Vec<(u32, u32, u32)>,
    skipped: Vec<tail::Skipped>,
    /// Where an `else` would begin that something in the arm above jumps into.
    flat: Vec<u32>,
    /// A `return` that would have been skipped: every jump to it was written where
    /// it starts.
    said: Vec<u32>,
    again: bool,
}

/// Decide [`Plan::nodes`], `choices`, `chosen`, `loops`, `tails`, `ends` and
/// `line`. [`Plan::literals`] and [`Plan::acts`] have to be there already.
pub(in crate::engine) fn flow(
    ir: &Ir<'_>,
    operands: &Operands,
    work: &mut Workspace,
    plan: &mut Plan,
    ranges: &mut Ranges,
) -> Result<(), Fault> {
    refill(&mut plan.chosen, ir.values.len(), ChoiceId::NONE);
    let count = ir.blocks.len();
    refill(&mut plan.ends, count, End::Next);
    plan.line.extend((0..count as u32).map(BlockId));
    ranges.ranges.clear();
    refill(&mut ranges.of, count, 0);
    let mut flow = Flow { ir, operands, work, plan, ranges };
    if count > 1 {
        flow.group();
    }
    flow.regions()
}

struct Flow<'x, 'a> {
    ir: &'x Ir<'a>,
    operands: &'x Operands,
    work: &'x mut Workspace,
    plan: &'x mut Plan,
    ranges: &'x mut Ranges,
}

impl Flow<'_, '_> {
    fn count(&self) -> u32 {
        self.ir.blocks.len() as u32
    }

    fn end(&self, block: u32) -> OpId {
        self.ir.end(BlockId(block))
    }

    fn target(&self, edge: EdgeId) -> u32 {
        self.ir.edges[edge.index()].target.0
    }

    fn entries(&self, block: u32) -> &[EdgeId] {
        self.ir.blocks.get(block as usize).map_or(&[], |block| &self.ir.into[block.into.range()])
    }

    /// Whether control gets to a block from `first..=last` alone. The entries
    /// stand in the order of their sources.
    fn entered_only(&self, block: u32, first: u32, last: u32) -> bool {
        let source = |edge: &EdgeId| self.ir.edges[edge.index()].source.0;
        let entries = self.entries(block);
        entries.first().is_none_or(|edge| source(edge) >= first) && entries.last().is_none_or(|edge| source(edge) <= last)
    }

    /// Whether something in `first..end` jumps to a block.
    fn entered(&self, block: u32, first: u32, end: u32) -> bool {
        let entries = self.entries(block);
        let from = entries.partition_point(|edge| self.ir.edges[edge.index()].source.0 < first);
        entries.get(from).is_some_and(|edge| self.ir.edges[edge.index()].source.0 < end)
    }

    /// Whether going on at one label is going on at the other. Two `return`s of
    /// the same registers are not: the registers can hold other variables.
    fn meets(&self, a: u32, b: u32) -> bool {
        let lands = |block| self.ir.lands(BlockId(block));
        a == b || lands(a) == lands(b) && lands(a) <= END
    }

    fn node(&mut self, node: Node) -> NodeId {
        self.plan.nodes.push(node);
        NodeId(self.plan.nodes.len() as u32 - 1)
    }

    fn not(&mut self, node: NodeId) -> NodeId {
        match self.plan.nodes[node.index()] {
            Node::Not(inner) => inner,
            _ => self.node(Node::Not(node)),
        }
    }
}

/// The truth of what it tests on which a conditional jump jumps: of the operand,
/// or of the comparison as [`Node::Test`] has it, `==`, `<` or `<=`.
pub(in crate::engine) fn jumps_when(ir: &Ir<'_>, test: OpId) -> bool {
    match ir.op(test).code {
        LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT => true,
        LOP_JUMPIFNOT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => false,
        _ => ir.word(test).aux >> 31 == 0,
    }
}
