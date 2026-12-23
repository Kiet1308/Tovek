use std::collections::VecDeque;

use ast::LocalRw;
#[cfg(test)]
use ast::FxIndexSet as IndexSet;
use petgraph::stable_graph::NodeIndex;
use petgraph::visit::NodeIndexable;
#[cfg(test)]
use rangemap::RangeInclusiveMap;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::function::Function;

mod ranges;
use ranges::Intervals;

type Site = (NodeIndex, usize);

#[cfg(test)]
type ReferenceOpen = FxHashMap<NodeIndex, FxHashMap<ast::RcLocal, RangeInclusiveMap<usize, IndexSet<Site>>>>;

/// The by-reference upvalues a statement captures — closures sitting directly on
/// an assignment's right-hand side, matching the forward pass's detection in
/// `UpvaluesOpen::new`. (At SSA-construction time the lifter emits every
/// `NEWCLOSURE` as its own `tmp = function … end`, so a closure passed as a call
/// argument is still a top-level RHS here.)
pub(super) fn ref_upvalues(statement: &ast::Statement) -> impl Iterator<Item = &ast::RcLocal> {
    statement
        .as_assign()
        .into_iter()
        .flat_map(|assign| assign.right.iter())
        .filter_map(|r| r.as_closure())
        .flat_map(|c| c.upvalues.iter())
        .filter_map(|u| match u {
            ast::Upvalue::Ref(l) => Some(l),
            ast::Upvalue::Copy(_) => None,
        })
}

/// How a statement defines a given (old) local — see `UpvaluesOpen::def_kind`.
enum DefKind {
    /// A `nil`-literal assignment (declaration shape) writing this SSA version.
    Nil(ast::RcLocal),
    /// A definition by any other means.
    Other,
    /// Not a definition of the local.
    NotDef,
}

/// Dense handles keep reaching-open state constant-sized per register. Union
/// by size and path compression bound union/find work; a separate minimum site
/// preserves the old canonical label regardless of predecessor visitation order.
#[derive(Default)]
struct OpenLabels {
    sites: FxHashMap<(ast::RcLocal, NodeIndex, usize), usize>,
    cells: Vec<OpenCell>,
}

struct OpenCell {
    parent: usize,
    size: usize,
    first: (NodeIndex, usize),
}

impl OpenLabels {
    fn site(&mut self, local: ast::RcLocal, node: NodeIndex, index: usize) -> usize {
        *self.sites.entry((local, node, index)).or_insert_with(|| {
            let parent = self.cells.len();
            self.cells.push(OpenCell { parent, size: 1, first: (node, index) });
            parent
        })
    }

    fn root(&mut self, mut label: usize) -> usize {
        while self.cells[label].parent != label {
            let parent = self.cells[label].parent;
            self.cells[label].parent = self.cells[parent].parent;
            label = parent;
        }
        label
    }

    fn union(&mut self, left: usize, right: usize) -> usize {
        let mut left = self.root(left);
        let mut right = self.root(right);
        if left != right {
            if self.cells[left].size < self.cells[right].size {
                std::mem::swap(&mut left, &mut right);
            }
            self.cells[right].parent = left;
            self.cells[left].size += self.cells[right].size;
            self.cells[left].first = self.cells[left].first.min(self.cells[right].first);
        }
        left
    }

    fn representative(&mut self, label: usize) -> (NodeIndex, usize) {
        let root = self.root(label);
        self.cells[root].first
    }
}

#[derive(Debug)]
pub(crate) struct UpvaluesOpen<'a> {
    // Each interval carries the stable minimum `(block, statement)` open site.
    // During dataflow, dense union-find handles replace growing sets of sites.
    // `mark_upvalues` uses that representative as the cell-group label; CLOSE is a transfer kill, not a name heuristic.
    pub open: FxHashMap<NodeIndex, FxHashMap<ast::RcLocal, Intervals<Site>>>,
    // Construction keeps this immutable until every open-cell query finishes.
    // Borrow it instead of cloning every SSA identity and register handle.
    old_locals: &'a FxHashMap<ast::RcLocal, ast::RcLocal>,
    /// Definitions reaching a loop whose cell stays open around it (see
    /// `extend_loop_carried_cells`): register, first capture and reaching
    /// version. A missing version means the register is a parameter.
    pub carried: Vec<(ast::RcLocal, Site, Option<ast::RcLocal>)>,
}

