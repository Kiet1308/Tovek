//! Which form an `if`, a loop and a block take. A plain version: every one as
//! the plan has it.

use super::*;

#[derive(Default)]
pub(super) struct Scratch;

impl Builder<'_, '_> {
    /// `drafts[start..other]` is the arm, the rest what `else` holds.
    pub(super) fn close_if(&mut self, test: NodeId, head: OpId, start: usize, other: usize) {
        let mut span = self.span_from(start);
        span.include(Lines::at(self.line(head)));
        let size = self.size_from(start) + 1;
        let leaves = |drafts: &[Draft]| drafts.last().is_some_and(|last| last.leaves);
        let leaves = leaves(&self.work.drafts[start..other]) && leaves(&self.work.drafts[other..]);
        let empty = other == start;
        let test = self.condition(test, !empty);
        let mut body = self.close_block(other, Around::Arm);
        let mut other = List::EMPTY;
        if !empty {
            other = body;
            body = self.close_block(start, Around::Arm);
        }
        let arm = Arm { test, body, line: self.arm_line(head) };
        self.tree.arms.push(arm);
        let arms = List { start: self.tree.arms.len() as u32 - 1, len: 1 };
        self.work.drafts.push(Draft { stmt: Stmt::If { arms, other }, lines: Lines::default(), span, size, leaves });
    }

    pub(super) fn close_loop(&mut self, kind: LoopKind, start: usize) {
        let span = self.span_from(start);
        let size = self.size_from(start) + 1;
        let around = if let LoopKind::Repeat { .. } = kind { Around::Repeat } else { Around::Loop };
        let body = self.close_block(start, around);
        let stmt = match kind {
            LoopKind::Forever => Stmt::While { test: self.push(Expr::True, Lines::default()), body },
            LoopKind::While { test, .. } => Stmt::While { test: self.condition(test, true), body },
            LoopKind::Repeat { test, .. } => Stmt::Repeat { body, until: self.condition(test, true) },
            LoopKind::For => unreachable!("written with its header"),
        };
        self.work.drafts.push(Draft { stmt, lines: Lines::default(), span, size, leaves: false });
    }

    /// `if test then break end`.
    pub(super) fn close_leave(&mut self, stmt: Stmt, test: NodeId, head: OpId) {
        let start = self.work.drafts.len();
        self.draft(stmt, Lines::default(), 1, true);
        self.close_if(test, head, start, start + 1);
    }

    /// Both ways of the test lead to the same place.
    pub(super) fn close_idle(&mut self, test: NodeId, head: OpId) {
        let start = self.work.drafts.len();
        self.close_if(test, head, start, start);
    }

    /// Ends the block whose statements are the drafts from `start` on.
    pub(super) fn close_block(&mut self, start: usize, _around: Around) -> List {
        let first = self.tree.stmts.len();
        for draft in self.work.drafts.drain(start..) {
            self.tree.stmts.push(draft.stmt);
            if self.program.distinct_lines != 0 {
                self.tree.stmt_lines.push(draft.lines);
            }
            self.work.closed.push(Closed { span: draft.span, size: draft.size, leaves: draft.leaves });
        }
        List { start: first as u32, len: (self.tree.stmts.len() - first) as u32 }
    }
}
