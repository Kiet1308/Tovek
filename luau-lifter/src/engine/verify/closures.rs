//! Certify the register-to-cell boundary of a closure before allocating
//! a syntax node. An ordinary COPY can only refer to an immutable binding.
//! Parent captures retain the cell, including mutations by a sibling.

use super::super::{
    ir::*,
    plan::{Action, RegionPlan},
};
use crate::{instruction::Instruction, op_code::OpCode::*};

pub(super) fn check(ir: &FunctionIr<'_>, plan: &RegionPlan, id: OpId) -> Result<(), Issue> {
    let op = ir.op(id);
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
            Action::Bind | Action::Inline | Action::Update(_)
        )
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
                if ir.reads[read] != value
                    || ir.value(value).reg != Reg(b)
                    || plan.bindings[source.index()].is_none()
                {
                    return Err(bad());
                }
                if source.0 == writes.start {
                    return Err(op.pc.issue(Refusal::Unsupported("recursive_capture")));
                }
            }
            (Capture::Reference(cell), 1) if !site.shared_constant => {
                let read = reads.next().ok_or_else(bad)?;
                let source = ir.reads[read];
                if plan.inputs[read] != source
                    || plan.bindings[source.index()].is_none()
                    || ir.value(source).reg != Reg(b)
                    || writes.start == source.0
                    || !matches!(ir.cells.get(cell.index()), Some(Cell::Local { reg, .. }) if *reg == Reg(b))
                {
                    return Err(bad());
                }
            }
            _ => return Err(bad()),
        }
    }
    if reads.next().is_some() {
        return Err(bad());
    }
    Ok(())
}

/// For a straight-line frame a captured cell may live until a close or
/// the return. All its uses must be captures of that very cell. A read,
/// write or value copy by the parent needs the general cell analysis.
pub(super) fn lifetimes(ir: &FunctionIr<'_>, plan: &RegionPlan) -> Result<(), Issue> {
    if !ir
        .cells
        .iter()
        .any(|cell| matches!(cell, Cell::Local { .. }))
    {
        return Ok(());
    }
    if ir.blocks.len() != 1 {
        return Err(Pc(0).issue(Refusal::Unsupported("conditional_cell")));
    }
    struct Open {
        cell: CellId,
        reg: Reg,
        value: ValueId,
        references: u32,
    }
    let mut open = Vec::<Open>::new();
    let complete = |slot: &Open| ir.value(slot.value).uses == slot.references;
    for (i, op) in ir.ops.iter().enumerate() {
        let fail = || op.pc.issue(Refusal::Unsupported("parent_cell_access"));
        if let Effect::Close(first) = op.effect {
            if plan.steps[i].action != Action::Omit
                || open.iter().any(|s| s.reg >= first && !complete(s))
            {
                return Err(fail());
            }
            open.retain(|slot| slot.reg < first);
            continue;
        }
        if op
            .writes
            .indices()
            .any(|slot| open.iter().any(|s| s.reg == ir.values[slot].reg))
        {
            return Err(fail());
        }
        let Some(index) = op.closure else { continue };
        let site = &ir.closures[index.index()];
        let mut reads = ir.operands(site.op).iter();
        for capture in &ir.captures[site.captures.indices()] {
            if matches!(capture, Capture::Parent(_)) {
                continue;
            }
            let &value = reads.next().ok_or_else(fail)?;
            let Capture::Reference(cell) = *capture else {
                continue;
            };
            let reg = ir.value(value).reg;
            if let Some(known) = open.iter_mut().find(|s| s.reg == reg) {
                if known.cell != cell || known.value != value {
                    return Err(fail());
                }
                known.references += 1;
            } else {
                if ir.cells.get(cell.index())
                    != Some(&Cell::Local {
                        reg,
                        first_site: index,
                    })
                {
                    return Err(fail());
                }
                open.push(Open {
                    cell,
                    reg,
                    value,
                    references: 1,
                });
            }
        }
    }
    if let Some(cell) = open.iter().find(|s| !complete(s)) {
        let Cell::Local { first_site, .. } = ir.cells[cell.cell.index()] else {
            unreachable!()
        };
        let pc = ir.op(ir.closures[first_site.index()].op).pc;
        return Err(pc.issue(Refusal::Unsupported("parent_cell_access")));
    }
    Ok(())
}
