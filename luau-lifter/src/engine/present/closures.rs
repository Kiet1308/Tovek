//! Allocate each child once and in bytecode order. This order is what the
//! scheduler, sharing analysis and static occurrence paths all consume.

use super::super::{driver::lift::Handle, ir::*, plan::RegionPlan, verify::Checked};
use crate::{
    deserializer::chunk::Chunk,
    instruction::Instruction,
    lifter::constructors::{Child, Site},
};
use ast::{RcLocal, Upvalue};
use by_address::ByAddress;

pub(super) fn instantiate(
    checked: &Checked<'_, '_>,
    chunk: &Chunk<'_>,
    parent: Option<&str>,
    preallocated: Option<&[(usize, Handle)]>,
) -> Vec<Child> {
    let (ir, _) = checked.parts();
    ir.closures
        .iter()
        .map(|site| {
            let pc = ir.op(site.op).pc.index();
            if let Some(handles) = preallocated {
                let pos = handles
                    .binary_search_by_key(&pc, |&(site_pc, _)| site_pc)
                    .expect("preallocated closure handle for site pc");
                return (ByAddress(handles[pos].1.clone()), site.child.index(), None);
            }
            let Instruction::AD { d, .. } = ir.instruction(site.op) else {
                unreachable!()
            };
            let location = Site {
                parent: ir.proto.index(),
                child: site.child.index(),
                pc,
                constant: site.shared_constant.then_some(d as usize),
            };
            location.instantiate(
                &chunk.functions[site.child.index()],
                &chunk.string_table,
                parent,
            )
        })
        .collect()
}

pub(super) fn captures(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    index: ClosureSiteId,
    locals: &[RcLocal],
    parents: &[RcLocal],
    copied: bool,
) -> Vec<Upvalue> {
    let site = &ir.closures[index.index()];
    let mut reads = plan.inputs(ir.op(site.op)).iter();
    ir.captures[site.captures.indices()]
        .iter()
        .map(|capture| match capture {
            Capture::Value(_) => {
                let input = reads.next().unwrap();
                let binding = plan.bindings[input.index()].unwrap();
                Upvalue::Copy(locals[binding.index()].clone())
            }
            Capture::Parent(cell) => Upvalue::Ref(parents[cell.index()].clone()),
            Capture::Reference(_) => {
                let binding = plan.bindings[reads.next().unwrap().index()].unwrap();
                let local = &locals[binding.index()];
                // What a copy of a helper captures is an argument of its call.
                if !copied {
                    local.0.lock().4.assigned = true;
                }
                Upvalue::Ref(local.clone())
            }
        })
        .collect()
}
