//! Spell the checked tree of a decision. The VM reads the same for `a and b
//! or c` and for an `if` expression with a constant in the middle, so the
//! choice between them is one of style.

use super::super::plan::{Node, NodeId};
use super::emit::Writer;
use super::super::ir::*;
use super::super::plan::{Action, Decision, Site};
use crate::op_code::OpCode::*;
use ast::{
    Assign, BinaryOperation as Binary, RValue, RcLocal, Statement, UnaryOperation as Unary,
    node_origins,
};

/// An `if` with nothing in it, as the passes that follow know it: a call, or a
/// local that keeps the condition ([`ast::cleanup_returns::restore_empty_branches`]),
/// or nothing where the condition can do nothing.
pub(super) fn idle(condition: RValue) -> Option<ast::Statement> {
    match evaluated(condition) {
        RValue::Call(call) => Some(call.into()),
        RValue::MethodCall(call) => Some(call.into()),
        condition if ast::is_total_pure(&condition) => None,
        condition => {
            let local = ast::RcLocal::default();
            local.0.lock().4.condition = true;
            let mut assign = ast::Assign::new(vec![local.into()], vec![condition]);
            assign.prefix = true;
            Some(assign.into())
        }
    }
}

/// What a condition gives does not matter there, so `not a or b` is
/// `a and b`, which evaluates the same.
fn evaluated(value: RValue) -> RValue {
    match value {
        RValue::Binary(binary) if matches!(binary.operation, Binary::And | Binary::Or) => {
            let left = if binary.operation == Binary::Or { negated(*binary.left) } else { *binary.left };
            ast::Binary::new(left, evaluated(*binary.right), Binary::And).into()
        }
        RValue::Unary(unary) if unary.operation == ast::UnaryOperation::Not => evaluated(*unary.value),
        value => value,
    }
}

/// The comparison a jump tests has no form of its own for `~=`.
pub(super) fn negated(value: RValue) -> RValue {
    match value {
        RValue::Binary(mut binary) if matches!(binary.operation, Binary::Equal | Binary::NotEqual) => {
            binary.operation = if binary.operation == Binary::Equal { Binary::NotEqual } else { Binary::Equal };
            binary.into()
        }
        value => ast::Unary::new(value, Unary::Not).into(),
    }
}

/// What a jump tests is only true or false: `not not x` is `x` there.
fn tested(value: RValue) -> RValue {
    match value {
        RValue::Unary(outer) if outer.operation == Unary::Not => match *outer.value {
            RValue::Unary(inner) if inner.operation == Unary::Not => tested(*inner.value),
            value => ast::Unary { value: Box::new(value), ..outer }.into(),
        },
        RValue::Binary(mut binary) if matches!(binary.operation, Binary::And | Binary::Or) => {
            for side in [&mut *binary.left, &mut *binary.right] {
                *side = tested(std::mem::replace(side, RValue::Literal(ast::Literal::Nil)));
            }
            binary.into()
        }
        value => value,
    }
}

/// Whether a value that counts as `truth` is that boolean itself. `a and b == c`
/// is `true` when it holds, but gives whatever `a` is when that fails.
fn gives_boolean(value: &RValue, truth: bool) -> bool {
    match value {
        RValue::Binary(binary) if matches!(binary.operation, Binary::And | Binary::Or) => {
            gives_boolean(&binary.right, truth)
                && ((binary.operation == Binary::And) == truth || gives_boolean(&binary.left, truth))
        }
        value => ast::is_boolean(value),
    }
}

/// `a or b or c` groups from the left, `a and b and c` from the right: the
/// forms in which helpers and the copies of them are compared.
fn chained(mut operands: Vec<RValue>, operation: Binary) -> RValue {
    let join = |left, right| ast::Binary::new(left, right, operation).into();
    if operation == Binary::Or {
        operands.into_iter().reduce(join).unwrap()
    } else {
        let last = operands.pop().unwrap();
        operands.into_iter().rfold(last, |right, left| join(left, right))
    }
}

impl Writer<'_, '_> {
    /// The condition of a statement.
    pub(super) fn test(&mut self, node: NodeId) -> Result<RValue, Issue> {
        Ok(tested(self.tree(node)?))
    }

