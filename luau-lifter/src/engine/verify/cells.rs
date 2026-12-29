//! A local a closure shares is one cell from its declaration on. The VM makes
//! that cell at the first capture and ends it with CLOSEUPVALS. Compiled
//! again, the source makes one for each time the declaration runs, so both
//! must agree on every path: nothing uses the variable once its cell is
//! closed, nothing else takes its register before, and the declaration never
//! runs again while the cell is open.

use super::super::{
    ir::*,
    plan::{Action, RegionPlan, Site},
};
use crate::op_code::OpCode::{LOP_MOVE, LOP_RETURN};

/// What may have become of a variable since its declaration.
const FRESH: u8 = 1;
const OPEN: u8 = 2;
const CLOSED: u8 = 4;
/// Closed by the operation before.
const JUST: u8 = 8;

struct Cell {
    binding: BindingId,
    reg: Reg,
}

/// The variables closures share, and whether each binding is one.
pub(super) fn check(ir: &FunctionIr<'_>, plan: &RegionPlan) -> Result<Vec<bool>, Issue> {
    let mut cells: Vec<Cell> = Vec::new();
    let mut shared = Vec::new();
    for site in &ir.closures {
        let op = ir.op(site.op);
        let mut reads = op.reads.indices();
        for capture in &ir.captures[site.captures.indices()] {
            if matches!(capture, Capture::Parent(_)) {
                continue;
            }
            let read = reads
                .next()
                .ok_or_else(|| op.pc.issue(Refusal::Unsafe("capture_protocol")))?;
            if !matches!(capture, Capture::Reference(_)) {
                continue;
            }
            let value = plan.inputs[read];
            let binding = plan.bindings[value.index()]
                .ok_or_else(|| op.pc.issue(Refusal::Unsupported("unbound_cell")))?;
            let reg = ir.value(value).reg;
            shared.resize(plan.binding_count, false);
            shared[binding.index()] = true;
            if !cells.iter().any(|cell| cell.binding == binding) {
                cells.push(Cell { binding, reg });
            }
        }
    }
    for cell in &cells {
        follow(ir, plan, cell)?;
    }
    Ok(shared)
}

fn follow(ir: &FunctionIr<'_>, plan: &RegionPlan, cell: &Cell) -> Result<(), Issue> {
    let blocks = ir.blocks.len();
    let site = plan.sites[cell.binding.index()];
    // A block every entry of which declares the variable again.
    let declares_at = |block: usize, source: usize| match site {
        Site::Loop(index) => {
            let head = plan.loops[index as usize].head.index();
            block == head && source < head
        }
        Site::At(id) => {
            matches!(plan.steps[id.index()].action, Action::For { .. })
                && block == ir.op(id).block.index() + 1
        }
        _ => false,
    };
    let mut entry = vec![0u8; blocks];
    let mut leaves = vec![0u8; blocks];
    if site == Site::Parameter {
        entry[0] = FRESH;
    }
    loop {
        let mut changed = false;
        for block in 0..blocks {
            let mut state = if block == 0 { entry[0] } else { 0 };
            for edge in &ir.blocks[block].incoming {
                let source = ir.edges[edge.index()].source.index();
                state |= if declares_at(block, source) {
                    FRESH
                } else {
                    leaves[source]
                };
            }
            entry[block] = state;
            for i in ir.blocks[block].ops.indices() {
                state = step(ir, plan, cell, site, OpId(i as u32), state).0;
            }
            changed |= leaves[block] != state;
            leaves[block] = state;
        }
        if !changed {
            break;
        }
    }
    for block in 0..blocks {
        for edge in &ir.blocks[block].incoming {
            let source = ir.edges[edge.index()].source.index();
            if declares_at(block, source) && leaves[source] & OPEN != 0 {
                let pc = ir.ops[ir.blocks[block].ops.start as usize].pc;
                return Err(pc.issue(Refusal::Unsupported("shared_cell_lifetime")));
            }
        }
        let mut state = entry[block];
        for i in ir.blocks[block].ops.indices() {
            let (next, sound) = step(ir, plan, cell, site, OpId(i as u32), state);
            if !sound {
                return Err(ir.ops[i]
                    .pc
                    .issue(Refusal::Unsupported("shared_cell_lifetime")));
            }
            state = next;
        }
    }
    Ok(())
}

