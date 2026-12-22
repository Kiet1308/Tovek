//! Materialize a checked region once, after all temporary decisions. The
//! result uses the same module linker, naming rules and formatter as the
//! general structurer.

mod loops;
mod returned;

use super::super::{
    ir::*,
    observe::Observer,
    plan::{Action, Loop, LoopKind, RegionPlan, Site, Transfer},
    verify::Checked,
};
use super::closures;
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
    /// Child closures folded into named stores; applied on the driver thread
    /// when lifting in parallel.
    pub folded_children: Vec<crate::engine::driver::lift::Handle>,
    /// See [`ast::Function::orphans`].
    pub orphans: Vec<(RcLocal, ast::Closure)>,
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
    globals: &ast::ChunkGlobals,
    typed_locals: &[crate::lifter::TypedLocalHint],
    preallocated: Option<&[(usize, crate::engine::driver::lift::Handle)]>,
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
    hint_types(ir, plan, &locals, typed_locals);
    let upvalues: Vec<_> = (0..f.num_upvalues).map(|_| RcLocal::default()).collect();
    let observer = parent
        .filter(|_| trace)
        .map(|name| Observer::new(ir, plan, name, lines, &locals, &upvalues, f.max_stack_size));
    let mut writer = Writer {
        ir,
        plan,
        opened: 0,
        until: None,
        orphans: Vec::new(),
        operand_of: None,
        building: Vec::new(),
        predicts_fields: chunk.version == 9 && globals.sized_by_stores,
        globals,
        children: closures::instantiate(checked, chunk, parent, preallocated),
        chunk,
        lines,
        operand_lines: crate::source_layout::operand_lines(ir.code, lines),
        locals,
        upvalues,
        observer,
    };
    writer.roles();
    let mut folded_children = Vec::new();
    for &id in &plan.folds {
        if let Some(site) = ir.op(id).closure {
            if preallocated.is_some() {
                folded_children.push(writer.children[site.index()].0.0.clone());
            } else {
                writer.children[site.index()].0.lock().named_store_fold = true;
            }
        }
    }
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
        folded_children,
        orphans: writer.orphans,
        parameters: writer.locals,
        upvalues: writer.upvalues,
        trace: writer.observer.map(|observer| observer.trace),
    })
}

/// A local without a better name is called after its recorded type.
fn hint_types(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    locals: &[RcLocal],
    typed_locals: &[crate::lifter::TypedLocalHint],
) {
    if typed_locals.is_empty() {
        return;
    }
    let ranges = crate::metadata_index::RegisterRanges::new(
        typed_locals
            .iter()
            .map(|local| (local.register, local.start_pc, local.end_pc)),
    );
    let mut found = Vec::new();
    for (i, op) in ir.ops.iter().enumerate() {
        for slot in op.writes.indices() {
            found.clear();
            ranges.covering(ir.values[slot].reg.0, op.pc.index(), &mut found);
            // A decision gives its variable what its operands are.
            let binding = plan.bindings[slot].or_else(|| {
                plan.decisions
                    .iter()
                    .find(|decision| {
                        let first = ir.op(decision.head).block;
                        ir.value(decision.output).reg == ir.values[slot].reg
                            && first <= op.block
                            && op.block <= decision.last
                            && i >= ir.blocks[first.index()].ops.start as usize
                    })
                    .and_then(|decision| plan.bindings[decision.output.index()])
            });
            if let (Some(binding), Some(&index)) = (binding, found.iter().min()) {
                locals[binding.index()]
                    .0
                    .lock()
                    .1
                    .get_or_insert_with(|| typed_locals[index].name.clone());
            }
        }
    }
}

pub(super) struct Writer<'a, 'code> {
    pub(super) ir: &'a FunctionIr<'code>,
    pub(super) plan: &'a RegionPlan,
    /// How many loops have been opened, in their order.
    opened: usize,
    /// The condition of the innermost `repeat`, once its test is reached.
    until: Option<(OpId, RValue)>,
    orphans: Vec<(RcLocal, ast::Closure)>,
    /// The operation around the decision being spelled.
    pub(super) operand_of: Option<OpId>,
    /// The tables whose fields are being filled.
    building: Vec<(ValueId, RcLocal)>,
    predicts_fields: bool,
    pub(super) globals: &'a ast::ChunkGlobals,
    children: Vec<Child>,
    chunk: &'a Chunk<'code>,
    lines: &'a [Option<u32>],
    operand_lines: rustc_hash::FxHashMap<usize, Vec<(u32, u32)>>,
    pub(super) locals: Vec<RcLocal>,
    upvalues: Vec<RcLocal>,
    pub(super) observer: Option<Observer>,
}

