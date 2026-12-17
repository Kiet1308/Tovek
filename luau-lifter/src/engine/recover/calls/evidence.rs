//! Lines and nested debug lifetimes nominate pairs. Neither proves the
//! substitution. Search with no discriminating evidence returns no pair.

use super::{
    Declaration,
    summary::{Atom, Snapshot, Summary},
};
use crate::deserializer::function::Function;
use crate::engine::{facts::Facts, ir::ProtoId};
pub(super) use crate::reconstruction_candidates::parameters::parameter;
use crate::reconstruction_candidates::parameters::{EagerSlots, inner};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Evidence {
    PrivateLine,
    InnerParameter,
    EagerArguments,
    /// The callback effect is known. Its position among ignored arguments
    /// is chosen for presentation and may differ from the original.
    UnusedEffect,
    ArgumentSchedule,
    ResultCopy,
    Intermediate,
    UnreadSchedule,
    Embedded {
        start: usize,
        end: usize,
        child: Option<ProtoId>,
        by_capture: bool,
    },
}

/// Match a formal to a unique result register at the start of the copied
/// body. All sibling arguments have finished evaluating by this boundary.
fn snapshot_binding(
    h: &Function,
    c: &Function,
    slot: u8,
    prefix: &[Snapshot],
) -> Option<(u8, usize)> {
    let start = prefix.last()?.after.index();
    let name = parameter(h, slot)?.name_index;
    let mut ranges = c.debug_locals.iter().filter(|d| {
        d.name_index == name
            && d.start_pc == start
            && d.start_pc < d.end_pc
            && d.end_pc < c.instructions.len()
            && d.register >= c.num_parameters
    });
    let range = ranges.next()?;
    if ranges.next().is_some()
        || c.debug_locals.iter().any(|d| {
            d.register == range.register
                && d.name_index != name
                && d.start_pc < range.end_pc
                && d.end_pc > start
        })
    {
        return None;
    }
    let mut sources = prefix
        .iter()
        .enumerate()
        .filter(|(_, call)| call.register == range.register);
    let (index, _) = sources.next()?;
    sources
        .next()
        .is_none()
        .then_some((index as u8, range.end_pc))
}

/// A dropped result may erase the only instruction using an argument.
/// A callback can also be evaluated and passed to an unread formal.
pub(super) fn erased_argument(
    h: &Function,
    c: &Function,
    slot: u8,
    prefix: &[Snapshot],
) -> Option<Atom> {
    if let Some((index, _)) = snapshot_binding(h, c, slot, prefix) {
        return Some(Atom::Snapshot(index));
    }
    let name = parameter(h, slot)?.name_index;
    let mut matches = c.debug_locals.iter().filter(|local| {
        inner(c, local)
            && local.name_index == name
            && local.start_pc == 0
            && parameter(c, local.register).is_some_and(|outer| outer.name_index != name)
    });
    let actual = matches.next()?.register;
    matches.next().is_none().then_some(Atom::Argument(actual))
}

/// A call producing one value can be an argument whose formal is never
/// read. Luau can emit the same bytes for an extra argument past the last
/// formal. This is an equivalent placement of the effect, not an inference
/// of the original arity. Never fill a missing input of a projected return.
pub(super) fn unused_effect(
    facts: &Facts<'_>,
    helper: ProtoId,
    caller: ProtoId,
    pattern: &Summary,
    site: &Summary,
    prefix: &[Snapshot],
) -> Option<Vec<Atom>> {
    use crate::{
        instruction::Instruction,
        op_code::OpCode::{LOP_CALL, LOP_RETURN},
    };

    let [effect] = prefix else { return None };
    let h = &facts.chunk.functions[helper.index()];
    let c = &facts.chunk.functions[caller.index()];
    let result = c.num_parameters;
    if !h.debug_locals.is_empty()
        || !c.debug_locals.is_empty()
        || pattern.parameters != h.num_parameters
        || pattern.open
        || site.open
        || pattern.width() != 1
        || site.width() != 1
        || effect.register != result.checked_add(1)?
        || !matches!(c.instructions.last(), Some(Instruction::BC {
            op_code: LOP_RETURN, a, b: 2, ..
        }) if *a == result)
    {
        return None;
    }
    // The result register was already reserved at the time of the
    // callback. A standalone invocation discards its result. A preceding
    // assignment occupies a lower register than the helper's result.
    let body = effect.after.index();
    let call = body.checked_sub(1)?;
    if !matches!(c.instructions.get(call), Some(Instruction::BC {
        op_code: LOP_CALL, a, c: 2, ..
    }) if *a == effect.register)
    {
        return None;
    }
    let lines = facts.source_lines(caller.index());
    let outer = lines.get(call).copied().flatten()? as usize;
    let inner = lines.get(body).copied().flatten()?;
    if outer < c.line_defined
        || inner == 0
        || (inner as usize) < h.line_defined
        || inner as usize >= c.line_defined
        || !facts.source_lines(helper.index()).contains(&Some(inner))
    {
        return None;
    }
    // With all results observed, an unbound parameter is absent from all
    // paths. Only one such slot may consume the callback. A second one
    // (or any other use of that event) fails the one-to-one replay.
    let args = pattern.solve(site, |_| Some(Atom::Snapshot(0)))?;
    site.replays_arguments(&args, 1).then_some(args)
}

