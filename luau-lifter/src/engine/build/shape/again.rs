//! The rules on a tree that is there already, for the tests.

use super::*;

/// Writes every function once more, from its innermost blocks out.
pub(super) fn again(tree: &mut Tree, no_nan: bool) {
    let mut work = Workspace::default();
    work.closed = vec![Closed::default(); tree.stmts.len()];
    for at in 0..tree.functions.len() {
        let mut shaper = Shaper {
            tree,
            drafts: &mut work.drafts,
            closed: &mut work.closed,
            arms: &mut work.shape.arms,
            todo: &mut work.shape.todo,
            rest: 0..0,
            done: &mut work.shape.done,
            lists: &mut work.shape.lists,
            source: None,
            first: 0,
            above: UNKNOWN,
            no_nan,
            roomy: true,
            full: false,
            until: NONE,
        };
        let body = shaper.tree.functions[at].body;
        shaper.block(body);
        let end = shaper.drafts.len();
        shaper.above = shaper.tree.functions[at].lines.first;
        let body = shaper.close(0, end, Around::Function).list;
        shaper.drafts.clear();
        shaper.arms.clear();
        tree.functions[at].body = body;
    }
}

impl Shaper<'_> {
    fn block(&mut self, body: List) {
        for at in body.range() {
            self.statement(at);
        }
    }

    fn statement(&mut self, at: usize) {
        let start = self.drafts.len();
        let stmt = self.tree.stmts[at];
        match stmt {
            Stmt::If { arms, other } => return self.arms_of(arms, other),
            Stmt::While { test, body } => {
                self.block(body);
                return if self.tree.expr(test) == Expr::True {
                    self.forever(start)
                } else {
                    self.enclose(start, Around::Loop, test, |body| Stmt::While { test, body })
                };
            }
            Stmt::Repeat { body, until } => {
                self.block(body);
                return self.enclose(start, Around::Repeat, until, |body| Stmt::Repeat { body, until });
            }
            Stmt::Count { local, from, to, step, body } => {
                self.block(body);
                return self.enclose(start, Around::Loop, from, |body| Stmt::Count { local, from, to, step, body });
            }
            Stmt::Each { names, values, body } => {
                self.block(body);
                let first = self.tree.list(values)[0];
                return self.enclose(start, Around::Loop, first, |body| Stmt::Each { names, values, body });
            }
            Stmt::Do(body) => {
                self.block(body);
                return self.enclose(start, Around::Arm, NONE, Stmt::Do);
            }
            _ => {}
        }
        let lines = self.tree.lines_at(at);
        let mut span = lines;
        let mut include = |tree: &Tree, list: List| tree.list(list).iter().for_each(|&id| span.include(lines_in(tree, id)));
        match stmt {
            Stmt::Declare { values, .. } | Stmt::Return(values) => include(self.tree, values),
            Stmt::Assign { targets, values } => {
                include(self.tree, targets);
                include(self.tree, values);
            }
            Stmt::Compound { target: id, value, .. } => {
                span.include(lines_in(self.tree, id));
                span.include(lines_in(self.tree, value));
            }
            Stmt::Call(id) => span.include(lines_in(self.tree, id)),
            _ => {}
        }
        let leaves = matches!(stmt, Stmt::Return(_) | Stmt::Break | Stmt::Continue);
        self.drafts.push(Draft { stmt, row: Row::later(lines), span, size: 1, leaves });
    }

    fn arms_of(&mut self, arms: List, other: List) {
        let start = self.drafts.len();
        let Arm { test, body, line } = self.tree.arms[arms.start as usize];
        self.block(body);
        let middle = self.drafts.len();
        if arms.len > 1 {
            self.arms_of(List { start: arms.start + 1, len: arms.len - 1 }, other);
        } else {
            self.block(other);
        }
        if middle > start {
            return self.branch(test, line, start, middle);
        }
        if self.drafts.len() == start {
            return self.idle(test, line, IDLE_DEPTH);
        }
        self.unless(test, line, start);
    }
}
