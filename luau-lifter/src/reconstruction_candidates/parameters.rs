//! Debug parameter lifetimes name slots, never arbitrary source expressions.
//! A nested lifetime on the same register can identify a possible copy.
//! Ordered operations and the full substitution still need separate checks.

use crate::deserializer::function::{DebugLocal, Function};
use rustc_hash::FxHashSet;

fn outer(f: &Function, local: &DebugLocal) -> bool {
    local.register < f.num_parameters
        && local.start_pc == 0
        && local.end_pc >= f.instructions.len()
        && local.name_index > 0
}

pub(crate) fn parameter(f: &Function, register: u8) -> Option<&DebugLocal> {
    let mut names = f
        .debug_locals
        .iter()
        .filter(|local| local.register == register && outer(f, local));
    let first = names.next()?;
    names.next().is_none().then_some(first)
}

pub(crate) fn inner(f: &Function, local: &DebugLocal) -> bool {
    local.register < f.num_parameters
        && local.name_index > 0
        && local.start_pc < local.end_pc
        && local.end_pc < f.instructions.len()
}

pub(super) fn aliases(f: &Function) -> FxHashSet<usize> {
    let mut outer_names = [0usize; 256];
    for local in f.debug_locals.iter().filter(|d| outer(f, d)) {
        let entry = &mut outer_names[local.register as usize];
        *entry = if *entry == 0 {
            local.name_index
        } else {
            usize::MAX
        };
    }
    f.debug_locals
        .iter()
        .filter_map(|local| {
            let name = outer_names[local.register as usize];
            (inner(f, local)
                && local.start_pc == 0
                && name != 0
                && name != usize::MAX
                && name != local.name_index)
                .then_some(local.name_index)
        })
        .collect()
}

pub(super) fn contributes(f: &Function, names: &FxHashSet<usize>) -> bool {
    !names.is_empty()
        && f.debug_locals
            .iter()
            .any(|d| outer(f, d) && names.contains(&d.name_index))
}
