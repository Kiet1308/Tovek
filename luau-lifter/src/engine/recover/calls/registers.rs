//! Register evidence for closed helpers on a shared source line or in
//! stripped code. Classify a caller once and check every eligible owner.
//! The register mapping and the independent event replay must both agree.

mod callbacks;
mod intermediate;
mod transport;

use std::cell::OnceCell;

use super::{
    Invocation, RetainedCalls,
    evidence::Evidence,
    summary::{self, Atom, Snapshot, Summary},
};
use crate::{
    deserializer::function::Function,
    engine::{
        facts::Facts,
        ir::{ProtoId, opcode},
    },
    instruction::Instruction,
    op_code::OpCode::*,
    temporaries::{self, Access},
};

fn result(f: &Function) -> Option<u8> {
    let Instruction::BC {
        op_code: LOP_RETURN,
        a,
        b: 2,
        ..
    } = *f.instructions.last()?
    else {
        return None;
    };
    Some(a)
}

fn scoped(f: &Function) -> bool {
    f.debug_locals.is_empty() && f.functions.is_empty() && summary::closed(f)
}

fn same_domain(facts: &Facts<'_>, a: usize, b: usize) -> bool {
    let h = &facts.chunk.functions[a];
    let c = &facts.chunk.functions[b];
    match (h.line_info_delta.is_none(), c.line_info_delta.is_none()) {
        (true, true) => h.function_name == 0 && c.function_name == 0,
        (false, false) if h.line_defined == c.line_defined => [a, b].into_iter().all(|id| {
            facts
                .source_lines(id)
                .iter()
                .all(|line| *line == Some(h.line_defined as u32))
        }),
        _ => false,
    }
}

/// Values outside this small instruction vocabulary are left to the
/// general matcher. The semantic checker handles literal pool contents.
fn body_pair(a: Instruction, b: Instruction) -> bool {
    if opcode(a) != opcode(b) {
        return false;
    }
    match (a, b) {
        (
            Instruction::AD {
                op_code: LOP_JUMPIF | LOP_JUMPIFNOT,
                d,
                ..
            },
            Instruction::AD { d: to, .. },
        ) => d > 0 && d == to,
        _ => matches!(
            opcode(a),
            LOP_LOADK
                | LOP_LOADN
                | LOP_LOADNIL
                | LOP_MOVE
                | LOP_RETURN
                | LOP_ADD
                | LOP_SUB
                | LOP_MUL
                | LOP_DIV
                | LOP_MOD
                | LOP_POW
                | LOP_IDIV
                | LOP_ADDK
                | LOP_SUBK
                | LOP_MULK
                | LOP_DIVK
                | LOP_MODK
                | LOP_POWK
                | LOP_IDIVK
        ),
    }
}

/// Compare in operand order. One entire for-loop update reads and writes
/// six registers. A wider call is outside this bounded matcher.
fn same_operands(
    h: &Function,
    pc: usize,
    c: &Function,
    offset: usize,
    mut map: impl FnMut(u8) -> Option<u8>,
) -> Option<()> {
    let mut slots = [(Access::Write, 0); 8];
    let mut count = 0;
    let mut valid = true;
    let known = temporaries::accesses(&h.instructions, pc, None, &mut |role, reg| {
        if role == Access::Write && reg < h.num_parameters {
            valid = false;
        } else if let (Some(dest), Some(mapped)) = (slots.get_mut(count), map(reg)) {
            *dest = (role, mapped);
            count += 1;
        } else {
            valid = false;
        }
    });
    if !known || !valid {
        return None;
    }
    let mut expected = slots[..count].iter();
    let known = temporaries::accesses(&c.instructions, offset, None, &mut |role, actual| {
        valid &= expected.next() == Some(&(role, actual));
    });
    (valid && known && expected.next().is_none()).then_some(())
}

fn mapped(h: &Function, c: &Function, args: &[Atom], eager: &[Snapshot], reg: u8) -> Option<u8> {
    if reg < h.num_parameters {
        match *args.get(reg as usize)? {
            Atom::Argument(id) => Some(id),
            Atom::Snapshot(index) => Some(eager.get(index as usize)?.register),
            _ => None,
        }
    } else if reg == h.num_parameters {
        Some(c.num_parameters)
    } else {
        c.num_parameters
            .checked_add(eager.len() as u8)?
            .checked_add(reg - h.num_parameters)
    }
}

