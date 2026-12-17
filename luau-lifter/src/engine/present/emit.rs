//! Materialize a checked region once, after all temporary decisions. The
//! result uses the same module linker, naming rules and formatter as the
//! general structurer.

mod loops;
mod returned;

use super::super::{
    ir::*,
    observe::Observer,
    plan::{Action, RegionPlan, Transfer},
    verify::Checked,
};
use super::closures;
use super::selections::{self, Alternative, Selection};
use crate::lifter::constructors::{self, Child};
use crate::{
    deserializer::chunk::Chunk, instruction::Instruction, lifter::scalar_literal,
    op_code::OpCode::*,
};
use ast::{
    Assign, BinaryOperation as Binary, LValue, RValue, RcLocal, Statement, UnaryOperation as Unary,
    node_origins, source_lines::SourceLines,
};

pub(in crate::engine) struct Materialized {
    pub body: ast::Block,
    pub children: Vec<Child>,
    pub parameters: Vec<RcLocal>,
    pub upvalues: Vec<RcLocal>,
    pub trace: Option<Box<cfg::provenance::FunctionTrace>>,
}

pub(in crate::engine) fn emit(
    checked: &Checked<'_, '_>,
    chunk: &Chunk<'_>,
    lines: &[Option<u32>],
    parent: Option<&str>,
    trace: bool,
    predicts_fields: bool,
) -> Result<Materialized, Issue> {
    let (ir, plan) = checked.parts();
    let f = &chunk.functions[ir.proto.index()];
    let locals: Vec<_> = (0..plan.binding_count)
        .map(|_| RcLocal::default())
        .collect();
    // Entry parameters are later bound from the module varargs. Preserve
    // their role even after the top-level function wrapper is removed.
    for parameter in &locals[..usize::from(f.num_parameters)] {
        parameter.0.lock().4.parameter = true;
    }
    let upvalues: Vec<_> = (0..f.num_upvalues).map(|_| RcLocal::default()).collect();
    let observer = parent
        .filter(|_| trace)
        .map(|name| Observer::new(ir, plan, name, lines, &locals, &upvalues, f.max_stack_size));
    let mut writer = Writer {
        ir,
        plan,
        choices: selections::choices(checked, lines),
        predicts_fields,
        children: closures::instantiate(checked, chunk, parent),
        chunk,
        lines,
        operand_lines: crate::source_layout::operand_lines(ir.code, lines),
        locals,
        upvalues,
        observer,
    };
    let mut body = ast::Block::default();
    if ir.proto.index() == chunk.main
        && f.num_parameters == 0 && f.num_upvalues == 0
        && let Some(parts) = crate::engine::verify::returned::fields(checked, &chunk.string_table)
    {
        body.0.push(writer.returned_table(parts)?);
        ast::telemetry::count("returned_table_trees", 1);
    } else {
        writer.range(ir.first_block(), ir.blocks.len(), &mut body)?;
    }
    writer.locals.truncate(usize::from(f.num_parameters));
    Ok(Materialized {
        body,
        children: writer.children,
        parameters: writer.locals,
        upvalues: writer.upvalues,
        trace: writer.observer.map(|observer| observer.trace),
    })
}

struct Writer<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
    choices: Vec<Selection>,
    predicts_fields: bool,
    children: Vec<Child>,
    chunk: &'a Chunk<'code>,
    lines: &'a [Option<u32>],
    operand_lines: rustc_hash::FxHashMap<usize, Vec<(u32, u32)>>,
    locals: Vec<RcLocal>,
    upvalues: Vec<RcLocal>,
    observer: Option<Observer>,
}

impl Writer<'_, '_> {
    fn lines(&self, op: &Op) -> SourceLines {
        let range = op.pc.index()..op.end.index();
        SourceLines::of(
            self.lines
                .get(range)
                .unwrap_or_default()
                .iter()
                .copied()
                .flatten(),
        )
    }

    fn literal(&self, id: OpId, index: usize) -> Result<ast::Literal, Issue> {
        let constants = &self.chunk.functions[self.ir.proto.index()].constants;
        constants
            .get(index)
            .and_then(|c| scalar_literal(c, &self.chunk.string_table))
            .ok_or_else(|| {
                self.ir
                    .op(id)
                    .pc
                    .issue(Refusal::Unsupported("scalar_literal"))
            })
    }

