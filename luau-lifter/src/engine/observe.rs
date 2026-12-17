//! Translate stable operation locations to the existing artifact schema.
//! Observation receives a checked plan. It cannot trigger re-planning.

use super::{
    ir::*,
    plan::{Action, RegionPlan},
};
use ast::{
    RcLocal,
    node_origins::{Input, Origin},
};
use cfg::provenance::{FunctionTrace, LiftedStatement};
use petgraph::stable_graph::NodeIndex;
use std::sync::Arc;

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct EngineReport {
    pub attempts: usize,
    pub functions: Vec<Route>,
    /// Decisions of the bytecode matcher only. Subsequent AST passes can
    /// remove calls, so final call counts still come from the emitter.
    pub closed_helpers: Vec<HelperDecision>,
    pub omitted_helper_decisions: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HelperDecision {
    pub attempt: usize,
    pub caller: usize,
    /// Complete list after evidence, arity and effect filtering. Absent
    /// for a nomination or budget rejection before this list exists.
    pub candidates: Vec<usize>,
    /// In result order, possibly several occurrences of the same helper.
    pub committed: Vec<usize>,
    /// Snapshot of the accepted substitutions, in the same order. Never
    /// infer a historical callsite or a surviving printed call from this.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<HelperMatch>,
    pub reason: &'static str,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HelperMatch {
    pub prototype: usize,
    pub evidence: &'static str,
    pub arguments: Vec<HelperArgument>,
    pub results: &'static str,
    /// Half-open range of caller instruction words for an embedded copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedded_pcs: Option<[usize; 2]>,
    /// A read outside the replaced interval, still evaluated in the caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retained_read_pc: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_prototype: Option<usize>,
}

/// Only identity and order are reported, never literal bytes or AST owners.
#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HelperArgument {
    Parameter { slot: u8 },
    Eager { ordinal: u8 },
    Literal,
    Unknown,
}