#[derive(Clone, Copy)]
enum Layout {
    Callback,
    /// The slot supplying the final MOVE.
    Transport(u8),
    /// The prefix length in instruction words, including AUX.
    Intermediate(usize),
}
impl Layout {
    fn read(f: &Function) -> Option<Self> {
        if callbacks::potential_caller(f) {
            Some(Self::Callback)
        } else if let Some(slot) = transport::copy_out(f) {
            Some(Self::Transport(slot))
        } else {
            intermediate::prefix_words(f).map(Self::Intermediate)
        }
    }
}
fn check_candidate(
    facts: &Facts<'_>,
    site: &Summary,
    caller: usize,
    layout: Layout,
    owner: usize,
    cached: &OnceCell<Option<Summary>>,
) -> Option<Invocation> {
    let h = &facts.chunk.functions[owner];
    let c = &facts.chunk.functions[caller];
    if !scoped(h) || !same_domain(facts, owner, caller) {
        return None;
    }
    let split = c.instructions.len().checked_sub(h.instructions.len())?;
    let summary = || {
        cached
            .get_or_init(|| Summary::read(ProtoId(owner as u32), h))
            .as_ref()
    };
    match layout {
        Layout::Intermediate(start) if split == start => {
            return intermediate::retained_value(h, c, summary()?, site, owner, split);
        }
        Layout::Transport(register) if split == 1 => {
            return transport::result_copy(h, c, summary()?, site, owner, register);
        }
        Layout::Callback => {}
        _ => return None,
    }
    if split == 0
        || result(h)? != h.num_parameters
        || !matches!(
            c.instructions[split - 1],
            Instruction::BC {
                op_code: LOP_CALL,
                ..
            }
        )
        || !h
            .instructions
            .iter()
            .zip(&c.instructions[split..])
            .all(|(&h, &c)| body_pair(h, c))
    {
        return None;
    }
    let helper = summary()?;
    let eager = helper.prefix(site)?;
    let args = helper.solve(site, |_| (eager.len() == 1).then_some(Atom::Snapshot(0)))?;
    let evidence = callbacks::schedule(h, c, &args, eager)?;
    helper.certifies(&args, site).then_some(Invocation {
        owner,
        args,
        eager: eager.len(),
        evidence,
    })
}

/// The compiler can evaluate extra arguments for their effects in the
/// same slots as unread formals. An otherwise matching shorter declaration
/// need not have a free slot for the effect, so it could fail substitution
/// and disappear from the usual competition. Reject even a structural
/// rival before making this presentation choice.
fn unread_rival(facts: &Facts<'_>, owners: &[usize], selected: &Invocation) -> bool {
    if selected.evidence != Evidence::UnreadSchedule {
        return false;
    }
    let code = &facts.chunk.functions[selected.owner].instructions;
    owners.iter().any(|&id| {
        let other = &facts.chunk.functions[id].instructions;
        id != selected.owner
            && other.len() == code.len()
            && other
                .iter()
                .zip(code)
                .all(|(&a, &b)| opcode(a) == opcode(b))
    })
}

pub(super) fn collect(facts: &Facts<'_>, result: &mut RetainedCalls) {
    let chunk = &facts.chunk;
    let children = &chunk.functions[chunk.main].functions;
    // Small enough to inspect every competing declaration. Never pick
    // an apparent winner from the start of a truncated candidate list.
    if !(2..=64).contains(&children.len()) {
        return;
    }
    // One summary per lexical occurrence for this immutable chunk. Cache
    // refusals too. Do not allocate when there are no candidate callers.
    let mut summaries = Vec::new();
    for (i, &id) in children.iter().enumerate().skip(1) {
        let f = &chunk.functions[id];
        if facts.inlined[id] || !scoped(f) {
            continue;
        }
        let Some(layout) = Layout::read(f) else {
            continue;
        };
        summaries.resize_with(children.len(), OnceCell::new);
        let Some(site) = summaries[i]
            .get_or_init(|| Summary::read(ProtoId(id as u32), f))
            .as_ref()
        else {
            continue;
        };
        let mut matches = children[..i]
            .iter()
            .zip(&summaries)
            .filter_map(|(&owner, cached)| check_candidate(facts, site, id, layout, owner, cached));
        if let Some(single) = matches.next()
            && matches.next().is_none()
            && !unread_rival(facts, &children[..i], &single)
        {
            result.retain(id, single);
        }
    }
}