    fn bytes(&self, id: OpId, index: usize) -> Result<Vec<u8>, Issue> {
        self.literal(id, index)?
            .into_string()
            .map_err(|_| self.ir.op(id).pc.issue(Refusal::Unsafe("expected_string")))
    }

    fn read(&mut self, id: OpId, operand: usize) -> Result<RValue, Issue> {
        let op = self.ir.op(id);
        let value = self.plan.inputs(op)[operand];
        if let Some(&choice) = self
            .choices
            .iter()
            .find(|choice| choice.inline_at == Some(id) && choice.output == value)
        {
            return self.selection(choice);
        }
        if let Some(binding) = self.plan.bindings[value.index()] {
            return Ok(self.locals[binding.index()].clone().into());
        }
        let Definition::Result(source) = self.ir.value(value).definition else {
            return Err(op.pc.issue(Refusal::Unsafe("unbound_value")));
        };
        let expression = self.expression(source)?;
        if self.ir.op(source).block != op.block
            && !matches!(expression, RValue::Literal(ast::Literal::String(_)))
        {
            return Err(op.pc.issue(Refusal::Unsupported("non_text_key")));
        }
        Ok(expression)
    }

    fn list(&mut self, id: OpId, first: usize) -> Result<Vec<RValue>, Issue> {
        let end = self.ir.op(id).reads.len();
        let spread = self.plan.steps[id.index()].tail;
        let mut values = Vec::with_capacity(end - first + usize::from(spread.is_some()));
        for i in first..end {
            values.push(self.read(id, i)?);
        }
        if let Some(pack) = spread {
            values.push(self.expression(self.ir.packs[pack.index()].producer)?);
        }
        Ok(values)
    }

