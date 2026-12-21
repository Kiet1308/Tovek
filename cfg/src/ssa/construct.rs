use std::ops::Range;

use ast::{LocalRw, RcLocal, Traverse};
use ast::FxIndexMap as IndexMap;
#[cfg(test)]
use ast::FxIndexSet as IndexSet;
use petgraph::{
    algo::kosaraju_scc,
    graph::DiGraph,
    stable_graph::{EdgeIndex, NodeIndex},
    visit::{EdgeRef, IntoEdgeReferences},
    Direction,
};
#[cfg(test)]
use petgraph::visit::{Dfs, Walker};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{function::Function, ssa::param_dependency_graph::ParamDependencyGraph};

use super::upvalues::UpvaluesOpen;

pub mod straight;
pub use straight::function_binding;
mod versions;

#[cfg(test)]
mod reference;

/// The bytecode register of every SSA version.
#[derive(Default)]
pub struct RegisterGroups {
    first_id: u64,
    groups: Vec<usize>,
    /// Versions assigned to a variable, with those they replace.
    pub assignments: Vec<(RcLocal, RcLocal)>,
    /// The bytecode register of every group, where one is known.
    pub numbers: Vec<u8>,
}

impl RegisterGroups {
    pub fn get(&self, local: &RcLocal) -> Option<&usize> {
        let version = usize::try_from(local.stable_id().checked_sub(self.first_id)?).ok()?;
        self.groups.get(version).filter(|&&group| group != usize::MAX)
    }
}

impl FromIterator<(RcLocal, usize)> for RegisterGroups {
    fn from_iter<I: IntoIterator<Item = (RcLocal, usize)>>(groups: I) -> Self {
        let groups = groups.into_iter().map(|(local, group)| (local.stable_id(), group)).collect::<Vec<_>>();
        let first_id = groups.iter().map(|group| group.0).min().unwrap_or_default();
        let mut this = Self { first_id, ..Self::default() };
        for (id, group) in groups {
            let version = (id - first_id) as usize;
            this.groups.resize(this.groups.len().max(version + 1), usize::MAX);
            this.groups[version] = group;
        }
        this
    }
}

/// The CFG topology and DFS order stay fixed throughout construction. A block
/// becomes sealable when both it and its final predecessor have been visited.
/// Bucket those events instead of polling every still-unsealed loop header on
/// every block. Reverse insertion keeps simultaneous events in DFS order, as
/// in the former retain scan, without allocating a Vec for every bucket.
struct SealSchedule {
    heads: Vec<usize>,
    next: Vec<usize>,
}

impl SealSchedule {
    /// `incoming` are the edges into each block and the blocks they leave.
    fn new(incoming: &[(EdgeIndex, usize)], incoming_of: &[Range<usize>]) -> Self {
        let blocks = incoming_of.len();
        let mut schedule = Self {
            heads: vec![usize::MAX; blocks],
            next: vec![usize::MAX; blocks],
        };
        for rank in (1..blocks).rev() {
            let ready_at = incoming[incoming_of[rank].clone()].iter().map(|edge| edge.1)
                .max().unwrap_or(rank).max(rank);
            schedule.next[rank] = schedule.heads[ready_at];
            schedule.heads[ready_at] = rank;
        }
        schedule
    }
}

// TODO: REFACTOR: move out of construct module
// TODO: support RValues other than Local and use an local -> rvalue map
// https://github.com/fkie-cad/dewolf/blob/7afe5b46e79a7b56e9904e63f29d54bd8f7302d9/decompiler/pipeline/ssa/phi_cleaner.py
/// Remove mutually-recursive block parameters that merely carry one by-reference
/// upvalue cell through nested loops.
///
/// A single loop produces `p = phi(cell, p)`, which the per-block cleanup below
/// handles by ignoring the self edge. Nested loops instead produce an SCC such as
/// `outer = phi(cell, inner); inner = phi(outer, inner)`. Looking at either phi
/// alone makes the other parameter appear to be a second value, so out-of-SSA
/// materializes a stale `local snapshot = cell`.
///
/// Collapse the whole SCC only when every member has already been marked by SSA
/// construction as the same upvalue cell and every external value agrees with
/// that group. Mixed values, non-local arguments, snapshots, and distinct cells
/// reject the SCC; ordinary loop phis remain untouched.
fn remove_upvalue_param_sccs(
    function: &mut Function,
    local_map: &mut FxHashMap<RcLocal, RcLocal>,
    upvalue_to_group: &IndexMap<RcLocal, RcLocal>,
) -> bool {
    if upvalue_to_group.is_empty() {
        return false;
    }
    #[derive(Clone)]
    struct CellLabel {
        group: RcLocal,
        canonical: RcLocal,
    }

    #[inline]
    fn resolve<'a>(mut local: &'a RcLocal, map: &'a FxHashMap<RcLocal, RcLocal>) -> &'a RcLocal {
        while let Some(next) = map.get(local) {
            local = next;
        }
        local
    }

    // The overwhelmingly common captured-local function has no phi carrying a
    // cell. Avoid all graph allocation/sorting in that case.
    let has_cell_phi = function.graph().edge_weights().any(|edge| {
        edge.arguments.iter().any(|(param, argument)| {
            upvalue_to_group.contains_key(resolve(param, local_map))
                || argument.as_local().is_some_and(|argument| {
                    upvalue_to_group.contains_key(resolve(argument, local_map))
                })
        })
    });
    if !has_cell_phi {
        return false;
    }

    // Stable ordering makes graph construction deterministic even though CFG
    // edge storage itself is not an ordering contract.
    let mut params: Vec<RcLocal> = function
        .graph()
        .edge_weights()
        .flat_map(|edge| {
            edge.arguments
                .iter()
                .map(|(param, _)| resolve(param, local_map).clone())
        })
        .collect();
    params.sort();
    params.dedup();
    if params.is_empty() {
        return false;
    }

    let mut graph = DiGraph::<RcLocal, ()>::new();
    let mut nodes = FxHashMap::default();
    for param in params {
        let node = graph.add_node(param.clone());
        nodes.insert(param, node);
    }
    let mut incoming: FxHashMap<RcLocal, Vec<Option<RcLocal>>> = FxHashMap::default();
    let mut param_block = FxHashMap::default();
    for edge in function.graph().edge_references() {
        for (param, argument) in &edge.weight().arguments {
            let param = resolve(param, local_map);
            param_block.insert(param.clone(), edge.target());
            let argument = argument
                .as_local()
                .map(|argument| resolve(argument, local_map).clone());
            incoming
                .entry(param.clone())
                .or_default()
                .push(argument.clone());
            if let Some(argument) = argument {
                if let (Some(&from), Some(&to)) = (nodes.get(param), nodes.get(&argument)) {
                    graph.add_edge(from, to, ());
                }
            }
        }
    }

    let mut components = kosaraju_scc(&graph);
    for component in &mut components {
        component.sort_by(|left, right| graph[*left].cmp(&graph[*right]));
    }
    components.sort_by(|left, right| graph[left[0]].cmp(&graph[right[0]]));

    let mut component_of = FxHashMap::default();
    for (component_index, component) in components.iter().enumerate() {
        for &node in component {
            component_of.insert(graph[node].clone(), component_index);
        }
    }

    // Build the SCC condensation graph once. Kahn-style propagation labels each
    // component exactly once after deterministic O(P log P) graph ordering,
    // instead of repeatedly rescanning every CFG edge for every component.
    let mut direct: Vec<Option<CellLabel>> = vec![None; components.len()];
    // Every version of the cell flowing into a component from outside it.
    let mut candidates: Vec<Vec<RcLocal>> = vec![Vec::new(); components.len()];
    let mut expected_group: Vec<Option<RcLocal>> = vec![None; components.len()];
    let mut dependencies: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
    let mut invalid = vec![false; components.len()];
    let mut has_external = vec![false; components.len()];
    for (component_index, component) in components.iter().enumerate() {
        for &node in component {
            let param = &graph[node];
            let Some(group) = upvalue_to_group.get(param) else {
                // An unmarked phi may be a deliberate snapshot seeded from a
                // live cell. Incoming provenance alone must never promote it.
                invalid[component_index] = true;
                continue;
            };
            if let Some(expected) = &expected_group[component_index] {
                if expected != group {
                    invalid[component_index] = true;
                }
            } else {
                expected_group[component_index] = Some(group.clone());
            }
            for argument in incoming.get(param).into_iter().flatten() {
                let Some(argument) = argument else {
                    invalid[component_index] = true;
                    continue;
                };
                if component_of.get(argument) == Some(&component_index) {
                    continue;
                }
                has_external[component_index] = true;
                if let Some(group) = upvalue_to_group.get(argument) {
                    if expected_group[component_index].as_ref() != Some(group) {
                        invalid[component_index] = true;
                    }
                    candidates[component_index].push(argument.clone());
                    let label = CellLabel {
                        group: group.clone(),
                        canonical: argument.clone(),
                    };
                    if let Some(current) = &mut direct[component_index] {
                        if current.group != label.group {
                            invalid[component_index] = true;
                        } else if label.canonical < current.canonical {
                            current.canonical = label.canonical;
                        }
                    } else {
                        direct[component_index] = Some(label);
                    }
                } else if let Some(&dependency) = component_of.get(argument) {
                    dependencies[component_index].push(dependency);
                } else {
                    invalid[component_index] = true;
                }
            }
        }
        dependencies[component_index].sort_unstable();
        dependencies[component_index].dedup();
    }

    let mut dependents = vec![Vec::new(); components.len()];
    let mut unresolved: Vec<usize> = dependencies.iter().map(Vec::len).collect();
    for (component, deps) in dependencies.iter().enumerate() {
        for &dependency in deps {
            dependents[dependency].push(component);
        }
    }
    // Components and their dependency lists were visited in stable ascending
    // order, so each dependents list is already deterministic and sorted.

    #[derive(Clone)]
    enum LabelState {
        Pending,
        Resolved(CellLabel),
        Rejected,
    }
    let mut states = vec![LabelState::Pending; components.len()];
    let mut ready: std::collections::VecDeque<usize> = unresolved
        .iter()
        .enumerate()
        .filter_map(|(index, &count)| (count == 0).then_some(index))
        .collect();
    let mut dominance = None;
    while let Some(component) = ready.pop_front() {
        let mut label = direct[component].clone();
        let mut rejected = invalid[component] || !has_external[component];
        let mut candidates = std::mem::take(&mut candidates[component]);
        if !rejected {
            for &dependency in &dependencies[component] {
                let LabelState::Resolved(incoming) = &states[dependency] else {
                    rejected = true;
                    break;
                };
                if let Some(current) = &label {
                    if current.group != incoming.group {
                        rejected = true;
                        break;
                    }
                } else {
                    label = Some(incoming.clone());
                }
                candidates.push(incoming.canonical.clone());
            }
        }
        if label
            .as_ref()
            .is_some_and(|label| expected_group[component].as_ref() != Some(&label.group))
        {
            rejected = true;
        }
        // Every version names the one cell variable, but the version standing
        // for the phis must still be defined before their uses: a version a
        // loop body writes (`b = a`) read at the loop's start would tie values
        // that differ at that point, and destruction would merge them.
        if !rejected && let Some(label) = &mut label {
            let dominance = dominance.get_or_insert_with(|| CellDominance::new(function, &param_block));
            let phi_blocks = components[component].iter().map(|&node| param_block[&graph[node]]).collect::<Vec<_>>();
            match candidates.into_iter().filter(|candidate| dominance.dominates_all(candidate, &phi_blocks)).min() {
                Some(canonical) => label.canonical = canonical,
                None => rejected = true,
            }
        }
        states[component] = if rejected {
            LabelState::Rejected
        } else if let Some(label) = label {
            LabelState::Resolved(label)
        } else {
            LabelState::Rejected
        };
        for &dependent in &dependents[component] {
            unresolved[dependent] -= 1;
            if unresolved[dependent] == 0 {
                ready.push_back(dependent);
            }
        }
    }

    let mut removed = FxHashSet::default();
    let mut mappings = Vec::new();
    for (component_index, state) in states.into_iter().enumerate() {
        let LabelState::Resolved(label) = state else {
            continue;
        };
        for &node in &components[component_index] {
            let param = graph[node].clone();
            if param != label.canonical {
                mappings.push((param.clone(), label.canonical.clone()));
            }
            removed.insert(param);
        }
    }
    if removed.is_empty() {
        return false;
    }
    // Retain against the caller's pre-existing map before adding this pass's new
    // replacements; otherwise `P -> Q` input maps could leave raw P destinations
    // behind after Q is removed.
    for edge in function.graph_mut().edge_weights_mut() {
        edge.arguments.retain(|(param, _)| {
            let param = resolve(param, local_map);
            !removed.contains(param)
        });
    }
    for (param, canonical) in mappings {
        local_map.insert(param, canonical);
    }
    true
}

