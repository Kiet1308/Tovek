//! Certify the register-to-cell boundary of a closure before allocating
//! a syntax node. An ordinary COPY can only refer to an immutable binding.
//! Parent captures retain the cell, including mutations by a sibling.

use super::super::{
    ir::*,
    plan::{Action, RegionPlan},
};
use super::{control::Scopes, variables::Variables};
use crate::{instruction::Instruction, op_code::OpCode::*};

pub(super) fn check(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    variables: &Variables,
    shared: &[bool],
    scopes: &Scopes,
    id: OpId,
) -> Result<(), Issue> {
    let op = ir.op(id);
    let in_scope = |binding: BindingId| {
        if scopes.declares(ir, plan, plan.sites[binding.index()], id) {
            Ok(())
        } else {
            Err(op.pc.issue(Refusal::Unsafe("binding_scope")))
        }
    };
    let bad = || op.pc.issue(Refusal::Unsafe("capture_protocol"));
    let site = ir
        .closures
        .get(op.closure.ok_or_else(bad)?.index())
        .ok_or_else(bad)?;
    let writes = op.writes;
    if site.op != id
        || site.shared_constant != (opcode(ir.instruction(id)) == LOP_DUPCLOSURE)
        || site.captures.len() + 1 != op.end.index() - op.pc.index()
        || writes.len() != 1
        || !matches!(
            plan.steps[id.index()].action,
            Action::Bind | Action::Inline
        )
    {
        return Err(bad());
    }
    // `local function f` may name itself: the VM stores the closure first.
    if ir.operands(id).iter().any(|read| read.0 == writes.start)
        && plan.steps[id.index()].action != Action::Bind
    {
        return Err(bad());
    }
    let mut reads = op.reads.indices();
    for (offset, capture) in ir.captures[site.captures.indices()].iter().enumerate() {
        let Instruction::BC {
            op_code: LOP_CAPTURE,
            a,
            b,
            ..
        } = ir.code[op.pc.index() + offset + 1]
        else {
            return Err(bad());
        };
        match (*capture, a) {
            (Capture::Parent(cell), 2) if ir.cells.get(cell.index()) == Some(&Cell::Upvalue(b)) => {
            }
            (Capture::Value(value), 0) => {
                let read = reads.next().ok_or_else(bad)?;
                let source = plan.inputs[read];
                let binding = plan.bindings[source.index()].ok_or_else(bad)?;
                if ir.reads[read] != value || ir.value(value).reg != Reg(b) {
                    return Err(bad());
                }
                in_scope(binding)?;
                // Another function stores into a shared one when it likes.
                if shared.get(binding.index()) == Some(&true)
                    || !variables.settled(ir, plan, binding, id, value.0 == writes.start)
                {
                    return Err(op.pc.issue(Refusal::Unsupported("captured_variable")));
                }
            }
            (Capture::Reference(cell), 1) if !site.shared_constant => {
                let read = reads.next().ok_or_else(bad)?;
                let source = ir.reads[read];
                let binding = plan.bindings[source.index()].ok_or_else(bad)?;
                if plan.inputs[read] != source
                    || ir.value(source).reg != Reg(b)
                    || !matches!(ir.cells.get(cell.index()), Some(Cell::Local { reg, .. }) if *reg == Reg(b))
                {
                    return Err(bad());
                }
                in_scope(binding)?;
            }
            _ => return Err(bad()),
        }
    }
    if reads.next().is_some() {
        return Err(bad());
    }
    Ok(())
}