    fn expression(&mut self, id: OpId) -> Result<RValue, Issue> {
        let instruction = self.ir.instruction(id);
        let op = self.ir.op(id);
        let step = self.plan.steps[id.index()];
        let one = step.demand == Some(Demand::One);
        let mut value: RValue = match instruction {
            Instruction::AD {
                op_code: LOP_DUPTABLE,
                d,
                ..
            } => constructors::template(
                &self.chunk.functions[self.ir.proto.index()].constants,
                &self.chunk.string_table,
                d as usize,
            )
            .ok_or_else(|| op.pc.issue(Refusal::Unsafe("table_template")))?
            .into(),
            Instruction::BC {
                op_code: LOP_NEWTABLE,
                b,
                aux,
                ..
            } => constructors::empty_table(b, aux).into(),
            _ if let Some(site) = op.closure => ast::Closure {
                node_origin: Default::default(),
                function: self.children[site.index()].0.clone(),
                upvalues: closures::captures(
                    self.ir,
                    self.plan,
                    site,
                    &self.locals,
                    &self.upvalues,
                ),
            }
            .into(),
            _ if let Form::Boolean(test) = op.form => self.condition(id, test.negate)?,
            Instruction::AD {
                op_code: LOP_LOADN,
                d,
                ..
            } => ast::Literal::Number(d.into()).into(),
            Instruction::AD {
                op_code: LOP_LOADK,
                d,
                ..
            } => self.literal(id, d as usize)?.into(),
            Instruction::AD {
                op_code: LOP_GETIMPORT,
                aux,
                ..
            } => {
                let root = self.bytes(id, ((aux >> 20) & 1023) as usize)?;
                let mut value = ast::Global::new(root).into();
                for i in 1..(aux >> 30) {
                    let key = ((aux >> (20 - i * 10)) & 1023) as usize;
                    value = ast::Index::new(value, self.literal(id, key)?.into()).into();
                }
                value
            }
            Instruction::BC {
                op_code,
                a: base,
                b,
                c,
                aux,
            } => match op_code {
                LOP_LOADNIL => ast::Literal::Nil.into(),
                LOP_LOADB => ast::Literal::Boolean(b != 0).into(),
                LOP_LOADKX => self.literal(id, aux as usize)?.into(),
                LOP_GETGLOBAL => ast::Global::new(self.bytes(id, aux as usize)?).into(),
                LOP_GETUPVAL => self.upvalues[usize::from(b)].clone().into(),
                LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETUDATAKS | LOP_GETTABLEN => {
                    let base = self.read(id, 0)?;
                    let key = match op_code {
                        LOP_GETTABLEKS => self.literal(id, aux as usize)?.into(),
                        LOP_GETUDATAKS => self.literal(id, (aux & 0xffff) as usize)?.into(),
                        LOP_GETTABLEN => ast::Literal::Number(f64::from(c) + 1.0).into(),
                        _ => self.read(id, 1)?,
                    };
                    ast::Index::new(base, key).into()
                }
                LOP_CALL | LOP_CALLFB => {
                    let mut call = ast::Call::new(self.read(id, 0)?, self.list(id, 1)?);
                    if let Some(marker) = step.fastcall {
                        let Instruction::BC {
                            op_code: fast,
                            a,
                            b,
                            ..
                        } = self.ir.instruction(marker)
                        else {
                            unreachable!()
                        };
                        call.callee_after_arguments = true;
                        call.first_argument_saved = fast != LOP_FASTCALL && b < base;
                        call.builtin_fastcall = Some((a, c));
                    }
                    if one {
                        RValue::Select(call.into())
                    } else {
                        call.into()
                    }
                }
                LOP_NAMECALL | LOP_NAMECALLUDATA => {
                    let key = if op_code == LOP_NAMECALLUDATA {
                        aux & 0xffff
                    } else {
                        aux
                    };
                    let method = String::from_utf8(self.bytes(id, key as usize)?)
                        .map_err(|_| op.pc.issue(Refusal::Unsafe("invalid_method")))?;
                    let call = ast::MethodCall::new(self.read(id, 0)?, method, self.list(id, 1)?);
                    if one {
                        RValue::Select(call.into())
                    } else {
                        call.into()
                    }
                }
                LOP_GETVARARGS => {
                    if one {
                        RValue::Select(ast::VarArg.into())
                    } else {
                        ast::VarArg.into()
                    }
                }
                LOP_CONCAT if (2..=32).contains(&op.reads.len()) => {
                    let mut operands = self.list(id, 0)?.into_iter().rev();
                    let last = operands.next().unwrap();
                    operands.fold(last, |right, left| {
                        ast::Binary::new(left, right, Binary::Concat).into()
                    })
                }
                LOP_NOT | LOP_MINUS | LOP_LENGTH => {
                    let kind = match op_code {
                        LOP_NOT => Unary::Not,
                        LOP_MINUS => Unary::Negate,
                        _ => Unary::Length,
                    };
                    ast::Unary::new(self.read(id, 0)?, kind).into()
                }
                _ => {
                    let kind = match op_code {
                        LOP_ADD | LOP_ADDK => Binary::Add,
                        LOP_SUB | LOP_SUBK | LOP_SUBRK => Binary::Sub,
                        LOP_MUL | LOP_MULK => Binary::Mul,
                        LOP_DIV | LOP_DIVK | LOP_DIVRK => Binary::Div,
                        LOP_MOD | LOP_MODK => Binary::Mod,
                        LOP_IDIV | LOP_IDIVK => Binary::IDiv,
                        LOP_POW | LOP_POWK => Binary::Pow,
                        _ => return Err(op.pc.issue(Refusal::Unsupported("expression_opcode"))),
                    };
                    let operand = self.read(id, 0)?;
                    let (left, right) = if matches!(op_code, LOP_SUBRK | LOP_DIVRK) {
                        (self.literal(id, b.into())?.into(), operand)
                    } else if op.reads.len() == 1 {
                        (operand, self.literal(id, c.into())?.into())
                    } else {
                        (operand, self.read(id, 1)?)
                    };
                    ast::Binary::new(left, right, kind).into()
                }
            },
            _ => return Err(op.pc.issue(Refusal::Unsupported("expression_form"))),
        };
        let lines = self.lines(op);
        let kind = self
            .observer
            .as_ref()
            .map(|_| ast::emission_map::value_kind(&value));
        if let Some(origin) = node_origins::value_mut(&mut value) {
            if let (Some(observer), Some(kind)) = (&mut self.observer, kind) {
                observer.expression(self.ir, id, kind, origin);
            }
            origin.1 = lines;
            if op.effect == Effect::Call {
                let pc = op.pc.index()
                    + if matches!(opcode(instruction), LOP_NAMECALL | LOP_NAMECALLUDATA) {
                        2
                    } else {
                        0
                    };
                if let Some(parts) = self.operand_lines.remove(&pc) {
                    // The original line gap belonged to the fields of an
                    // inline constructor. Once that table has a preceding
                    // declaration, lay out the remaining call by width.
                    let separate_table = matches!(opcode(instruction), LOP_CALL | LOP_CALLFB)
                        && matches!(self.plan.inputs(op),[_,table,..] if
                            matches!(self.ir.value(*table).definition,Definition::Result(build)
                                if self.plan.steps[build.index()].action==Action::Bind
                                && self.ir.op(build).block<op.block
                                && opcode(self.ir.instruction(build))==LOP_DUPTABLE
                                && self.lines(self.ir.op(build)).first()==lines.first()));
                    if !separate_table {
                        for (part, line) in parts {
                            origin.add_part(part, line);
                        }
                    }
                }
            }
            if matches!(step.action, Action::Inline | Action::Record(_)) {
                node_origins::inlined(&mut value);
            }
        }
        if let Action::Record(mut slots) = step.action {
            let RValue::Table(table) = &mut value else {
                return Err(op.pc.issue(Refusal::Unsafe("record_allocation")));
            };
            if !table.has_named_template_slots() {
                return Err(op.pc.issue(Refusal::Unsupported("record_keys")));
            }
            let mut store = id;
            while slots != 0 {
                let slot = slots.trailing_zeros() as usize;
                slots &= slots - 1;
                store = OpId(store.0 + 2);
                table.0[slot].1 = self.read(store, 1)?;
                let tag = table.0[slot].0.as_ref().and_then(ast::Table::key_tag);
                table.note_line(tag, self.lines(self.ir.op(store)).first());
            }
        }
        Ok(value)
    }