#[cfg(test)]
thread_local! {
    static CONSUMED_CENSUSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockEdge;

    fn capture(local: ast::RcLocal) -> ast::Statement {
        let closure = ast::Closure {
            node_origin: Default::default(),
            function: Default::default(),
            upvalues: vec![ast::Upvalue::Ref(local)],
        };
        ast::Assign::new(vec![ast::RcLocal::default().into()], vec![closure.into()]).into()
    }

    #[test]
    fn late_predecessor_unifies_open_cell_with_capture_after_join() {
        for close_before_join in [false, true] {
            let mut function = Function::new(0);
            let entry = function.new_block();
            let join = function.new_block(); // deliberately visited before arm
            let arm = function.new_block();
            function.set_entry(entry);
            function.graph_mut().add_edge(entry, join, BlockEdge::default());
            function.graph_mut().add_edge(entry, arm, BlockEdge::default());
            function.graph_mut().add_edge(arm, join, BlockEdge::default());
            let register = ast::RcLocal::default();
            let before = ast::RcLocal::default();
            let after = ast::RcLocal::default();
            function.block_mut(arm).unwrap().push(capture(before.clone()));
            if close_before_join {
                function.block_mut(arm).unwrap().push(ast::Close { locals: vec![register.clone()] }.into());
            }
            function.block_mut(join).unwrap().push(capture(after.clone()));
            let old_locals = FxHashMap::from_iter([
                (before, register.clone()), (after, register.clone()),
            ]);
            let open = UpvaluesOpen::new(&function, &old_locals);
            let first = open.open[&arm][&register].get(0).unwrap();
            let second = open.open[&join][&register].get(0).unwrap();
            assert_eq!(first == second, !close_before_join);
        }
    }

    #[test]
    fn close_at_join_entry_does_not_unify_killed_predecessor_cells() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let join = function.new_block();
        let left = function.new_block();
        let right = function.new_block();
        function.set_entry(entry);
        for (from, to) in [(entry, left), (entry, right), (left, join), (right, join)] {
            function.graph_mut().add_edge(from, to, BlockEdge::default());
        }
        let register = ast::RcLocal::default();
        let versions: Vec<_> = (0..3).map(|_| ast::RcLocal::default()).collect();
        function.block_mut(left).unwrap().push(capture(versions[0].clone()));
        function.block_mut(right).unwrap().push(capture(versions[1].clone()));
        function.block_mut(join).unwrap().extend([
            ast::Close { locals: vec![register.clone()] }.into(),
            capture(versions[2].clone()),
        ]);
        let old_locals: FxHashMap<_, _> = versions.iter().cloned().map(|version| (version, register.clone())).collect();
        let mut reference = UpvaluesOpen::new_reference(&function, &old_locals);
        reference.open.retain(|_, open| !open.is_empty());
        let result = UpvaluesOpen::new(&function, &old_locals);
        assert_eq!(result.open, reference.open);
        let labels: Vec<_> = [(left, 0), (right, 0), (join, 1)].into_iter().map(|(node, index)| {
            *result.open[&node][&register].get(index).unwrap()
        }).collect();
        assert_eq!(labels, [(left, 0), (right, 0), (join, 1)]);
    }

    #[test]
    fn dense_labels_match_reaching_site_sets_on_randomized_cfgs() {
        for seed in 1..=768u64 {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((state >> 32) as usize) % limit
            };
            let mut function = Function::new(0);
            let nodes: Vec<_> = (0..4 + random(10)).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            let registers: Vec<_> = (0..4).map(|_| ast::RcLocal::default()).collect();
            let mut old_locals = FxHashMap::default();
            for &node in &nodes {
                for _ in 0..random(7) {
                    let register = registers[random(registers.len())].clone();
                    let statement = match random(5) {
                        0 => ast::Close { locals: vec![register] }.into(),
                        1 => ast::Comment::new("noop".into()).into(),
                        kind => {
                            let version = ast::RcLocal::default();
                            old_locals.insert(version.clone(), register);
                            if kind == 2 {
                                ast::Assign::new(vec![version.into()], vec![ast::Literal::Nil.into()]).into()
                            } else {
                                capture(version)
                            }
                        }
                    };
                    function.block_mut(node).unwrap().push(statement);
                }
                for _ in 0..random(4) {
                    let target = nodes[random(nodes.len())];
                    function.graph_mut().add_edge(node, target, BlockEdge::default());
                }
            }
            // SSA construction removes the blocks nothing reaches.
            let reached = petgraph::visit::Walker::iter(petgraph::visit::Dfs::new(function.graph(), nodes[0]), function.graph()).collect::<Vec<_>>();
            for node in nodes { if !reached.contains(&node) { function.remove_block(node); } }
            let mut reference = UpvaluesOpen::new_reference(&function, &old_locals);
            reference.open.retain(|_, open| !open.is_empty());
            let result = UpvaluesOpen::new(&function, &old_locals);
            assert_eq!(result.open, reference.open, "seed={seed}");
            assert_eq!(result.carried, reference.carried, "carried values at seed={seed}");
        }
    }

    #[test]
    fn repeated_captures_keep_one_interval_and_minimum_site() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);
        let register = ast::RcLocal::default();
        let version = ast::RcLocal::default();
        for _ in 0..10_000 {
            function.block_mut(entry).unwrap().push(capture(version.clone()));
        }
        let old_locals = FxHashMap::from_iter([(version, register.clone())]);
        let result = UpvaluesOpen::new(&function, &old_locals);
        let ranges = &result.open[&entry][&register];
        assert_eq!(ranges.iter().count(), 1);
        assert_eq!(ranges.get(9_999), Some(&(entry, 0)));
    }

    #[test]
    fn backward_consumed_census_is_lazy_without_changing_ordered_cell_intervals() {
        fn ordered(open: &UpvaluesOpen<'_>) -> Vec<(usize, u64, usize, usize, usize, usize)> {
            let mut rows = Vec::new();
            for (node, locals) in &open.open {
                for (local, ranges) in locals {
                    for (range, (start, index)) in ranges.iter() {
                        rows.push((node.index(), local.stable_id(), range.start, range.end, start.index(), *index));
                    }
                }
            }
            rows.sort();
            rows
        }
        for mode in 0..8 {
            let mut function = Function::new(0);
            let entry = function.new_block();
            function.set_entry(entry);
            let capture_node = if mode == 0 { entry } else { function.new_block() };
            let [register, before, phi, captured] = std::array::from_fn(|_| ast::RcLocal::default());
            let old_locals = FxHashMap::from_iter([
                (before.clone(), register.clone()), (phi.clone(), register.clone()),
                (captured.clone(), register.clone()),
            ]);
            function.block_mut(entry).unwrap().push(ast::Assign::new(vec![before.clone().into()],
                vec![if mode == 2 { ast::Literal::Number(1.0).into() } else { ast::Literal::Nil.into() }]).into());
            if mode == 3 { function.block_mut(entry).unwrap().push(
                ast::Call::new(ast::Global::from("use").into(), vec![before.clone().into()]).into()); }
            if mode != 0 {
                if matches!(mode, 6 | 7) {
                    let middle = function.new_block();
                    function.set_edges(entry, vec![(middle, BlockEdge { arguments: vec![(phi.clone(), before.clone().into())], ..Default::default() })]);
                    function.set_edges(middle, vec![(capture_node, BlockEdge::default())]);
                    if mode == 7 { function.block_mut(middle).unwrap().push(
                        ast::Call::new(ast::Global::from("use").into(), vec![phi.clone().into()]).into()); }
                } else { function.set_edges(entry, vec![(capture_node, BlockEdge::default())]); }
            }
            if mode == 4 { function.block_mut(capture_node).unwrap().push(
                ast::Close { locals: vec![register.clone()] }.into()); }
            if mode == 5 { function.block_mut(entry).unwrap().push(capture(before.clone())); }
            function.block_mut(capture_node).unwrap().push(capture(captured));
            let expected = UpvaluesOpen::new_reference(&function, &old_locals);
            CONSUMED_CENSUSES.with(|count| count.set(0));
            let actual = UpvaluesOpen::new(&function, &old_locals);
            assert_eq!(ordered(&actual), ordered(&expected), "mode {mode}");
            assert_eq!(actual.carried, expected.carried, "carried values in mode {mode}");
            assert_eq!(CONSUMED_CENSUSES.with(std::cell::Cell::get), usize::from(matches!(mode, 1 | 3 | 6 | 7)),
                "only a reached cross-block nil definition needs the full census, mode {mode}");
        }
    }

    #[test]
    fn def_kind_visitor_matches_original_write_slot_query() {
        let [register, first, second, generator, state, control] = std::array::from_fn(|_| ast::RcLocal::default());
        let old_locals = FxHashMap::from_iter([(first.clone(), register.clone()), (second.clone(), register.clone()),
            (control.clone(), register.clone())]);
        let analysis = UpvaluesOpen { open: Default::default(), old_locals: &old_locals, carried: Vec::new() };
        let statements: Vec<ast::Statement> = vec![
            ast::Assign::new(vec![first.clone().into(), second.clone().into()], vec![ast::Literal::Nil.into(), ast::Literal::Number(1.0).into()]).into(),
            ast::Assign::new(vec![first.clone().into(), first.clone().into()], vec![ast::Literal::Number(1.0).into(), ast::Literal::Nil.into()]).into(),
            ast::NumForInit::new(first.clone(), second.clone(), control.clone()).into(),
            ast::GenericForNext::new(vec![generator.clone()], generator.into(), state, control).into(),
            ast::Close { locals: vec![register.clone()] }.into(),
        ];
        for statement in statements {
            let expected = if let Some(assign) = statement.as_assign() {
                assign.left.iter().enumerate().find_map(|(index, left)| left.as_local()
                    .filter(|local| old_locals.get(*local) == Some(&register))
                    .map(|local| if matches!(assign.right.get(index), Some(ast::RValue::Literal(ast::Literal::Nil))) {
                        Some(local.stable_id())
                    } else { None }))
            } else { None };
            let expected = expected.map(|nil| (true, nil)).unwrap_or_else(||
                (statement.values_written().into_iter().any(|local| old_locals.get(local) == Some(&register)), None));
            let actual = match analysis.def_kind(&statement, &register) {
                DefKind::Nil(local) => (true, Some(local.stable_id())),
                DefKind::Other => (true, None),
                DefKind::NotDef => (false, None),
            };
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn consumed_census_ignores_child_body_publication_but_keeps_outer_capture_slots() {
        let [register, reference, copy, child_only] = std::array::from_fn(|_| ast::RcLocal::default());
        let closure = ast::Closure { node_origin: Default::default(), function: Default::default(),
            upvalues: vec![ast::Upvalue::Ref(reference.clone()), ast::Upvalue::Copy(copy.clone())] };
        let child = closure.function.clone();
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);
        function.block_mut(entry).unwrap().push(ast::Assign::new(vec![ast::RcLocal::default().into()], vec![closure.into()]).into());
        let old_locals = FxHashMap::from_iter([(reference.clone(), register)]);
        let analysis = UpvaluesOpen { open: Default::default(), old_locals: &old_locals, carried: Vec::new() };
        let before = analysis.consumed_versions(&function);
        assert!(!before.contains(&reference));
        assert!(before.contains(&copy));
        child.lock().body = ast::Block(vec![
            ast::Assign::new(vec![reference.clone().into()], vec![ast::Literal::Nil.into()]).into(),
            ast::Return::new(vec![child_only.clone().into(), reference.clone().into()]).into(),
        ]);
        assert_eq!(analysis.consumed_versions(&function), before);
        assert!(!before.contains(&child_only));
        // LocalRw reads captures from the outer Closure value, not its shared
        // function Arc. The immutable census cannot observe body publication.
        assert_eq!(function.block(entry).unwrap()[0].values_read(), vec![&reference, &copy]);
    }

}