#[derive(Default)]
pub(super) struct Index {
    lines: FxHashMap<u32, Vec<usize>>,
    formals: FxHashMap<usize, Vec<usize>>,
}

// Before considering effects or arity, bound how much evidence one
// ambiguous line or debug spelling may enumerate. Never truncate rivals.
const NOMINATIONS: usize = 128;

impl Index {
    /// Lists are in lexical declaration order. The caller searches only
    /// candidates already in scope and must consider the entire conflict set.
    pub fn insert(&mut self, index: usize, declaration: &Declaration, facts: &Facts<'_>) {
        let id = declaration.proto.index();
        let f = &facts.chunk.functions[id];
        for &line in facts.source_lines(id).iter().flatten() {
            if line == 0 || (line as usize) < f.line_defined {
                continue;
            }
            let owners = self.lines.entry(line).or_default();
            if owners.last() != Some(&index) {
                owners.push(index);
            }
        }
        if !f.debug_locals.is_empty() {
            for reg in 0..f.num_parameters {
                if let Some(name) = parameter(f, reg) {
                    let owners = self.formals.entry(name.name_index).or_default();
                    if owners.last() != Some(&index) {
                        owners.push(index);
                    }
                }
            }
        }
    }

    pub fn candidates(&self, caller: ProtoId, facts: &Facts<'_>) -> Option<Vec<usize>> {
        let f = &facts.chunk.functions[caller.index()];
        let mut matched = FxHashSet::default();
        for &line in facts.source_lines(caller.index()).iter().flatten() {
            if (line as usize) < f.line_defined
                && let Some(owners) = self.lines.get(&line)
            {
                if owners.len() > NOMINATIONS {
                    return None;
                }
                matched.extend(owners.iter().copied());
                if matched.len() > NOMINATIONS {
                    return None;
                }
            }
        }
        // Cheap over-approximation. The precise start, shared end and
        // mapping to individual effects are checked after substitution.
        let slots = EagerSlots::new(f);
        for local in &f.debug_locals {
            if (inner(f, local) || slots.contains(f, local))
                && let Some(owners) = self.formals.get(&local.name_index)
            {
                if owners.len() > NOMINATIONS {
                    return None;
                }
                matched.extend(owners.iter().copied());
                if matched.len() > NOMINATIONS {
                    return None;
                }
            }
        }
        let mut indices = matched.into_iter().collect::<Vec<_>>();
        indices.sort_unstable();
        Some(indices)
    }
}

pub(super) fn witness(
    facts: &Facts<'_>,
    helper: ProtoId,
    caller: ProtoId,
    args: &[Atom],
    prefix: &[Snapshot],
) -> Option<Evidence> {
    let h = &facts.chunk.functions[helper.index()];
    let c = &facts.chunk.functions[caller.index()];
    let original = facts.source_lines(helper.index());
    if facts
        .source_lines(caller.index())
        .iter()
        .flatten()
        .any(|&line| {
            line != 0
                && (line as usize) >= h.line_defined
                && (line as usize) < c.line_defined
                && original.contains(&Some(line))
        })
    {
        return Some(Evidence::PrivateLine);
    }
    let mut interval_end = None;
    let mut distinct = false;
    for (i, &arg) in args.iter().enumerate() {
        if let Atom::Snapshot(ordinal) = arg {
            let (index, end) = snapshot_binding(h, c, i as u8, prefix)?;
            if index != ordinal || *interval_end.get_or_insert(end) != end {
                return None;
            }
            continue;
        }
        let Atom::Argument(actual) = arg else {
            continue;
        };
        let formal = parameter(h, i as u8)?.name_index;
        let outer = parameter(c, actual)?.name_index;
        if formal == outer {
            continue;
        }
        if c.debug_locals
            .iter()
            .any(|local| inner(c, local) && local.register == actual && local.name_index == formal)
        {
            distinct = true;
        }
    }
    if interval_end.is_some() {
        Some(Evidence::EagerArguments)
    } else {
        distinct.then_some(Evidence::InnerParameter)
    }
}