impl Writer<'_, '_> {
    pub(super) fn lines(&self, op: &Op) -> SourceLines {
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

    /// Whether an operation belongs to a copy of a helper.
    pub(super) fn copied(&self, id: OpId) -> bool {
        self.globals.is_copied(self.lines(self.ir.op(id)))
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
        if self.plan.bindings[value.index()].is_none() {
            match self.ir.value(value).definition {
                Definition::Join { .. } => {
                    let decision = *self
                        .plan
                        .decision(value)
                        .ok_or_else(|| op.pc.issue(Refusal::Unsafe("unbound_value")))?;
                    return self.decided(decision, id);
                }
                Definition::Result(source)
                    if !self.plan.straight(self.ir.op(source).block, op.block)
                        && !self.building.iter().any(|(table, _)| *table == value) =>
                {
                    let expression = self.expression(source)?;
                    return if matches!(expression, RValue::Literal(ast::Literal::String(_))) {
                        Ok(expression)
                    } else {
                        Err(op.pc.issue(Refusal::Unsupported("non_text_key")))
                    };
                }
                _ => {}
            }
        }
        self.value(value)
    }

    pub(super) fn value(&mut self, value: ValueId) -> Result<RValue, Issue> {
        if let Some((_, local)) = self.building.iter().find(|(table, _)| *table == value) {
            return Ok(local.clone().into());
        }
        if let Some(binding) = self.plan.bindings[value.index()] {
            return Ok(self.locals[binding.index()].clone().into());
        }
        match self.ir.value(value).definition {
            Definition::Result(source) => self.expression(source),
            Definition::Join { .. } if let Some(&decision) = self.plan.decision(value) => {
                self.decided(decision, decision.head)
            }
            _ => Err(Pc(0).issue(Refusal::Unsafe("unbound_value"))),
        }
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
        // A fixed number of results is adjusted as one is.
        let one = matches!(step.demand, Some(Demand::One | Demand::Fixed(_)));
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
                    self.copied(id),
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
                        // `pcall` has no number among the builtins.
                        if fast != LOP_FASTPCALL {
                            call.first_argument_saved = fast != LOP_FASTCALL && b < base;
                            call.builtin_fastcall = Some((a, c));
                        }
                    }
                    if self.plan.restored.binary_search(&id).is_ok() {
                        call = call.reconstructed(ast::call_origins::Kind::Inlined);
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
                        LOP_AND | LOP_ANDK => Binary::And,
                        LOP_OR | LOP_ORK => Binary::Or,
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
            if matches!(step.action, Action::Inline | Action::Build(_)) {
                node_origins::inlined(&mut value);
            }
        }
        if let Action::Build(last) = step.action {
            value = self.filled(id, last, value)?;
        }
        Ok(value)
    }

