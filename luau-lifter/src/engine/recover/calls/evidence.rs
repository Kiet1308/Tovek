//! Lines and nested debug lifetimes nominate pairs. Neither proves the
//! substitution. Search with no discriminating evidence returns no pair.

use super::{Declaration, summary::Atom};
use crate::deserializer::function::{DebugLocal, Function};
use crate::engine::{facts::Facts, ir::ProtoId};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Evidence {
    PrivateLine,
    InnerParameter,
}

pub(super) fn parameter(f: &Function, register: u8) -> Option<&DebugLocal> {
    let mut names = f.debug_locals.iter().filter(|local| {
        local.register == register
            && local.start_pc == 0
            && local.end_pc >= f.instructions.len()
            && local.name_index > 0
    });
    let first = names.next()?;
    names.next().is_none().then_some(first)
}

fn inner(f: &Function, local: &DebugLocal) -> bool {
    local.register < f.num_parameters
        && local.name_index > 0
        && local.start_pc < local.end_pc
        && local.end_pc < f.instructions.len()
}

/// A dropped result may erase the only instruction using an argument.
/// Recover it only if a unique nested lifetime names a live outer parameter.
pub(super) fn erased_argument(h: &Function, c: &Function, slot: u8) -> Option<Atom> {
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
        for local in &f.debug_locals {
            if inner(f, local)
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
    let mut distinct = false;
    for (i, &arg) in args.iter().enumerate() {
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
    distinct.then_some(Evidence::InnerParameter)
}
