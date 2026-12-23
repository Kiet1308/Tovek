//! Iterative proof and assembly of a flat chain of tests in a loop.
//! Every true arm and the final false edge go straight to the same header.
//! No predecessor outside the chain may enter one of the private blocks.

use super::{Builder, LoopContext, PathResult, block_has_rewritten_closure, is_linear_statement};
use ast::{Block, If, Statement};
use petgraph::{stable_graph::NodeIndex, visit::EdgeRef};

const MIN_TESTS: usize = 8;

impl Builder<'_> {
    pub(super) fn loop_chain(
        &mut self,
        source: NodeIndex,
        context: &LoopContext<'_>,
        stop: Option<NodeIndex>,
    ) -> Option<PathResult> {
        let header = context.info.header;
        if header == NodeIndex::end()
            || context.info.nodes.len() < MIN_TESTS * 2
            || stop.is_some_and(|end| end != header)
            || context.exit_dispatch.is_some()
        {
            return None;
        }
        let function = self.function;
        let private = |node: NodeIndex, parent: NodeIndex| {
            node != source
                && node != header
                && !self.visited.contains(&node)
                && context.info.nodes.contains(&node)
                && function.predecessor_blocks(node).eq([parent])
        };
        let mut current = source;
        let mut plan = Vec::new();
        loop {
            // A long, almost matching suffix must not be scanned again at
            // each subsequent false arm without consuming traversal fuel.
            self.steps_left = self.steps_left.checked_sub(1)?;
            let test = function.block(current)?;
            if current != source && test.len() != 1 {
                return None;
            }
            let Statement::If(branch) = test.last()? else {
                return None;
            };
            if !branch.then_block.lock().is_empty()
                || !branch.else_block.lock().is_empty()
                || block_has_rewritten_closure(test, &self.rewrite)
            {
                return None;
            }
            let (yes, no) = function.conditional_edges(current)?;
            if !yes.weight().arguments.is_empty()
                || !no.weight().arguments.is_empty()
                || yes.target() == no.target()
                || !private(yes.target(), current)
            {
                return None;
            }
            let arm = function.block(yes.target())?;
            let exit = function.unconditional_edge(yes.target())?;
            if exit.target() != header
                || exit.weight().branch_type != cfg::block::BranchType::Unconditional
                || !exit.weight().arguments.is_empty()
                || arm.is_empty()
                || !arm.iter().all(is_linear_statement)
                || block_has_rewritten_closure(arm, &self.rewrite)
            {
                return None;
            }
            plan.push((current, branch, yes.target(), arm));
            if no.target() == header {
                break;
            }
            if !private(no.target(), current) {
                return None;
            }
            current = no.target();
        }
        if plan.len() < MIN_TESTS {
            return None;
        }
        // The caller already visited the head. A proposed chain changes no
        // ownership or syntax until every remaining copy has been reserved.
        let extra = plan.len().checked_sub(1)?;
        self.steps_left = self.steps_left.checked_sub(extra)?;
        for &(test, _, node, arm) in &plan {
            if (test != source && !self.growth.visit(test.index(), function.block(test)?))
                || !self.growth.visit(node.index(), arm)
            {
                return None;
            }
        }
        ast::telemetry::count("iterative_loop_tests", plan.len() as u64);
        let mut chain = Block::default();
        for (test, branch, node, arm) in plan.into_iter().rev() {
            if test != source {
                self.visited.insert(test);
            }
            self.visited.insert(node);
            let mut body = Block::default();
            self.copy_statements(node, arm, Some(context), &mut body);
            let condition = self.rewrite_rvalue_with(branch.condition.clone(), &self.rewrite);
            chain = Block(vec![
                If::new(condition, body, chain)
                    .from_branch(branch.node_origin.clone())
                    .into(),
            ]);
        }
        Some(PathResult {
            block: chain,
            next: Some(header),
        })
    }
}