/// Where the versions of a function are defined, for dominance questions.
struct CellDominance<'a> {
    dominators: crate::dominators::Dominators,
    param_block: &'a FxHashMap<RcLocal, NodeIndex>,
    written_in: FxHashMap<RcLocal, NodeIndex>,
}

impl<'a> CellDominance<'a> {
    fn new(function: &Function, param_block: &'a FxHashMap<RcLocal, NodeIndex>) -> Self {
        let dominators = crate::dominators::Dominators::new(function.graph(), function.entry().unwrap());
        Self { dominators, param_block, written_in: statement_definitions(function) }
    }

    /// Whether `local` is defined before the start of each of `blocks`: a
    /// phi of the same block, a value written in a strict dominator, or a
    /// value the function receives (a parameter or an upvalue).
    fn dominates_all(&self, local: &RcLocal, blocks: &[NodeIndex]) -> bool {
        let (definition, is_phi) = match (self.param_block.get(local), self.written_in.get(local)) {
            (Some(&block), _) => (block, true),
            (None, Some(&block)) => (block, false),
            (None, None) => return true,
        };
        blocks.iter().all(|&block| {
            if block == definition {
                return is_phi;
            }
            self.dominators.dominators(block).is_some_and(|mut chain| chain.any(|node| node == definition))
        })
    }
}

/// The block of each local a statement writes.
fn statement_definitions(function: &Function) -> FxHashMap<RcLocal, NodeIndex> {
    let mut written_in = FxHashMap::default();
    for (node, block) in function.blocks() {
        for statement in block.iter() {
            statement.visit_local_writes(&mut |local| { written_in.insert(local.clone(), node); true });
        }
    }
    written_in
}

#[cfg(test)]
#[path = "construct/params_reference.rs"]
mod params_reference;

/// The name the param removal pass uses for `param`: its captured cell for a
/// value renamed into one, the param itself otherwise.
fn cell_param_name(
    cell_renamed: &FxHashSet<RcLocal>,
    local_map: &FxHashMap<RcLocal, RcLocal>,
    param: &RcLocal,
) -> RcLocal {
    let mut name = param;
    if cell_renamed.contains(param) {
        while let Some(renamed) = local_map.get(name) {
            name = renamed;
        }
    }
    name.clone()
}

/// Whether replacing the captured cell version `param` by `arg`, a value
/// outside its cell, would change what the cell is. Another register's value
/// (`a = b` folded into the phi) is another variable: the closures' writes to
/// `a` would reach `b`. A value of the same variable would part the cell from
/// its later writes (`enabled = true` after the loop); versions that only
/// carry the same value onward (phis) follow the replacement.
fn splits_cell(
    function: &Function,
    upvalue_to_group: Option<&IndexMap<RcLocal, RcLocal>>,
    registers: Option<&RegisterGroups>,
    statement_writes: &mut Option<(FxHashMap<RcLocal, NodeIndex>, FxHashMap<u64, usize>)>,
    param: &RcLocal,
    arg: &RcLocal,
) -> bool {
    let Some(groups) = upvalue_to_group else { return false };
    let Some(cell) = groups.get(param).filter(|&cell| groups.get(arg) != Some(cell)) else { return false };
    if holds_other_variable(upvalue_to_group, registers, param, arg) {
        return true;
    }
    let (written, written_counts) = statement_writes.get_or_insert_with(|| {
        let written = statement_definitions(function);
        let mut counts: FxHashMap<u64, usize> = FxHashMap::default();
        for (version, root) in groups {
            if written.contains_key(version) {
                *counts.entry(root.stable_id()).or_insert(0) += 1;
            }
        }
        (written, counts)
    });
    let total = written_counts.get(&cell.stable_id()).copied().unwrap_or(0);
    total > usize::from(written.contains_key(param))
}

/// Whether the captured cell version `param` merges `arg`, a value outside
/// its cell from another register (`a = b` folded into `a`'s phi): neither
/// may stand for the other, or the closures' writes to `a` would reach `b`.
fn holds_other_variable(
    upvalue_to_group: Option<&IndexMap<RcLocal, RcLocal>>,
    registers: Option<&RegisterGroups>,
    param: &RcLocal,
    arg: &RcLocal,
) -> bool {
    upvalue_to_group.is_some_and(|groups| {
        groups.get(param).is_some_and(|cell| groups.get(arg) != Some(cell))
            && !registers.is_some_and(|registers| {
                registers.get(param).is_some_and(|register| registers.get(arg) == Some(register))
            })
    })
}

fn remove_trivial_dependency(
    graph: &mut Option<ParamDependencyGraph>,
    deferred: &mut Vec<RcLocal>,
    local: &RcLocal,
) {
    if let Some(graph) = graph {
        if let Some(&node) = graph.local_to_node.get(local) { graph.remove_node(node); }
    } else {
        deferred.push(local.clone());
    }
}