    pub(super) fn tree(&mut self, node: NodeId) -> Result<RValue, Issue> {
        Ok(match self.plan.nodes[node.index()] {
            Node::Test(id) => self.condition(id, false)?,
            Node::Not(a) => negated(self.tree(a)?),
            Node::And(..) => self.chain(node, Binary::And)?,
            Node::Or(..) => self.chain(node, Binary::Or)?,
            Node::Select(a, b, c) => {
                let mut condition = ast::untruncated(self.test(a)?);
                let then = ast::untruncated(self.tree(b)?);
                let other = ast::untruncated(self.tree(c)?);
                // A comparison gives the boolean of the arm that has one.
                if ast::is_boolean(&condition) {
                    if matches!(other, RValue::Literal(ast::Literal::Boolean(false))) {
                        return Ok(if matches!(then, RValue::Literal(ast::Literal::Boolean(true))) {
                            condition
                        } else {
                            ast::Binary::new(condition, then, Binary::And).into()
                        });
                    }
                    if matches!(then, RValue::Literal(ast::Literal::Boolean(true))) {
                        return Ok(ast::Binary::new(condition, other, Binary::Or).into());
                    }
                }
                // A copy of a helper is compared in the form the helper has.
                if self.start(a).is_some_and(|id| self.copied(id))
                    && let Some(value) =
                        ast::select_value(&mut condition, then.clone(), other.clone())
                {
                    return Ok(value);
                }
                if matches!(then, RValue::Literal(ast::Literal::String(_)))
                    || matches!(then, RValue::Literal(ast::Literal::Number(_)))
                        && self.operand_of.is_some_and(|reader| {
                            self.plan.steps[reader.index()].action == Action::Inline
                        })
                {
                    let accepted = ast::Binary::new(condition, then, Binary::And);
                    ast::Binary::new(accepted.into(), other, Binary::Or).into()
                } else {
                    ast::IfExpression::from_scalar_arms(condition, then, other).into()
                }
            }
            Node::Value { value, .. } => self.value(value)?,
        })
    }

    /// The lines of the operations of a tree, through the blocks of its values.
    fn span(&self, node: NodeId, lines: &mut ast::source_lines::SourceLines) {
        match self.plan.nodes[node.index()] {
            Node::Test(id) => lines.merge(self.lines(self.ir.op(id))),
            Node::Not(a) => self.span(a, lines),
            Node::And(a, b) | Node::Or(a, b) => {
                self.span(a, lines);
                self.span(b, lines);
            }
            Node::Select(a, b, c) => [a, b, c].into_iter().for_each(|node| self.span(node, lines)),
            Node::Value { edge, .. } => {
                let block = self.ir.edges[edge.index()].source;
                for op in &self.ir.ops[self.ir.blocks[block.index()].ops.indices()] {
                    lines.merge(self.lines(op));
                }
            }
        }
    }

    /// `and`s or `or`s in a row. Helpers are compared with the copies of them
    /// grouped from the right, and a copy stays together within the chain of
    /// its caller.
    fn chain(&mut self, node: NodeId, operation: Binary) -> Result<RValue, Issue> {
        let (mut operands, mut pending) = (Vec::new(), vec![node]);
        while let Some(node) = pending.pop() {
            match self.plan.nodes[node.index()] {
                Node::And(a, b) if operation == Binary::And => pending.extend([b, a]),
                Node::Or(a, b) if operation == Binary::Or => pending.extend([b, a]),
                _ => operands.push(node),
            }
        }
        let mut groups = Vec::new();
        let mut group = Vec::new();
        for (index, &operand) in operands.iter().enumerate() {
            let value = ast::untruncated(self.tree(operand)?);
            // The boolean of the last comparison, loaded on its own.
            let implied = operation == Binary::And;
            if group.last().is_some_and(|last| gives_boolean(last, implied))
                && matches!(&value, RValue::Literal(literal) if *literal == ast::Literal::Boolean(implied))
            {
                continue;
            }
            if index != 0 && !self.same_copy(operands[index - 1], operand) {
                groups.push(chained(std::mem::take(&mut group), operation));
            }
            group.push(value);
        }
        groups.push(chained(group, operation));
        Ok(chained(groups, operation))
    }

    /// Whether two operands come from the same copy of a helper, or from none.
    fn same_copy(&self, a: NodeId, b: NodeId) -> bool {
        let line = |node| self.start(node).map(|id| self.lines(self.ir.op(id)));
        let (Some(a), Some(b)) = (line(a), line(b)) else {
            return true;
        };
        match (self.globals.is_copied(a), self.globals.is_copied(b)) {
            (false, false) => true,
            (true, true) => a.first() <= b.first() && self.globals.same_function(a, b),
            _ => false,
        }
    }

