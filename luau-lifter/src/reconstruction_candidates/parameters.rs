//! Debug parameter lifetimes name slots, never arbitrary source expressions.
//! A nested lifetime on the same register can identify a possible copy.
//! Ordered operations and the full substitution still need separate checks.

use crate::deserializer::function::{DebugLocal, Function};
use crate::{
    instruction::Instruction,
    op_code::OpCode::{LOP_CALL, LOP_CALLFB, LOP_GETTABLE, LOP_GETTABLEKS, LOP_GETTABLEN},
};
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

/// A fixed call or table read can evaluate an argument outside the
/// enclosing parameter slots. The inlined scope can start after a later
/// sibling argument, so use this mask for nomination only. The exact
/// lifetime and ordered replay are checked against the SSA summary.
pub(crate) struct EagerSlots(u64);

impl EagerSlots {
    pub(crate) fn new(f: &Function) -> Self {
        let mut returns = 0;
        if !f.debug_locals.is_empty() && f.max_stack_size <= 64 && f.instructions.len() <= 64 {
            for &code in &f.instructions {
                if let Instruction::BC {
                    op_code: LOP_CALL | LOP_CALLFB,
                    a,
                    b: 1..,
                    c: 2,
                    ..
                }
                | Instruction::BC {
                    op_code: LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN,
                    a,
                    ..
                } = code
                    && a >= f.num_parameters
                    && a < f.max_stack_size
                {
                    returns |= 1 << a;
                }
            }
        }
        Self(returns)
    }

    pub(crate) fn contains(&self, f: &Function, local: &DebugLocal) -> bool {
        local.register < 64
            && self.0 & (1 << local.register) != 0
            && local.name_index != 0
            && local.start_pc > 0
            && local.start_pc < local.end_pc
            && local.end_pc < f.instructions.len()
    }
}

fn aliases(f: &Function) -> FxHashSet<usize> {
    let slots = EagerSlots::new(f);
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
            if slots.contains(f, local) {
                return Some(local.name_index);
            }
            let name = outer_names[local.register as usize];
            (inner(f, local)
                // An expression inside a larger caller can follow other
                // operands. Its private alias ends before the continuation.
                && (local.start_pc == 0 || local.end_pc + 1 < f.instructions.len())
                && name != 0
                && name != usize::MAX
                && name != local.name_index)
                .then_some(local.name_index)
        })
        .collect()
}

pub(super) struct SharedLine {
    private: FxHashSet<usize>,
    earlier: FxHashSet<usize>,
}

impl SharedLine {
    pub(super) fn new(owner: &Function) -> Self {
        let mut private = aliases(owner);
        // A formal also declared by the line owner cannot tell the two
        // roles apart. Leave it to the regular competition.
        for param in owner.debug_locals.iter().filter(|p| outer(owner, p)) {
            private.remove(&param.name_index);
        }
        Self {
            private,
            earlier: FxHashSet::default(),
        }
    }

    pub(super) fn contributes(&mut self, f: &Function) -> bool {
        if self.private.is_empty() {
            return false;
        }
        let mut found = false;
        for d in &f.debug_locals {
            if outer(f, d) && self.private.contains(&d.name_index) {
                self.earlier.insert(d.name_index);
                found = true;
            }
        }
        found
    }

    pub(super) fn also_copied(&self, f: &Function, pc: usize) -> bool {
        !self.earlier.is_empty()
            && f.instructions.len() <= 64
            && f.debug_locals.len() <= 128
            && f.debug_locals.iter().any(|d| {
                inner(f, d)
                    && d.start_pc <= pc
                    && pc < d.end_pc
                    && self.earlier.contains(&d.name_index)
            })
    }
}