    fn statement(&mut self, id: OpId) -> Result<Statement, Issue> {
        let op = self.ir.op(id);
        let Instruction::BC {
            op_code, b, c, aux, ..
        } = self.ir.instruction(id)
        else {
            return Err(op.pc.issue(Refusal::Unsupported("statement_form")));
        };
        let (left, value): (LValue, RValue) = match op_code {
            LOP_SETLIST => {
                let RValue::Local(object) = self.read(id, 0)? else {
                    return Err(op.pc.issue(Refusal::Unsafe("list_receiver")));
                };
                let mut values = self.list(id, 1)?;
                let tail = if c == 0 { values.pop() } else { None };
                let mut list = ast::SetList::new(object, aux as usize, values, tail);
                for (part, line) in self
                    .operand_lines
                    .remove(&op.pc.index())
                    .unwrap_or_default()
                {
                    list.node_origin.add_part(part, line);
                }
                return Ok(list.into());
            }
            LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA => {
                return match self.expression(id)? {
                    RValue::Call(call) => Ok(call.into()),
                    RValue::MethodCall(call) => Ok(call.into()),
                    _ => Err(op.pc.issue(Refusal::Unsafe("non_call_statement"))),
                };
            }
            LOP_SETUPVAL => (
                self.upvalues[usize::from(b)].clone().into(),
                self.read(id, 0)?,
            ),
            LOP_SETGLOBAL => (
                ast::Global::new(self.bytes(id, aux as usize)?).into(),
                self.read(id, 0)?,
            ),
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETUDATAKS | LOP_SETTABLEN => {
                let table = self.read(id, 0)?;
                let key = match op_code {
                    LOP_SETTABLEKS => self.literal(id, aux as usize)?.into(),
                    LOP_SETUDATAKS => self.literal(id, (aux & 0xffff) as usize)?.into(),
                    LOP_SETTABLEN => ast::Literal::Number(f64::from(c) + 1.0).into(),
                    _ => self.read(id, 1)?,
                };
                (
                    ast::Index::new(table, key).into(),
                    self.read(id, op.reads.len() - 1)?,
                )
            }
            _ => return Err(op.pc.issue(Refusal::Unsupported("statement_opcode"))),
        };
        Ok(Assign::new(vec![left], vec![value]).into())
    }

