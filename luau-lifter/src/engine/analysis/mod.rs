//! From verified instruction streams to SSA and ordered observations.
//! Failing a bounded specialization leaves the general CFG path untouched.

#[cfg(test)]
mod full;
mod layout;
mod loops;
mod operations;
mod ssa;
mod workspace;
pub(super) use workspace::Workspace;
#[cfg(test)]
mod tests;

use super::ir::*;
use crate::{
    deserializer::{constant::Constant, function::Function},
    instruction::Instruction,
    op_code::OpCode::*,
    temporaries::Access,
};
pub(super) use layout::fits_direct;
use ssa::Versions;

pub(super) fn build(proto: ProtoId, f: &Function) -> Result<FunctionIr<'_>, Issue> {
    construct(proto, f, false, &mut Workspace::default())
}

pub(super) fn for_output(proto: ProtoId, f: &Function) -> Result<FunctionIr<'_>, Issue> {
    construct(proto, f, true, &mut Workspace::default())
}

/// Exact `(pc, child_proto, dup_constant)` closure sites in reachable blocks
/// matching `construct(..., for_output = true)`.
pub(super) fn reachable_closures<'a>(
    proto: ProtoId,
    f: &'a Function,
    workspace: &mut Workspace<'a>,
) -> Result<Vec<(usize, usize, Option<usize>)>, Issue> {
    let ir = layout::layout(proto, f, true, workspace)?;
    let mut sites = Vec::new();
    for at in 0..ir.ops.len() {
        let id = OpId(at as u32);
        let op = ir.op(id);
        if ir.unreachable(op.block) {
            continue;
        }
        let Instruction::AD {
            op_code: op_code @ (LOP_NEWCLOSURE | LOP_DUPCLOSURE),
            d,
            ..
        } = ir.instruction(id)
        else {
            continue;
        };
        let shared = op_code == LOP_DUPCLOSURE;
        let child = if shared {
            match f.constants.get(d as usize) {
                Some(Constant::Closure(child)) => Some(*child),
                _ => None,
            }
        } else {
            f.functions.get(d as usize).copied()
        };
        let Some(child) = child.and_then(|p| usize::try_from(p).ok()) else {
            return Err(op.pc.issue(Refusal::Unsafe("child_prototype")));
        };
        sites.push((op.pc.index(), child, shared.then_some(d as usize)));
    }
    Ok(sites)
}

fn construct<'a>(
    proto: ProtoId,
    f: &'a Function,
    for_output: bool,
    workspace: &mut Workspace<'a>,
) -> Result<FunctionIr<'a>, Issue> {
    let mut ir = layout::layout(proto, f, for_output, workspace)?;
    let versions = &mut workspace.versions;
    versions.start(&mut ir, f.max_stack_size, f.num_parameters)?;
    let mut open = None;
    let refs = &mut workspace.refs;
    refs.clear();
    for at in 0..ir.ops.len() {
        let id = OpId(at as u32);
        let pc = ir.op(id).pc;
        let block = ir.op(id).block;
        let instruction = ir.instruction(id);
        let form = ir.ops[at].form;
        if for_output && ir.unreachable(block) {
            let reads = ir.reads.len();
            let writes = ir.values.len();
            ir.ops[at].reads = Span::between(reads, reads);
            ir.ops[at].writes = Span::between(writes, writes);
            continue;
        }
        ir.ops[at].effect = match form {
            Form::Boolean(_) => Effect::Dynamic,
            Form::For(_) | Form::Advance => Effect::Control,
            Form::Plain => operations::effect(instruction),
        };
        let arity = operations::arity(&ir, id);
        let base = operations::open_operand(&mut ir, id, arity.open_input, &mut open)?;
        let first_read = ir.reads.len();
        let mut first_write = None;
        let mut result = Ok(());
        let code = ir.code;
        let mut operand = |access, r| {
            if result.is_err() {
                return;
            }
            result = match access {
                Access::Read | Access::Copy => {
                    versions.read(&mut ir, block, Reg(r), pc).map(|value| {
                        ir.reads.push(value);
                    })
                }
                Access::Write => versions
                    .write(&mut ir, block, Reg(r), Definition::Result(id), pc)
                    .map(|value| {
                        first_write.get_or_insert(value.index());
                    }),
            };
        };
        let known = match form {
            Form::For(pair) => {
                loops::operands(pair, &mut operand);
                true
            }
            Form::Advance => true,
            _ => operations::operands(code, pc.index(), base, &mut operand),
        };
        if let Form::Boolean(comparison) = form {
            operand(Access::Write, comparison.result.0);
        }
        result?;
        if form == Form::Advance {
            loops::renew(&ir, id, |reg, value| versions.hold(block, reg, value, pc))?;
        }
        if !known {
            return Err(pc.issue(Refusal::Unsupported("operand_protocol")));
        }
        if let Some((base, demand)) = arity.result {
            let pack = PackId(ir.packs.len() as u32);
            ir.packs.push(Pack {
                producer: id,
                base,
                demand,
                open_consumer: None,
            });
            ir.ops[at].produces = Some(pack);
            if demand == Demand::Open {
                open = Some(pack);
            }
        }
        ir.ops[at].writes = Span::between(first_write.unwrap_or(ir.values.len()), ir.values.len());
        match instruction {
            Instruction::AD {
                op_code: LOP_NEWCLOSURE | LOP_DUPCLOSURE,
                ..
            } => {
                closure(&mut ir, f, id, versions, refs, for_output)?;
            }
            Instruction::BC {
                op_code: LOP_CLOSEUPVALS,
                a,
                ..
            } => {
                if ir.blocks.len() == 1 {
                    refs.retain(|(reg, _)| reg.0 < a);
                }
            }
            _ => {}
        }
        ir.ops[at].reads = Span::between(first_read, ir.reads.len());
        if ir.reads.len() > ssa::MAX_OPERANDS {
            return Err(pc.issue(Refusal::Budget("operands")));
        }
    }
    if let Some(pack) = open {
        let pc = ir.op(ir.packs[pack.index()].producer).pc;
        return Err(pc.issue(Refusal::Unsupported("unconsumed_pack")));
    }
    versions.seal(&mut ir)?;
    Ok(ir)
}