pub fn remove_unnecessary_params(
    function: &mut Function,
    local_map: &mut FxHashMap<RcLocal, RcLocal>,
    // When provided (the post-construct fixpoint passes), a self-referential
    // back-edge arg is excluded ONLY for a param that is an upvalue-cell version.
    // This removes the trivial loop phi `p = phi(x, p)` of a by-ref upvalue cell —
    // otherwise materialized as a pinned stale snapshot `local v2 = v` (C4) — while
    // leaving every NON-upvalue loop-header phi exactly as before, so the
    // restructurer (which relies on those phis) is unaffected. `None` reproduces
    // the original behavior verbatim.
    upvalue_to_group: Option<&IndexMap<RcLocal, RcLocal>>,
    // The bytecode register of each version, telling which values are one
    // source variable; without it no cell phi takes another cell's value.
    registers: Option<&RegisterGroups>,
) -> bool {
    let mut changed = upvalue_to_group
        .is_some_and(|groups| remove_upvalue_param_sccs(function, local_map, groups));
    // Values renamed into a captured cell below. A later block whose param is
    // one of them keys its dependency graph by the new name.
    let mut cell_renamed = FxHashSet::default();
    // Locals a statement writes + per-cell written counts, collected once a cell phi asks.
    let mut statement_writes = None;
    let mut group_member_counts: Option<FxHashMap<u64, usize>> = None;
    let mut graphs_built = 0u64;
    let mut graphs_skipped = 0u64;
    for node in function.blocks().map(|(i, _)| i).collect::<Vec<_>>() {
        if !function.edges_to_block(node).any(|(_, edge)| !edge.arguments.is_empty()) {
            continue;
        }
        let mut removable_params = FxHashMap::default();
        let edges = function
            .graph()
            .edges_directed(node, Direction::Incoming)
            .collect::<Vec<_>>();
        // The existing graph builder can fail on malformed incoming schemas.
        // Retain its eager failure boundary for those public hand-built CFGs.
        // Aligned schemas make construction total, so candidate discovery may
        // precede it without changing a failure or any visible mutation.
        let aligned = edges.first().is_some_and(|first| edges.iter().skip(1).all(|edge| {
            edge.weight().arguments.len() == first.weight().arguments.len()
                && edge.weight().arguments.iter().zip(&first.weight().arguments)
                    .all(|((param, _), (first_param, _))| param == first_param)
        }));
        // Before anything is renamed, a removable parameter takes one local,
        // or itself, from every edge.
        if aligned && local_map.is_empty() && !edges[0].weight().arguments.iter().enumerate().any(|(index, (param, _))| {
            let mut value = None;
            edges.iter().all(|edge| edge.weight().arguments[index].1.as_local()
                .is_some_and(|argument| argument == param || value.replace(argument).is_none_or(|value| value == argument)))
        }) {
            graphs_skipped += 1;
            continue;
        }
        let mut dependency_graph = (!aligned)
            .then(|| ParamDependencyGraph::with_param_names(function, node, |p| cell_param_name(&cell_renamed, local_map, p)));
        let mut deferred_trivial = Vec::new();
        if !edges.is_empty() {
            let params = edges[0].weight().arguments.iter().map(|(p, _)| p);
            let args_in_by_block = edges
                .iter()
                .map(|edge| edge.weight().arguments.as_slice())
                .collect::<Vec<_>>();
            let mut params_to_remove = FxHashSet::default();
            for (index, mut param) in params.enumerate() {
                if args_in_by_block
                    .iter()
                    .map(|a| &a[index].1)
                    .any(|r| r.as_local().is_none())
                {
                    continue;
                }
                // Is this loop-header param a version of a by-ref upvalue cell? The
                // phi result itself is NOT in `upvalue_to_group` (only the captured
                // versions are), but a cell's loop phi `p = phi(state_0, p)` has an
                // INCOMING ARG that is a grouped cell version. Detecting via the args
                // scopes the C4 self-back-edge exclusion to genuine upvalue-cell loop
                // phis, leaving the non-upvalue loop phis the restructurer needs
                // exactly as before.
                let is_upvalue_cell = upvalue_to_group.is_some_and(|group| {
                    args_in_by_block
                        .iter()
                        .map(|a| &a[index].1)
                        .filter_map(|r| r.as_local())
                        .any(|a| {
                            let mut ra = a;
                            while let Some(t) = local_map.get(ra) {
                                ra = t;
                            }
                            group.contains_key(a) || group.contains_key(ra)
                        })
                });
                if is_upvalue_cell {
                    // C4 path: resolve the param, then collect distinct incoming
                    // locals EXCLUDING the self-referential back-edge arg. The
                    // trivial loop phi `p = phi(x, p)` then reduces to `x` (or, if
                    // all-self, is removed), so a post-loop read binds to the live
                    // cell instead of a pinned pre-loop snapshot.
                    let mut resolved_param = param;
                    while let Some(param_to) = local_map.get(resolved_param) {
                        resolved_param = param_to;
                    }
                    let resolved_param = resolved_param.clone();
                    let mut arguments = args_in_by_block
                        .iter()
                        .map(|a| &a[index].1)
                        .filter_map(|r| r.as_local())
                        .filter(|&argument| {
                            let mut resolved = argument;
                            while let Some(next) = local_map.get(resolved) {
                                resolved = next;
                            }
                            *resolved != resolved_param
                        });
                    let first = arguments.next();
                    // Distinct raw aliases stay distinct, even when they resolve alike.
                    if !arguments.all(|argument| Some(argument) == first) {
                        continue;
                    }
                    if let Some(mut arg) = first {
                        while let Some(arg_to) = local_map.get(arg) {
                            arg = arg_to;
                        }
                        if *arg != resolved_param {
                            // The loop phi of another variable copying a cell's
                            // value (`a, c = c, a`) is that variable's, as any
                            // loop phi is: replaced by the cell, `a` would be
                            // named `c` through the loop.
                            if registers.is_some_and(|registers| registers.get(&resolved_param) != registers.get(arg)) {
                                continue;
                            }
                            // Replacing a cell's phi by a value outside the cell
                            // could tie the cell to another variable or part it
                            // from a later write: keep the phi, a copy into the
                            // cell at loop entry.
                            if splits_cell(&*function, upvalue_to_group, registers, &mut statement_writes, &resolved_param, arg) {
                                continue;
                            }
                            removable_params.insert(resolved_param.clone(), arg.clone());
                        } else {
                            remove_trivial_dependency(&mut dependency_graph, &mut deferred_trivial, &resolved_param);
                        }
                        params_to_remove.insert(resolved_param.clone());
                    } else {
                        // all-self phi `p = phi(p, p)` — the original code removed it
                        // as trivial; reproduce that (preserves byte-identity).
                        remove_trivial_dependency(&mut dependency_graph, &mut deferred_trivial, &resolved_param);
                        params_to_remove.insert(resolved_param.clone());
                    }
                } else {
                    let mut arguments = args_in_by_block
                        .iter()
                        .map(|a| &a[index].1)
                        .filter_map(|r| r.as_local());
                    if let Some(mut arg) = arguments.next()
                        && arguments.all(|argument| argument == arg)
                    {
                        while let Some(param_to) = local_map.get(param) {
                            param = param_to;
                        }
                        while let Some(arg_to) = local_map.get(arg) {
                            arg = arg_to;
                        }
                        if arg != param {
                            if !param.source_bindings_compatible(arg)
                                || holds_other_variable(upvalue_to_group, registers, param, arg)
                            {
                                continue;
                            }
                            // A captured cell's version merging one uncaptured
                            // value (`local conn = nil`, then an unrelated `if`,
                            // then `conn = sig:Connect(function() conn:Disconnect()
                            // end)`): when the cell has other versions (a later
                            // write), keep its identity by renaming the value to
                            // the phi instead. Every use of the value precedes the
                            // merge, so it reads the same content. A cell with no
                            // other version is only read; the value can stand in.
                            let joins_cell = upvalue_to_group.is_some_and(|groups| {
                                groups.get(param).is_some_and(|cell| {
                                    if groups.contains_key(arg) {
                                        return false;
                                    }
                                    let counts = group_member_counts.get_or_insert_with(|| {
                                        let mut c: FxHashMap<u64, usize> = FxHashMap::default();
                                        for root in groups.values() {
                                            *c.entry(root.stable_id()).or_insert(0) += 1;
                                        }
                                        c
                                    });
                                    counts.get(&cell.stable_id()).copied().unwrap_or(0) > 1
                                })
                            }) && !function.parameters.contains(arg);
                            if joins_cell {
                                let (arg, param) = (arg.clone(), param.clone());
                                cell_renamed.insert(arg.clone());
                                local_map.insert(arg, param.clone());
                                remove_trivial_dependency(&mut dependency_graph, &mut deferred_trivial, &param);
                                params_to_remove.insert(param);
                                continue;
                            }
                            // param is not trivial, replace the param with the arg
                            removable_params.insert(param.clone(), arg.clone());
                        } else {
                            // param is trivial: x = phi(x, x, ..., x)
                            remove_trivial_dependency(&mut dependency_graph, &mut deferred_trivial, param);
                        }
                        params_to_remove.insert(param.clone());
                    }
                }
            }
            if !removable_params.is_empty() && dependency_graph.is_none() {
                // Build from the untouched raw arguments, then replay the
                // trivial removals in their original order.
                let mut graph =
                    ParamDependencyGraph::with_param_names(function, node, |p| cell_param_name(&cell_renamed, local_map, p));
                for local in deferred_trivial {
                    if let Some(&param_node) = graph.local_to_node.get(&local) {
                        graph.remove_node(param_node);
                    }
                }
                dependency_graph = Some(graph);
            }
            if !params_to_remove.is_empty() {
                for edge in edges.into_iter().map(|e| e.id()).collect::<Vec<_>>() {
                    function
                        .graph_mut()
                        .edge_weight_mut(edge)
                        .unwrap()
                        .arguments
                        .retain(|(p, _)| {
                            let mut p = p;
                            while let Some(p_to) = local_map.get(p) {
                                p = p_to;
                            }
                            !params_to_remove.contains(p)
                        });
                }
                changed = true;
            }
        }

        let Some(mut dependency_graph) = dependency_graph else {
            graphs_skipped += 1;
            continue;
        };
        graphs_built += 1;
        let mut removable_params_degree_zero = removable_params
            .iter()
            .map(|(p, a)| (p.clone(), a))
            .filter(|(p, _)| {
                dependency_graph
                    .graph
                    .neighbors(dependency_graph.local_to_node[p])
                    .count()
                    == 0
            })
            .collect::<Vec<_>>();

        while let Some((param, mut arg)) = removable_params_degree_zero.pop() {
            let param_node = dependency_graph.local_to_node[&param];
            for param_pred_node in dependency_graph
                .graph
                .neighbors_directed(param_node, Direction::Incoming)
            {
                if dependency_graph.graph.neighbors(param_pred_node).count() == 1 {
                    let param_pred = dependency_graph
                        .graph
                        .node_weight(param_pred_node)
                        .unwrap()
                        .clone();
                    if let Some(param_pred_arg) = removable_params.get(&param_pred) {
                        removable_params_degree_zero.push((param_pred, param_pred_arg));
                    }
                }
            }
            dependency_graph.remove_node(param_node);

            while let Some(arg_to) = local_map.get(arg) {
                arg = arg_to;
            }
            local_map.insert(param, arg.clone());
            changed = true;
        }
    }
    if graphs_built + graphs_skipped != 0 {
        ast::telemetry::count("ssa_param_dependency_candidates", graphs_built + graphs_skipped);
        ast::telemetry::count("ssa_param_dependency_graphs_skipped", graphs_skipped);
        ast::telemetry::count("ssa_param_dependency_graphs_built", graphs_built);
    }
    changed
}

// TODO: STYLE: rename function
// TODO: STYLE: rename `uses_local`, we need a generic name for ast nodes, maybe `traversible`?
#[cfg(test)]
fn apply_local_map_to_values_referenced<T: LocalRw + Traverse>(
    uses_local: &mut T,
    local_map: &FxHashMap<RcLocal, RcLocal>,
) {
    // Preserve the write-then-read order, including repeated references, while
    // walking operands directly instead of building a Vec at every tree node.
    let mut replace = |from: &mut RcLocal| {
        if let Some(mut to) = local_map.get(from) {
            while let Some(to_to) = local_map.get(to) {
                to = to_to;
            }
            *from = to.clone();
        }
        true
    };
    uses_local.visit_local_writes_mut(&mut replace);
    uses_local.visit_local_reads_mut(&mut replace);
    // The `local_map`-keyed map this loop used to build (`from -> to`) fed only
    // the commented-out closure-body replace below; with no consumer it was pure
    // overhead (two RcLocal clones per read-local), so it has been removed.
    // uses_local.traverse_rvalues(&mut |rvalue| {
    //     if let Some(closure) = rvalue.as_closure_mut() {
    //         replace_locals(&mut closure.body, &map)
    //     }
    // });
}

