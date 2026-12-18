//! Materialize a verified loop without spelling out private VM state.
use super::{BlockId, Form, Issue, OpId, RValue, Refusal, Statement, Writer, opcode};
use crate::{instruction::Instruction, lifter::Lifter, op_code::OpCode::*};
use ast::{ForOrigin, ForPrepKind, GenericFor, NumericFor, VmProfileId};

impl Writer<'_, '_> {
    pub(super) fn for_loop(
        &mut self,
        id: OpId,
        step: BlockId,
        packed: bool,
    ) -> Result<Statement, Issue> {
        let prep = self.ir.op(id);
        let Form::For(pair) = prep.form else {
            unreachable!()
        };
        let mut locals = prep
            .writes
            .indices()
            .map(|v| self.locals[self.plan.bindings[v].unwrap().index()].clone())
            .collect::<Vec<_>>();
        let mut body = ast::Block::default();
        if pair.numeric {
            let initial = self.read(id, 0)?;
            let limit = self.read(id, 1)?;
            let stride = self.read(id, 2)?;
            self.range(prep.block.index() + 1, step.index(), &mut body)?;
            return Ok(NumericFor::new(initial, limit, stride, locals.pop().unwrap(), body).into());
        }
        let mut values = if packed {
            vec![self.expression(OpId(id.0 - 1))?]
        } else {
            self.list(id, 0)?
        };
        let Instruction::AD { aux, d, .. } = self.ir.code[pair.step.index()] else {
            unreachable!()
        };
        let prep_kind = match opcode(self.ir.instruction(id)) {
            LOP_FORGPREP_INEXT => ForPrepKind::Inext,
            LOP_FORGPREP_NEXT => ForPrepKind::Next,
            _ => ForPrepKind::Generic,
        };
        let global = |value: &RValue, name: &[u8]| matches!(value,RValue::Global(g) if g.0==name);
        // The optimized VM protocols have a stricter shape than a
        // generic iterator. Aliases still need the general alias proof.
        let call = |value: &RValue, name: &[u8]| {
            matches!(value, RValue::Call(call) | RValue::Select(ast::Select::Call(call))
                if global(&call.value, name))
        };
        let proven = match (prep_kind, values.as_slice()) {
            (ForPrepKind::Generic, _) => true,
            (ForPrepKind::Inext, [value]) => call(value, b"ipairs"),
            (ForPrepKind::Next, [value]) => call(value, b"pairs"),
            (ForPrepKind::Next, [generator, _, RValue::Literal(ast::Literal::Nil)]) => {
                global(generator, b"next")
            }
            _ => false,
        };
        if !proven {
            return Err(prep.pc.issue(Refusal::Unsupported("iterator_alias")));
        }
        let explicit_nil_args =
            Lifter::has_explicit_nil_args(self.ir.code, prep.pc.index(), pair.base.0);
        // Luau loads the two the source leaves out.
        if !explicit_nil_args
            && let [first, RValue::Literal(ast::Literal::Nil), RValue::Literal(ast::Literal::Nil)] =
                values.as_slice()
            && !matches!(first, RValue::Call(_) | RValue::VarArg(_) | RValue::Select(_))
        {
            values.truncate(1);
        }
        let origin = ForOrigin {
            prep_pc: prep.pc.index(),
            step_pc: pair.step.index(),
            body_pc: (pair.step.index() + 1).wrapping_add_signed(d as isize),
            follow_pc: pair.step.index() + 1,
            prep_kind,
            base_register: pair.base.0,
            result_count: pair.count,
            aux,
            bytecode_version: self.chunk.version,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args,
        };
        self.range(prep.block.index() + 1, step.index(), &mut body)?;
        Ok(GenericFor::new_with_origin(locals, values, body, origin).into())
    }
}

/// Whether `until` reads a local its `repeat` body declares after a `continue`
/// of that loop: Luau refuses it, as the `continue` skips the declaration.
pub(super) fn until_reads_skipped_local(body: &ast::Block, condition: &RValue) -> bool {
    use ast::LocalRw;
    fn continues(statement: &Statement) -> bool {
        match statement {
            Statement::Continue(_) => true,
            Statement::If(node) => {
                node.then_block.lock().0.iter().any(continues) || node.else_block.lock().0.iter().any(continues)
            }
            // A nested loop's `continue` is its own.
            _ => false,
        }
    }
    let read = condition.values_read();
    let mut skipped = false;
    for statement in &body.0 {
        if skipped
            && let Statement::Assign(assign) = statement
            && assign.prefix
            && assign.left.iter().any(|left| left.as_local().is_some_and(|local| read.contains(&local)))
        {
            return true;
        }
        skipped |= continues(statement);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::until_reads_skipped_local;
    use ast::{Assign, Block, Call, Continue, Global, If, LValue, RValue, RcLocal, Statement};

    fn declare(local: &RcLocal) -> Statement {
        let mut assign = Assign::new(vec![LValue::Local(local.clone())], vec![RValue::Global(Global::from("x"))]);
        assign.prefix = true;
        assign.into()
    }

    #[test]
    fn until_cannot_read_a_local_declared_past_a_continue() {
        let v = RcLocal::default();
        let guard: Statement = If::new(RValue::Global(Global::from("c")), Block(vec![Continue {}.into()]), Block::default()).into();
        let condition: RValue = Call::new(RValue::Global(Global::from("check")), vec![v.clone().into()]).into();
        assert!(until_reads_skipped_local(&Block(vec![guard.clone(), declare(&v)]), &condition));
        // Declared before the `continue`, or not read by `until`: fine.
        assert!(!until_reads_skipped_local(&Block(vec![declare(&v), guard.clone()]), &condition));
        let other: RValue = RValue::Global(Global::from("done"));
        assert!(!until_reads_skipped_local(&Block(vec![guard, declare(&v)]), &other));
    }
}