fn closure(
    ir: &mut FunctionIr<'_>,
    f: &Function,
    id: OpId,
    versions: &mut Versions,
    refs: &mut Vec<(Reg, CellId)>,
    for_output: bool,
) -> Result<(), Issue> {
    let op = ir.op(id);
    let (pc, end, block) = (op.pc, op.end, op.block);
    let Instruction::AD { op_code, d, .. } = ir.instruction(id) else {
        return Err(pc.issue(Refusal::Unsafe("expected_closure")));
    };
    let shared_constant = op_code == LOP_DUPCLOSURE;
    let proto = if shared_constant {
        match f.constants.get(d as usize) {
            Some(Constant::Closure(child)) => Some(*child),
            _ => None,
        }
    } else {
        f.functions.get(d as usize).copied()
    };
    let child = proto
        .and_then(|p| u32::try_from(p).ok())
        .map(ProtoId)
        .ok_or_else(|| pc.issue(Refusal::Unsafe("child_prototype")))?;
    let site = ClosureSiteId(ir.closures.len() as u32);
    let start = ir.captures.len();
    for at in pc.index() + 1..end.index() {
        let Instruction::BC {
            op_code: LOP_CAPTURE,
            a,
            b,
            ..
        } = ir.code[at]
        else {
            return Err(pc.issue(Refusal::Unsafe("capture_word")));
        };
        let reg = Reg(b);
        let capture = match a {
            0 | 1 => {
                let value = versions.read(ir, block, reg, pc)?;
                ir.reads.push(value);
                if a == 0 {
                    Capture::Value(value)
                } else {
                    // With branches one cell stands for all a register ever
                    // has. The replay tells them apart by their variables.
                    if ir.blocks.len() != 1 && !for_output {
                        return Err(pc.issue(Refusal::Unsupported("conditional_cell_lifetime")));
                    }
                    let cell = refs
                        .iter()
                        .find(|(r, _)| *r == reg)
                        .map(|&(_, cell)| cell)
                        .unwrap_or_else(|| {
                            let cell = CellId(ir.cells.len() as u32);
                            ir.cells.push(Cell::Local {
                                reg,
                                first_site: site,
                            });
                            refs.push((reg, cell));
                            cell
                        });
                    Capture::Reference(cell)
                }
            }
            2 if b < f.num_upvalues => Capture::Parent(CellId(u32::from(b))),
            _ => return Err(pc.issue(Refusal::Unsafe("capture_slot"))),
        };
        ir.captures.push(capture);
    }
    ir.closures.push(ClosureSite {
        op: id,
        child,
        shared_constant,
        captures: Span::between(start, ir.captures.len()),
    });
    ir.ops[id.index()].closure = Some(site);
    Ok(())
}
