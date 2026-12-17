//! Compiler-generated copies of a returned closure point back to the
//! same child prototype even when line tables and local names are absent.
//! This index only preserves possible bindings. Actual capture substitution
//! and result flow are rechecked against IR and the final syntax tree.

use super::{
    Choice,
    evidence::Evidence,
    summary::{Atom, Projection},
};
use crate::deserializer::{chunk::Chunk, function::Function};
use crate::engine::{analysis, ir::ProtoId};
use crate::instruction::Instruction;
use crate::op_code::OpCode::*;
use rustc_hash::FxHashMap;

struct Link {
    owner: usize,
    args: Vec<Atom>,
    child: ProtoId,
    end: usize,
}

#[derive(Default)]
pub(in crate::engine) struct Factories {
    owners: FxHashMap<usize, Link>,
    keep: Vec<usize>,
}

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

impl Factories {
    pub(in crate::engine) fn find(chunk: &Chunk<'_>) -> Self {
        let mut found = Self::default();
        let children = &chunk.functions[chunk.main].functions;
        if chunk.version != 9
            || chunk.functions.len() > 4096
            || !(2..=256).contains(&children.len())
        {
            return found;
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
            return found;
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
            found.owners.insert(
                id,
                Link {
                    owner,
                    args,
                    child,
                    end,
                },
            );
            found.keep.extend([id, owner, nested]);
        }
        found.keep.sort_unstable();
        found.keep.dedup();
        found
    }

    pub(in crate::engine) fn keeps(&self, id: usize) -> bool {
        !self.keep.is_empty() && self.keep.binary_search(&id).is_ok()
    }

    pub(super) fn owner(&self, id: usize) -> Option<usize> {
        self.owners.get(&id).map(|link| link.owner)
    }

    pub(super) fn choice(&self, caller: usize, helper: usize, owner: usize) -> Option<Choice> {
        let link = self.owners.get(&caller)?;
        (link.owner == owner).then(|| Choice {
            helper,
            outputs: 1,
            eager: 0,
            read_after: None,
            args: link.args.clone(),
            evidence: Evidence::Embedded {
                start: 0,
                end: link.end,
                child: Some(link.child),
                by_capture: true,
            },
            projection: Projection::All,
        })
    }
}