    /// Only the tested SSA version, through the unique incoming edge.
    /// A register number alone does not survive reassignment or a join.
    fn nil_on_entry(&self, block: BlockId) -> Option<ValueId> {
        let [edge] = self.ir.blocks[block.index()].incoming.as_slice() else {
            return None;
        };
        let edge = self.ir.edges[edge.index()];
        let guard = OpId(self.ir.blocks[edge.source.index()].ops.end.checked_sub(1)?);
        let Instruction::AD {
            op_code: LOP_JUMPXEQKNIL,
            aux,
            ..
        } = self.ir.instruction(guard)
        else {
            return None;
        };
        if !matches!(
            (edge.kind, aux >> 31),
            (EdgeKind::Taken, 0) | (EdgeKind::Fallthrough, 1)
        ) || !self.ir.closures.is_empty()
        {
            return None;
        }
        Some(self.plan.inputs(self.ir.op(guard))[0])
    }

    fn condition(&mut self, id: OpId, negate: bool) -> Result<RValue, Issue> {
        let pc = self.ir.op(id).pc;
        let Instruction::AD { op_code, aux, .. } = self.ir.instruction(id) else {
            return Err(pc.issue(Refusal::Unsafe("condition_form")));
        };
        let left = self.read(id, 0)?;
        let mut value = if matches!(op_code, LOP_JUMPIF | LOP_JUMPIFNOT) {
            left
        } else {
            let (comparison, right) = match op_code {
                LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => (Binary::Equal, self.read(id, 1)?),
                LOP_JUMPIFLT | LOP_JUMPIFNOTLT => (Binary::LessThan, self.read(id, 1)?),
                LOP_JUMPIFLE | LOP_JUMPIFNOTLE => (Binary::LessThanOrEqual, self.read(id, 1)?),
                LOP_JUMPXEQKNIL => (Binary::Equal, ast::Literal::Nil.into()),
                LOP_JUMPXEQKB => (Binary::Equal, ast::Literal::Boolean(aux & 1 != 0).into()),
                LOP_JUMPXEQKS | LOP_JUMPXEQKN => (
                    Binary::Equal,
                    self.literal(id, (aux & 0x00ff_ffff) as usize)?.into(),
                ),
                _ => return Err(pc.issue(Refusal::Unsupported("condition_opcode"))),
            };
            let (left, right) = if matches!(op_code, LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ)
                && let Some(nil) = self.nil_on_entry(self.ir.op(id).block)
                && let [a, b] = self.plan.inputs(self.ir.op(id))
            {
                if *a == nil && matches!(left, RValue::Local(_)) {
                    (right, ast::Literal::Nil.into())
                } else if *b == nil && matches!(right, RValue::Local(_)) {
                    (left, ast::Literal::Nil.into())
                } else {
                    (left, right)
                }
            } else {
                (left, right)
            };
            if self.plan.steps[id.index()].reversed_relation {
                let operator = match comparison {
                    Binary::LessThan => Binary::GreaterThan,
                    Binary::LessThanOrEqual => Binary::GreaterThanOrEqual,
                    _ => return Err(pc.issue(Refusal::Unsafe("relation_operands"))),
                };
                ast::Binary::new(right, left, operator).into()
            } else {
                ast::Binary::new(left, right, comparison).into()
            }
        };
        if negate {
            value = ast::Unary::new(value, Unary::Not).into();
        }
        Ok(value)
    }

    fn range(&mut self, mut block: usize, end: usize, body: &mut ast::Block) -> Result<(), Issue> {
        while block < end {
            self.block(block, body)?;
            let last = self.ir.blocks[block].ops.end as usize - 1;
            block = match self.plan.steps[last].action {
                Action::Guard { after, .. } => after.index(),
                Action::For { step, .. } => step.index() + 1,
                Action::While { latch, .. } => latch.index() + 1,
                _ => block + 1,
            };
        }
        Ok(())
    }

    fn stored_value(&mut self, id: OpId) -> Result<RValue, Issue> {
        if opcode(self.ir.instruction(id)) == LOP_MOVE {
            self.read(id, 0)
        } else {
            self.expression(id)
        }
    }