impl<'a> UpvaluesOpen<'a> {
    pub fn new(function: &Function, old_locals: &'a FxHashMap<ast::RcLocal, ast::RcLocal>) -> Self {
        let phase = ast::telemetry::Span::new("SSA_UPVALUES_OPEN");
        type Open = FxHashMap<ast::RcLocal, usize>;
        let mut labels = OpenLabels::default();
        let mut ranges_by_node = FxHashMap::default();
        let mut incoming: FxHashMap<NodeIndex, Open> = FxHashMap::default();
        // Nothing is open before a capture (and every block is reached).
        let mut work = function.blocks()
            .filter(|(_, block)| block.iter().any(|statement| ref_upvalues(statement).next().is_some()))
            .map(|(node, _)| node).collect::<VecDeque<_>>();
        let mut queued = work.iter().copied().collect::<FxHashSet<_>>();

        // A CLOSE at statement zero erases the entire incoming interval. Its
        // reaching sites never coexist in an output range, so merging them at
        // the join would incorrectly identify cells from distinct close epochs.
        let killed_at_entry: FxHashMap<_, FxHashSet<_>> = function.blocks()
            .filter_map(|(node, block)| match block.first() {
                Some(ast::Statement::Close(close)) =>
                    Some((node, close.locals.iter().cloned().collect())),
                _ => None,
            })
            .collect();
        while let Some(node) = work.pop_front() {
            queued.remove(&node);
            let block = function.block(node).unwrap();
            // Keep an entry position even in a block containing only phis.
            let end = block.len().max(1);
            let mut current = incoming.get(&node).cloned().unwrap_or_default();
            let mut ranges = FxHashMap::<_, Intervals<usize>>::with_capacity_and_hasher(
                current.len(), Default::default()
            );
            for (local, &label) in &current {
                ranges.entry(local.clone()).or_default().open(0, end, label);
            }
            for (index, statement) in block.iter().enumerate() {
                for version in ref_upvalues(statement) {
                    let local = old_locals[version].clone();
                    let site = labels.site(local.clone(), node, index);
                    match current.entry(local.clone()) {
                        std::collections::hash_map::Entry::Vacant(slot) => {
                            slot.insert(site);
                            ranges.entry(local).or_default().open(index, end, site);
                        }
                        std::collections::hash_map::Entry::Occupied(mut slot) => {
                            // The original handle in the interval already resolves
                            // to this union, even when union-by-size moves its root.
                            let joined = labels.union(*slot.get(), site);
                            slot.insert(joined);
                        }
                    }
                }
                if let ast::Statement::Close(close) = statement {
                    for local in &close.locals {
                        if current.remove(local).is_some() {
                            ranges.get_mut(local).unwrap().close(index);
                        }
                    }
                }
            }
            ranges_by_node.insert(node, ranges);
            let mut successors = function.successor_blocks(node).collect::<Vec<_>>();
            successors.sort();
            successors.dedup();
            for successor in successors {
                let next = incoming.entry(successor).or_default();
                let killed = killed_at_entry.get(&successor);
                let mut changed = false;
                for (local, &label) in &current {
                    match next.entry(local.clone()) {
                        std::collections::hash_map::Entry::Vacant(slot) => {
                            slot.insert(label);
                            changed = true;
                        }
                        std::collections::hash_map::Entry::Occupied(mut slot) => {
                            if !killed.is_some_and(|locals| locals.contains(local)) {
                                let joined = labels.union(*slot.get(), label);
                                slot.insert(joined);
                            }
                        }
                    }
                }
                // Only newly open registers need propagation. All previously
                // emitted ranges and successor states retain label handles;
                // unioning a late predecessor updates their cells transitively.
                if changed && queued.insert(successor) {
                    work.push_back(successor);
                }
            }
        }
        drop(incoming);
        drop(killed_at_entry);
        drop(queued);
        drop(work);
        labels.sites = FxHashMap::default();
        drop(phase);
        let phase = ast::telemetry::Span::new("SSA_UPVALUES_CANONICALIZE");
        let open = ranges_by_node.into_iter().map(|(node, locals)| {
            let locals = locals.into_iter().map(|(local, ranges)| {
                (local, ranges.resolve(|label| labels.representative(label)))
            }).collect();
            (node, locals)
        }).collect();
        drop(labels);
        let mut this = Self { open, old_locals, carried: Vec::new() };
        drop(phase);
        let _phase = ast::telemetry::Span::new("SSA_UPVALUES_EXTEND_BACKWARD");
        this.extend_open_backward::<true>(function);
        this
    }