fn apply_flat_local_map_to_values_referenced<T: LocalRw + Traverse>(
    uses_local: &mut T,
    flat_map: &FxHashMap<RcLocal, RcLocal>,
) {
    let mut replace = |from: &mut RcLocal| {
        if let Some(to) = flat_map.get(from) {
            *from = to.clone();
        }
        true
    };
    uses_local.visit_local_writes_mut(&mut replace);
    uses_local.visit_local_reads_mut(&mut replace);
}

// does not replace locals in child closures
pub fn apply_local_map(function: &mut Function, local_map: FxHashMap<RcLocal, RcLocal>) {
    if local_map.is_empty() {
        return;
    }
    if let Some(trace) = &mut function.provenance {
        let mut entries = local_map.iter().collect::<Vec<_>>();
        entries.sort_by_key(|(from, to)| (from.stable_id(), to.stable_id()));
        for (from, to) in entries { trace.local_map(trace.phase, from, to); }
    }
    super::close_provenance::apply_local_map(function, &local_map);
    // Flatten replacement chains once (matching the 64-hop cycle guard) so
    // statement/edge updates do one hash lookup instead of walking chains.
    let mut flat_map: FxHashMap<RcLocal, RcLocal> =
        FxHashMap::with_capacity_and_hasher(local_map.len(), Default::default());
    for (old, new) in &local_map {
        let mut target = new;
        for _ in 0..64 {
            match local_map.get(target) {
                Some(next) if next != target => target = next,
                _ => break,
            }
        }
        // A coalesced local inherits the bytecode-type naming hint of the versions
        // it absorbs (first hint wins; the hints of one source local agree anyway).
        target.inherit_source_bindings(old);
        if let Some(hint) = old.0.lock().type_hint().map(str::to_string) {
            let mut locked = target.0.lock();
            if locked.type_hint().is_none() {
                locked.1 = Some(hint);
            }
        }
        flat_map.insert(old.clone(), target.clone());
    }
    for param in &mut function.parameters {
        if let Some(new_param) = flat_map.get(param) {
            *param = new_param.clone();
        }
    }
    // The captures of the function literals kept aside (`Function::orphans`).
    for (_, closure) in &mut function.orphans {
        for capture in &mut closure.upvalues {
            let (ast::Upvalue::Copy(local) | ast::Upvalue::Ref(local)) = capture;
            if let Some(new) = flat_map.get(local) {
                *local = new.clone();
            }
        }
    }
    for block in function.blocks_mut() {
        for stat in block.iter_mut() {
            apply_flat_local_map_to_values_referenced(stat, &flat_map);
        }
    }
    // TODO: rename Stat::values, Expr::values to locals() and refer to locals as locals everywhere
    for (param, argument) in function.graph_mut().edge_weights_mut().flat_map(|edge| &mut edge.arguments) {
        if let Some(new_param) = flat_map.get(param) {
            *param = new_param.clone();
        }
        if let ast::RValue::Local(local) = argument {
            if let Some(new_local) = flat_map.get(local) {
                *local = new_local.clone();
            }
        } else {
            apply_flat_local_map_to_values_referenced(argument, &flat_map);
        }
    }
}

/// Group the versions of every register a closure captures by reference here,
/// per cell (see [`UpvaluesOpen`]). `incoming` cells have their own groups.
fn mark_upvalues(
    function: &mut Function,
    blocks: &[NodeIndex],
    old_locals: &FxHashMap<RcLocal, RcLocal>,
    incoming: &IndexMap<RcLocal, FxHashSet<RcLocal>>,
    original_parameters: &[RcLocal],
) -> FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>> {
    let _timer = ast::prof::Timer::new(&ast::prof::C_MARK_UPVALUES);
    let _phase = ast::telemetry::Span::new("SSA_MARK_UPVALUES");
    let mut passed: FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>> = FxHashMap::default();
    super::close_provenance::record(function, old_locals);
    let upvalues_open = UpvaluesOpen::new(function, old_locals);
    for &node in blocks {
        let Some(open) = upvalues_open.open.get(&node).filter(|open| !open.is_empty()) else { continue };
        let mut mark = |value: &RcLocal, stat_index: usize| {
            let old_local = &old_locals[value];
            let Some(&site) = open.get(old_local).and_then(|ranges| ranges.get(stat_index)) else {
                return;
            };
            if let Some(group) = incoming.get(old_local) {
                assert!(group.contains(value));
            } else {
                passed.entry(old_local.clone()).or_default()
                    .entry(site).or_default().insert(value.clone());
            }
        };
        // Phi results in an already-open cell are further versions of it.
        // Every incoming edge repeats the same parameter identities.
        let mut params = function.edges_to_block(node)
            .flat_map(|(_, edge)| edge.arguments.iter().map(|(param, _)| param))
            .collect::<Vec<_>>();
        params.sort();
        params.dedup();
        for param in params { mark(param, 0); }
        for (stat_index, statement) in function.block(node).unwrap().iter().enumerate() {
            statement.visit_local_reads(&mut |value| { mark(value, stat_index); true });
            statement.visit_local_writes(&mut |value| { mark(value, stat_index); true });
        }
    }
    // Definitions a loop-carried cell takes over from before the loop. `None`
    // is the value at function entry: the parameter in that register.
    for (old_local, site, version) in &upvalues_open.carried {
        if incoming.contains_key(old_local) {
            continue;
        }
        let version = match version {
            Some(version) => version.clone(),
            None => {
                let Some(position) = original_parameters.iter().position(|param| param == old_local) else {
                    continue;
                };
                function.parameters[position].clone()
            }
        };
        passed.entry(old_local.clone()).or_default()
            .entry(*site).or_default().insert(version);
    }
    passed
}

/// A version is in one cell. Two closures that take it by reference where only
/// one of them runs, as in the arms of an `if` whose variable ends after it,
/// have no block where both are open: they hold the same variable all the same.
/// It shows once the copies are gone: each capture has a version of its own before.
fn join_cells_of_one_version(passed: &mut FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>) {
    for cells in passed.values_mut().filter(|cells| cells.len() > 1) {
        let mut sites = cells.keys().copied().collect::<Vec<_>>();
        sites.sort_unstable();
        // The first of the sites that share a version keeps them all.
        let mut first = (0..sites.len()).collect::<Vec<_>>();
        let mut held = FxHashMap::default();
        for (index, site) in sites.iter().enumerate() {
            for version in &cells[site] {
                let other = *held.entry(version).or_insert(index);
                let (mut from, mut to) = (index, other);
                while first[from] != from { from = first[from]; }
                while first[to] != to { to = first[to]; }
                first[from.max(to)] = from.min(to);
            }
        }
        drop(held);
        for index in (1..sites.len()).rev() {
            if first[index] == index { continue; }
            let versions = cells.remove(&sites[index]).unwrap();
            cells.get_mut(&sites[first[index]]).unwrap().extend(versions);
        }
    }
}

/// The versions a cell's register holds before any closure has the cell, which
/// are in no cell for reaching no capture: `s ..= c` in a loop, then `s = d`
/// and a closure over `s`, or a loop on the path that makes no closure. A phi
/// that takes a version of the cell is the variable, and so is what a phi of
/// the cell takes. Only where no capture of the register leads: a closure
/// made by then would see the stores, and may hold an earlier cell.
fn join_versions_before_capture(
    function: &Function,
    old_locals: &FxHashMap<RcLocal, RcLocal>,
    passed: &mut FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
) {
    let mut cell = FxHashMap::default();
    for (register, cells) in passed.iter() {
        for (&site, versions) in cells {
            cell.extend(versions.iter().map(|version| (version.clone(), (register.clone(), site))));
        }
    }
    let phis = function.graph().edge_references()
        .flat_map(|edge| edge.weight().arguments.iter().map(move |(param, argument)| (edge.target(), param, argument)))
        .filter_map(|(block, param, argument)| Some((block, param, argument.as_local()?)))
        .filter(|(_, param, argument)| old_locals.get(*param).is_some_and(|register| {
            passed.contains_key(register) && old_locals.get(*argument) == Some(register)
        }))
        .collect::<Vec<_>>();
    if !phis.iter().any(|(_, param, argument)| cell.contains_key(*param) != cell.contains_key(*argument)) {
        return;
    }
    // Where each version is made, and the blocks a capture of a cell leads to:
    // another variable that had the register, in a block that ended, is another cell.
    let mut made = FxHashMap::default();
    for (block, param, _) in &phis { made.insert((*param).clone(), *block); }
    let mut captured: FxHashMap<(RcLocal, (NodeIndex, usize)), FxHashSet<NodeIndex>> = FxHashMap::default();
    for (node, block) in function.blocks() {
        for statement in block.iter() {
            statement.visit_local_writes(&mut |local| { made.insert(local.clone(), node); true });
            for capture in super::upvalues::ref_upvalues(statement) {
                if let Some(held) = cell.get(capture) {
                    captured.entry(held.clone()).or_default().insert(node);
                }
            }
        }
    }
    for blocks in captured.values_mut() {
        let mut pending = blocks.iter().copied().collect::<Vec<_>>();
        while let Some(node) = pending.pop() {
            pending.extend(function.successor_blocks(node).filter(|&next| blocks.insert(next)));
        }
    }
    let before = |held: &(RcLocal, (NodeIndex, usize)), version: &RcLocal| made.get(version)
        .is_some_and(|block| !captured.get(held).is_some_and(|blocks| blocks.contains(block)));
    let mut joined = FxHashSet::default();
    loop {
        let known = joined.len();
        for &(_, param, argument) in &phis {
            let (from, version) = match (cell.contains_key(param), cell.contains_key(argument)) {
                (false, true) => (argument, param),
                (true, false) => (param, argument),
                _ => continue,
            };
            let held = cell[from].clone();
            if before(&held, version) {
                passed.get_mut(&held.0).unwrap().get_mut(&held.1).unwrap().insert(version.clone());
                cell.insert(version.clone(), held);
                joined.insert(version.clone());
            }
        }
        if joined.len() == known { return; }
    }
}

/// Record original SSA dependencies while lifted statement positions are still
/// valid, before copy propagation removes statements.
fn record_provenance(function: &mut Function) {
    let dependencies = function.blocks().flat_map(|(_, block)| block.iter().flat_map(|statement| {
        let reads = statement.values_read().into_iter().map(RcLocal::stable_id).collect::<Vec<_>>();
        statement.values_written().into_iter().map(move |local| (local.stable_id(), reads.clone()))
    })).collect::<Vec<_>>();
    let trace = function.provenance.as_mut().unwrap();
    for (id, dependencies) in dependencies {
        if let Some(definition) = trace.definitions.get_mut(&id) { definition.dependencies = dependencies; }
    }
    crate::provenance::record_selects(function, "constructed_ssa");
    crate::provenance::record_values(function);
}