    fn selection(&mut self, choice: Selection) -> Result<RValue, Issue> {
        let invert = matches!(choice.other, Alternative::Flag { value: true, .. });
        let condition = self.condition(choice.guard, choice.negate != invert)?;
        let then_value = self.stored_value(choice.then_value)?;
        let mut value: RValue = match choice.other {
            Alternative::Value(other) => {
                let alternative = self.stored_value(other)?;
                if matches!(then_value, RValue::Literal(ast::Literal::String(_)))
                    || (matches!(then_value, RValue::Literal(ast::Literal::Number(_)))
                        && choice.inline_at.is_some_and(|use_site| {
                            self.plan.steps[use_site.index()].action == Action::Inline
                        }))
                {
                    let accepted = ast::Binary::new(condition, then_value, Binary::And);
                    ast::Binary::new(accepted.into(), alternative, Binary::Or).into()
                } else {
                    ast::IfExpression::new(condition, then_value, alternative).into()
                }
            }
            Alternative::Flag { value, .. } => ast::Binary::new(
                condition,
                then_value,
                if value { Binary::Or } else { Binary::And },
            )
            .into(),
        };
        if let Some(origin) = node_origins::value_mut(&mut value) {
            origin.1 = self.lines(self.ir.op(choice.guard));
            if let Some(observer) = &self.observer {
                observer.statement(self.ir, choice.guard, origin);
            }
        }
        Ok(value)
    }

    fn return_at(&self, id: OpId, values: Vec<RValue>) -> Result<Statement, Issue> {
        let op = self.ir.op(id);
        let Instruction::BC { a, .. } = self.ir.instruction(id) else {
            return Err(op.pc.issue(Refusal::Unsafe("return_opcode")));
        };
        let site = ast::ReturnSite {
            address: op.pc.0 + 1,
            register: a,
            last: id.index() + 1 == self.ir.ops.len(),
        };
        Ok(ast::Return { site, values, ..Default::default() }.into())
    }

    fn locate(&self, id: OpId, statement: &mut Statement) {
        if let Some(origin) = node_origins::statement_mut(statement) {
            if let Some(observer) = &self.observer && origin.0.is_none() {
                observer.statement(self.ir, id, origin);
            }
            origin.1 = self.lines(self.ir.op(id));
        }
    }