    #[cfg(test)]
    fn new_reference(function: &Function, old_locals: &'a FxHashMap<ast::RcLocal, ast::RcLocal>) -> Self {
        type Sites = IndexSet<(NodeIndex, usize)>;
        type Open = FxHashMap<ast::RcLocal, Sites>;
        let mut this = Self { open: Default::default(), old_locals, carried: Vec::new() };
        let mut full = ReferenceOpen::default();
        let entry = function.entry().unwrap();
        let mut incoming: FxHashMap<NodeIndex, Open> = FxHashMap::default();
        let mut work = VecDeque::from([entry]);
        let mut queued = FxHashSet::from_iter([entry]);
        let mut visited = FxHashSet::default();
        incoming.insert(entry, Open::default());
        // Monotone reaching-open dataflow. A visited successor must be revisited
        // when another predecessor contributes an open cell. The former DFS
        // skipped that edge, splitting a conditionally-created callback's cell
        // from a second callback created after the merge.
        while let Some(node) = work.pop_front() {
            queued.remove(&node);
            visited.insert(node);
            let block = function.block(node).unwrap();
            let end = block.len().saturating_sub(1);
            let mut current = incoming[&node].clone();
            let mut ranges: FxHashMap<ast::RcLocal, RangeInclusiveMap<usize, Sites>> = FxHashMap::default();
            for (local, sites) in &current {
                ranges.entry(local.clone()).or_default().insert(0..=end, sites.clone());
            }
            for (index, statement) in block.iter().enumerate() {
                for version in ref_upvalues(statement) {
                    let local = this.old_locals[version].clone();
                    let sites = current.entry(local.clone()).or_default();
                    sites.insert((node, index));
                    ranges.entry(local).or_default().insert(index..=end, sites.clone());
                }
                if let ast::Statement::Close(close) = statement {
                    for local in &close.locals {
                        current.remove(local);
                        if let Some(ranges) = ranges.get_mut(local) {
                            ranges.remove(index..=end);
                        }
                    }
                }
            }
            full.insert(node, ranges);
            let mut successors = function.successor_blocks(node).collect::<Vec<_>>();
            successors.sort();
            successors.dedup();
            for successor in successors {
                let next = incoming.entry(successor).or_default();
                let mut changed = false;
                for (local, sites) in &current {
                    let next_sites = next.entry(local.clone()).or_default();
                    let before = next_sites.len();
                    next_sites.extend(sites.iter().copied());
                    changed |= before != next_sites.len();
                }
                if (changed || !visited.contains(&successor)) && queued.insert(successor) {
                    work.push_back(successor);
                }
            }
        }
        // Keep the independent range-map and reaching-set implementation
        // through canonicalization. Only translate the final intervals.
        Self::canonicalize_overlapping_opens(&mut full);
        this.open = full.into_iter().map(|(node, locals)| {
            let locals = locals.into_iter().map(|(local, ranges)| {
                let mut compact = Intervals::default();
                for (range, sites) in ranges.iter() {
                    assert_eq!(sites.len(), 1);
                    compact.open(*range.start(), *range.end() + 1, *sites.first().unwrap());
                }
                (local, compact)
            }).collect();
            (node, locals)
        }).collect();
        this.extend_open_backward::<false>(function);
        this
    }

    /// Two opens of the same VM register belong to one cell when a path reaches
    /// the latter without CLOSE. Unify their site labels transitively; a CLOSE
    /// kills the reaching set above and therefore keeps distinct epochs apart.
    #[cfg(test)]
    fn canonicalize_overlapping_opens(full: &mut ReferenceOpen) {
        use std::collections::BTreeMap;
        type Key = (ast::RcLocal, NodeIndex, usize);
        fn root(parents: &BTreeMap<Key, Key>, key: &Key) -> Key {
            let mut current = key;
            while let Some(next) = parents.get(current) {
                if next == current { break; }
                current = next;
            }
            current.clone()
        }
        let mut parents = BTreeMap::<Key, Key>::new();
        for locals in full.values() {
            for (local, ranges) in locals {
                for (_, sites) in ranges.iter() {
                    let Some(&(node, index)) = sites.first() else { continue; };
                    let first = (local.clone(), node, index);
                    for &(node, index) in sites.iter().skip(1) {
                        let left = root(&parents, &first);
                        let right = root(&parents, &(local.clone(), node, index));
                        if left != right {
                            let (lower, higher) = if left < right { (left, right) } else { (right, left) };
                            parents.insert(higher, lower);
                        }
                    }
                }
            }
        }
        for locals in full.values_mut() {
            for (local, ranges) in locals {
                *ranges = ranges.iter().map(|(range, sites)| {
                    let &(node, index) = sites.first().unwrap();
                    let (_, node, index) = root(&parents, &(local.clone(), node, index));
                    (range.clone(), IndexSet::from_iter([(node, index)]))
                }).collect();
            }
        }
    }

