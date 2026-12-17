//! Extra evidence for closed helpers when a name range or private line
//! did not survive. The compiler reserves the result, evaluates arguments
//! above it, then writes the result from the expanded body. That gap by
//! itself is common in ordinary expressions. Look for evaluated arguments
//! used twice, out of order or conditionally, then require exact register
//! substitution and a separate replay of all effects and result slots.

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

fn potential_caller(f: &Function) -> bool {
    scoped(f)
        && result(f) == Some(f.num_parameters)
        && matches!(f.instructions.first(), Some(Instruction::BC {
            op_code: LOP_MOVE, a, b, ..
        }) if *a == f.num_parameters + 1 && *b < f.num_parameters)
        && f.instructions.iter().any(|insn| {
            matches!(insn, Instruction::BC {
            op_code: LOP_CALL, a, b: 1.., c: 2, ..
        } if *a == f.num_parameters + 1)
        })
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

fn operands(f: &Function, pc: usize) -> Option<[(Access, u8); 3]> {
    // Unused slots hold a register outside every admitted frame.
    let mut out = [(Access::Write, u8::MAX); 3];
    let mut it = out.iter_mut();
    let mut overflow = false;
    let known = temporaries::accesses(&f.instructions, pc, None, &mut |role, reg| {
        if let Some(slot) = it.next() {
            *slot = (role, reg);
        } else {
            overflow = true;
        }
    });
    (known && !overflow).then_some(out)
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

fn schedule(h: &Function, c: &Function, args: &[Atom], eager: &[Snapshot]) -> Option<()> {
    if eager.is_empty()
        || eager.len() > usize::from(h.num_parameters)
        || result(h)? != h.num_parameters
        || result(c)? != c.num_parameters
    {
        return None;
    }
    let start = c.instructions.len().checked_sub(h.instructions.len())?;
    if eager.last()?.after.index() != start {
        return None;
    }
    let mut end = 0;
    for (index, snapshot) in eager.iter().enumerate() {
        let first = c.num_parameters + 1 + index as u8;
        let call = snapshot.after.index().checked_sub(1)?;
        let inputs = c.instructions.get(end..call)?;
        if snapshot.register != first
            || inputs.is_empty()
            || !inputs.iter().enumerate().all(|(i, insn)| {
                matches!(*insn, Instruction::BC {
                op_code: LOP_MOVE, a,b, ..
            } if usize::from(a)==usize::from(first)+i && b<c.num_parameters)
            })
            || !matches!(c.instructions[call], Instruction::BC {
                op_code: LOP_CALL, a,b,c:2, ..
            } if a==first && usize::from(b)==inputs.len())
        {
            return None;
        }
        end = snapshot.after.index();
    }
    // An ordinary expression can also leave room for its result. Require
    // the input order or multiplicity to differ from its evaluation, or a
    // jump capable of skipping a read of a value evaluated unconditionally.
    let mut next = 0;
    let mut skip_until = 0;
    let mut distinct = false;
    for (pc, &op) in h.instructions.iter().enumerate() {
        if !body_pair(op, c.instructions[start + pc]) {
            return None;
        }
        let lhs = operands(h, pc)?;
        let rhs = operands(c, start + pc)?;
        for ((role, reg), (other, actual)) in lhs.into_iter().zip(rhs) {
            if role != other {
                return None;
            }
            if reg == u8::MAX {
                if actual != u8::MAX {
                    return None;
                }
                continue;
            }
            if mapped(h, c, args, eager, reg)? != actual {
                return None;
            }
            if reg < h.num_parameters {
                if role == Access::Write {
                    return None;
                }
                if let Atom::Snapshot(index) = args[reg as usize] {
                    distinct |= usize::from(index) != next || pc < skip_until;
                    next += 1;
                }
            }
        }
        if let Instruction::AD {
            op_code: LOP_JUMPIF | LOP_JUMPIFNOT,
            d,
            ..
        } = op
        {
            skip_until = skip_until.max(pc + 1 + usize::try_from(d).ok()?);
        }
    }
    distinct.then_some(())
}

fn check_candidate(
    facts: &Facts<'_>,
    site: &Summary,
    caller: usize,
    owner: usize,
) -> Option<Invocation> {
    let h = &facts.chunk.functions[owner];
    let c = &facts.chunk.functions[caller];
    if !scoped(h) || !same_domain(facts, owner, caller) || result(h)? != h.num_parameters {
        return None;
    }
    let split = c.instructions.len().checked_sub(h.instructions.len())?;
    if split == 0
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
    let helper = Summary::read(ProtoId(owner as u32), h)?;
    let eager = helper.prefix(site)?;
    let args = helper.solve(site, |_| None)?;
    schedule(h, c, &args, eager)?;
    helper.certifies(&args, site).then_some(Invocation {
        owner,
        args,
        eager: eager.len(),
        evidence: Evidence::ArgumentSchedule,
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
    for (i, &id) in children.iter().enumerate().skip(1) {
        let f = &chunk.functions[id];
        if facts.inlined[id] || !potential_caller(f) {
            continue;
        }
        let Some(site) = Summary::read(ProtoId(id as u32), f) else {
            continue;
        };
        let mut matches = children[..i]
            .iter()
            .filter_map(|&owner| check_candidate(facts, &site, id, owner));
        if let Some(single) = matches.next()
            && matches.next().is_none()
        {
            result.retain(id, single);
        }
    }
}