    /// The stores of its fields go into a constructor one by one, as they
    /// would into one that declares a local.
    fn filled(&mut self, id: OpId, last: OpId, table: RValue) -> Result<RValue, Issue> {
        let local = RcLocal::default();
        let mut init = Assign::new(vec![local.clone().into()], vec![table]);
        init.prefix = true;
        let mut init: Statement = init.into();
        self.building
            .push((ValueId(self.ir.op(id).writes.start), local));
        let mut next_slot = 0;
        let mut listed = (opcode(self.ir.instruction(id)) == LOP_NEWTABLE).then(ast::ListedKeys::default);
        for field in (id.0 + 1..=last.0).map(OpId) {
            if self.plan.receivers[field.index()] != Some(id) {
                continue;
            }
            let mut store = self.statement(field)?;
            self.locate(field, &mut store);
            let filled = match &mut listed {
                Some(listed) if matches!(store, Statement::Assign(_)) => {
                    ast::rebuild_table_literals::add_constructor_entry(&mut init, &mut store, listed)
                }
                _ => fill(&mut init, &mut store, &mut next_slot),
            };
            if !filled {
                return Err(self
                    .ir
                    .op(field)
                    .pc
                    .issue(Refusal::Unsupported("constructor_field")));
            }
        }
        self.building.pop();
        let Statement::Assign(mut init) = init else {
            unreachable!()
        };
        Ok(init.right.pop().unwrap())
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

    pub(super) fn condition(&mut self, id: OpId, negate: bool) -> Result<RValue, Issue> {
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
            } else if matches!(left, RValue::Literal(_)) && !matches!(right, RValue::Literal(_)) {
                // `x > 0` compiles to `0 < x`.
                let operator = match comparison {
                    Binary::LessThan => Binary::GreaterThan,
                    Binary::LessThanOrEqual => Binary::GreaterThanOrEqual,
                    comparison => comparison,
                };
                ast::Binary::new(right, left, operator).into()
            } else {
                ast::Binary::new(left, right, comparison).into()
            }
        };
        if negate {
            value = super::decisions::negated(value);
        }
        Ok(value)
    }

    fn range(&mut self, mut block: usize, end: usize, body: &mut ast::Block) -> Result<(), Issue> {
        while block < end {
            if let Some(around) = self.plan.loops.get(self.opened)
                && around.head.index() == block
            {
                block = self.looping(body)?;
                continue;
            }
            self.block(block, body)?;
            let last = self.ir.blocks[block].ops.end as usize - 1;
            block = match self.plan.steps[last].action {
                Action::Guard { after, .. } => after.index(),
                Action::For { step, .. } => step.index() + 1,
                Action::Choose(index) => {
                    self.plan.decisions[index as usize].last.index() + 1
                }
                Action::Transfer { test: Some(_), .. } | Action::Until(_) => {
                    self.after_condition(block)
                }
                _ => block + 1,
            };
        }
        ast::flatten_guards::nest_long_arms(body);
        Ok(())
    }

    /// The block a condition falls through to: past every block that only
    /// computes one of its operands.
    fn after_condition(&self, block: usize) -> usize {
        let mut last = block;
        let mut nodes = Vec::new();
        let id = OpId(self.ir.blocks[block].ops.end - 1);
        nodes.extend(self.plan.tree(id));
        while let Some(node) = nodes.pop() {
            use super::super::plan::Node::*;
            match self.plan.nodes[node.index()] {
                Test(id) => last = last.max(self.ir.op(id).block.index()),
                Not(a) => nodes.push(a),
                And(a, b) | Or(a, b) => nodes.extend([a, b]),
                Select(a, b, c) => nodes.extend([a, b, c]),
                Value { edge, .. } => {
                    last = last.max(self.ir.edges[edge.index()].source.index());
                }
            }
        }
        last + 1
    }

    /// Open the next loop and return the block after it.
    fn looping(&mut self, body: &mut ast::Block) -> Result<usize, Issue> {
        let index = self.opened;
        let around = self.plan.loops[index];
        self.opened += 1;
        self.hoist(Site::Loop(index as u32), body);
        let mut end = around.latch.index() + 1;
        let mut inner = ast::Block::default();
        let (id, mut statement): (OpId, Statement) = match around.kind {
            LoopKind::Forever => {
                self.range(around.head.index(), end, &mut inner)?;
                let id = OpId(self.ir.blocks[around.head.index()].ops.start);
                (id, ast::While::new(ast::Literal::Boolean(true).into(), inner).into())
            }
            LoopKind::While { body: first } => {
                let (id, tree) = (around.head.index()..first.index())
                    .find_map(|block| {
                        let id = OpId(self.ir.blocks[block].ops.end - 1);
                        match self.plan.steps[id.index()].action {
                            Action::Header(tree) => Some((id, tree)),
                            _ => None,
                        }
                    })
                    .ok_or_else(|| Pc(0).issue(Refusal::Unsafe("loop_header")))?;
                let condition = self.test(tree)?;
                self.range(first.index(), end, &mut inner)?;
                (id, ast::While::new(condition, inner).into())
            }
            LoopKind::Repeat => {
                let outer = self.until.take();
                self.range(around.head.index(), end, &mut inner)?;
                let (id, condition) = std::mem::replace(&mut self.until, outer)
                    .ok_or_else(|| Pc(0).issue(Refusal::Unsafe("loop_condition")))?;
                if self.copied(id) && self.returns_after(around, end) {
                    // Where a copy of this helper returns from within the loop it
                    // jumps past what follows: that goes into the loop as well.
                    let mut arm = ast::Block::default();
                    self.block(end, &mut arm)?;
                    // The function's last `return` goes without saying at its
                    // end, not inside the loop.
                    if !matches!(arm.0.last(), Some(Statement::Return(_))) {
                        arm.0.push(ast::Return::new(Vec::new()).into());
                    }
                    end += 1;
                    let mut last = ast::If::new(condition, arm, ast::Block::default()).into();
                    self.locate(id, &mut last);
                    inner.0.push(last);
                    let id = OpId(self.ir.blocks[around.head.index()].ops.start);
                    (id, ast::While::new(ast::Literal::Boolean(true).into(), inner).into())
                } else if loops::until_reads_skipped_local(&inner, &condition) {
                    return Err(Pc(0).issue(Refusal::Unsupported("until_after_continue")));
                } else {
                    (id, ast::Repeat::new(condition, inner).into())
                }
            }
        };
        self.locate(id, &mut statement);
        body.0.push(statement);
        Ok(end)
    }

    /// Whether a function returns from within a loop, and in the block after it.
    fn returns_after(&self, around: Loop, after: usize) -> bool {
        let returns = |block: &Block| {
            self.plan.steps[block.ops.end as usize - 1].action == Action::Return
        };
        self.ir.blocks[around.head.index()..after].iter().any(returns)
            && self.ir.blocks.get(after).is_some_and(returns)
    }

    fn stored_value(&mut self, id: OpId) -> Result<RValue, Issue> {
        if opcode(self.ir.instruction(id)) == LOP_MOVE {
            self.read(id, 0)
        } else {
            self.expression(id)
        }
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

    pub(super) fn locate(&self, id: OpId, statement: &mut Statement) {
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
                Action::Transfer { kind, test } => {
                    let tested = self.keep(id, body)?;
                    let action: Statement = match kind {
                        Transfer::Break => ast::Break {}.into(),
                        Transfer::Continue => ast::Continue {}.into(),
                    };
                    if let Some(test) = test {
                        ast::If::new(
                            match tested {
                                Some(value) => value,
                                None => self.test(test)?,
                            },
                            ast::Block(vec![action]),
                            ast::Block::default(),
                        )
                        .into()
                    } else {
                        action
                    }
                }
                Action::Until(test) => {
                    let condition = self.test(test)?;
                    self.until = Some((id, condition));
                    continue;
                }
                Action::Choose(index) => {
                    let decision = self.plan.decisions[index as usize];
                    if self.plan.bindings[decision.output.index()].is_some() {
                        self.choose(id, decision, body)?;
                        next_slot = 0;
                    }
                    continue;
                }
                Action::For { step, packed } => {
                    self.hoist(Site::Before(id), body);
                    self.for_loop(id, step, packed)?
                }
                Action::Omit
                | Action::Back
                | Action::Inline
                | Action::Build(_)
                | Action::Field
                | Action::Forward
                | Action::ImplicitReturn
                | Action::Iterator
                | Action::Member
                | Action::Header(_)
                | Action::Advance => {
                    continue;
                }
                Action::Declare(binding) => self.declare(binding),
                Action::Bind if self.plan.aside.contains(&id) => {
                    let RValue::Closure(literal) = self.expression(id)? else {
                        return Err(op.pc.issue(Refusal::Unsafe("function_literal")));
                    };
                    self.orphans.push((RcLocal::default(), literal));
                    continue;
                }
                // A helper's own call for a result nothing takes.
                Action::Bind
                    if op.effect == Effect::Call
                        && op.writes.len() == 1
                        && self.ir.values[op.writes.start as usize].uses == 0
                        && self.copied(id) =>
                {
                    match ast::untruncated(self.expression(id)?) {
                        RValue::Call(call) => call.into(),
                        RValue::MethodCall(call) => call.into(),
                        _ => return Err(op.pc.issue(Refusal::Unsafe("non_call_statement"))),
                    }
                }
                Action::Bind => {
                    // Luau sizes a standalone empty constructor from dotted
                    // field stores only. Printing t["k"] as t.k would change
                    // hash allocation, and possibly iteration order.
                    let unsized_fields = self.predicts_fields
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
                    let mut declared = Vec::new();
                    for value in op.writes.indices() {
                        let binding = self.plan.bindings[value]
                            .ok_or_else(|| op.pc.issue(Refusal::Unsafe("missing_binding")))?;
                        if self.plan.steps[i].declared {
                            self.locals[binding.index()].0.lock().4.declared = true;
                        }
                        if unsized_fields {
                            self.locals[binding.index()].0.lock().4.bracket_stores = true;
                        }
                        if self.plan.sites[binding.index()] == Site::At(id) {
                            declared.push(binding);
                        }
                        left.push(self.locals[binding.index()].clone().into());
                    }
                    // `local` takes all of the results or none.
                    let prefix = declared.len() == left.len();
                    if !prefix {
                        for binding in declared {
                            body.0.push(self.declare(binding));
                        }
                    }
                    let declaration = prefix
                        && opcode(self.ir.instruction(id)) == LOP_LOADNIL
                        && self.ir.values[op.writes.start as usize].uses == 0;
                    let values = if declaration {
                        if let [LValue::Local(local)] = &left[..] {
                            local.0.lock().4.assigned = true;
                        }
                        Vec::new()
                    } else {
                        vec![self.stored_value(id)?]
                    };
                    if let ([LValue::Local(local)], [RValue::Closure(closure)]) =
                        (&left[..], &values[..])
                        && let Some(name) = cfg::ssa::construct::function_binding(closure)
                    {
                        local.0.lock().add_source_binding(name);
                    }
                    let mut assign = Assign::new(left, values);
                    assign.prefix = prefix;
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
                Action::Guard {
                    test,
                    arm: first,
                    split,
                    after,
                } => {
                    self.hoist(Site::Before(id), body);
                    let mut condition = match self.keep(id, body)? {
                        Some(value) => value,
                        None => self.test(test)?,
                    };
                    let mut arm = ast::Block::default();
                    self.range(first.index(), split.index(), &mut arm)?;
                    let mut other = ast::Block::default();
                    self.range(split.index(), after.index(), &mut other)?;
                    break_last(&mut other);
                    if arm.0.is_empty() && !other.0.is_empty() {
                        // The jump past a condition that does nothing when true.
                        condition = super::decisions::negated(condition);
                        std::mem::swap(&mut arm, &mut other);
                    }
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
                    } else if arm.0.is_empty() {
                        match super::decisions::idle(condition) {
                            Some(statement) => statement,
                            None => continue,
                        }
                    } else {
                        ast::If::new(condition, arm, other).into()
                    }
                }
            };
            self.locate(id, &mut statement);
            if op.effect == Effect::Store
                && body.0.len() > first
                && let Some(previous) = body.0.last_mut()
                // A store of the caller is no field of the table a helper
                // returns to it.
                && node_origins::statement(previous).is_none_or(|table| {
                    self.globals.same_function(table.1, self.lines(op))
                })
                && fill(previous, &mut statement, &mut next_slot)
            {
                continue;
            }
            next_slot = 0;
            body.0.push(statement);
            if matches!(opcode(self.ir.instruction(id)), LOP_MOVE | LOP_SETUPVAL)
                && let [read] = self.plan.inputs(op)
                && self.ir.value(*read).uses == 1
            {
                exchange(&mut body.0);
            }
        }
        Ok(())
    }
}

