//! How conditions and chosen values read. A plain version: every node as it
//! is in the plan.

use super::*;

impl Builder<'_, '_> {
    /// A condition; `holds` is false for the opposite of it.
    pub(super) fn condition(&mut self, node: NodeId, holds: bool) -> Id {
        let value = self.node(node);
        if holds { value } else { self.negate(value) }
    }

    /// The value a choice computes.
    pub(super) fn choice(&mut self, id: ChoiceId) -> Id {
        self.node(self.plan.choices[id.index()].tree)
    }

    fn node(&mut self, node: NodeId) -> Id {
        match self.plan.nodes[node.index()] {
            Node::Test(op) => self.test(op),
            Node::Value { value, .. } => self.chosen(value),
            Node::Not(value) => {
                let value = self.node(value);
                self.negate(value)
            }
            Node::And(left, right) => {
                let (left, right) = (self.node(left), self.node(right));
                self.join(true, left, right, Lines::default())
            }
            Node::Or(left, right) => {
                let (left, right) = (self.node(left), self.node(right));
                self.join(false, left, right, Lines::default())
            }
            Node::Select(test, then, other) => {
                let (test, then, other) = (self.node(test), self.node(then), self.node(other));
                let arms = self.list(&[test, then]);
                self.push(Expr::Select { arms, other }, Lines::default())
            }
        }
    }

    /// The opposite of a value, as a boolean.
    pub(super) fn negate(&mut self, id: Id) -> Id {
        let expr = match self.tree.expr(id) {
            Expr::Binary { op: Binary::Equal, left, right } => Expr::Binary { op: Binary::NotEqual, left, right },
            Expr::Binary { op: Binary::NotEqual, left, right } => Expr::Binary { op: Binary::Equal, left, right },
            Expr::True => Expr::False,
            Expr::False => Expr::True,
            _ => Expr::Unary { op: Unary::Not, value: id },
        };
        let lines = self.tree.lines_of(id);
        self.push(expr, lines)
    }
}