    /// The value of a decision, where its one reader stands.
    pub(super) fn decided(&mut self, decision: Decision, reader: OpId) -> Result<RValue, Issue> {
        let outer = self.operand_of.replace(reader);
        let value = self.tree(decision.tree);
        self.operand_of = outer;
        let mut value = value?;
        if let Some(origin) = node_origins::value_mut(&mut value) {
            // The lines it takes, which those of its operands need not tell.
            origin.1 = self.lines(self.ir.op(decision.head));
            self.span(decision.tree, &mut origin.1);
            if let Some(observer) = &self.observer {
                observer.statement(self.ir, decision.head, origin);
            }
        }
        Ok(value)
    }

    /// `x = a and b`, or the branches that store one value each.
    pub(super) fn choose(
        &mut self,
        id: OpId,
        decision: Decision,
        body: &mut ast::Block,
    ) -> Result<(), Issue> {
        let binding = self.plan.bindings[decision.output.index()].unwrap();
        let local = self.locals[binding.index()].clone();
        let declares = self.plan.sites[binding.index()] == Site::At(id);
        if self.plan.steps[id.index()].declared {
            local.0.lock().4.declared = true;
        }
        let select = matches!(
            self.plan.nodes[decision.tree.index()],
            Node::Select(..)
        );
        // A copy of a helper has the one form both are compared in.
        let value = if !select || self.copied(id) {
            Some(self.decided(decision, id)?)
                .filter(|value| !select || !matches!(value, RValue::IfExpression(_)))
        } else {
            None
        };
        let mut statement = if let Some(value) = value {
            let mut assign = Assign::new(vec![local.into()], vec![value]);
            assign.prefix = declares;
            assign.into()
        } else {
            if declares {
                body.0.push(self.declare(binding));
            }
            self.store(&local, decision.tree)?
        };
        self.locate(id, &mut statement);
        body.0.push(statement);
        Ok(())
    }

    /// Store the value a jump tests and return the test of the variable.
    pub(super) fn keep(
        &mut self,
        id: OpId,
        body: &mut ast::Block,
    ) -> Result<Option<RValue>, Issue> {
        let Some(&decision) = self.plan.kept(id) else {
            return Ok(None);
        };
        let binding = self.plan.bindings[decision.output.index()].unwrap();
        let local = self.locals[binding.index()].clone();
        let value = self.decided(decision, id)?;
        let mut assign = Assign::new(vec![local.clone().into()], vec![value]);
        assign.prefix = self.plan.sites[binding.index()] == Site::At(id);
        let mut statement = assign.into();
        self.locate(id, &mut statement);
        body.0.push(statement);
        let direct = self.plan.tree(id) == Some(decision.tree);
        let value = RValue::Local(local);
        Ok(Some(if direct { value } else { negated(value) }))
    }

    fn store(&mut self, local: &RcLocal, node: NodeId) -> Result<Statement, Issue> {
        let Node::Select(a, b, c) = self.plan.nodes[node.index()] else {
            let value = self.tree(node)?;
            return Ok(Assign::new(vec![local.clone().into()], vec![value]).into());
        };
        let condition = self.test(a)?;
        let arm = |writer: &mut Self, node: NodeId| {
            let mut statement = writer.store(local, node)?;
            if let Some(id) = writer.start(node) {
                writer.locate(id, &mut statement);
            }
            Ok(ast::Block(vec![statement]))
        };
        let then = arm(self, b)?;
        let other = arm(self, c)?;
        // `x = if c then x else e` stores on one side only: the other keeps
        // what the variable holds, and `x = x` is no statement.
        let keeps = |block: &ast::Block| {
            matches!(&block.0[..], [Statement::Assign(assign)]
                if matches!((&assign.left[..], &assign.right[..]), ([ast::LValue::Local(left)], [RValue::Local(right)]) if left == right))
        };
        // Tested for itself, it is `x = x or e`, or `x = x and e`.
        let chained = |block: &mut ast::Block, operation: Binary| {
            let [Statement::Assign(assign)] = &mut block.0[..] else { return None };
            let [value] = &mut assign.right[..] else { return None };
            let stored = std::mem::replace(value, RValue::Literal(ast::Literal::Nil));
            *value = ast::Binary::new(local.clone().into(), stored, operation).into();
            block.0.pop()
        };
        let tested = matches!(&condition, RValue::Local(tested) if tested == local);
        let (mut then, mut other) = (then, other);
        Ok(match (keeps(&then), keeps(&other)) {
            (true, false) if tested && let Some(statement) = chained(&mut other, Binary::Or) => statement,
            (false, true) if tested && let Some(statement) = chained(&mut then, Binary::And) => statement,
            (true, false) => ast::If::new(negated(condition), other, ast::Block::default()).into(),
            (false, true) => ast::If::new(condition, then, ast::Block::default()).into(),
            _ => ast::If::new(condition, then, other).into(),
        })
    }