    /// Pull a by-reference-captured local's *cross-block `nil` initializer* into
    /// the same open region as its captures, so every version of the cell is
    /// grouped into one variable by `construct::mark_upvalues`.
    ///
    /// The forward pass above marks a captured local open only from the
    /// closure-creating statement onward (and into successors). When the local
    /// is declared (and `nil`-initialized) in a block that *dominates* the block
    /// where the connection is assigned — the classic
    /// ```text
    /// local conn            -- entry block
    /// if cond then
    ///     conn = sig:Connect(function() conn:Disconnect() end)  -- successor block
    /// end
    /// ```
    /// pattern — that `nil` version is never seen as open. `mark_upvalues` then
    /// leaves it out of the upvalue group: it survives as a separate dead
    /// `local conn = nil`, the reassignment is re-declared as a fresh `local`,
    /// and a final captured write whose result no surviving reader references
    /// collapses to `local _ = ...`. That is a correctness bug — the closures
    /// call `:Disconnect()` on the still-`nil` declaration.
    ///
    /// Walk backward from each capture to the reaching definition, using
    /// the capture's representative to group its declaration. This is
    /// deliberately conservative to avoid absorbing unrelated values that merely
    /// share a bytecode register (the lifter maps one register to one original
    /// local for the whole function):
    ///   * It never scans the capture's *own* block. A same-block reaching
    ///     definition is already handled correctly by the forward pass, and is
    ///     usually the `:Connect` receiver temp (`conn = sig:Connect(...)`
    ///     reuses `conn`'s register for `sig`) — absorbing it would wrongly
    ///     forbid inlining `sig`.
    ///   * It only groups a cross-block definition that is a `nil` literal — the
    ///     shape of a `local x`/`local x = nil` declaration. A non-`nil`
    ///     reaching definition is a distinct value (or a parameter), so the walk
    ///     stops without grouping it.
    ///   * It stops at a `Close` of the local (a reused register's previous
    ///     cell boundary) and never marks live-through blocks, so it only ever
    ///     adds coverage at the one declaration site.
    fn extend_open_backward<const LAZY_CONSUMED: bool>(&mut self, function: &Function) {
        // Extension only publishes at a predecessor's reaching declaration.
        // An edgeless graph cannot enqueue one, regardless of captures/CLOSE
        // inside its block. Keep the forward intervals and cell labels intact.
        if LAZY_CONSUMED && function.graph().edge_count() == 0 {
            ast::telemetry::count("ssa_upvalues_backward_edgeless_skipped", 1);
            return;
        }
        // Seed: one entry per (block, captured local) — the lowest open
        // statement index there and its canonical single open site. Collected
        // into a Vec and sorted so processing order, and therefore the result,
        // is independent of `FxHashMap`/`IndexSet` iteration order (determinism).
        let mut starts: Vec<(NodeIndex, usize, ast::RcLocal, (NodeIndex, usize))> = Vec::new();
        for (&node, locals) in &self.open {
            for (local, ranges) in locals {
                if let Some((start, &site)) = ranges.first() {
                    starts.push((node, start, local.clone(), site));
                }
            }
        }
        starts.sort_by(|a, b| (a.0.index(), a.1, &a.2).cmp(&(b.0.index(), b.1, &b.2)));

        if starts.is_empty() {
            return;
        }

        // SSA versions whose value is consumed by *real* code — read by some
        // statement other than as a closure's by-reference upvalue, then
        // propagated backward through block-parameters (phis), since a phi whose
        // result is consumed also consumes its incoming arguments. (A `Close`
        // reads nothing, so it never marks anything consumed.) We only pull a
        // `nil` declaration into a captured cell when that exact `nil` version is
        // NOT consumed, i.e. it is purely a captured handle whose only readers
        // are the closures (the connection pattern). When the value is also used
        // by ordinary code — e.g. `local x; if c then x = ... end; if not x then
        // ... end` with `x` captured elsewhere — the regular phi/copy coalescing
        // already unifies the `nil` default with the assigned versions;
        // force-merging it into the upvalue cell would only make the out-of-SSA
        // pass materialize the default in every branch (a readability
        // regression). Working at version (not original-local) granularity also
        // keeps an unrelated temp that merely reuses the register — e.g. the
        // `game:GetService(...)` receiver — from being mistaken for a read of
        // the captured cell.
        // Most captures never reach a cross-block nil declaration. Build this
        // whole-function read/phi census only when that decision is needed.
        // Its inputs (function and old_locals) are immutable here; mark_open
        // changes only self.open and therefore cannot invalidate the result.
        let consumed = std::cell::OnceCell::new();
        if !LAZY_CONSUMED { consumed.set(self.consumed_versions(function)).unwrap(); }

        // The set of blocks in which each original local is captured by
        // reference. We only pull a declaration into a cell whose captures are
        // confined to a *single* block. When a local is captured by closures in
        // more than one block, its cell spans a control-flow merge (e.g. a task
        // handle captured by a worker closure in one branch and by a cleanup
        // closure after the merge): the forward pass groups each capture site
        // separately, so force-merging the shared `nil` declaration into one of
        // them would desynchronize the others — an unsound coalescing. Confining
        // to one capture block keeps the cell free of such merges.
        let mut capture_blocks: FxHashMap<ast::RcLocal, FxHashSet<NodeIndex>> =
            FxHashMap::default();
        for (node, block) in function.blocks() {
            for statement in block.iter() {
                for upvalue in ref_upvalues(statement) {
                    if let Some(old) = self.old_locals.get(upvalue) {
                        capture_blocks.entry(old.clone()).or_default().insert(node);
                    }
                }
            }
        }

        // Predecessor blocks left to scan, from their end: `(block, start_idx)`
        // where `starts[start_idx]` holds `(.., local, site)`. `visited` makes
        // each `(block, local.stable_id())` enqueued and processed at most once,
        // which bounds the work, avoids cloning sets/locals for already-open
        // predecessors, and keeps FIFO winner order identical to pop-time checks.
        let mut work: VecDeque<(NodeIndex, usize)> = VecDeque::new();
        let mut visited: FxHashSet<(NodeIndex, u64)> =
            FxHashSet::with_capacity_and_hasher(starts.len(), Default::default());
        for (node, _, local, _) in &starts {
            visited.insert((*node, local.stable_id()));
        }

        // Only walk back when the reaching definition is *not* in the capture's
        // own block (the cross-block case is the bug). A same-block definition
        // or `Close` means the cell originates here and the forward pass already
        // covers it.
        let mut preds_buf: Vec<NodeIndex> = Vec::new();
        for (si, (node, sc, local, _)) in starts.iter().enumerate() {
            // Skip locals captured across more than one block (cell may span a
            // merge — see `capture_blocks`).
            if capture_blocks.get(local).map_or(0, |b| b.len()) != 1 {
                continue;
            }
            let lid = local.stable_id();
            preds_buf.clear();
            for pred in function.predecessor_blocks(*node) {
                if !visited.contains(&(pred, lid)) {
                    preds_buf.push(pred);
                }
            }
            if preds_buf.is_empty() {
                continue;
            }
            if self.block_defines_or_closes(function, *node, *sc, local) {
                continue;
            }
            preds_buf.sort_by_key(|n| n.index());
            for &pred in &preds_buf {
                if visited.insert((pred, lid)) {
                    work.push_back((pred, si));
                }
            }
        }

        while let Some((node, si)) = work.pop_front() {
            let (_, _, ref local, site) = starts[si];
            let block = function.block(node).unwrap();
            let len = block.len();
            let mut decided = false;
            for i in (0..len).rev() {
                match block.get(i).unwrap() {
                    ast::Statement::Close(close) => {
                        if close.locals.contains(local) {
                            decided = true; // cell boundary: stop, do not group
                            break;
                        }
                    }
                    statement => match self.def_kind(statement, local) {
                        // Cross-block `nil` declaration whose value no real code
                        // consumes: the cell's initializer — group it.
                        DefKind::Nil(ref version) if !consumed
                            .get_or_init(|| self.consumed_versions(function)).contains(version) => {
                            self.mark_open(node, local, i, len, site);
                            decided = true;
                            break;
                        }
                        // A non-`nil` (re)definition, or a `nil` default whose
                        // value ordinary code also consumes (already unified by
                        // phi coalescing): a distinct value — stop, don't group.
                        DefKind::Nil(_) | DefKind::Other => {
                            decided = true;
                            break;
                        }
                        DefKind::NotDef => {}
                    },
                }
            }
            if decided {
                continue;
            }
            // No statement defines the local here. If a block-parameter (phi)
            // does, that merge IS the reaching definition — stop, and leave it to
            // the regular phi coalescing. Recursing past it would reach the
            // individual phi arms and group only the `nil` one (e.g. the `else`
            // of `if c then x = v else x = nil end`), splitting the merge and
            // making the out-of-SSA pass materialize the default.
            if self.block_has_phi_def(function, node, local) {
                continue;
            }
            // Truly live-through: keep walking back toward the declaration.
            let lid = local.stable_id();
            preds_buf.clear();
            for pred in function.predecessor_blocks(node) {
                if !visited.contains(&(pred, lid)) {
                    preds_buf.push(pred);
                }
            }
            preds_buf.sort_by_key(|n| n.index());
            for &pred in &preds_buf {
                if visited.insert((pred, lid)) {
                    work.push_back((pred, si));
                }
            }
        }
        if consumed.get().is_none() {
            ast::telemetry::count("ssa_upvalues_backward_consumed_skipped", 1);
        }
        self.extend_loop_carried_cells(function, &starts);
    }