/// The states after one operation, and whether it agrees with the source.
fn step(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    cell: &Cell,
    site: Site,
    id: OpId,
    mut state: u8,
) -> (u8, bool) {
    let op = ir.op(id);
    if ir.unreachable(op.block) {
        return (state, true);
    }
    let mut sound = true;
    // `return x` closes the cell of `x` and then reads the register.
    let returns = state & JUST != 0 && opcode(ir.instruction(id)) == LOP_RETURN;
    state &= !JUST;
    // A read of the register, whatever the plan makes of the copy.
    if ir
        .operands(id)
        .iter()
        .any(|&read| plan.bindings[read.index()] == Some(cell.binding))
    {
        sound &= state & CLOSED == 0 || returns;
    }
    if state & OPEN != 0 {
        sound &= ir.operands(id).iter().all(|&read| {
            ir.value(read).reg != cell.reg
                || plan.bindings[read.index()] == Some(cell.binding)
                || partial(ir, plan, read, cell)
        });
    }
    if let Effect::Close(first) = op.effect
        && first <= cell.reg
        && state & OPEN != 0
    {
        let just = if state & CLOSED == 0 { JUST } else { 0 };
        state = state & !OPEN | CLOSED | just;
    }
    let captures = op.closure.is_some_and(|site| {
        let mut reads = op.reads.indices();
        ir.captures[ir.closures[site.index()].captures.indices()]
            .iter()
            .any(|capture| match capture {
                Capture::Parent(_) => false,
                Capture::Value(_) => {
                    reads.next();
                    false
                }
                Capture::Reference(_) => reads.next().is_some_and(|read| {
                    plan.bindings[plan.inputs[read].index()] == Some(cell.binding)
                }),
            })
    });
    let declares = match site {
        Site::At(at) | Site::Before(at) => {
            at == id && !matches!((site, plan.steps[id.index()].action), (Site::At(_), Action::For { .. }))
        }
        _ => false,
    };
    // `local function f` is its own cell: the store comes before the capture.
    if declares {
        sound &= state & OPEN == 0;
        state = FRESH;
    }
    for slot in op.writes.indices() {
        if plan.bindings[slot] == Some(cell.binding) {
            sound &= declares || state & CLOSED == 0;
            sound &= state & OPEN == 0 || ir.values[slot].reg == cell.reg || moved(ir, id, slot, cell);
        } else if ir.values[slot].reg == cell.reg {
            // A MOVE the plan forwards still writes the register.
            sound &= state & OPEN == 0 || partial(ir, plan, ValueId(slot as u32), cell);
        }
    }
    if let Some(kept) = plan.kept(id)
        && plan.bindings[kept.output.index()] == Some(cell.binding)
    {
        sound &= declares || state & CLOSED == 0;
    }
    if captures {
        sound &= state & CLOSED == 0 && state != 0;
        state = OPEN;
    }
    (state, sound)
}

/// Whether a result made elsewhere goes down to the cell at once: what a
/// closure shares is its register, and no other.
fn moved(ir: &FunctionIr<'_>, id: OpId, slot: usize, cell: &Cell) -> bool {
    let mut value = ValueId(slot as u32);
    for at in id.index() + 1..ir.blocks[ir.op(id).block.index()].ops.end as usize {
        let copy = OpId(at as u32);
        if opcode(ir.instruction(copy)) != LOP_MOVE {
            return false;
        }
        if ir.operands(copy) == [value] {
            value = ValueId(ir.op(copy).writes.start);
            if ir.value(value).reg == cell.reg {
                return true;
            }
        }
    }
    false
}

fn op_may_observe_cell(op: &Op) -> bool {
    op.closure.is_some()
        || matches!(
            op.effect,
            Effect::Lookup
                | Effect::Store
                | Effect::Dynamic
                | Effect::Call
                | Effect::WriteCell(_)
                | Effect::Close(_)
                | Effect::FastPath
        )
}

/// Whether a value is an operand of the one expression stored in the variable.
/// Luau computes `x = a and b` in the register of `x`, and does so again.
/// While `cell` is open, deferring the store of an earlier operand until the
/// decision finishes is sound only when no reachable operation before the end
/// of the decision can observe `cell`.
fn partial(ir: &FunctionIr<'_>, plan: &RegionPlan, value: ValueId, cell: &Cell) -> bool {
    if plan.bindings[value.index()].is_some() {
        return false;
    }
    let (start_block, start_op) = match ir.value(value).definition {
        Definition::Result(op) => (ir.op(op).block.index(), op.index() + 1),
        Definition::Join { block, .. } => {
            (block.index(), ir.blocks[block.index()].ops.start as usize)
        }
        _ => return false,
    };
    plan.decisions.iter().any(|decision| {
        if plan.bindings[decision.output.index()] != Some(cell.binding) {
            return false;
        }
        let Definition::Join { inputs, .. } = ir.value(decision.output).definition else {
            return false;
        };
        if !ir.incoming[inputs.indices()]
            .iter()
            .any(|input| input.value == value)
        {
            return false;
        }
        let last = decision.last.index();
        if start_block > last {
            return false;
        }
        let span = last - start_block + 1;
        let mut reachable = vec![false; span];
        reachable[0] = true;
        for offset in 0..span {
            if !reachable[offset] {
                continue;
            }
            let block = start_block + offset;
            let ops = ir.blocks[block].ops;
            let from = if offset == 0 {
                start_op
            } else {
                ops.start as usize
            };
            for i in from..ops.end as usize {
                let id = OpId(i as u32);
                if op_may_observe_cell(ir.op(id))
                    || ir
                        .operands(id)
                        .iter()
                        .any(|&read| plan.bindings[read.index()] == Some(cell.binding))
                {
                    return false;
                }
            }
            for edge in ir.successors(BlockId(block as u32)) {
                let target = edge.target.index();
                if start_block < target && target <= last {
                    reachable[target - start_block] = true;
                }
            }
        }
        true
    })
}
