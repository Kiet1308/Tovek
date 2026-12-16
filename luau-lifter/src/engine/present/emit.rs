//! Materialize a checked region once, after all temporary decisions. The
//! result uses the same module linker, naming rules and formatter as the
//! general structurer.

use super::super::{
    ir::*,
    observe::Observer,
    plan::{Action, RegionPlan},
    verify::Checked,
};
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
    pub parameters: Vec<RcLocal>,
    pub upvalues: Vec<RcLocal>,
    pub trace: Option<Box<cfg::provenance::FunctionTrace>>,
}

pub(in crate::engine) fn emit(
    checked: &Checked<'_, '_>,
    chunk: &Chunk<'_>,
    lines: &[Option<u32>],
    trace: Option<&str>,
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
    let observer = trace
        .map(|name| Observer::new(ir, plan, name, lines, &locals, &upvalues, f.max_stack_size));
    let mut writer = Writer {
        ir,
        plan,
        chunk,
        lines,
        operand_lines: crate::source_layout::operand_lines(ir.code, lines),
        locals,
        upvalues,
        observer,
    };
    let mut body = ast::Block::default();
    let outer_blocks = ir.blocks.len() - usize::from(plan.terminal_else);
    for i in (0..outer_blocks).step_by(2) {
        writer.block(i, &mut body)?;
    }
    writer.locals.truncate(usize::from(f.num_parameters));
    Ok(Materialized {
        body,
        parameters: writer.locals,
        upvalues: writer.upvalues,
        trace: writer.observer.map(|observer| observer.trace),
    })
}

struct Writer<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    plan: &'a RegionPlan,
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
        if let Some(binding) = self.plan.bindings[value.index()] {
            return Ok(self.locals[binding.index()].clone().into());
        }
        let Definition::Result(source) = self.ir.value(value).definition else {
            return Err(op.pc.issue(Refusal::Unsafe("unbound_value")));
        };
        self.expression(source)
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
                op_code, b, c, aux, ..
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
                        let Instruction::BC { a, .. } = self.ir.instruction(marker) else {
                            unreachable!()
                        };
                        call.callee_after_arguments = true;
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
                origin.set_input(observer.expression(self.ir, id, kind));
            }
            origin.1 = lines;
            if op.effect == Effect::Call {
                let pc = op.pc.index()
                    + if matches!(opcode(instruction), LOP_NAMECALL | LOP_NAMECALLUDATA) {
                        2
                    } else {
                        0
                    };
                for (part, line) in self.operand_lines.remove(&pc).unwrap_or_default() {
                    origin.add_part(part, line);
                }
            }
            if step.action == Action::Inline {
                node_origins::inlined(&mut value);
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

    fn block(&mut self, block: usize, body: &mut ast::Block) -> Result<(), Issue> {
        for i in self.ir.blocks[block].ops.indices() {
            let id = OpId(i as u32);
            let op = self.ir.op(id);
            let mut statement: Statement = match self.plan.steps[i].action {
                Action::Omit | Action::Inline | Action::Forward => continue,
                Action::Bind => {
                    let mut left = Vec::with_capacity(op.writes.len());
                    for value in op.writes.indices() {
                        let binding = self.plan.bindings[value]
                            .ok_or_else(|| op.pc.issue(Refusal::Unsafe("missing_binding")))?;
                        if self.plan.steps[i].declared {
                            self.locals[binding.index()].0.lock().4.declared = true;
                        }
                        left.push(self.locals[binding.index()].clone().into());
                    }
                    let mut assign = Assign::new(left, vec![self.expression(id)?]);
                    assign.prefix = true;
                    assign.into()
                }
                Action::Statement => self.statement(id)?,
                Action::Return => {
                    let Instruction::BC { a, .. } = self.ir.instruction(id) else {
                        return Err(op.pc.issue(Refusal::Unsafe("return_opcode")));
                    };
                    let last = i + 1 == self.ir.ops.len();
                    let values = self.list(id, 0)?;
                    let implicit = self.plan.terminal_else && block + 2 == self.ir.blocks.len();
                    if (last || implicit) && values.is_empty() {
                        continue;
                    }
                    let site = ast::ReturnSite {
                        address: op.pc.0 + 1,
                        register: a,
                        last,
                    };
                    ast::Return {
                        site,
                        values,
                        ..Default::default()
                    }
                    .into()
                }
                Action::Guard { negate } => {
                    let mut condition = self.read(id, 0)?;
                    if negate {
                        condition = ast::Unary::new(condition, Unary::Not).into();
                    }
                    let mut arm = ast::Block::default();
                    self.block(block + 1, &mut arm)?;
                    let mut other = ast::Block::default();
                    if self.plan.terminal_else && block + 3 == self.ir.blocks.len() {
                        self.block(block + 2, &mut other)?;
                    }
                    ast::If::new(condition, arm, other).into()
                }
            };
            if let Some(origin) = node_origins::statement_mut(&mut statement) {
                if let Some(observer) = &self.observer
                    && origin.0.is_none()
                {
                    origin.set_input(observer.statement(self.ir, id));
                }
                origin.1 = self.lines(op);
            }
            body.0.push(statement);
        }
        Ok(())
    }
}