/// `local t = a; a = b; b = t` is how Luau compiles `a, b = b, a`. Nothing else
/// reads the temporary.
fn exchange(statements: &mut Vec<Statement>) {
    let locals = |statement: &Statement| match statement {
        Statement::Assign(assign) => match (&assign.left[..], &assign.right[..]) {
            ([LValue::Local(to)], [RValue::Local(from)]) => {
                Some((assign.prefix, to.clone(), from.clone()))
            }
            _ => None,
        },
        _ => None,
    };
    let [.., first, second, third] = &statements[..] else {
        return;
    };
    let (Some((true, saved, a)), Some((false, into, b)), Some((false, last, read))) =
        (locals(first), locals(second), locals(third))
    else {
        return;
    };
    if into != a || last != b || read != saved || a == b {
        return;
    }
    let mut swap = Assign::new(
        vec![a.clone().into(), b.clone().into()],
        vec![b.into(), a.into()],
    );
    if let Some(origin) = node_origins::statement(second) {
        swap.node_origin = origin.snapshot();
    }
    statements.truncate(statements.len() - 3);
    statements.push(swap.into());
}

/// `else if not c then break end ... end` is `elseif c then ... else break end`.
fn break_last(block: &mut ast::Block) {
    if block.0.len() < 2
        || !matches!(&block.0[0], Statement::If(leave)
            if leave.else_block.lock().0.is_empty()
                && matches!(leave.then_block.lock().0[..], [Statement::Break(_)]))
    {
        return;
    }
    let body = block.0.split_off(1);
    let Some(Statement::If(leave)) = block.0.pop() else {
        unreachable!()
    };
    let ast::If {
        node_origin,
        condition,
        then_block,
        ..
    } = leave;
    let leave = std::mem::take(&mut *then_block.lock());
    let condition = ast::flatten_guards::negate(condition);
    block.0.push(
        ast::If::new(condition, ast::Block(body), leave)
            .from_branch(node_origin)
            .into(),
    );
}

/// The fields of a constructor go into it whether it declares its variable or
/// only stores into it: they are checked to read neither.
fn fill(previous: &mut Statement, statement: &mut Statement, next_slot: &mut usize) -> bool {
    let Statement::Assign(init) = previous else {
        return false;
    };
    let declares = std::mem::replace(&mut init.prefix, true);
    let filled = ast::rebuild_table_literals::fill_constructor(previous, statement, next_slot);
    if let Statement::Assign(init) = previous {
        init.prefix = declares;
    }
    filled
}
