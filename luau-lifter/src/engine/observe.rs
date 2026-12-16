//! Translate stable operation locations to the existing artifact schema.
//! Observation receives a checked plan. It cannot trigger re-planning.

use super::{
    ir::*,
    plan::{Action, RegionPlan},
};
use ast::{RcLocal, node_origins::Input};
use cfg::provenance::{FunctionTrace, LiftedStatement, ValueOrigin};
use petgraph::stable_graph::NodeIndex;
use std::sync::Arc;

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct EngineReport {
    pub attempts: usize,
    pub functions: Vec<Route>,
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
        let values: Vec<_> = plan
            .bindings
            .iter()
            .map(|id| id.map(|id| locals[id.index()].clone()).unwrap_or_default())
            .collect();
        for (i, op) in ir.ops.iter().enumerate() {
            let id = OpId(i as u32);
            let (block, index) = location(ir, id);
            let mut pcs = Vec::new();
            if let Some(marker) = plan.steps[i].fastcall {
                pcs.push(ir.op(marker).pc.index());
            }
            pcs.push(op.pc.index());
            if op.comparison.is_some() {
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
                Action::Guard { .. } => "if",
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
        trace.pre_destruct_bindings = locals
            .iter()
            .chain(upvalues)
            .map(RcLocal::stable_id)
            .collect();
        trace.post_destruct_bindings = trace.pre_destruct_bindings.clone();
        Self {
            function: function.into(),
            trace,
        }
    }

    pub fn statement(&self, ir: &FunctionIr<'_>, id: OpId) -> Input {
        let (block, statement) = location(ir, id);
        Input {
            function: self.function.clone(),
            block,
            statement,
            value: None,
        }
    }

    pub fn expression(&mut self, ir: &FunctionIr<'_>, id: OpId, kind: &'static str) -> Input {
        let mut input = self.statement(ir, id);
        let node = self.trace.values.len();
        self.trace.values.push(ValueOrigin {
            id: node,
            block: input.block,
            statement: input.statement,
            path: vec![1, 0],
            kind,
            binding: None,
            children: Vec::new(),
        });
        input.value = Some(node);
        input
    }
}