impl EngineReport {
    pub(super) fn helper(
        &mut self,
        caller: usize,
        candidates: impl Iterator<Item = usize>,
        matches: impl Iterator<Item = HelperMatch>,
        reason: &'static str,
    ) {
        if self.closed_helpers.len() >= 1024 {
            self.omitted_helper_decisions += 1;
            return;
        }
        let matches = matches.collect::<Vec<_>>();
        self.closed_helpers.push(HelperDecision {
            attempt: self.attempts,
            caller,
            candidates: candidates.collect(),
            committed: matches.iter().map(|m| m.prototype).collect(),
            matches,
            reason,
        });
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Route {
    pub attempt: usize,
    pub occurrence: usize,
    pub prototype: usize,
    pub words: usize,
    pub path: &'static str,
    pub pc: Option<u32>,
    pub verdict: &'static str,
    pub reason: &'static str,
}

impl EngineReport {
    pub(super) fn record(
        &mut self,
        occurrence: usize,
        prototype: usize,
        words: usize,
        issue: Option<Issue>,
    ) {
        let (path, verdict, reason) = match issue.map(|i| i.cause) {
            None => ("region", "accepted", "checked"),
            Some(Refusal::Unsupported(reason)) => ("cfg", "unsupported", reason),
            Some(Refusal::Unsafe(reason)) => ("cfg", "unsafe", reason),
            Some(Refusal::Budget(reason)) => ("cfg", "budget", reason),
        };
        self.functions.push(Route {
            attempt: self.attempts,
            occurrence,
            prototype,
            words,
            path,
            pc: issue.map(|i| i.pc.0),
            verdict,
            reason,
        });
    }
}

pub(super) struct Observer {
    function: Arc<str>,
    pub trace: Box<FunctionTrace>,
}

fn location(ir: &FunctionIr<'_>, id: OpId) -> (usize, usize) {
    let block = ir.op(id).block.index();
    (block, id.index() - ir.blocks[block].ops.start as usize)
}

impl Observer {
    pub fn new(
        ir: &FunctionIr<'_>,
        plan: &RegionPlan,
        function: &str,
        lines: &[Option<u32>],
        locals: &[RcLocal],
        upvalues: &[RcLocal],
        stack_size: u8,
    ) -> Self {
        let mut trace = Box::new(FunctionTrace::new(ir.proto.index(), function.to_owned()));
        trace.phase = "checked_plan";
        trace.instruction_count = ir.code.len();
        for (i, local) in upvalues.iter().enumerate() {
            trace.register(local, i, "incoming_upvalue");
        }
        // Scratch identities live in the current function's private range.
        // The caller restores the outer allocator after the function.
        let mut slots: Vec<RcLocal> = (0..stack_size).map(|_| RcLocal::default()).collect();
        for (i, value) in ir.values.iter().enumerate() {
            if value.definition == Definition::Parameter
                && let Some(id) = plan.bindings[i]
            {
                slots[value.reg.0 as usize] = locals[id.index()].clone();
            }
        }
        let parameter_count = ir
            .values
            .iter()
            .take_while(|v| v.definition == Definition::Parameter)
            .count();
        for (i, slot) in slots.iter().enumerate() {
            trace.register(
                slot,
                i,
                if i < parameter_count {
                    "parameter"
                } else {
                    "register"
                },
            );
        }
        // A binding may receive many SSA definitions. Give each version
        // its own trace id or the second write would overwrite the first.
        let mut owners = vec![false; locals.len()];
        let values: Vec<_> = plan
            .bindings
            .iter()
            .map(|id| {
                id.filter(|id| !std::mem::replace(&mut owners[id.index()], true))
                    .map(|id| locals[id.index()].clone())
                    .unwrap_or_default()
            })
            .collect();
        for (i, op) in ir.ops.iter().enumerate() {
            let id = OpId(i as u32);
            let (block, index) = location(ir, id);
            let mut pcs = Vec::new();
            if let Some(marker) = plan.steps[i].fastcall {
                pcs.push(ir.op(marker).pc.index());
            }
            pcs.push(op.pc.index());
            if op.closure.is_some() {
                pcs.extend(op.pc.index() + 1..op.end.index());
            }
            if matches!(op.form, Form::Boolean(_)) {
                pcs.extend(op.end.index() - 2..op.end.index());
            }
            if matches!(
                opcode(ir.instruction(id)),
                crate::op_code::OpCode::LOP_NAMECALL | crate::op_code::OpCode::LOP_NAMECALLUDATA
            ) {
                pcs.push(op.pc.index() + 2);
            }
            let mut source_lines: Vec<_> = pcs
                .iter()
                .filter_map(|&pc| lines.get(pc).copied().flatten())
                .collect();
            source_lines.sort_unstable();
            source_lines.dedup();
            let register = |slot: usize| slots[ir.values[slot].reg.0 as usize].stable_id();
            let mut dependencies: Vec<_> = ir
                .operands(id)
                .iter()
                .map(|v| values[v.index()].stable_id())
                .collect();
            let mut reads: Vec<_> = ir
                .operands(id)
                .iter()
                .map(|v| register(v.index()))
                .collect();
            let mut written: Vec<_> = op.writes.indices().map(register).collect();
            if let Some(site) = op.closure {
                for capture in &ir.captures[ir.closures[site.index()].captures.indices()] {
                    if let Capture::Parent(cell) = capture {
                        let local = upvalues[cell.index()].stable_id();
                        dependencies.push(local);
                        reads.push(local);
                    }
                }
            }
            match op.effect {
                Effect::ReadCell(cell) => {
                    let local = upvalues[cell.index()].stable_id();
                    dependencies.push(local);
                    reads.push(local);
                }
                Effect::WriteCell(cell) => written.push(upvalues[cell.index()].stable_id()),
                _ => {}
            }
            let kind = match plan.steps[i].action {
                Action::Statement
                    if opcode(ir.instruction(id)) == crate::op_code::OpCode::LOP_SETLIST =>
                {
                    "set_list"
                }
                Action::Guard { .. } => "if",
                Action::Member | Action::Choose(_) => "if",
                Action::Header(_) => "while",
                Action::Until(_) => "repeat",
                Action::Transfer { test: Some(_), .. } => "if",
                Action::Transfer { .. } => "break",
                Action::Back => "empty",
                Action::For { .. }
                    if opcode(ir.instruction(id)) == crate::op_code::OpCode::LOP_FORNPREP =>
                {
                    "numeric_for_prep"
                }
                Action::For { .. } => "generic_for_prep",
                Action::Advance => "for_step",
                Action::Return | Action::ImplicitReturn => "return",
                Action::Statement if op.effect == Effect::Call => "call",
                Action::Omit => "empty",
                _ => "assignment",
            };
            trace.statement(LiftedStatement {
                block,
                index,
                pcs,
                lines: source_lines,
                kind,
                read_registers: reads,
                written_registers: written,
            });
            for (offset, slot) in op.writes.indices().enumerate() {
                trace.definition(
                    &values[slot],
                    &slots[ir.values[slot].reg.0 as usize],
                    NodeIndex::new(block),
                    Some((index, offset)),
                    dependencies.clone(),
                );
            }
        }
        for (i, value) in ir.values.iter().enumerate() {
            let Definition::Join { block, inputs } = value.definition else {
                continue;
            };
            trace.definition(
                &values[i],
                &slots[value.reg.0 as usize],
                NodeIndex::new(block.index()),
                None,
                ir.incoming[inputs.indices()]
                    .iter()
                    .map(|arg| values[arg.value.index()].stable_id())
                    .collect(),
            );
            let predecessor = |arg: &Incoming| ir.edges[arg.edge.index()].source.index();
            let [a, b] = &ir.incoming[inputs.indices()] else {
                continue;
            };
            let accepted = |test: OpId| {
                let first = ir.op(test).block.index() + 1;
                match plan.steps[test.index()].action {
                    Action::Guard { arm, split, .. } => arm.index()..split.index(),
                    _ => first..first + 1,
                }
            };
            let Some(test) = plan
                .decision(ValueId(i as u32))
                .map(|decision| decision.head)
                .or_else(|| {
                    // The statement whose two arms each give one of the values.
                    ir.blocks[..block.index()].iter().find_map(|above| {
                        let test = OpId(above.ops.end.checked_sub(1)?);
                        let arms = accepted(test);
                        (matches!(plan.steps[test.index()].action, Action::Guard { after, .. } if after == block)
                            && arms.contains(&predecessor(a)) != arms.contains(&predecessor(b)))
                        .then_some(test)
                    })
                })
            else {
                continue;
            };
            let head = ir.op(test).block;
            let (yes, no) = if accepted(test).contains(&predecessor(a)) {
                (a, b)
            } else {
                (b, a)
            };
            trace.select_result(cfg::provenance::SelectResult {
                phase: "checked_plan",
                branch: head.index(),
                join: block.index(),
                binding: values[i].stable_id(),
                condition_bindings: ir
                    .operands(test)
                    .iter()
                    .map(|v| values[v.index()].stable_id())
                    .collect(),
                then_predecessor: predecessor(yes),
                else_predecessor: predecessor(no),
                then_value: values[yes.value.index()].stable_id(),
                else_value: values[no.value.index()].stable_id(),
            });
        }
        trace.pre_destruct_bindings = values
            .iter()
            .enumerate()
            .filter(|(i, _)| !matches!(ir.values[*i].definition, Definition::Alias(_)))
            .map(|(_, local)| local)
            .chain(upvalues)
            .map(RcLocal::stable_id)
            .collect();
        for (slot, value) in values.iter().enumerate() {
            let dest = match ir.values[slot].definition {
                Definition::Result(id)
                    if let Action::Declare(binding) = plan.steps[id.index()].action =>
                {
                    Some(binding)
                }
                _ => plan.bindings[slot],
            };
            if let Some(binding) = dest {
                let target = &locals[binding.index()];
                trace.local_map("checked_binding", value, target);
                target.inherit_source_bindings(value);
            }
        }
        trace.post_destruct_bindings = locals
            .iter()
            .chain(upvalues)
            .map(RcLocal::stable_id)
            .collect();
        Self {
            function: function.into(),
            trace,
        }
    }

    pub fn statement(&self, ir: &FunctionIr<'_>, id: OpId, origin: &mut Origin) {
        let (block, statement) = location(ir, id);
        if self.trace.dropped_records != 0 && !self.trace.lifted.contains_key(&(block, statement)) {
            origin.0.get_or_insert_default().incomplete = true;
            return;
        }
        origin.set_input(Input {
            function: self.function.clone(),
            block,
            statement,
            value: None,
        });
    }

    pub fn expression(
        &mut self,
        ir: &FunctionIr<'_>,
        id: OpId,
        kind: &'static str,
        origin: &mut Origin,
    ) {
        let (block, statement) = location(ir, id);
        // Statement observation precedes expressions and the trace never
        // releases slots. A missing statement implies no room for a value.
        if let Some(node) = self
            .trace
            .record_value(block, statement, &[1, 0], kind, None)
        {
            origin.set_input(Input {
                function: self.function.clone(),
                block,
                statement,
                value: Some(node),
            });
        } else {
            origin.0.get_or_insert_default().incomplete = true;
        }
    }
}