    /// The operation that computes a leaf, or the first test of a group.
    fn start(&self, mut node: NodeId) -> Option<OpId> {
        loop {
            node = match self.plan.nodes[node.index()] {
                Node::Test(id) => return Some(id),
                Node::Not(a) | Node::And(a, _) | Node::Or(a, _) | Node::Select(a, ..) => a,
                Node::Value { value, edge } => {
                    let block = &self.ir.blocks[self.ir.edges[edge.index()].source.index()];
                    return match self.ir.value(value).definition {
                        Definition::Result(id) if block.ops.indices().contains(&id.index()) => {
                            Some(id)
                        }
                        _ => block
                            .ops
                            .indices()
                            .map(|i| OpId(i as u32))
                            .find(|&id| opcode(self.ir.instruction(id)) == LOP_MOVE),
                    };
                }
            }
        }
    }

    /// What later passes may not take apart: a variable the source declares and
    /// stores into again, or a result it reads several times. A copy of a
    /// helper has no variables of its own until its call is rebuilt.
    pub(super) fn roles(&mut self) {
        let (ir, plan) = (self.ir, self.plan);
        if ir.blocks.len() == 1 {
            return;
        }
        #[derive(Clone, Default)]
        struct Role {
            joins: u32,
            uses: u32,
            copied: bool,
            first: Option<ValueId>,
        }
        let mut roles = vec![Role::default(); plan.binding_count];
        for (slot, value) in ir.values.iter().enumerate() {
            let Some(binding) = plan.bindings[slot] else {
                continue;
            };
            let role = &mut roles[binding.index()];
            match value.definition {
                Definition::Join { .. } => {
                    role.joins += 1;
                    role.uses = role.uses.max(value.uses);
                }
                Definition::Result(id) => {
                    role.copied |= self.copied(id);
                    role.first.get_or_insert(ValueId(slot as u32));
                }
                _ => {}
            }
        }
        let tested = |value: ValueId| {
            ir.ops.iter().enumerate().any(|(i, op)| {
                matches!(
                    opcode(ir.instruction(OpId(i as u32))),
                    LOP_JUMPIF | LOP_JUMPIFNOT
                ) && plan.inputs(op) == [value]
            })
        };
        for (index, role) in roles.iter().enumerate() {
            if role.joins == 0 || role.copied {
                continue;
            }
            let mut local = self.locals[index].0.lock();
            match plan.sites[index] {
                Site::Parameter => {}
                Site::At(id) => match (plan.steps[id.index()].action, role.first) {
                    (Action::Declare(_), _) => local.4.declared_nil = true,
                    (Action::Bind, Some(first)) => match opcode(ir.instruction(id)) {
                        LOP_LOADNIL => local.4.declared_nil = true,
                        LOP_LOADB => {}
                        // `x = a or b` tests the value it may keep.
                        _ => local.4.assigned = !tested(first),
                    },
                    _ => {}
                },
                Site::Before(_) | Site::Loop(_) => {
                    local.4.conditional_result = role.uses > 1;
                }
            }
        }
    }

    pub(super) fn declare(&self, binding: BindingId) -> Statement {
        let local = self.locals[binding.index()].clone();
        let mut declaration = Assign::new(vec![local.into()], vec![]);
        declaration.prefix = true;
        declaration.into()
    }

    /// Variables that several parts of the statement at `site` store into.
    pub(super) fn hoist(&self, site: Site, body: &mut ast::Block) {
        let mut bindings: Vec<_> = self
            .plan
            .sites
            .iter()
            .enumerate()
            .filter(|&(_, &declared)| declared == site)
            .map(|(index, _)| BindingId(index as u32))
            .collect();
        if bindings.is_empty() {
            return;
        }
        let register = |binding: BindingId| {
            let at = self
                .plan
                .bindings
                .iter()
                .position(|&held| held == Some(binding));
            at.map(|at| self.ir.values[at].reg)
        };
        bindings.sort_by_key(|&binding| register(binding));
        let mut declaration: Option<Assign> = None;
        for binding in bindings {
            let Statement::Assign(mut next) = self.declare(binding) else {
                unreachable!()
            };
            match &mut declaration {
                Some(first) => first.left.append(&mut next.left),
                None => declaration = Some(next),
            }
        }
        body.0.extend(declaration.map(Statement::from));
    }
}