/// Rename the registers of a lifted function to SSA versions. Returns how many
/// there are, the register of each, the versions of each incoming upvalue and
/// those of each cell captured here.
pub fn construct(
    function: &mut Function,
    upvalues_in: &[RcLocal],
) -> (
    usize,
    RegisterGroups,
    Vec<(RcLocal, FxHashSet<RcLocal>)>,
    Vec<FxHashSet<RcLocal>>,
) {
    // Tables over the versions below are sized from the first id.
    function.minted_ids = ast::current_local_id();
    if let Some(straight) = function.straight.take() { return straight.constructed(function); }
    if let Some(trace) = &mut function.provenance { trace.phase = "ssa_construction"; }
    for parameter in &function.parameters { parameter.0.lock().4.parameter = true; }
    // if entry has predecessors, this might risk it never being incomplete
    // resulting in broken params
    // TODO: verify ^ and insert temporary entry that's removed if there is no block params (if its an issue)
    assert!(function
        .predecessor_blocks(function.entry().unwrap())
        .next()
        .is_none());
    let setup_timer = ast::prof::Timer::new(&ast::prof::C_SETUP);
    let constructor = versions::Constructor::new(function, upvalues_in);
    drop(setup_timer);
    constructor.construct()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockEdge;

    #[test]
    fn direct_local_map_matches_vector_reference_with_chains_and_duplicate_sites() {
        fn reference<T: LocalRw>(node: &mut T, map: &FxHashMap<RcLocal, RcLocal>) {
            for from in node.values_written_mut() {
                if let Some(mut to) = map.get(from) {
                    while let Some(next) = map.get(to) { to = next; }
                    *from = to.clone();
                }
            }
            for from in node.values_read_mut() {
                if let Some(mut to) = map.get(from) {
                    while let Some(next) = map.get(to) { to = next; }
                    *from = to.clone();
                }
            }
        }
        for seed in 0..64 {
            let mut actual = renaming_fixture(seed, 1 + seed * 3);
            let mut locals = FxHashMap::default();
            for (_, block) in actual.blocks() {
                for statement in block.iter() {
                    for local in statement.values_read().into_iter().chain(statement.values_written()) {
                        locals.insert(local.stable_id(), local.clone());
                    }
                }
            }
            let mut locals = locals.into_values().collect::<Vec<_>>();
            locals.sort_by_key(RcLocal::stable_id);
            let end = *actual.entry().as_ref().unwrap();
            actual.block_mut(end).unwrap().push(ast::GenericForNext::new(
                vec![locals[0].clone(), locals[0].clone()], locals[1].clone().into(),
                locals[2].clone(), locals[3].clone(),
            ).into());
            let mut map = FxHashMap::default();
            for pair in locals.windows(2) { map.insert(pair[0].clone(), pair[1].clone()); }
            let mut expected = actual.clone();
            let next_id = ast::current_local_id();
            for block in actual.blocks_mut() {
                for statement in block.iter_mut() {
                    apply_local_map_to_values_referenced(statement, &map);
                }
            }
            for block in expected.blocks_mut() {
                for statement in block.iter_mut() { reference(statement, &map); }
            }
            assert_eq!(ast::current_local_id(), next_id);
            assert_constructed_functions_equal(&actual, &expected);
            // Both algorithms retain the same local identities at every site.
            for ((_, actual), (_, expected)) in actual.blocks().zip(expected.blocks()) {
                for (actual, expected) in actual.iter().zip(expected.iter()) {
                    assert_eq!(actual.values_read(), expected.values_read());
                    assert_eq!(actual.values_written(), expected.values_written());
                }
            }
        }
    }

    fn seal_schedule(function: &Function, dfs: &IndexSet<NodeIndex>) -> SealSchedule {
        let mut incoming = Vec::new();
        let incoming_of = dfs.iter().map(|&node| {
            let start = incoming.len();
            incoming.extend(function.graph().edges_directed(node, Direction::Incoming)
                .map(|edge| (edge.id(), dfs.get_index_of(&edge.source()).unwrap())));
            start..incoming.len()
        }).collect::<Vec<_>>();
        SealSchedule::new(&incoming, &incoming_of)
    }

    #[test]
    fn sealing_schedule_matches_polling_order_with_cycles_holes_and_parallel_edges() {
        for seed in 1..=384usize {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 8) % limit
            };
            let mut function = Function::new(0);
            let nodes: Vec<_> = (0..3 + random(24)).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            for pair in nodes.windows(2) {
                function.graph_mut().add_edge(pair[0], pair[1], BlockEdge::default());
            }
            for &node in &nodes {
                for _ in 0..random(8) {
                    let target = nodes[1 + random(nodes.len() - 1)];
                    function.graph_mut().add_edge(node, target, BlockEdge::default());
                }
            }
            if nodes.len() > 6 {
                function.remove_block(nodes[3]);
            }
            let dfs: IndexSet<_> = Dfs::new(function.graph(), nodes[0]).iter(function.graph()).collect();
            // Construction removes unreachable blocks before planning seals.
            for &node in &nodes {
                if !dfs.contains(&node) { function.remove_block(node); }
            }
            let schedule = seal_schedule(&function, &dfs);
            let mut filled = FxHashSet::default();
            let mut unsealed = Vec::new();
            for rank in 0..dfs.len() {
                let node = dfs[rank];
                filled.insert(node);
                if node != nodes[0] { unsealed.push(node); }
                let mut expected = Vec::new();
                unsealed.retain(|&node| {
                    if function.predecessor_blocks(node).any(|predecessor| !filled.contains(&predecessor)) {
                        true
                    } else {
                        expected.push(node);
                        false
                    }
                });
                let mut actual = Vec::new();
                let mut next = schedule.heads[rank];
                while next != usize::MAX {
                    actual.push(dfs[next]);
                    next = schedule.next[next];
                }
                assert_eq!(actual, expected, "seed={seed}, rank={rank}");
            }
            assert!(unsealed.is_empty());
        }
    }

    #[test]
    fn nested_backedge_sealing_uses_linear_schedule_and_keeps_dfs_tie_order() {
        let mut function = Function::new(0);
        let nodes: Vec<_> = (0..20_000).map(|_| function.new_block()).collect();
        function.set_entry(nodes[0]);
        for pair in nodes.windows(2) {
            function.graph_mut().add_edge(pair[0], pair[1], BlockEdge::default());
        }
        for &header in &nodes[1..] {
            function.graph_mut().add_edge(*nodes.last().unwrap(), header, BlockEdge::default());
        }
        let dfs = nodes.iter().copied().collect::<IndexSet<_>>();
        let schedule = seal_schedule(&function, &dfs);
        assert_eq!(schedule.heads.len(), nodes.len());
        assert_eq!(schedule.next.len(), nodes.len());
        assert!(schedule.heads[..nodes.len() - 1].iter().all(|&head| head == usize::MAX));
        let mut next = schedule.heads[nodes.len() - 1];
        for expected in 1..nodes.len() {
            assert_eq!(next, expected);
            next = schedule.next[next];
        }
        assert_eq!(next, usize::MAX);
    }

    fn renaming_fixture(seed: usize, width: usize) -> Function {
        let mut function = Function::new(seed);
        // The reference keeps no variable together.
        function.inlined_elsewhere = true;
        let nodes: Vec<_> = (0..5).map(|_| function.new_block()).collect();
        function.set_entry(nodes[0]);
        // A join followed by a backedge exercises both incomplete and sealed
        // block parameters. Parallel input edges preserve duplicate read sites.
        for (from, to) in [(0, 1), (0, 2), (1, 3), (2, 3), (3, 2), (3, 4)] {
            function.graph_mut().add_edge(nodes[from], nodes[to], BlockEdge::default());
        }
        let locals: Vec<_> = (0..7).map(|_| RcLocal::default()).collect();
        function.parameters = locals[..3].to_vec();
        let input = locals.iter().cloned().map(ast::RValue::Local).collect::<Vec<_>>();
        function.block_mut(nodes[0]).unwrap().push(ast::Assign::new(
            locals[3..].iter().cloned().map(Into::into).collect(),
            vec![ast::Literal::Nil.into(); 4],
        ).into());
        for (offset, &node) in nodes[1..4].iter().enumerate() {
            let values = (0..width).map(|index| input[(index * 3 + seed + offset) % input.len()].clone()).collect();
            function.block_mut(node).unwrap().push(ast::Call::new(
                ast::Global::from("consume").into(), values,
            ).into());
            // Writes to the same source register must still create two distinct
            // SSA definitions; subsequent reads observe the final destination.
            function.block_mut(node).unwrap().push(ast::Assign::new(
                vec![locals[1].clone().into(), locals[1].clone().into(), locals[2].clone().into()],
                vec![locals[2].clone().into(), locals[0].clone().into(), locals[1].clone().into()],
            ).into());
            function.block_mut(node).unwrap().push(ast::Assign::new(
                vec![ast::Index::new(locals[3].clone().into(), locals[1].clone().into()).into()],
                vec![locals[1].clone().into()],
            ).into());
        }
        if seed % 3 != 0 {
            let closure = ast::Closure {
                node_origin: Default::default(),
                function: Default::default(),
                upvalues: vec![
                    ast::Upvalue::Ref(locals[4].clone()), // recursive capture
                    ast::Upvalue::Ref(locals[1].clone()),
                    ast::Upvalue::Copy(locals[1].clone()),
                ],
            };
            function.block_mut(nodes[1]).unwrap().push(ast::Assign::new(
                vec![locals[4].clone().into()], vec![closure.into()],
            ).into());
        }
        if seed % 2 == 0 {
            function.block_mut(nodes[3]).unwrap().push(ast::Close {
                locals: vec![locals[1].clone(), locals[4].clone()],
            }.into());
        }
        function.block_mut(nodes[4]).unwrap().push(ast::Return::new(
            (0..width).map(|index| input[(index + seed) % input.len()].clone()).collect(),
        ).into());
        function
    }

    /// Both constructions of `function`, the numbered one left in it.
    fn construct_like_reference(function: &mut Function, upvalues_in: &[RcLocal]) -> Constructed {
        let base = ast::current_local_id();
        let mut expected = function.clone();
        let (registers, upvalues, passed) = reference::construct(&mut expected, upvalues_in);
        let end = ast::current_local_id();
        ast::set_local_id_base(base);
        let actual = construct(function, upvalues_in);
        assert_eq!(ast::current_local_id(), end);
        assert_constructed_functions_equal(function, &expected);
        assert_eq!(actual.2, upvalues);
        assert_eq!(actual.3, passed);
        // The order of a group reaches coalescing.
        let ids = |group: &FxHashSet<RcLocal>| group.iter().map(RcLocal::stable_id).collect::<Vec<_>>();
        assert_eq!(actual.2.iter().map(|(_, group)| ids(group)).collect::<Vec<_>>(),
            upvalues.iter().map(|(_, group)| ids(group)).collect::<Vec<_>>());
        assert_eq!(actual.3.iter().map(ids).collect::<Vec<_>>(), passed.iter().map(ids).collect::<Vec<_>>());
        for (left, left_register) in &registers {
            for (right, right_register) in &registers {
                assert_eq!(actual.1.get(left) == actual.1.get(right), left_register == right_register);
            }
        }
        actual
    }

    type Constructed = (usize, RegisterGroups, Vec<(RcLocal, FxHashSet<RcLocal>)>, Vec<FxHashSet<RcLocal>>);

    #[test]
    fn lazy_param_dependencies_match_eager_raw_graphs_and_alias_maps() {
        fn outcome(result: std::thread::Result<bool>) -> Result<bool, String> {
            result.map_err(|error| {
                if let Some(message) = error.downcast_ref::<String>() { message.clone() }
                else if let Some(message) = error.downcast_ref::<&str>() { (*message).to_owned() }
                else { "non-string panic".to_owned() }
            })
        }
        for seed in 0..128usize {
            let mut function = Function::new(0);
            let nodes: Vec<_> = (0..5).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            function.remove_block(nodes[2]); // sparse NodeIndex storage
            let width = 1 + seed % 9;
            let params: Vec<_> = (0..width).map(|_| RcLocal::default()).collect();
            let external: Vec<_> = (0..4).map(|_| RcLocal::default()).collect();
            function.parameters = external.clone();
            for node in [nodes[1], nodes[3], nodes[4]] {
                for (edge_index, pred) in [nodes[0], node, nodes[0]].into_iter().enumerate() {
                    let arguments = params.iter().enumerate().map(|(index, param)| {
                        let value = match (seed / 9 + index) % 6 {
                            0 => param.clone().into(),
                            1 => external[0].clone().into(),
                            2 => external[edge_index % external.len()].clone().into(),
                            3 => params[(index + 1) % params.len()].clone().into(),
                            4 => ast::Binary::new(external[0].clone().into(), external[1].clone().into(),
                                ast::BinaryOperation::Add).into(),
                            _ if edge_index == 1 => param.clone().into(),
                            _ => external[2].clone().into(),
                        };
                        (param.clone(), value)
                    }).collect();
                    function.graph_mut().add_edge(pred, node, BlockEdge { arguments, ..Default::default() });
                }
            }
            let mut map = FxHashMap::default();
            if seed % 3 == 0 { map.insert(external[0].clone(), external[1].clone()); }
            if seed % 7 == 0 && params.len() > 1 { map.insert(params[0].clone(), params[1].clone()); }
            let groups = (seed % 2 == 0).then(|| IndexMap::from_iter(
                params.iter().chain(&external).cloned().map(|local| (local, external[3].clone()))));
            let mut expected_function = function.clone();
            let mut expected_map = map.clone();
            let before = ast::current_local_id();
            let expected = outcome(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                params_reference::remove_unnecessary_params(&mut expected_function, &mut expected_map, groups.as_ref())
            })));
            let actual = outcome(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                remove_unnecessary_params(&mut function, &mut map, groups.as_ref(), None)
            })));
            assert_eq!(actual, expected, "seed={seed}");
            assert_eq!(ast::current_local_id(), before);
            assert_eq!(map.iter().collect::<Vec<_>>(), expected_map.iter().collect::<Vec<_>>(), "map order seed={seed}");
            assert_constructed_functions_equal(&function, &expected_function);
        }

        // Mismatched incoming schemas may fail during the eager graph build.
        // Preserve both the failure text and the graph state at that boundary.
        let mut function = Function::new(0);
        let [entry, other, join] = std::array::from_fn(|_| function.new_block());
        function.set_entry(entry);
        let [param, absent] = std::array::from_fn(|_| RcLocal::default());
        function.graph_mut().add_edge(entry, join, BlockEdge {
            arguments: vec![(absent, param.clone().into())], ..Default::default()
        });
        function.graph_mut().add_edge(other, join, BlockEdge {
            arguments: vec![(param.clone(), param.into())], ..Default::default()
        });
        let mut expected_function = function.clone();
        let expected = outcome(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            params_reference::remove_unnecessary_params(&mut expected_function, &mut FxHashMap::default(), None)
        })));
        let actual = outcome(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            remove_unnecessary_params(&mut function, &mut FxHashMap::default(), None, None)
        })));
        assert!(expected.is_err());
        assert_eq!(actual, expected);
        assert_constructed_functions_equal(&function, &expected_function);
    }

    #[test]
    fn singleton_phi_inputs_match_sets_with_duplicates_aliases_and_self_edges() {
        for captured in [false, true] {
            for count in [1, 2, 17] {
                for kind in 0..5 {
                    let mut function = Function::new(0);
                    let entry = function.new_block();
                    let join = function.new_block();
                    function.set_entry(entry);
                    let [param, first, second, root] = std::array::from_fn(|_| RcLocal::default());
                    function.parameters = vec![first.clone(), second.clone(), root.clone()];
                    for index in 0..count {
                        let argument = match kind {
                            0 => &first,
                            1 | 2 if index % 2 != 0 => &second,
                            1 | 2 => &first,
                            3 => &param,
                            _ if index % 2 != 0 => &param,
                            _ => &first,
                        };
                        function.graph_mut().add_edge(entry, join, BlockEdge {
                            arguments: vec![(param.clone(), argument.clone().into())], ..Default::default()
                        });
                    }
                    let groups = captured.then(|| IndexMap::from_iter(
                        [&param, &first, &second, &root].into_iter().cloned()
                            .map(|local| (local, root.clone()))));
                    let mut map = FxHashMap::default();
                    if kind == 2 {
                        map.insert(first.clone(), root.clone());
                        map.insert(second.clone(), root.clone());
                    }
                    let mut expected_function = function.clone();
                    let mut expected_map = map.clone();
                    let expected = params_reference::remove_unnecessary_params(
                        &mut expected_function, &mut expected_map, groups.as_ref());
                    let actual = remove_unnecessary_params(&mut function, &mut map, groups.as_ref(), None);
                    assert_eq!(actual, expected, "captured={captured}, count={count}, kind={kind}");
                    assert_eq!(map.iter().collect::<Vec<_>>(), expected_map.iter().collect::<Vec<_>>());
                    assert_constructed_functions_equal(&function, &expected_function);
                    if !captured && kind == 2 && count > 1 {
                        assert!(!actual, "raw aliases are distinct even when they resolve alike");
                    }
                }
            }
        }
    }

    fn local_metadata(function: &Function) -> std::collections::BTreeMap<u64, ast::Local> {
        let mut metadata = std::collections::BTreeMap::new();
        let mut record = |local: &RcLocal| {
            metadata.insert(local.stable_id(), local.0.lock().clone());
            true
        };
        for local in &function.parameters { record(local); }
        for (node, block) in function.blocks() {
            for statement in block.iter() {
                statement.visit_local_reads(&mut record);
                statement.visit_local_writes(&mut record);
            }
            for edge in function.edges(node) {
                for (local, value) in &edge.weight().arguments {
                    record(local);
                    value.visit_local_reads(&mut record);
                }
            }
        }
        metadata
    }

    fn assert_constructed_functions_equal(actual: &Function, expected: &Function) {
        assert_eq!(actual.parameters, expected.parameters);
        assert_eq!(actual.iteration_capture_proofs, expected.iteration_capture_proofs);
        assert_eq!(actual.iteration_capture_obligations, expected.iteration_capture_obligations);
        assert_eq!(local_metadata(actual), local_metadata(expected));
        assert_eq!(format!("{:?}", actual.provenance), format!("{:?}", expected.provenance));
        assert_eq!(actual.graph().node_count(), expected.graph().node_count());
        assert_eq!(actual.graph().edge_count(), expected.graph().edge_count());
        for ((node, block), (expected_node, expected_block)) in actual.blocks().zip(expected.blocks()) {
            assert_eq!(node, expected_node);
            assert_eq!(block, expected_block, "node={node:?}");
            for (edge, expected_edge) in actual.edges(node).zip(expected.edges(node)) {
                assert_eq!(edge.target(), expected_edge.target());
                assert_eq!(edge.weight().arguments, expected_edge.weight().arguments);
            }
        }
    }

    #[test]
    fn numbered_renaming_matches_reference_ids_phis_captures_and_duplicate_writes() {
        for seed in 0..36 {
            construct_like_reference(&mut renaming_fixture(seed, 1 + seed * 3), &[]);
        }
    }

    /// `p = t` for a parameter, and `x = nil` unread before `x = 1` in a branch.
    #[test]
    fn assignments_of_one_variable_stay_together() {
        let call = |argument: &RcLocal| ast::Call::new(ast::Global::from("g").into(), vec![argument.clone().into()]);
        let assign = |target: &RcLocal, value: ast::RValue| ast::Statement::from(ast::Assign::new(vec![target.clone().into()], vec![value]));
        for inlined_elsewhere in [false, true] {
            let mut function = Function::new(0);
            function.inlined_elsewhere = inlined_elsewhere;
            let first = ast::current_local_id();
            let [p, x, t] = std::array::from_fn(|_| RcLocal::default());
            function.lifted_ids = first..ast::current_local_id();
            function.parameters = vec![p.clone()];
            let [entry, branch, yes, join] = std::array::from_fn(|_| function.new_block());
            function.set_entry(entry);
            function.graph_mut().add_edge(entry, branch, BlockEdge::default());
            function.block_mut(branch).unwrap().extend([
                assign(&x, ast::Literal::Nil.into()),
                assign(&t, call(&p).into()),
                call(&t).into(),
                assign(&p, t.clone().into()),
                ast::If::new(t.clone().into(), ast::Block::default(), ast::Block::default()).into(),
            ]);
            function.block_mut(yes).unwrap().extend([assign(&x, ast::Literal::Number(1.0).into()), call(&x).into()]);
            function.block_mut(join).unwrap().push(ast::Return::new(vec![p.clone().into()]).into());
            for (from, to, kind) in [(branch, yes, crate::block::BranchType::Then), (branch, join, crate::block::BranchType::Else),
                (yes, join, crate::block::BranchType::Unconditional)] {
                function.graph_mut().add_edge(from, to, BlockEdge::new(kind));
            }
            let (_, groups, ..) = construct(&mut function, &[]);
            let copies = function.block(branch).unwrap().iter().filter(|statement| statement.as_assign()
                .is_some_and(|assign| assign.right[0].as_local().is_some())).count();
            assert_eq!(copies, usize::from(!inlined_elsewhere), "the parameter keeps its assignment");
            assert_eq!(groups.assignments.len(), usize::from(!inlined_elsewhere), "the nil declares what the branch assigns");
        }
    }

    #[test]
    fn numbered_renaming_matches_reference_on_random_graphs() {
        for seed in 1..=512u64 {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((state >> 32) as usize) % limit
            };
            let mut function = Function::new(0);
            function.inlined_elsewhere = true;
            let nodes: Vec<_> = (0..2 + random(9)).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            let first = ast::current_local_id();
            let locals: Vec<_> = (0..8).map(|_| RcLocal::default()).collect();
            if seed % 3 != 0 { function.lifted_ids = first..ast::current_local_id(); }
            function.parameters = locals[..3].to_vec();
            let upvalues = &locals[7..];
            for &node in &nodes {
                for index in 0..random(6) {
                    let local = |random: &mut dyn FnMut(usize) -> usize| locals[random(locals.len())].clone();
                    let statement: ast::Statement = match random(7) {
                        0 | 1 => ast::Assign::new(vec![local(&mut random).into()], vec![local(&mut random).into()]).into(),
                        2 => ast::Assign::new(vec![local(&mut random).into(), local(&mut random).into()],
                            vec![local(&mut random).into(), ast::Literal::Nil.into()]).into(),
                        3 => ast::Call::new(local(&mut random).into(), vec![local(&mut random).into()]).into(),
                        4 => ast::Close { locals: vec![local(&mut random)] }.into(),
                        5 if seed % 2 == 0 => ast::Assign::new(vec![local(&mut random).into()], vec![ast::Closure {
                            node_origin: Default::default(), function: Default::default(),
                            upvalues: vec![ast::Upvalue::Ref(local(&mut random)), ast::Upvalue::Copy(local(&mut random))],
                        }.into()]).into(),
                        _ => ast::Assign::new(vec![local(&mut random).into()], vec![ast::Literal::Nil.into()]).into(),
                    };
                    if seed % 5 == 0 && random(4) == 0 && !statement.values_written().is_empty() {
                        function.local_type_hints.insert((node, index, 0), format!("hint{index}"));
                    }
                    function.block_mut(node).unwrap().push(statement);
                }
                if seed % 4 == 0 && random(3) == 0 {
                    let statements = function.block(node).unwrap().len();
                    function.moved_versions.resize(node.index() + 1, Vec::new());
                    function.moved_versions[node.index()] = vec![
                        (0, Some(locals[random(locals.len())].clone())), (0, None), (statements, None),
                    ];
                }
            }
            for (index, &node) in nodes.iter().enumerate() {
                if let Some(&next) = nodes.get(index + 1) { function.graph_mut().add_edge(node, next, BlockEdge::default()); }
                for _ in 0..random(3) {
                    let target = nodes[1 + random(nodes.len() - 1)];
                    function.graph_mut().add_edge(node, target, BlockEdge::default());
                }
            }
            if seed % 7 == 0 {
                function.provenance = Some(Box::new(crate::provenance::FunctionTrace::new(0, "random".into())));
            }
            construct_like_reference(&mut function, upvalues);
        }
    }

    #[test]
    fn incoming_cells_survive_capture_free_close_paths_and_copy_only_children() {
        for capture_kind in 0..3 {
            for with_loop in [false, true] {
                let mut function = Function::new(0);
                let nodes: Vec<_> = (0..4).map(|_| function.new_block()).collect();
                function.set_entry(nodes[0]);
                for (from, to) in [(0, 1), (1, 2), (1, 3), (2, 3)] {
                    function.graph_mut().add_edge(nodes[from], nodes[to], BlockEdge::default());
                }
                if with_loop { function.graph_mut().add_edge(nodes[2], nodes[1], BlockEdge::default()); }
                let incoming = RcLocal::default();
                incoming.0.lock().add_source_binding(ast::SourceBinding {
                    origin: ast::BindingOrigin::DebugUpvalue { prototype: 0, slot: 0 }, name: "cell".into(),
                });
                let value = RcLocal::default();
                function.parameters.push(value.clone());
                function.block_mut(nodes[0]).unwrap().push(ast::Assign::new(
                    vec![incoming.clone().into()], vec![value.clone().into()],
                ).into());
                function.block_mut(nodes[1]).unwrap().push(ast::Call::new(
                    ast::Global::from("observe").into(), vec![incoming.clone().into()],
                ).into());
                // Duplicate destinations must mint two versions of the same
                // incoming cell, including when there are no outgoing captures.
                function.block_mut(nodes[2]).unwrap().extend([
                    ast::Assign::new(vec![incoming.clone().into(), incoming.clone().into()],
                        vec![value.clone().into(), ast::Literal::Number(2.0).into()]).into(),
                    ast::Close { locals: vec![incoming.clone(), value.clone()] }.into(),
                ]);
                if capture_kind != 0 {
                    function.block_mut(nodes[2]).unwrap().push(ast::Assign::new(
                        vec![RcLocal::default().into()], vec![ast::Closure {
                            node_origin: Default::default(), function: Default::default(),
                            upvalues: vec![if capture_kind == 1 {
                                ast::Upvalue::Copy(incoming.clone())
                            } else { ast::Upvalue::Ref(incoming.clone()) }],
                        }.into()],
                    ).into());
                }
                function.block_mut(nodes[3]).unwrap().push(ast::Return::new(vec![incoming.clone().into()]).into());
                function.provenance = Some(Box::new(crate::provenance::FunctionTrace::new(0, "incoming-cell".into())));
                let actual = construct_like_reference(&mut function, &[incoming.clone()]);
                assert!(actual.3.is_empty(), "incoming cells must not become passed-cell groups");
                let group = &actual.2.iter().find(|(root, _)| root == &incoming).unwrap().1;
                assert!(group.len() >= 3, "fresh incoming-cell writes must remain grouped");
                assert!(function.blocks().all(|(_, block)| block.iter().all(|statement| statement.as_close().is_none())));
                for statement in function.block(nodes[2]).unwrap().iter() {
                    for local in statement.values_written() {
                        if statement.as_assign().is_some_and(|assign| assign.left.len() == 2) {
                            assert!(group.contains(local));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn reused_operand_buffers_preserve_wide_writes_marker_reads_and_metadata() {
        for width in [1, 3, 64, 257] {
            let mut function = Function::new(0);
            let node = function.new_block();
            function.set_entry(node);
            let locals: Vec<_> = (0..6).map(|_| RcLocal::default()).collect();
            function.parameters = locals.clone();
            for count in [width, 1, width / 2, 0, width] {
                function.block_mut(node).unwrap().push(ast::Assign::new(
                    (0..count).map(|index| locals[index % locals.len()].clone().into()).collect(),
                    (0..count).map(|index| locals[(index + 1) % locals.len()].clone().into()).collect(),
                ).into());
            }
            function.block_mut(node).unwrap().extend([
                ast::NumForInit::new(locals[0].clone(), locals[1].clone(), locals[2].clone()).into(),
                ast::NumForNext::new(locals[0].clone(), locals[1].clone().into(), locals[2].clone().into()).into(),
                ast::GenericForNext::new(vec![locals[3].clone(), locals[3].clone()],
                    locals[0].clone().into(), locals[1].clone(), locals[2].clone()).into(),
                ast::Return::new(locals.iter().cloned().map(Into::into).collect()).into(),
            ]);
            function.local_type_hints.insert((node, 0, 0), "number".into());
            function.local_source_bindings.insert((node, 0, 0), vec![ast::SourceBinding {
                origin: ast::BindingOrigin::DebugLocal { prototype: 0, register: 0, start_pc: 1, end_pc: 2 },
                name: "retained".into(),
            }]);
            function.provenance = Some(Box::new(crate::provenance::FunctionTrace::new(0, "buffer-test".into())));
            construct_like_reference(&mut function, &[]);
        }
    }

    fn add_edge(
        function: &mut Function,
        from: NodeIndex,
        to: NodeIndex,
        args: Vec<(RcLocal, RcLocal)>,
    ) {
        add_edge_values(
            function,
            from,
            to,
            args.into_iter()
                .map(|(param, argument)| (param, ast::RValue::Local(argument)))
                .collect(),
        );
    }

    fn add_edge_values(
        function: &mut Function,
        from: NodeIndex,
        to: NodeIndex,
        arguments: Vec<(RcLocal, ast::RValue)>,
    ) {
        function.graph_mut().add_edge(
            from,
            to,
            BlockEdge {
                arguments,
                ..Default::default()
            },
        );
    }

    #[test]
    fn removes_nested_loop_upvalue_phi_scc() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let outer_header = function.new_block();
        let inner_header = function.new_block();
        function.set_entry(entry);

        let cell = RcLocal::default();
        let group = RcLocal::default();
        let outer = RcLocal::default();
        let inner = RcLocal::default();
        let sentinel_initial = RcLocal::default();
        let sentinel_outer = RcLocal::default();
        let sentinel_inner = RcLocal::default();
        add_edge(
            &mut function,
            entry,
            outer_header,
            vec![
                (outer.clone(), cell.clone()),
                (sentinel_outer.clone(), sentinel_initial),
            ],
        );
        add_edge(
            &mut function,
            outer_header,
            inner_header,
            vec![
                (inner.clone(), outer.clone()),
                (sentinel_inner.clone(), sentinel_outer.clone()),
            ],
        );
        add_edge(
            &mut function,
            inner_header,
            inner_header,
            vec![
                (inner.clone(), inner.clone()),
                (sentinel_inner.clone(), sentinel_inner.clone()),
            ],
        );
        add_edge(
            &mut function,
            inner_header,
            outer_header,
            vec![
                (outer.clone(), inner.clone()),
                (sentinel_outer.clone(), sentinel_inner.clone()),
            ],
        );

        let groups = IndexMap::from_iter([
            (cell.clone(), group.clone()),
            (outer.clone(), group.clone()),
            (inner.clone(), group),
        ]);
        let mut map = FxHashMap::default();
        assert!(remove_upvalue_param_sccs(&mut function, &mut map, &groups));
        assert_eq!(map.get(&outer), Some(&cell));
        assert_eq!(map.get(&inner), Some(&cell));
        assert!(!map.contains_key(&sentinel_outer));
        assert!(!map.contains_key(&sentinel_inner));
        assert!(function
            .graph()
            .edge_weights()
            .all(|edge| edge.arguments.len() == 1));
        assert!(function.graph().edge_weights().all(|edge| {
            matches!(
                edge.arguments.as_slice(),
                [(param, _)] if param == &sentinel_outer || param == &sentinel_inner
            )
        }));
        assert!(!remove_upvalue_param_sccs(&mut function, &mut map, &groups));
    }

    #[test]
    fn retains_phi_scc_with_a_non_cell_input() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let other_path = function.new_block();
        let header = function.new_block();
        function.set_entry(entry);

        let cell = RcLocal::default();
        let group = RcLocal::default();
        let unrelated = RcLocal::default();
        let param = RcLocal::default();
        add_edge(
            &mut function,
            entry,
            header,
            vec![(param.clone(), cell.clone())],
        );
        add_edge(
            &mut function,
            other_path,
            header,
            vec![(param.clone(), unrelated)],
        );
        add_edge(
            &mut function,
            header,
            header,
            vec![(param.clone(), param.clone())],
        );

        let groups = IndexMap::from_iter([(cell, group.clone()), (param.clone(), group)]);
        let mut map = FxHashMap::default();
        assert!(!remove_upvalue_param_sccs(&mut function, &mut map, &groups));
        assert!(map.is_empty());
        assert_eq!(
            function
                .graph()
                .edge_weights()
                .map(|edge| edge.arguments.len())
                .sum::<usize>(),
            3
        );
    }

    #[test]
    fn retains_unmarked_snapshot_phi_seeded_from_a_live_cell() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let header = function.new_block();
        function.set_entry(entry);

        let cell = RcLocal::default();
        let group = RcLocal::default();
        let snapshot = RcLocal::default();
        add_edge(
            &mut function,
            entry,
            header,
            vec![(snapshot.clone(), cell.clone())],
        );
        add_edge(
            &mut function,
            header,
            header,
            vec![(snapshot.clone(), snapshot.clone())],
        );

        // Only the source is a cell. The phi result deliberately has no cell
        // provenance and must stay a value snapshot.
        let groups = IndexMap::from_iter([(cell, group)]);
        let mut map = FxHashMap::default();
        assert!(!remove_upvalue_param_sccs(&mut function, &mut map, &groups));
        assert!(map.is_empty());
        assert_eq!(
            function
                .graph()
                .edge_weights()
                .map(|edge| edge.arguments.len())
                .sum::<usize>(),
            2
        );
    }

    #[test]
    fn retains_phi_scc_joining_two_distinct_upvalue_cells() {
        let mut function = Function::new(0);
        let entry_a = function.new_block();
        let entry_b = function.new_block();
        let outer_header = function.new_block();
        let inner_header = function.new_block();
        function.set_entry(entry_a);

        let cell_a = RcLocal::default();
        let cell_b = RcLocal::default();
        let group_a = RcLocal::default();
        let group_b = RcLocal::default();
        let outer = RcLocal::default();
        let inner = RcLocal::default();
        add_edge(
            &mut function,
            entry_a,
            outer_header,
            vec![(outer.clone(), cell_a.clone())],
        );
        add_edge(
            &mut function,
            entry_b,
            inner_header,
            vec![(inner.clone(), cell_b.clone())],
        );
        add_edge(
            &mut function,
            outer_header,
            inner_header,
            vec![(inner.clone(), outer.clone())],
        );
        add_edge(
            &mut function,
            inner_header,
            outer_header,
            vec![(outer.clone(), inner.clone())],
        );

        let groups = IndexMap::from_iter([
            (cell_a, group_a.clone()),
            (outer.clone(), group_a),
            (cell_b, group_b.clone()),
            (inner.clone(), group_b),
        ]);
        let mut map = FxHashMap::default();
        assert!(!remove_upvalue_param_sccs(&mut function, &mut map, &groups));
        assert!(map.is_empty());
        assert_eq!(
            function
                .graph()
                .edge_weights()
                .map(|edge| edge.arguments.len())
                .sum::<usize>(),
            4
        );
    }

    #[test]
    fn retains_upvalue_phi_with_a_non_local_input() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let other_path = function.new_block();
        let header = function.new_block();
        function.set_entry(entry);

        let cell = RcLocal::default();
        let group = RcLocal::default();
        let param = RcLocal::default();
        add_edge(
            &mut function,
            entry,
            header,
            vec![(param.clone(), cell.clone())],
        );
        add_edge_values(
            &mut function,
            other_path,
            header,
            vec![(
                param.clone(),
                ast::RValue::Literal(ast::Literal::Number(1.0)),
            )],
        );
        add_edge(
            &mut function,
            header,
            header,
            vec![(param.clone(), cell.clone())],
        );

        let groups = IndexMap::from_iter([(cell, group.clone()), (param.clone(), group)]);
        let mut map = FxHashMap::default();
        assert!(!remove_upvalue_param_sccs(&mut function, &mut map, &groups));
        assert!(map.is_empty());
        assert_eq!(
            function
                .graph()
                .edge_weights()
                .map(|edge| edge.arguments.len())
                .sum::<usize>(),
            3
        );
    }

    #[test]
    fn removes_raw_param_aliases_when_input_map_is_nonempty() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let header = function.new_block();
        function.set_entry(entry);

        let cell = RcLocal::default();
        let group = RcLocal::default();
        let raw_param = RcLocal::default();
        let resolved_param = RcLocal::default();
        add_edge(
            &mut function,
            entry,
            header,
            vec![(raw_param.clone(), cell.clone())],
        );
        add_edge(
            &mut function,
            header,
            header,
            vec![(raw_param.clone(), raw_param.clone())],
        );

        let groups = IndexMap::from_iter([
            (cell.clone(), group.clone()),
            (resolved_param.clone(), group),
        ]);
        let mut map = FxHashMap::from_iter([(raw_param.clone(), resolved_param.clone())]);
        assert!(remove_upvalue_param_sccs(&mut function, &mut map, &groups));
        assert_eq!(map.get(&raw_param), Some(&resolved_param));
        assert_eq!(map.get(&resolved_param), Some(&cell));
        assert!(function
            .graph()
            .edge_weights()
            .all(|edge| edge.arguments.is_empty()));
    }

    #[test]
    fn retains_ordinary_nested_loop_phi_scc() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let outer_header = function.new_block();
        let inner_header = function.new_block();
        function.set_entry(entry);

        let initial = RcLocal::default();
        let outer = RcLocal::default();
        let inner = RcLocal::default();
        add_edge(
            &mut function,
            entry,
            outer_header,
            vec![(outer.clone(), initial)],
        );
        add_edge(
            &mut function,
            outer_header,
            inner_header,
            vec![(inner.clone(), outer.clone())],
        );
        add_edge(
            &mut function,
            inner_header,
            outer_header,
            vec![(outer, inner)],
        );

        let mut map = FxHashMap::default();
        assert!(!remove_upvalue_param_sccs(
            &mut function,
            &mut map,
            &IndexMap::default()
        ));
        assert!(map.is_empty());
    }

    #[test]
    fn entry_live_in_uninitialized_register_materializes_nil_and_destructs_without_panic() {
        let mut function = Function::new(0);
        let [entry, branch, then_b, else_b, join] = std::array::from_fn(|_| function.new_block());
        function.set_entry(entry);

        let cond = RcLocal::default();
        let uninit_reg = RcLocal::default();
        let out_reg = RcLocal::default();

        // Only `then_b` defines `uninit_reg`; `else_b` leaves it unwritten so
        // `join`'s phi reads the entry-live-in non-parameter register.
        function.block_mut(branch).unwrap().push(
            ast::Assign::new(vec![cond.clone().into()], vec![ast::Literal::Boolean(true).into()])
                .into(),
        );
        function.block_mut(branch).unwrap().push(
            ast::If::new(cond.into(), ast::Block::default(), ast::Block::default()).into(),
        );
        function.block_mut(then_b).unwrap().push(
            ast::Assign::new(vec![uninit_reg.clone().into()], vec![ast::Literal::Number(1.0).into()])
                .into(),
        );
        function.block_mut(join).unwrap().push(
            ast::Assign::new(vec![out_reg.clone().into()], vec![uninit_reg.into()]).into(),
        );
        function.block_mut(join).unwrap().push(ast::Return::new(vec![out_reg.into()]).into());

        use crate::block::BranchType;
        use crate::ssa::Destructor;

        function.set_edges(entry, vec![(branch, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(
            branch,
            vec![
                (then_b, BlockEdge::new(BranchType::Then)),
                (else_b, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(then_b, vec![(join, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(else_b, vec![(join, BlockEdge::new(BranchType::Unconditional))]);

        let (_, groups, _, _) = construct(&mut function, &[]);
        // Entry block must now define the uninitialized register as `nil`.
        assert!(function.block(entry).unwrap().iter().any(|stmt| matches!(
            stmt,
            ast::Statement::Assign(a)
                if a.left.len() == 1 && matches!(&a.right[..], [ast::RValue::Literal(ast::Literal::Nil)])
        )));
        // SSA destruction must succeed without panicking on `Point::NOWHERE`.
        Destructor::new(&mut function, IndexMap::default(), FxHashSet::default())
            .with_register_groups(&groups)
            .destruct();
    }
}
