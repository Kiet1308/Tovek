//! Compiler-generated copies of a returned closure point back to the
//! same child prototype even when line tables and local names are absent.
//! This index only preserves possible bindings. Actual capture substitution
//! and result flow are rechecked against IR and the final syntax tree.

use super::{Invocation, RetainedCalls, evidence::Evidence};
use crate::deserializer::{chunk::Chunk, function::Function};
use crate::engine::{analysis, ir::ProtoId};
use crate::instruction::Instruction;
use crate::op_code::OpCode::*;
use rustc_hash::FxHashMap;

fn child(f: &Function) -> Option<usize> {
    if !f.debug_locals.is_empty()
        || f.is_vararg
        || f.num_upvalues != 0
        || !(1..=16).contains(&f.num_parameters)
        || f.max_stack_size > 64
        || f.instructions.len() > 64
        || f.functions.len() != 1
    {
        return None;
    }
    let Instruction::AD {
        op_code: LOP_NEWCLOSURE,
        d: 0,
        ..
    } = f.instructions.first()?
    else {
        return None;
    };
    Some(f.functions[0])
}

pub(super) fn collect(chunk: &Chunk<'_>, found: &mut RetainedCalls) {
    let children = &chunk.functions[chunk.main].functions;
    if !(2..=256).contains(&children.len()) {
        return;
    }
    let mut owners = FxHashMap::default();
    for &id in children {
        let f = &chunk.functions[id];
        let Some(nested) = child(f) else { continue };
        let width = usize::from(chunk.functions[nested].num_upvalues);
        if width == usize::from(f.num_parameters)
            && f.instructions.len() == width + 2
            && matches!(
                f.instructions.last(),
                Some(Instruction::BC {
                    op_code: LOP_RETURN,
                    b: 2,
                    ..
                })
            )
        {
            owners
                .entry(nested)
                .and_modify(|x| *x = None)
                .or_insert(Some(id));
        }
    }
    if owners.is_empty() {
        return;
    }
    for &id in children {
        let f = &chunk.functions[id];
        let Some(nested) = child(f) else { continue };
        let Some(&Some(owner)) = owners.get(&nested) else {
            continue;
        };
        let h = &chunk.functions[owner];
        if id == owner
            || h.line_defined != f.line_defined && h.function_name != 0 && f.function_name != 0
            || f.instructions.len() <= h.instructions.len()
            || !matches!(
                f.instructions.get(h.instructions.len() - 1),
                Some(Instruction::BC {
                    op_code: LOP_MOVE,
                    ..
                })
            )
        {
            continue;
        }
        let (Ok(original), Ok(copy)) = (
            analysis::build(ProtoId(owner as u32), h),
            analysis::build(ProtoId(id as u32), f),
        ) else {
            continue;
        };
        let Some((args, child, end)) =
            super::embedded::closure::by_capture(&original, &copy, h.num_parameters)
        else {
            continue;
        };
        if child.index() != nested {
            continue;
        }
        found.retain(
            id,
            Invocation {
                owner,
                args,
                eager: 0,
                evidence: Evidence::Embedded {
                    start: 0,
                    end,
                    child: Some(child),
                    by_capture: true,
                },
            },
        );
        found.bindings.push(nested);
    }
}