    /// A cell open around a loop (no CLOSE before the back edge, so every
    /// iteration's closures share it) holds one variable declared before the
    /// loop. When the value the register has at the loop entry is dead (the
    /// body writes the register before any read, so no loop-header phi
    /// exists), the forward pass sees only the versions written inside the
    /// loop, and the variable would be declared in the body: one cell per
    /// iteration. `local label = ""; for ... do label = item.name; t[#t + 1]
    /// = function() return label end end` printed `local name = item.name`
    /// inside the loop (fr-core F1).
    ///
    /// For each block open at entry, with no phi of the register, on a cycle
    /// through open blocks (a loop header the cell stays open around), walk
    /// back from its predecessors where the cell is not open (the loop
    /// entry) to the definitions reaching it and group them into the cell,
    /// whatever their kind: an initializer, a merge (phi), an enclosing
    /// `for` loop's variable, or, at the function entry, the parameter
    /// (`carried`). This is the VM's own semantics: the register is one
    /// variable from those definitions through every iteration until the
    /// CLOSE after the loop. (A source local declared inside the loop is
    /// closed at the end of each iteration, so it never reaches this rule.)
    fn extend_loop_carried_cells(
        &mut self,
        function: &Function,
        starts: &[(NodeIndex, usize, ast::RcLocal, (NodeIndex, usize))],
    ) {
        let node_bound = function.graph().node_bound();
        let mut block_last = vec![0usize; node_bound];
        for (node, block) in function.blocks() {
            block_last[node.index()] = block.len().saturating_sub(1);
        }

        // Precompute `(node, local_id)` pairs open at the end of `node` in one
        // linear pass over `self.open` so predecessor checks avoid nested map
        // and interval lookups.
        let mut open_at_end: FxHashSet<(NodeIndex, u64)> =
            FxHashSet::with_capacity_and_hasher(starts.len(), Default::default());
        for (&node, locals) in &self.open {
            let last_idx = block_last[node.index()];
            for (local, ranges) in locals {
                if ranges.get(last_idx).is_some() {
                    open_at_end.insert((node, local.stable_id()));
                }
            }
        }

        // Lazily cache which original locals have any incoming phi parameter
        // at a block, so a block with many open locals scans incoming edges
        // at most once instead of once per open local.
        let mut node_phi_cache: FxHashMap<NodeIndex, FxHashSet<u64>> = FxHashMap::default();

        // First collect candidate `(start_index, entry_side)` grouped by local,
        // checking cheap filters (`start == 0`, open-at-end, non-empty
        // `entry_side`) before scanning incoming phi arguments.
        let mut cands_by_local: FxHashMap<u64, Vec<(usize, Vec<NodeIndex>)>> = FxHashMap::default();
        let mut local_order: Vec<u64> = Vec::new();
        for (si, (node, start, local, _)) in starts.iter().enumerate() {
            let lid = local.stable_id();
            if *start != 0 || !open_at_end.contains(&(*node, lid)) {
                continue;
            }
            let mut has_entry_side = false;
            for pred in function.predecessor_blocks(*node) {
                if !open_at_end.contains(&(pred, lid)) {
                    has_entry_side = true;
                    break;
                }
            }
            if !has_entry_side {
                continue;
            }
            let phi_set = node_phi_cache.entry(*node).or_insert_with(|| {
                let mut set = FxHashSet::default();
                for (_, edge) in function.edges_to_block(*node) {
                    for (param, _) in &edge.arguments {
                        if let Some(old) = self.old_locals.get(param) {
                            set.insert(old.stable_id());
                        }
                    }
                }
                set
            });
            if phi_set.contains(&lid) {
                continue;
            }
            let mut entry_side = function
                .predecessor_blocks(*node)
                .filter(|pred| !open_at_end.contains(&(*pred, lid)))
                .collect::<Vec<_>>();
            entry_side.sort_by_key(|pred| pred.index());
            entry_side.dedup();
            let list = cands_by_local.entry(lid).or_insert_with(|| {
                local_order.push(lid);
                Vec::new()
            });
            list.push((si, entry_side));
        }

        if cands_by_local.is_empty() {
            return;
        }

        // For each local with >= 1 candidate, run one linear-time iterative
        // Tarjan SCC pass over the open-edge subgraph reachable from its
        // candidates: a node is on an open cycle iff it has a self-loop in the
        // open subgraph or belongs to an SCC of size >= 2.
        let mut carried_hits: Vec<(usize, Vec<NodeIndex>)> = Vec::new();
        let mut open_stamp = vec![0u32; node_bound];
        let mut open_flags = vec![0u8; node_bound]; // bit 0: open_at_0, bit 1: open_at_end
        let mut disc = vec![0u32; node_bound];
        let mut low = vec![0u32; node_bound];
        let mut on_stack = vec![0u32; node_bound];
        let mut on_cycle = vec![0u32; node_bound];
        let mut scc_stack: Vec<NodeIndex> = Vec::new();
        let mut dfs_stack: Vec<(NodeIndex, Vec<NodeIndex>, usize)> = Vec::new();
        let mut epoch: u32 = 0;

        for lid in local_order {
            let list = cands_by_local.remove(&lid).unwrap();
            let local = &starts[list[0].0].2;
            epoch = epoch.wrapping_add(1);
            if epoch == 0 {
                open_stamp.fill(0);
                on_stack.fill(0);
                on_cycle.fill(0);
                epoch = 1;
            }
            let mut next_disc: u32 = 0;
            let mut touched: Vec<usize> = Vec::new();

            let open_state = |u: NodeIndex,
                              open_stamp: &mut [u32],
                              open_flags: &mut [u8],
                              epoch: u32| -> u8 {
                let ui = u.index();
                if open_stamp[ui] == epoch {
                    return open_flags[ui];
                }
                let mut f = 0u8;
                if let Some(ranges) = self.open.get(&u).and_then(|m| m.get(local)) {
                    if ranges.get(0).is_some() {
                        f |= 1;
                    }
                    if ranges.get(block_last[ui]).is_some() {
                        f |= 2;
                    }
                }
                open_stamp[ui] = epoch;
                open_flags[ui] = f;
                f
            };

            for &(si, _) in &list {
                let root = starts[si].0;
                if disc[root.index()] != 0 {
                    continue;
                }
                let rf = open_state(root, &mut open_stamp, &mut open_flags, epoch);
                if (rf & 3) != 3 {
                    continue;
                }
                next_disc += 1;
                disc[root.index()] = next_disc;
                low[root.index()] = next_disc;
                on_stack[root.index()] = epoch;
                touched.push(root.index());
                scc_stack.push(root);
                let succs: Vec<NodeIndex> = function.successor_blocks(root).collect();
                dfs_stack.push((root, succs, 0));

                while let Some((u, succs, idx)) = dfs_stack.last_mut() {
                    let u = *u;
                    let ui = u.index();
                    if *idx < succs.len() {
                        let v = succs[*idx];
                        *idx += 1;
                        let vf = open_state(v, &mut open_stamp, &mut open_flags, epoch);
                        if (vf & 1) == 0 {
                            continue;
                        }
                        if v == u {
                            on_cycle[ui] = epoch;
                            continue;
                        }
                        let vi = v.index();
                        if disc[vi] == 0 {
                            next_disc += 1;
                            disc[vi] = next_disc;
                            low[vi] = next_disc;
                            on_stack[vi] = epoch;
                            touched.push(vi);
                            scc_stack.push(v);
                            let v_succs = if (vf & 2) != 0 {
                                function.successor_blocks(v).collect()
                            } else {
                                Vec::new()
                            };
                            dfs_stack.push((v, v_succs, 0));
                        } else if on_stack[vi] == epoch && disc[vi] < low[ui] {
                            low[ui] = disc[vi];
                        }
                    } else {
                        if low[ui] == disc[ui] {
                            let scc_base = scc_stack
                                .iter()
                                .rposition(|&w| w == u)
                                .expect("SCC root must be on stack");
                            let scc_len = scc_stack.len() - scc_base;
                            for &w in &scc_stack[scc_base..] {
                                on_stack[w.index()] = 0;
                                if scc_len >= 2 {
                                    on_cycle[w.index()] = epoch;
                                }
                            }
                            scc_stack.truncate(scc_base);
                        }
                        dfs_stack.pop();
                        if let Some((parent, _, _)) = dfs_stack.last() {
                            let pi = parent.index();
                            if low[ui] < low[pi] {
                                low[pi] = low[ui];
                            }
                        }
                    }
                }
            }

            for idx in touched.drain(..) {
                disc[idx] = 0;
            }
            for (si, entry_side) in list {
                let root = starts[si].0;
                if on_cycle[root.index()] == epoch {
                    carried_hits.push((si, entry_side));
                }
            }
        }

        if carried_hits.is_empty() {
            return;
        }
        carried_hits.sort_by_key(|(si, _)| *si);
        ast::telemetry::count("ssa_upvalues_loop_carried_cells", carried_hits.len() as u64);
        let entry = function.entry().unwrap();
        let mut visited: FxHashSet<(NodeIndex, u64)> = FxHashSet::default();
        let mut found = Vec::new();
        for (si, entry_side) in carried_hits {
            let (_, _, ref local, site) = starts[si];
            let lid = local.stable_id();
            let mut work: VecDeque<NodeIndex> = entry_side.into_iter().collect();
            while let Some(node) = work.pop_front() {
                if !visited.insert((node, lid)) {
                    continue;
                }
                let block = function.block(node).unwrap();
                let len = block.len();
                let mut decided = false;
                for i in (0..len).rev() {
                    match block.get(i).unwrap() {
                        ast::Statement::Close(close) => {
                            if close.locals.contains(local) {
                                decided = true;
                                break;
                            }
                        }
                        statement => {
                            if !matches!(self.def_kind(statement, local), DefKind::NotDef) {
                                // Only the written version: the statement may
                                // also read the register's earlier value (a
                                // call's function, `x = x + 1`).
                                statement.visit_local_writes(&mut |written| {
                                    if self.old_locals.get(written) == Some(local) {
                                        found.push(Some(written.clone()));
                                    }
                                    true
                                });
                                decided = true;
                                break;
                            }
                        }
                    }
                }
                if decided {
                    continue;
                }
                if self.block_has_phi_def(function, node, local) {
                    for (_, edge) in function.edges_to_block(node) {
                        for (param, _) in &edge.arguments {
                            if self.old_locals.get(param) == Some(local) {
                                found.push(Some(param.clone()));
                            }
                        }
                    }
                    continue;
                }
                if node == entry {
                    found.push(None);
                    continue;
                }
                let mut predecessors = function.predecessor_blocks(node).collect::<Vec<_>>();
                predecessors.sort_by_key(|predecessor| predecessor.index());
                predecessors.dedup();
                work.extend(predecessors);
            }
            for version in found.drain(..) {
                self.carried.push((local.clone(), site, version));
            }
        }
    }