    fn block(&mut self, block: usize, body: &mut ast::Block) -> Result<(), Issue> {
        // Only stores of this block can extend an unobserved initializer.
        let mut next_slot = 0;
        let first = body.0.len();
        for i in self.ir.blocks[block].ops.indices() {
            let id = OpId(i as u32);
            let op = self.ir.op(id);
            let mut statement: Statement = match self.plan.steps[i].action {
                Action::Transfer { kind, negate } => {
                    let action: Statement = match kind {
                        Transfer::Break => ast::Break {}.into(),
                        Transfer::Continue => ast::Continue {}.into(),
                    };
                    if let Some(negate) = negate {
                        ast::If::new(
                            self.condition(id, negate)?,
                            ast::Block(vec![action]),
                            ast::Block::default(),
                        )
                        .into()
                    } else {
                        action
                    }
                }
                Action::While { negate, latch } => {
                    let condition = self.condition(id, negate)?;
                    let mut loop_body = ast::Block::default();
                    self.range(block + 1, latch.index() + 1, &mut loop_body)?;
                    ast::While::new(condition, loop_body).into()
                }
                Action::For { step, packed } => self.for_loop(id, step, packed)?,
                Action::Omit
                | Action::Back
                | Action::Inline
                | Action::Record(_)
                | Action::Field
                | Action::Forward
                | Action::ImplicitReturn
                | Action::Iterator
                | Action::Advance => {
                    continue;
                }
                Action::DeclareJoin(output) => self.declare(output, true),
                Action::StoreJoin(output) => {
                    let binding = self.plan.bindings[output.index()].unwrap();
                    let value = self.stored_value(id)?;
                    Assign::new(
                        vec![self.locals[binding.index()].clone().into()],
                        vec![value],
                    )
                    .into()
                }
                Action::Bind | Action::Update(_) | Action::Carry => {
                    if self
                        .choices
                        .iter()
                        .any(|s| matches!(s.other, Alternative::Flag{init, ..} if init == id))
                    {
                        continue;
                    }
                    // Luau sizes a standalone empty constructor from dotted
                    // field stores only. Printing t["k"] as t.k would change
                    // hash allocation, and possibly iteration order.
                    let unsized_fields = self.predicts_fields
                        && self.plan.steps[i].action == Action::Bind
                        && matches!(
                            self.ir.instruction(id),
                            Instruction::BC {
                                op_code: LOP_NEWTABLE,
                                b: 0,
                                aux: 0,
                                ..
                            }
                        );
                    let mut left = Vec::with_capacity(op.writes.len());
                    for value in op.writes.indices() {
                        let binding = self.plan.bindings[value]
                            .ok_or_else(|| op.pc.issue(Refusal::Unsafe("missing_binding")))?;
                        if self.plan.steps[i].declared {
                            self.locals[binding.index()].0.lock().4.declared = true;
                        }
                        if unsized_fields {
                            self.locals[binding.index()].0.lock().4.bracket_stores = true;
                        }
                        left.push(self.locals[binding.index()].clone().into());
                    }
                    let declaration = opcode(self.ir.instruction(id)) == LOP_LOADNIL
                        && self.ir.values[op.writes.start as usize].uses == 0;
                    let values = if declaration {
                        if let [LValue::Local(local)] = &left[..] {
                            local.0.lock().4.assigned = true;
                        }
                        Vec::new()
                    } else {
                        vec![self.stored_value(id)?]
                    };
                    let mut assign = Assign::new(left, values);
                    assign.prefix = self.plan.steps[i].action == Action::Bind;
                    assign.into()
                }
                Action::Statement => self.statement(id)?,
                Action::Return => {
                    let last = i + 1 == self.ir.ops.len();
                    let values = self.list(id, 0)?;
                    if last && values.is_empty() {
                        continue;
                    }
                    self.return_at(id, values)?
                }
                Action::Guard { .. }
                    if let Some(&choice) = self.choices.iter().find(|s| s.guard == id) =>
                {
                    if choice.inline_at.is_some() {
                        continue;
                    }
                    let local = self.locals
                        [self.plan.bindings[choice.output.index()].unwrap().index()]
                    .clone();
                    let used_later = self.lines(op).first().is_some_and(|line| {
                        self.ir
                            .ops
                            .iter()
                            .find(|reader| self.plan.inputs(reader).contains(&choice.output))
                            .and_then(|reader| self.lines(reader).first())
                            .is_some_and(|next| next > line)
                    });
                    local.0.lock().4.declared = used_later;
                    let mut assign = Assign::new(vec![local.into()], vec![self.selection(choice)?]);
                    assign.prefix = true;
                    assign.into()
                }
                Action::Guard {
                    negate,
                    split,
                    after,
                } => {
                    if let Some(merge) =
                        self.plan.merges.iter().find(|m| {
                            m.guard == id && m.initial.is_none() && m.declaration.is_none()
                        })
                    {
                        body.0.push(self.declare(merge.output, false));
                    }
                    let condition = self.condition(id, negate)?;
                    let mut arm = ast::Block::default();
                    self.range(block + 1, split.index(), &mut arm)?;
                    let mut other = ast::Block::default();
                    self.range(split.index(), after.index(), &mut other)?;
                    // Adjacent short-circuit tests share the same skipped
                    // continuation. Neither arm may carry a statement
                    // before the inner test or a live alternative.
                    if other.0.is_empty()
                        && let [Statement::If(inner)] = &arm.0[..]
                        && inner.else_block.lock().0.is_empty()
                        && inner.node_origin.1.first() == self.lines(op).first()
                    {
                        let Some(Statement::If(mut inner)) = arm.0.pop() else {
                            unreachable!()
                        };
                        inner.condition =
                            ast::Binary::new(condition, inner.condition, Binary::And).into();
                        inner.node_origin = Default::default();
                        inner.into()
                    } else {
                        ast::If::new(condition, arm, other).into()
                    }
                }
            };
            self.locate(id, &mut statement);
            if op.effect == Effect::Store
                && body.0.len() > first
                && let Some(previous) = body.0.last_mut()
                && ast::rebuild_table_literals::fill_constructor(
                    previous,
                    &mut statement,
                    &mut next_slot,
                )
            {
                continue;
            }
            next_slot = 0;
            body.0.push(statement);
        }
        Ok(())
    }

    fn declare(&self, output: ValueId, explicit: bool) -> Statement {
        let local = self.locals[self.plan.bindings[output.index()].unwrap().index()].clone();
        {
            let mut info = local.0.lock();
            info.4.declared_nil = explicit;
            info.4.conditional_result = self.ir.value(output).uses > 1;
        }
        let mut declaration = Assign::new(vec![local.into()], vec![]);
        declaration.prefix = true;
        declaration.into()
    }
}