    /// True if `block` contains a definition or a `Close` of `local` that the
    /// backward walk must respect: a block-parameter (phi) at the block entry, or
    /// a statement def / `Close` in `[0, scan_upto)` (scanned back-to-front).
    fn block_defines_or_closes(
        &self,
        function: &Function,
        node: NodeIndex,
        scan_upto: usize,
        local: &ast::RcLocal,
    ) -> bool {
        if self.block_has_phi_def(function, node, local) {
            return true;
        }
        let block = function.block(node).unwrap();
        for i in (0..scan_upto).rev() {
            match block.get(i).unwrap() {
                ast::Statement::Close(close) => {
                    if close.locals.contains(local) {
                        return true;
                    }
                }
                statement => {
                    if !matches!(self.def_kind(statement, local), DefKind::NotDef) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// True if `node` has a *real-merge* incoming block-parameter (phi) that
    /// defines `local` — i.e. its incoming arguments are not all the same SSA
    /// version. The backward walk must stop at such a merge (it is the reaching
    /// definition, and recursing into the arms would group only the `nil` arm),
    /// but should pass *through* a phi that is merely a copy of one version:
    ///   * a single-predecessor block (trivial rename), or
    ///   * a *degenerate* phi whose argument is the same version on every edge
    ///     (the local was not actually written on any path through the merge —
    ///     e.g. an unrelated `if` sits between the declaration and the capture).
    /// Passing through the degenerate case lets the walk reach the real
    /// declaration; a degenerate phi is a pure copy, so this stays sound.
    fn block_has_phi_def(
        &self,
        function: &Function,
        node: NodeIndex,
        local: &ast::RcLocal,
    ) -> bool {
        let mut seen: Option<Option<&ast::RcLocal>> = None;
        for (_, edge) in function.edges_to_block(node) {
            let Some((_, arg)) = edge
                .arguments
                .iter()
                .find(|(param, _)| self.old_locals.get(param) == Some(local))
            else {
                continue;
            };
            let arg = arg.as_local();
            match seen {
                None => seen = Some(arg),
                // A different incoming version, or a non-local argument we can't
                // prove identical, means a genuine merge.
                Some(prev) if prev != arg || arg.is_none() => return true,
                Some(_) => {}
            }
        }
        false
    }

    /// Classify how `statement` defines (the old) `local`:
    ///   * `Nil(v)` — a `nil`-literal assignment writing SSA version `v` (the
    ///     shape of a `local x`/`local x = nil` declaration).
    ///   * `Other` — a definition by any other means (a real value, a for-loop
    ///     counter, …).
    ///   * `NotDef` — does not define `local`.
    fn def_kind(&self, statement: &ast::Statement, local: &ast::RcLocal) -> DefKind {
        if let ast::Statement::Assign(assign) = statement {
            for (j, lhs) in assign.left.iter().enumerate() {
                if let Some(version) = lhs
                    .as_local()
                    .filter(|w| self.old_locals.get(w) == Some(local))
                {
                    return if matches!(
                        assign.right.get(j),
                        Some(ast::RValue::Literal(ast::Literal::Nil))
                    ) {
                        DefKind::Nil(version.clone())
                    } else {
                        DefKind::Other
                    };
                }
            }
        }
        // Non-`Assign` writers (e.g. for-loop counters) still count as a def.
        if statement.any_local_write(&mut |written| self.old_locals.get(written) == Some(local)) {
            return DefKind::Other;
        }
        DefKind::NotDef
    }

    /// SSA versions whose value is consumed by *real* code: those read by a
    /// statement otherwise than as a closure's by-reference upvalue, then closed
    /// backward through block-parameters (a phi whose result is consumed
    /// consumes each of its incoming arguments). A `Close` reads nothing, so it
    /// never marks anything consumed. This distinguishes a purely-captured handle
    /// (whose `nil` initializer flows only to the closures and the cell's
    /// `Close`) from a local that ordinary code also uses — at version
    /// granularity, so an unrelated temp reusing the same register does not
    /// count.
    fn consumed_versions(&self, function: &Function) -> FxHashSet<ast::RcLocal> {
        ast::telemetry::count("ssa_upvalues_consumed_censuses", 1);
        #[cfg(test)]
        CONSUMED_CENSUSES.with(|count| count.set(count.get() + 1));
        let mut consumed: FxHashSet<ast::RcLocal> = FxHashSet::default();
        let mut captured_ids: Vec<u64> = Vec::new();
        for (_, block) in function.blocks() {
            for statement in block.iter() {
                // By-ref upvalues captured directly on this statement (a
                // `temp = function() ... end` assignment) are captures, not real
                // reads — exclude them.
                captured_ids.clear();
                for upv in ref_upvalues(statement) {
                    captured_ids.push(upv.stable_id());
                }
                if captured_ids.is_empty() {
                    statement.visit_local_reads(&mut |read| {
                        consumed.insert(read.clone());
                        true
                    });
                } else {
                    statement.visit_local_reads(&mut |read| {
                        if !captured_ids.contains(&read.stable_id()) {
                            consumed.insert(read.clone());
                        }
                        true
                    });
                }
            }
        }

        // Block-parameter (phi) back-propagation: result consumed ⇒ arguments
        // consumed.
        let mut param_args: FxHashMap<ast::RcLocal, Vec<ast::RcLocal>> = FxHashMap::default();
        for edge in function.graph().edge_weights() {
            for (param, arg) in &edge.arguments {
                if let ast::RValue::Local(a) = arg {
                    param_args.entry(param.clone()).or_default().push(a.clone());
                }
            }
        }
        let mut worklist: Vec<ast::RcLocal> = consumed.iter().cloned().collect();
        while let Some(version) = worklist.pop() {
            if let Some(args) = param_args.get(&version) {
                for arg in args {
                    if consumed.insert(arg.clone()) {
                        worklist.push(arg.clone());
                    }
                }
            }
        }
        consumed
    }

    /// A predecessor is enqueued only if it had no forward interval for this
    /// register. Each pair is visited once, so the backward extension starts
    /// the sole interval here and cannot overwrite an earlier capture.
    fn mark_open(
        &mut self,
        node: NodeIndex,
        local: &ast::RcLocal,
        from: usize,
        block_len: usize,
        site: (NodeIndex, usize),
    ) {
        if block_len == 0 {
            return;
        }
        let ranges = self
            .open
            .entry(node)
            .or_default()
            .entry(local.clone())
            .or_default();
        debug_assert!(ranges.first().is_none());
        ranges.open(from, block_len, site);
    }
}
