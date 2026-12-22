use std::cell::OnceCell;

use ast::{LocalRw, RcLocal, SideEffects, Traverse};
use ast::FxIndexMap as IndexMap;
use itertools::Itertools;
use petgraph::{
    stable_graph::{EdgeIndex, NodeIndex},
    visit::{Dfs, EdgeRef, NodeIndexable, Walker},
    Direction,
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    block::{BlockEdge, BranchType},
    function::Function,
    ssa::construct::RegisterGroups,
};

mod liveness;
mod bindings;
mod values;

use bindings::BindingSummary;
use values::Values;
use self::liveness::{Facts, Liveness, Uses};

/// A local's number: its place in [`Locals`].
type Id = u32;
const NONE: u32 = u32::MAX;
/// The value class of a local alone in it.
const ALONE: u32 = NONE - 1;

/// A block is lifted once. The destination number tags each predecessor
/// visited while splitting its edges, so parallel edges stay one group.
#[derive(Default)]
struct Transfers {
    visited_for: Vec<u32>,
    edges: Vec<EdgeIndex>,
    origins: Vec<(u64, u64)>,
}

impl Transfers {
    fn visit(&mut self, predecessor: NodeIndex, target: NodeIndex) -> bool {
        let index = predecessor.index();
        if self.visited_for.len() <= index {
            self.visited_for.resize(index + 1, NONE);
        }
        let tag = target.index() as u32;
        std::mem::replace(&mut self.visited_for[index], tag) != tag
    }
}

/// Remove the same ordered positions from both sides of a parallel copy.
fn remove_positions<T>(operands: &mut Vec<T>, copies: &[(usize, Id, Id)]) {
    if let [(index, _, _)] = copies {
        operands.remove(*index);
        return;
    }
    let mut removed = copies.iter().map(|c| c.0).peekable();
    let mut index = 0;
    operands.retain(|_| {
        let keep = removed.next_if_eq(&index).is_none();
        index += 1;
        keep
    });
}

/// Where a value comes to be: its block's place in dominator preorder, then
/// its place in the block, parameters before statements.
#[derive(PartialOrd, Ord, PartialEq, Eq, Clone, Copy, Debug)]
struct Point(u64);

impl Point {
    const NOWHERE: Self = Self(u64::MAX);
    const STATEMENT: u64 = 1 << 31;

    fn block(order: u32) -> Self {
        Self(u64::from(order) << 32)
    }

    fn param(order: u32, index: usize) -> Self {
        Self(Self::block(order).0 | index as u64)
    }

    fn statement(order: u32, index: usize) -> Self {
        Self(Self::block(order).0 | Self::STATEMENT | index as u64)
    }

    fn order(self) -> u32 {
        (self.0 >> 32) as u32
    }

    fn is_param(self) -> bool {
        self.0 & Self::STATEMENT == 0
    }
}

/// Version IDs use disjoint 64-bit segments. An incoming cell or a
/// sibling's local can have the same low 32 bits as a version here.
/// Validate the difference before using it to index any dense table.
fn version_index(id: u64, base: u64) -> Option<usize> {
    usize::try_from(id.checked_sub(base)?).ok()
}

/// The locals of a function, numbered as the destructor meets them, and what
/// it knows of each.
#[derive(Default)]
struct Locals {
    /// The numbers of the function's own versions, from the stable id
    /// `minted`, and of the other locals, by stable id.
    minted: u64,
    numbers: Vec<Id>,
    others: FxHashMap<u64, Id>,
    names: Vec<RcLocal>,
    infos: Vec<Info>,
    /// `(local, block, last statement there reading it)`, blocks ascending.
    reads: Vec<(Id, u32, u32)>,
}

struct Info {
    definition: Point,
    /// Its congruence class; `NONE` for one of its own not made yet.
    class: u32,
    /// Its value class, or [`ALONE`]; `NONE` for none yet.
    value: u32,
    /// The dominating member holding its value closest to it, if any.
    equal_ancestor_in: Id,
    reads: u32,
    /// Its last entry of [`Locals::reads`].
    last_read: u32,
    /// Incoming upvalues, parameters, versions of captured cells, and those
    /// of unstable cells.
    incoming: bool,
    parameter: bool,
    cell: bool,
    unstable: bool,
}

impl Locals {
    fn new(function: &Function) -> Self {
        let minted = ast::current_local_id().saturating_sub(function.minted_ids);
        let statements = function.blocks().map(|(_, block)| block.len()).sum();
        Self {
            minted: function.minted_ids,
            numbers: vec![NONE; minted as usize],
            names: Vec::with_capacity(statements),
            infos: Vec::with_capacity(statements),
            ..Default::default()
        }
    }

    fn find(&self, local: &RcLocal) -> Option<Id> {
        let id = local.stable_id();
        match version_index(id, self.minted).and_then(|at| self.numbers.get(at)) {
            Some(&number) => (number != NONE).then_some(number),
            None => self.others.get(&id).copied(),
        }
    }

    fn number(&mut self, local: &RcLocal) -> Id {
        let id = local.stable_id();
        let number = match version_index(id, self.minted).and_then(|at| self.numbers.get_mut(at)) {
            Some(number) => number,
            None => self.others.entry(id).or_insert(NONE),
        };
        if *number == NONE {
            *number = self.infos.len() as Id;
            self.names.push(local.clone());
            self.infos.push(Info {
                definition: Point::NOWHERE, class: NONE, value: NONE, equal_ancestor_in: NONE,
                reads: 0, last_read: NONE,
                incoming: false, parameter: false, cell: false, unstable: false,
            });
        }
        *number
    }

    fn read(&mut self, local: &RcLocal, block: u32, statement: usize) {
        let number = self.number(local);
        let info = &mut self.infos[number as usize];
        info.reads += 1;
        match self.reads.get_mut(info.last_read as usize) {
            Some(last) if last.1 == block => last.2 = statement as u32,
            _ => {
                info.last_read = self.reads.len() as u32;
                self.reads.push((number, block, statement as u32));
            }
        }
    }

    fn name(&self, local: Id) -> &RcLocal {
        &self.names[local as usize]
    }
}

impl std::ops::Index<Id> for Locals {
    type Output = Info;

    fn index(&self, local: Id) -> &Info {
        &self.infos[local as usize]
    }
}

impl std::ops::IndexMut<Id> for Locals {
    fn index_mut(&mut self, local: Id) -> &mut Info {
        &mut self.infos[local as usize]
    }
}

fn local_copies(assign: &ast::Assign) -> impl Iterator<Item = (usize, &RcLocal, &RcLocal)> {
    assign.left.iter().zip(&assign.right).enumerate().filter_map(|(i, (left, right))| {
        Some((i, left.as_local()?, right.as_local()?))
    })
}

/// Whether `statement` copies a local to a local, or is an empty one such a
/// copy may leave: what coalescing copies changes.
fn copies(statement: &ast::Statement) -> bool {
    match statement {
        ast::Statement::Assign(assign) => local_copies(assign).next().is_some(),
        ast::Statement::Empty(_) => true,
        _ => false,
    }
}

/// Whether some statement defines a member of each class.
fn share_definition_point(a: &CongruenceClass, b: &CongruenceClass) -> bool {
    let (small, large) = if a.members.len() <= b.members.len() { (a, b) } else { (b, a) };
    small.members.iter().any(|&(point, _)| large.find(point).is_ok())
}

#[derive(Debug, Default)]
struct CongruenceClass {
    /// One local per definition point, in their order.
    members: Vec<(Point, Id)>,
    bindings: OnceCell<BindingSummary>,
    /// Holds the versions of a captured cell (`coalesce_upvalues`), joined
    /// without an interference walk: [`Destructor::check_interfere`] then
    /// compares every pair.
    holds_cell: bool,
}

impl CongruenceClass {
    fn locals(&self) -> impl Iterator<Item = Id> + '_ {
        self.members.iter().map(|&(_, local)| local)
    }

    fn find(&self, point: Point) -> Result<usize, usize> {
        self.members.binary_search_by_key(&point, |member| member.0)
    }

    /// The last member before `point`.
    fn before(&self, point: Point) -> Option<(Point, Id)> {
        self.members[..self.members.partition_point(|member| member.0 < point)].last().copied()
    }

    fn insert(&mut self, point: Point, local: Id, names: &[RcLocal]) {
        match self.find(point) {
            Err(at) => {
                if let Some(summary) = self.bindings.get_mut() {
                    summary.add_local(&names[local as usize]);
                    ast::telemetry::count("destruct_binding_summary_incremental_members", 1);
                }
                self.members.insert(at, (point, local));
            }
            Ok(at) => {
                self.members[at].1 = local;
                // Replacement can remove the only witness for a role or debug
                // binding, so rebuild instead of retaining stale evidence.
                self.bindings.take();
                ast::telemetry::count("destruct_binding_summary_replacement_invalidations", 1);
            }
        }
    }

    /// Takes `other`'s members, in place of its own where they share a point.
    fn extend(&mut self, other: Self, names: &[RcLocal]) {
        self.holds_cell |= other.holds_cell;
        let was_empty = self.members.is_empty();
        let incoming = other.bindings.into_inner();
        if incoming.is_none() && let Some(summary) = self.bindings.get_mut() {
            other.members.iter().for_each(|&(_, local)| summary.add_local(&names[local as usize]));
            ast::telemetry::count("destruct_binding_summary_incremental_members", other.members.len() as u64);
        }
        let expected = self.members.len() + other.members.len();
        if self.members.last().zip(other.members.first()).is_none_or(|(last, first)| last.0 < first.0) {
            self.members.extend(other.members);
        } else if let [member] = other.members[..] {
            match self.find(member.0) {
                Err(at) => self.members.insert(at, member),
                Ok(at) => self.members[at] = member,
            }
        } else {
            // Read the original prefix and fill the union from the back.
            // The gap holds the unconsumed donor plus one space per overlap.
            let mut read = self.members.len();
            let mut write = expected;
            self.members.resize(expected, (Point::NOWHERE, NONE));
            for member in other.members.into_iter().rev() {
                while read != 0 && self.members[read - 1].0 > member.0 {
                    read -= 1;
                    write -= 1;
                    self.members[write] = self.members[read];
                }
                if read != 0 && self.members[read - 1].0 == member.0 {
                    read -= 1;
                }
                write -= 1;
                self.members[write] = member;
            }
            if read != write {
                self.members.copy_within(write.., read);
                self.members.truncate(expected - (write - read));
            }
        }
        if self.members.len() < expected {
            self.bindings.take();
            ast::telemetry::count("destruct_binding_summary_replacement_invalidations", 1);
        } else if let Some(incoming) = incoming {
            if let Some(summary) = self.bindings.get_mut() {
                summary.merge(incoming);
                ast::telemetry::count("destruct_binding_summary_merges", 1);
            } else if was_empty {
                // `take(con_class_b)` leaves an empty class. Moving a complete
                // summary into it needs no member traversal.
                self.bindings.set(incoming).ok().unwrap();
                ast::telemetry::count("destruct_binding_summary_cache_transfers", 1);
            }
        }
    }

    fn bindings(&self, names: &[RcLocal]) -> &BindingSummary {
        self.bindings.get_or_init(|| {
            ast::telemetry::count("destruct_binding_summary_builds", 1);
            ast::telemetry::count("destruct_binding_summary_full_rebuilds", 1);
            ast::telemetry::count("destruct_binding_summary_members", self.members.len() as u64);
            BindingSummary::from_locals(self.locals().map(|local| &names[local as usize]))
        })
    }
}

#[cfg(test)]
mod class_cache_tests {
    use std::collections::BTreeMap;
    use super::*;

    #[test]
    fn matching_low_words_do_not_merge_cells_across_function_segments() {
        let base = 3u64 << 40;
        let mut locals = Locals { minted: base, numbers: vec![NONE; 10], ..Default::default() };
        let incoming = RcLocal::with_id(7);
        let version = RcLocal::with_id(base + 7);
        let sibling = RcLocal::with_id(base + (1u64 << 40) + 7);
        assert_eq!(version_index(incoming.stable_id(), base), None);
        assert_eq!(version_index(version.stable_id(), base), Some(7));
        let ids = [&incoming, &version, &sibling].map(|local| locals.number(local));
        assert_eq!(ids, [0, 1, 2]);
        for (expected, local) in ids.into_iter().zip([&incoming, &version, &sibling]) {
            assert_eq!(locals.find(local), Some(expected));
            assert_eq!(locals.name(expected), local);
        }
    }

    fn summary(locals: &[&RcLocal]) -> BindingSummary {
        BindingSummary::from_locals(locals.iter().copied())
    }

    fn own_summary(class: &CongruenceClass, names: &[RcLocal]) -> BindingSummary {
        BindingSummary::from_locals(class.locals().map(|local| &names[local as usize]))
    }

    #[test]
    fn membership_changes_invalidate_binding_summary() {
        let names = [RcLocal::default(), RcLocal::default(), RcLocal::default()];
        let [parameter, separate, neutral] = [0, 1, 2];
        names[0].0.lock().4.parameter = true;
        names[1].0.lock().4.separate_from_parameter = true;
        let with_parameter = summary(&[&names[0]]);
        let key = Point::statement(0, 0);
        let mut class = CongruenceClass::default();
        class.insert(key, parameter, &names);
        assert!(class.bindings(&names).compatible(class.bindings(&names)));
        // A replacement can change constraints without changing class length.
        class.insert(key, separate, &names);
        assert!(!class.bindings(&names).compatible(&with_parameter));
        class.insert(key, neutral, &names);
        assert!(class.bindings(&names).compatible(&with_parameter));
        let mut other = CongruenceClass::default();
        other.insert(Point::statement(1, 0), separate, &names);
        class.extend(other, &names);
        assert!(!class.bindings(&names).compatible(&with_parameter));
        class.insert(Point::statement(2, 0), parameter, &names);
        assert!(!class.bindings(&names).compatible(class.bindings(&names)));
    }

    #[test]
    fn cached_class_unions_reuse_summaries_without_rescanning_members() {
        for count in [64, 256, 1024] {
            let names: Vec<_> = (0..count).map(|_| RcLocal::default()).collect();
            let mut class = CongruenceClass::default();
            class.bindings(&names);
            bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.set(0));
            for index in 0..count {
                let mut donor = CongruenceClass::default();
                donor.insert(Point::statement(index as u32, 0), index as Id, &names);
                donor.bindings(&names);
                class.extend(donor, &names);
                assert!(class.bindings.get().is_some());
                class.bindings(&names);
            }
            assert_eq!(bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.get()), count);
            assert_eq!(*class.bindings(&names), own_summary(&class, &names));
        }
    }

    #[test]
    fn initial_summary_builds_remain_lazy_and_cached_insertions_are_incremental() {
        let names: Vec<_> = (0..5).map(|_| RcLocal::default()).collect();
        names[0].0.lock().4.parameter = true;
        names[2].0.lock().4.separate_from_parameter = true;
        bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.set(0));
        let mut class = CongruenceClass::default();
        class.insert(Point::param(0, 0), 0, &names);
        class.insert(Point::statement(0, 0), 1, &names);
        let mut donor = CongruenceClass::default();
        donor.insert(Point::statement(1, 0), 2, &names);
        donor.bindings(&names);
        class.extend(donor, &names);
        assert!(class.bindings.get().is_none());
        assert_eq!(bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.get()), 1);
        class.bindings(&names);
        assert_eq!(bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.get()), 4);
        class.insert(Point::statement(2, 0), 3, &names);
        class.bindings(&names);
        assert_eq!(bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.get()), 5);
        let mut uncached = CongruenceClass::default();
        uncached.insert(Point::statement(3, 0), 4, &names);
        class.extend(uncached, &names);
        assert_eq!(bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.get()), 6);
        assert_eq!(*class.bindings(&names), own_summary(&class, &names));

        let mut empty = CongruenceClass::default();
        let before = bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.get());
        empty.extend(class, &names);
        assert!(empty.bindings.get().is_some());
        empty.bindings(&names);
        assert_eq!(bindings::SUMMARY_LOCAL_VISITS.with(|visits| visits.get()), before);
    }

    #[test]
    fn overlapping_member_keys_replace_and_invalidate_even_with_cached_donors() {
        let names = [RcLocal::default(), RcLocal::default(), RcLocal::default()];
        let [parameter, separate, neutral] = [0, 1, 2];
        names[0].0.lock().4.parameter = true;
        names[1].0.lock().4.separate_from_parameter = true;
        let key = Point::statement(0, 0);
        for cached_donor in [false, true] {
            let mut class = CongruenceClass::default();
            class.insert(key, parameter, &names);
            class.bindings(&names);
            let mut donor = CongruenceClass::default();
            // Include disjoint entries on either side of the overlapping key.
            donor.insert(Point::param(0, 0), separate, &names);
            donor.insert(key, neutral, &names);
            donor.insert(Point::statement(1, 0), neutral, &names);
            if cached_donor { donor.bindings(&names); }
            let expected = donor.members.clone();
            class.extend(donor, &names);
            assert_eq!(class.members, expected);
            assert!(class.bindings.get().is_none(), "replacement must discard stale role facts");
            assert_eq!(*class.bindings(&names), own_summary(&class, &names));
            assert!(class.bindings(&names).compatible(&summary(&[&names[1]])));
            // Replacing with the same identity must still take the invalidation
            // path; no hidden assumption about metadata changes is introduced.
            class.insert(key, neutral, &names);
            assert!(class.bindings.get().is_none());
        }
    }

    #[test]
    fn descending_merge_matches_right_biased_union_for_every_overlap() {
        let names: Vec<_> = (0..12).map(|_| RcLocal::default()).collect();
        for mask in 0..64 {
            for supplied in 0..64 {
                let mut classes = [CongruenceClass::default(), CongruenceClass::default()];
                let mut expected = BTreeMap::new();
                for (side, bits) in [mask, supplied].into_iter().enumerate() {
                    for i in 0..6 {
                        if bits & (1 << i) != 0 {
                            let key = Point::statement(0, i);
                            let value = (side * 6 + i) as Id;
                            classes[side].insert(key, value, &names);
                            expected.insert(key, value);
                        }
                    }
                }
                let [mut class, donor] = classes;
                class.members.reserve(12);
                let storage = class.members.as_ptr();
                class.bindings(&names);
                donor.bindings(&names);
                class.extend(donor, &names);
                assert_eq!(class.members.as_ptr(), storage);
                assert_eq!(class.members, expected.into_iter().collect::<Vec<_>>());
                assert_eq!(class.bindings.get().is_none(), mask & supplied != 0);
            }
        }
    }

    #[test]
    fn cached_mutation_sequence_matches_ordered_members_and_pairwise_evidence() {
        let pool: Vec<_> = (0..12).map(|index| {
            let local = RcLocal::default();
            let mut metadata = local.0.lock();
            metadata.4.parameter = index & 1 != 0;
            metadata.4.separate_from_parameter = index & 2 != 0;
            let origin = if index < 4 { ast::BindingOrigin::Function { prototype: index } }
                else { ast::BindingOrigin::DebugLocal { prototype: 0, register: 0, start_pc: index / 4, end_pc: 3 } };
            metadata.add_source_binding(ast::SourceBinding { origin, name: "sameSpelling".into() });
            drop(metadata);
            local
        }).collect();
        let mut class = CongruenceClass::default();
        let mut expected = BTreeMap::new();
        let mut state = 1u64;
        let mut next = || { state = state.wrapping_mul(6364136223846793005).wrapping_add(1); (state >> 32) as usize };
        for step in 0..256 {
            let mut donor = CongruenceClass::default();
            let width = if step < pool.len() { 1 } else { 1 + next() % 4 };
            for slot in 0..width {
                let key = if step < pool.len() { Point::statement(0, 0) }
                    else if slot % 2 == 0 { Point::param(next() as u32 % 3, next() % 5) }
                    else { Point::statement(next() as u32 % 3, next() % 5) };
                let local = if step < pool.len() { step } else { next() % pool.len() } as Id;
                expected.insert(key, local);
                donor.insert(key, local, &pool);
            }
            if step % 2 == 0 { donor.bindings(&pool); }
            class.extend(donor, &pool);
            assert_eq!(class.members, expected.iter().map(|(&key, &local)| (key, local)).collect::<Vec<_>>(), "step {step}");
            assert_eq!(*class.bindings(&pool), own_summary(&class, &pool), "step {step}");
            for probe in &pool {
                let compatible = expected.values().all(|&local| pool[local as usize].source_bindings_compatible(probe));
                assert_eq!(class.bindings(&pool).compatible(&summary(&[probe])), compatible);
            }
        }
    }
}

// Benoit Boissinot, Alain Darte, Fabrice Rastello, Benoît Dupont de Dinechin, Christophe Guillon.
// Revisiting Out-of-SSA Translation for Correctness, Code Quality, and Efficiency. [Research Report]
// 2008, pp.14. inria-00349925v3
// https://hal.inria.fr/inria-00349925/file/RR.pdf
// Slides: https://compilers.cs.uni-saarland.de/ssasem/talks/Alain.Darte.pdf
// https://github.com/LLVM-but-worse/maple-ir/blob/f8711230b7c63ce5fd916f86563912ec36f1217e/org.mapleir.ir/src/main/java/org/mapleir/ir/algorithms/BoissinotDestructor.java
pub struct Destructor<'a> {
    function: &'a mut Function,
    upvalue_to_group: IndexMap<RcLocal, RcLocal>,
    upvalues_in: FxHashSet<RcLocal>,
    locals: Locals,
    classes: Vec<CongruenceClass>,
    /// Value classes of several locals, by number.
    values: Values,
    /// Dominating (local, side of the comparison) pairs for one walk.
    interference_stack: Vec<(Id, usize)>,
    equal_ancestor_out: FxHashMap<Id, Id>,
    /// The reachable blocks in dominator preorder, and each one's place in it
    /// by node index.
    blocks: Vec<NodeIndex>,
    order: Vec<u32>,
    /// Per place in `blocks`, the immediate dominator's place. Empty for a
    /// terminal function, as is `subtree_end`.
    dominator_parent: Vec<u32>,
    /// Per place in `blocks`, the place after the last block it dominates:
    /// half-open preorder intervals answer ancestor queries in O(1) with O(V)
    /// storage, where a deep dominator chain has quadratically many ancestors.
    subtree_end: Vec<u32>,
    /// Empty for a terminal function.
    liveness: Liveness,
    /// The reachable blocks that copy a local to a local or hold an empty
    /// statement: coalescing copies changes no other.
    /// Indexed in dominator preorder, empty if there are no such blocks.
    copying: Vec<bool>,
    undesirable_blocks: FxHashSet<NodeIndex>,
    terminal_block: Option<NodeIndex>,
    /// Bytecode register (lifter local) of each SSA version, when known.
    register_groups: Option<&'a RegisterGroups>,
    /// [`Self::coalesce_live_self_updates`] runs: off for a function Luau
    /// inlined elsewhere, whose body must keep the shape of its copies.
    live_self_updates: bool,
    /// Roots of the captured cells no closure writes.
    unwritten_cells: Option<&'a FxHashSet<RcLocal>>,
    /// Registers of the phi transports this destructor creates, by stable id
    /// (ascending, as they are minted).
    transport_groups: Vec<(u64, usize)>,
    /// Locals a phi transport carries (`temp = local` on an edge), when some
    /// cell is unwritten ([`Self::coalesce_unwritten_cell_copy`]).
    transported: FxHashSet<RcLocal>,
    /// Locals closures of this function capture, collected on first use.
    captured: Option<FxHashSet<RcLocal>>,
    /// Roots of the cells whose value may change after a copy of it is
    /// taken ([`Self::find_unstable_cells`]).
    unstable_cells: FxHashSet<RcLocal>,
    /// `(value, dominator order, statement)` for every by-value capture made
    /// by a statement that also writes a local. A closure reads its captures
    /// whenever it runs, so after that statement has written its targets.
    /// Recorded in [`Self::build_def_use`]: coalescing removes emptied
    /// statements, so positions looked up later would be stale.
    value_captures: FxHashSet<(Id, u32, u32)>,
    /// Where closures copy each local: block and statement, recorded with
    /// the definitions so positions compare ([`Self::breaks_copy_capture`]).
    copy_captures: FxHashMap<Id, Vec<(NodeIndex, usize)>>,
    /// The blocks reachable from a block, filled as copies need them.
    reach: FxHashMap<NodeIndex, FxHashSet<NodeIndex>>,
    /// Value classes a trivial block parameter shares with its one incoming
    /// value ([`Self::alias_trivial_param_values`]), by [`Self::copy_value`].
    value_alias: FxHashMap<u64, u64>,
    /// Edge-split blocks minted by [`Self::lift_block_params`] or
    /// [`Self::sink_for_step_copies`] solely to hold parallel phi copies.
    /// Any that become empty once coalescing and sequentialization drop
    /// redundant self-copies are collapsed back into direct edges so they
    /// never fragment loop exits for the structurer.
    split_blocks: Vec<NodeIndex>,
}

/// Terminal SSA still needs copy/capture coalescing and sequentialization,
/// but every definition belongs to this one block and no value is live-out.
/// Keep malformed or already-structured control on the legacy analysis path.
fn terminal_destruction_block(function: &Function) -> Option<NodeIndex> {
    #[cfg(test)]
    if REFERENCE_TERMINAL_DESTRUCTION.with(std::cell::Cell::get) { return None; }
    if function.graph().node_count() != 1 || function.graph().edge_count() != 0 { return None; }
    let entry = function.entry().as_ref().copied()?;
    let block = function.block(entry)?;
    ast::telemetry::count("ssa_destruct_terminal_eligible", 1);
    block.iter().enumerate().all(|(index, statement)| match statement {
        ast::Statement::Assign(assign) => !assign.parallel || (assign.right.len() >= assign.left.len()
            && assign.left.iter().all(|left| left.as_local().is_some())),
        ast::Statement::Call(_) | ast::Statement::MethodCall(_) | ast::Statement::SetList(_)
            | ast::Statement::Comment(_) | ast::Statement::Empty(_) => true,
        ast::Statement::Return(_) => index + 1 == block.len(),
        _ => false,
    }).then_some(entry)
}

#[cfg(test)]
thread_local! {
    static REFERENCE_TERMINAL_DESTRUCTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// Analyses a function as if anything in it could coalesce.
    static FULL_ANALYSIS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod terminal_tests;

#[cfg(test)]
mod capture_tests;

/// Visit the by-value captures of the closures in `statement`, at any depth
/// of its values (index targets included; nested function bodies aside).
/// This runs on every assignment of a function that makes closures, and most
/// hold none: an assignment's values are matched out by kind, so a leaf costs
/// no call, where `Traverse` makes one per value.
fn visit_value_captures(statement: &ast::Statement, visit: &mut impl FnMut(&RcLocal)) {
    let ast::Statement::Assign(assign) = statement else {
        statement.traverse_rvalues_ref(&mut |value| {
            if let ast::RValue::Closure(closure) = value {
                closure_captures(closure, visit);
            }
        });
        return;
    };
    #[cfg(any(test, debug_assertions))]
    let mut found = Vec::new();
    let mut visit = |local: &RcLocal| {
        #[cfg(any(test, debug_assertions))]
        found.push(local.stable_id());
        visit(local);
    };
    for left in &assign.left {
        if let ast::LValue::Index(index) = left {
            value_captures(&index.left, &mut visit);
            value_captures(&index.right, &mut visit);
        }
    }
    assign.right.iter().for_each(|value| value_captures(value, &mut visit));
    #[cfg(any(test, debug_assertions))]
    {
        let mut expected = Vec::new();
        statement.traverse_rvalues_ref(&mut |value| {
            if let ast::RValue::Closure(closure) = value {
                closure_captures(closure, &mut |local| expected.push(local.stable_id()));
            }
        });
        assert_eq!(found, expected, "the by-value captures of {statement}");
    }
}

fn closure_captures(closure: &ast::Closure, visit: &mut impl FnMut(&RcLocal)) {
    for upvalue in &closure.upvalues {
        if let ast::Upvalue::Copy(local) = upvalue {
            visit(local);
        }
    }
}

fn value_captures(value: &ast::RValue, visit: &mut impl FnMut(&RcLocal)) {
    use ast::{RValue, Select};
    match value {
        RValue::Closure(closure) => closure_captures(closure, visit),
        RValue::Call(call) | RValue::Select(Select::Call(call)) => {
            value_captures(&call.value, visit);
            call.arguments.iter().for_each(|argument| value_captures(argument, visit));
        }
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
            value_captures(&call.value, visit);
            call.arguments.iter().for_each(|argument| value_captures(argument, visit));
        }
        RValue::Table(table) => {
            for (key, value) in &table.0 {
                if let Some(key) = key {
                    value_captures(key, visit);
                }
                value_captures(value, visit);
            }
        }
        RValue::Index(index) => {
            value_captures(&index.left, visit);
            value_captures(&index.right, visit);
        }
        RValue::Unary(unary) => value_captures(&unary.value, visit),
        RValue::Binary(binary) => {
            value_captures(&binary.left, visit);
            value_captures(&binary.right, visit);
        }
        RValue::IfExpression(expression) => {
            value_captures(&expression.condition, visit);
            value_captures(&expression.then_value, visit);
            value_captures(&expression.else_value, visit);
        }
        RValue::Local(_) | RValue::Global(_) | RValue::Literal(_) | RValue::VarArg(_) | RValue::Select(Select::VarArg(_)) => {}
    }
}

impl<'a> Destructor<'a> {
    pub fn new(
        function: &'a mut Function,
        upvalue_to_group: IndexMap<RcLocal, RcLocal>,
        upvalues_in: FxHashSet<RcLocal>,
    ) -> Self {
        let terminal_block = terminal_destruction_block(function);
        Self {
            function,
            upvalue_to_group,
            upvalues_in,
            locals: Locals::default(),
            classes: Vec::new(),
            values: Values::default(),
            interference_stack: Vec::new(),
            equal_ancestor_out: FxHashMap::default(),
            blocks: Vec::new(),
            order: Vec::new(),
            dominator_parent: Vec::new(),
            subtree_end: Vec::new(),
            liveness: Liveness::default(),
            copying: Vec::new(),
            undesirable_blocks: FxHashSet::default(),
            terminal_block,
            register_groups: None,
            live_self_updates: false,
            unwritten_cells: None,
            transport_groups: Vec::new(),
            transported: FxHashSet::default(),
            captured: None,
            unstable_cells: FxHashSet::default(),
            value_captures: FxHashSet::default(),
            copy_captures: FxHashMap::default(),
            reach: FxHashMap::default(),
            value_alias: FxHashMap::default(),
            split_blocks: Vec::new(),
        }
    }

    /// Coalesce each bytecode register's own phi web before any copy between
    /// registers. `register_groups` maps SSA versions to the lifter local
    /// (register) they came from; versions it does not know keep the legacy
    /// order. See [`Self::coalesce_copies`].
    pub fn with_register_groups(mut self, register_groups: &'a RegisterGroups) -> Self {
        self.register_groups = Some(register_groups);
        self
    }

    /// Lets in-place updates of a variable print as one (`offset += 1`).
    pub fn with_live_self_updates(mut self, enabled: bool) -> Self {
        self.live_self_updates = enabled;
        self
    }

    pub fn with_unwritten_cells(mut self, unwritten_cells: &'a FxHashSet<RcLocal>) -> Self {
        self.unwritten_cells = Some(unwritten_cells);
        self
    }

    /// Joins `left` to the cell of `right` for the copy `left = right` out of
    /// a cell no closure writes (`local instance = attachment`), when `left`
    /// is defined only there, flows into no phi (whose other values would
    /// then be written to the cell), is captured by no closure (which, in
    /// source, would see the cell's later writes), and is dead at every
    /// later write of it:
    /// every such write is a definition here, so `left` then always reads
    /// the value it copied. Value equality does not decide: all versions of a
    /// cell are one variable, so equal versions may still be overwritten. A
    /// copy into a cell would give it its value early, where a closure may
    /// still read the old one.
    fn captured_locals(&mut self) -> &FxHashSet<RcLocal> {
        let function = &*self.function;
        self.captured.get_or_insert_with(|| {
            let mut captured = FxHashSet::default();
            for (_, block) in function.blocks() {
                for statement in block.iter() {
                    statement.traverse_rvalues_ref(&mut |value| {
                        if let ast::RValue::Closure(closure) = value {
                            captured.extend(closure.upvalues.iter().map(|upvalue| {
                                let (ast::Upvalue::Copy(local) | ast::Upvalue::Ref(local)) = upvalue;
                                local.clone()
                            }));
                        }
                    });
                }
            }
            captured
        })
    }

    fn coalesce_unwritten_cell_copy(&mut self, left: Id, right: Id) -> bool {
        let [left_name, right_name] = [left, right].map(|local| self.locals.name(local).clone());
        if self.locals[left].cell
            || self.transported.contains(&left_name)
            || !self.upvalue_to_group.get(&right_name)
                .is_some_and(|cell| self.unwritten_cells.is_some_and(|cells| cells.contains(cell)))
            || self.captured_locals().contains(&left_name)
        {
            return false;
        }
        // A copy keeping a source local of its own (`local second = value`)
        // stays that local, as any copy does.
        if !left_name.source_bindings_compatible(&right_name) {
            return false;
        }
        let copy = self.class_of(left);
        let cell = self.class_of(right);
        if self.class(copy).members.len() != 1 || copy == cell || !self.bindings_compatible(cell, copy) {
            return false;
        }
        let written_while_live = self.class(cell).locals().any(|version| {
            version != left && self.dominates(left, version) && self.intersect(version, left)
        });
        if written_while_live {
            return false;
        }
        self.merge_congruence_classes(cell, copy);
        // The class joined without an interference walk, so `left` has no
        // equal ancestor recorded. Later walks only test a candidate against
        // the closest dominating member and that member's equal ancestors:
        // through `left` they must still reach the version it copies, which
        // may outlive it (`tmp = b; b = a; a = tmp` with `a` copied before).
        self.locals[left].equal_ancestor_in = right;
        // `left` is the cell now: no later copy may join another definition
        // to it, which would become a write closures observe.
        let root = self.upvalue_to_group[&right_name].clone();
        self.upvalue_to_group.insert(left_name, root);
        self.locals[left].cell = true;
        true
    }

    /// Cells whose value may change after a copy of it is taken: written by
    /// a closure, or here by more than one statement. All versions of a cell
    /// are one variable and a read names an earlier version (`return a` with
    /// `a` the cell's first version after `a, b = b, a` wrote it), so SSA
    /// values and liveness do not show such a change. Found before
    /// `lift_params` adds transports, while phis are still edge arguments.
    fn find_unstable_cells(&self) -> FxHashSet<RcLocal> {
        let Some(unwritten) = self.unwritten_cells
            .filter(|unwritten| self.upvalue_to_group.values().any(|cell| unwritten.contains(cell)))
        else {
            return self.upvalue_to_group.values().cloned().collect();
        };
        let mut definitions = FxHashMap::<&RcLocal, usize>::default();
        // A version entering as a parameter or a phi is a definition too
        // (`local b = if c then 1 else -1`, then `b = a`): one per version,
        // however many edges supply it.
        let mut entering = FxHashSet::default();
        let phis = self.function.graph().edge_weights().flat_map(|edge| edge.arguments.iter().map(|(param, _)| param));
        for version in self.function.parameters.iter().chain(phis) {
            if let Some(cell) = self.upvalue_to_group.get(version)
                && entering.insert(version)
            {
                *definitions.entry(cell).or_default() += 1;
            }
        }
        for (_, block) in self.function.blocks() {
            for statement in block.iter() {
                statement.visit_local_writes(&mut |local| {
                    if let Some(cell) = self.upvalue_to_group.get(local) {
                        *definitions.entry(cell).or_default() += 1;
                    }
                    true
                });
            }
        }
        self.upvalue_to_group.values()
            .filter(|cell| definitions.get(cell).is_some_and(|&count| count > 1) || !unwritten.contains(*cell))
            .cloned()
            .collect()
    }

    fn register_group(&self, local: &RcLocal) -> Option<usize> {
        self.register_groups?.get(local).copied().or_else(|| {
            let at = self.transport_groups.binary_search_by_key(&local.stable_id(), |&(id, _)| id).ok()?;
            Some(self.transport_groups[at].1)
        })
    }

    fn group(&self, local: Id) -> Option<usize> {
        self.register_group(self.locals.name(local))
    }

    fn class(&self, class: u32) -> &CongruenceClass {
        &self.classes[class as usize]
    }

    /// Whether more than the versions of captured cells may become one
    /// variable, or a phi or parallel assignment needs lowering.
    fn may_coalesce(&self) -> bool {
        let statements = || self.function.blocks().flat_map(|(_, block)| block.iter());
        if self.function.graph().edge_weights().any(|edge| !edge.arguments.is_empty())
            || statements().any(|statement| copies(statement) || matches!(statement, ast::Statement::Assign(assign) if assign.parallel))
        {
            return true;
        }
        let Some(groups) = self.register_groups else { return false };
        // Variables assigned again.
        if !groups.assignments.is_empty() {
            return true;
        }
        // What is left are updates of one register in place: the result of
        // a live one has a simple shape, of a dead one no read (in the
        // reachable blocks, normally all there are).
        let graph = self.function.graph();
        if self.terminal_block.is_none()
            && Dfs::new(graph, self.function.entry().unwrap()).iter(graph).count() != graph.node_count()
        {
            return true;
        }
        let minted = self.function.minted_ids;
        let settled = self.function.settled.as_ref();
        let mut read = vec![false; if settled.is_some() { 0 } else { ast::current_local_id().saturating_sub(minted) as usize }];
        for statement in statements().filter(|_| settled.is_none()) {
            statement.visit_local_reads(&mut |local| {
                if let Some(read) = version_index(local.stable_id(), minted).and_then(|at| read.get_mut(at)) { *read = true; }
                true
            });
        }
        statements().any(|statement| {
            let ast::Statement::Assign(assign) = statement else { return false };
            let [ast::LValue::Local(dst)] = &assign.left[..] else { return false };
            !match settled {
                Some(usages) => usages.reads(dst) != 0,
                None => version_index(dst.stable_id(), minted).and_then(|at| read.get(at)).is_some_and(|&read| read),
            }
                || self.live_self_updates && matches!(&assign.right[..], [value] if update_operand(value).is_some())
        })
    }

    /// `first, second = second, first + second` is two statements once the
    /// temporaries of its values are gone, each into a variable with a name of
    /// its own (`first = second`, `second = first + second`). The second reads
    /// what the first one's variable held before: as one statement, which
    /// gives both as the source did, neither needs a variable beside its own
    /// to keep that. Only among variables no closure shares.
    fn join_assignments(&mut self) {
        let Some(groups) = self.register_groups else { return };
        let cells = &self.upvalue_to_group;
        let single = |statement: &ast::Statement| match statement {
            ast::Statement::Assign(assign) if !assign.parallel && !assign.prefix && !assign.compound => {
                match (&assign.left[..], &assign.right[..]) {
                    ([ast::LValue::Local(to)], [value]) if groups.get(to).is_some()
                        && !matches!(value, ast::RValue::Closure(_) | ast::RValue::VarArg(_))
                        && !matches!(value, ast::RValue::Call(_) | ast::RValue::MethodCall(_)) =>
                        Some((to.clone(), assign.node_origin.1.first())),
                    _ => None,
                }
            }
            _ => None,
        };
        for node in self.function.graph().node_indices().collect::<Vec<_>>() {
            let block = self.function.block_mut(node).unwrap();
            let mut index = 0;
            while index + 1 < block.len() {
                // The targets of the run.
                let mut run: Vec<RcLocal> = Vec::new();
                let (mut old, mut line) = (false, None);
                while let Some((to, at)) = block.get(index + run.len()).and_then(single) {
                    let value = &block[index + run.len()].as_assign().unwrap().right[0];
                    // Nothing in one statement reads what it gives, no variable
                    // takes two values, and all of it stood on one line. A
                    // variable closures share keeps its statement: whether a
                    // copy of it may be the variable depends on what is
                    // stored after the copy, which one statement does not say.
                    if value.any_local_read(&mut |read| run.contains(read) || cells.contains_key(read))
                        || run.iter().any(|earlier| groups.get(earlier) == groups.get(&to))
                        || cells.contains_key(&to)
                        || !run.is_empty() && line != at
                    {
                        break;
                    }
                    old |= value.any_local_read(&mut |read| run.iter().any(|earlier| groups.get(earlier) == groups.get(read)));
                    line = at;
                    run.push(to);
                }
                if run.len() > 1 && old {
                    let node_origin = block[index].as_assign().unwrap().node_origin.clone();
                    let right = block.0.drain(index + 1..index + run.len())
                        .map(|statement| statement.into_assign().unwrap().right.pop().unwrap()).collect::<Vec<_>>();
                    let first = block.0[index].as_assign_mut().unwrap();
                    first.left = run.iter().map(|to| to.clone().into()).collect();
                    first.right.extend(right);
                    first.parallel = true;
                    first.node_origin = node_origin;
                }
                index += run.len().max(1);
            }
        }
    }

    pub fn destruct(mut self) {
        if let Some(node) = self.terminal_block {
            ast::telemetry::count("ssa_destruct_terminal_admitted", 1);
            ast::telemetry::count("ssa_destruct_terminal_statements", self.function.block(node).unwrap().len() as u64);
        }
        self.join_assignments();
        let coalesces = self.may_coalesce();
        #[cfg(test)]
        let coalesces = coalesces || FULL_ANALYSIS.get();
        if coalesces {
            self.unstable_cells = self.find_unstable_cells();
        }
        let phase = ast::telemetry::Span::new("SSA_LIFT_PARAMS");
        if self.terminal_block.is_none() {
            self.lift_params();
            self.sort_params();
        }
        drop(phase);
        // this is for debugging :)
        //crate::dot::render_to(self.function, &mut std::io::stdout()).unwrap();

        if !coalesces && self.upvalue_to_group.is_empty() {
            return;
        }
        let phase = ast::telemetry::Span::new("SSA_DEF_USE");
        self.build_def_use(coalesces);
        drop(phase);

        let phase = ast::telemetry::Span::new("SSA_VALUE_INTERFERENCE");
        if !self.copy_captures.is_empty() {
            self.alias_trivial_param_values();
        }
        drop(phase);

        let phase = ast::telemetry::Span::new("SSA_COALESCE_MANDATORY");
        self.coalesce_upvalues();
        if self.terminal_block.is_none() { self.coalesce_params(); }
        drop(phase);
        let phase = ast::telemetry::Span::new("SSA_COALESCE_COPIES");
        self.coalesce_copies();
        if coalesces {
            self.coalesce_dead_self_updates();
            self.coalesce_live_self_updates();
        }
        drop(phase);
        #[cfg(any(test, debug_assertions))]
        self.assert_captures_keep_their_values();

        let phase = ast::telemetry::Span::new("SSA_APPLY_LOCAL_MAP");
        self.apply_classes();
        drop(phase);

        //crate::dot::render_to(self.function, &mut std::io::stdout()).unwrap();

        self.sink_for_step_copies();
        let _phase = ast::telemetry::Span::new("SSA_SEQUENTIALIZE");
        self.sequentialize();
        self.collapse_empty_split_blocks();
    }

    /// Collapse edge-split blocks minted during SSA destruction whose copies
    /// all coalesced away into redundant self-assignments, restoring the direct
    /// edge `pred -> succ` without introducing parallel edges.
    fn collapse_empty_split_blocks(&mut self) {
        let splits = std::mem::take(&mut self.split_blocks);
        for split in splits {
            if *self.function.entry() == Some(split) {
                continue;
            }
            let Some(block) = self.function.block(split) else {
                continue;
            };
            if !block.iter().all(|s| matches!(s, ast::Statement::Empty(_))) {
                continue;
            }
            let mut incoming = self
                .function
                .graph()
                .edges_directed(split, Direction::Incoming);
            let (Some(in_edge), None) = (incoming.next(), incoming.next()) else {
                continue;
            };
            let pred = in_edge.source();
            let in_weight = in_edge.weight().clone();
            let mut outgoing = self
                .function
                .graph()
                .edges_directed(split, Direction::Outgoing);
            let (Some(out_edge), None) = (outgoing.next(), outgoing.next()) else {
                continue;
            };
            let succ = out_edge.target();
            let out_weight = out_edge.weight().clone();
            if pred == split
                || succ == split
                || !in_weight.arguments.is_empty()
                || out_weight.branch_type != BranchType::Unconditional
                || !out_weight.arguments.is_empty()
            {
                continue;
            }
            if self
                .function
                .graph()
                .edges_directed(pred, Direction::Outgoing)
                .any(|e| e.target() == succ)
            {
                continue;
            }
            self.function.remove_block(split);
            self.function
                .graph_mut()
                .add_edge(pred, succ, BlockEdge::new(in_weight.branch_type));
        }
    }

    /// A `for` step opens its block: no source runs code between the end of
    /// an iteration (or the preparation) and the step. Phi copies coalescing
    /// left at the head of a step block run at the end of every edge into it
    /// instead, before a preparation marker where an edge transfer may go,
    /// in a block of their own on an edge out of a branch.
    fn sink_for_step_copies(&mut self) {
        for node in self.function.graph().node_indices().collect::<Vec<_>>() {
            if !self.is_for_next(node) {
                continue;
            }
            let block = self.function.block(node).unwrap();
            let step = block.len() - 1;
            let copies_only = block.0[..step].iter().all(|statement| match statement {
                ast::Statement::Empty(_) => true,
                ast::Statement::Assign(assign) => {
                    assign.left.iter().all(|left| left.as_local().is_some())
                        && assign.right.iter().all(|right| right.as_local().is_some())
                }
                _ => false,
            });
            if step == 0 || !copies_only {
                continue;
            }
            // A copy the preparation of a loop entering here must run first
            // (it reads a preparation output, overwrites one, or touches a
            // captured cell `__iter` code may see) would follow that
            // preparation, which no source spells: the copies stay.
            // When the only conflict is a plain local read by the preparation
            // marker and overwritten by a sunk copy, snapshot that local into
            // a fresh temporary before the sunk copies and point the marker's
            // reads at the temporary so the loop step still opens its block.
            let head = &self.function.block(node).unwrap().0[..step];
            let mut pred_snapshots = FxHashMap::<NodeIndex, Vec<RcLocal>>::default();
            let mut blocked = false;
            for pred in self.function.graph().neighbors_directed(node, petgraph::Direction::Incoming) {
                if self.function.edges(pred).count() != 1 {
                    continue;
                }
                let block = self.function.block(pred).unwrap();
                if !matches!(block.last(), Some(ast::Statement::GenericForInit(_) | ast::Statement::NumForInit(_))) {
                    continue;
                }
                match Self::for_prep_snapshot_locals(block, head, &self.upvalue_to_group) {
                    Some(locals) => {
                        if !locals.is_empty() {
                            pred_snapshots.insert(pred, locals);
                        }
                    }
                    None => {
                        blocked = true;
                        break;
                    }
                }
            }
            if blocked {
                continue;
            }
            let copies = self.function.block_mut(node).unwrap().0.drain(..step)
                .filter_map(|statement| match statement {
                    ast::Statement::Assign(assign) => Some(assign),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let incoming = self.function.graph()
                .edges_directed(node, petgraph::Direction::Incoming)
                .map(|edge| edge.id())
                .collect::<Vec<_>>();
            for edge in incoming {
                let (pred, _) = self.function.graph().edge_endpoints(edge).unwrap();
                let target = if self.function.edges(pred).count() == 1 {
                    pred
                } else {
                    let weight = self.function.graph_mut().remove_edge(edge).unwrap();
                    let split = self.function.new_block();
                    self.split_blocks.push(split);
                    self.function.set_edges(split, vec![(
                        node,
                        BlockEdge { branch_type: BranchType::Unconditional, arguments: weight.arguments },
                    )]);
                    self.function.graph_mut().add_edge(pred, split, BlockEdge::new(weight.branch_type));
                    split
                };
                if let Some(to_save) = pred_snapshots.get(&target) {
                    let block = self.function.block_mut(target).unwrap();
                    let saved: Vec<(RcLocal, RcLocal)> = to_save
                        .iter()
                        .map(|local| (local.clone(), RcLocal::default()))
                        .collect();
                    if let Some(marker) = block.0.last_mut() {
                        match marker {
                            ast::Statement::GenericForInit(init) => {
                                for read in init.values_read_mut() {
                                    if let Some((_, replacement)) = saved.iter().find(|(orig, _)| *orig == *read) {
                                        *read = replacement.clone();
                                    }
                                }
                            }
                            ast::Statement::NumForInit(init) => {
                                for read in init.values_read_mut() {
                                    if let Some((_, replacement)) = saved.iter().find(|(orig, _)| *orig == *read) {
                                        *read = replacement.clone();
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    for (orig, replacement) in saved {
                        let marker_index = block.len() - 1;
                        block.insert(
                            marker_index,
                            ast::Assign::new(vec![replacement.into()], vec![orig.into()]).into(),
                        );
                    }
                }
                for copy in &copies {
                    let block = self.function.block_mut(target).unwrap();
                    let (before_prep, after_prep) =
                        Self::split_edge_transfer_around_for_prep(block, copy.clone(), &self.upvalue_to_group);
                    if let Some(before_prep) = before_prep {
                        let marker_index = block.len() - 1;
                        block.insert(marker_index, before_prep.into());
                    }
                    if let Some(after_prep) = after_prep {
                        block.push(after_prep.into());
                    }
                }
            }
        }
    }

    fn coalesce_upvalues(&mut self) {
        for index in 0..self.upvalue_to_group.len() {
            let (upvalue, group) = self.upvalue_to_group.get_index(index).unwrap();
            let [upvalue, group] = [upvalue, group].map(|local| self.locals.find(local).unwrap());
            let class = self.class_of(group);
            let point = self.definition(upvalue);
            self.classes[class as usize].holds_cell = true;
            self.classes[class as usize].insert(point, upvalue, &self.locals.names);
            self.locals[upvalue].class = class;
        }
    }

    fn sequentialize(&mut self) {
        // Variables are declared in the order of their registers.
        let numbers = self.register_groups.map_or_else(FxHashMap::default, |groups| self.transport_groups.iter()
            .filter_map(|&(local, group)| Some((local, *groups.numbers.get(group)?))).collect());
        for node in self.function.graph().node_indices().collect::<Vec<_>>() {
            let mut replace_map = Vec::new();
            for (stat_index, stat) in self
                .function
                .block_mut(node)
                .unwrap()
                .0
                .iter_mut()
                .enumerate()
            {
                if let ast::Statement::Assign(assign) = stat {
                    if assign.parallel {
                        if assign.left.len() == 1 {
                            if assign.right[0]
                                .as_local()
                                .is_some_and(|r| r == assign.left[0].as_local().unwrap())
                            {
                                // redundant assign, we can remove it
                                replace_map.push((stat_index, Vec::new()))
                            } else {
                                assign.parallel = false;
                            }
                        } else {
                            let mut ready = Vec::new();
                            let mut to_do = Vec::new();
                            let mut loc = FxHashMap::default();
                            let mut pred = FxHashMap::default();

                            // The set of parallel destinations. A non-local RHS that
                            // READS one of these must see its PRE-copy value, so it is
                            // pre-evaluated into a temp at the FRONT (before any copy
                            // clobbers it); otherwise the local-to-local copies below
                            // run first and the expression reads the wrong value
                            // (C3 — `x,y = y, x+y` lowered to `x=y; y=x+y` computed
                            // `(new x)+y` and turned Fibonacci into powers of two).
                            let dst_set: FxHashSet<RcLocal> = assign
                                .left
                                .iter()
                                .filter_map(|l| l.as_local().cloned())
                                .collect();
                            let mut result_head = Vec::new();
                            let mut result_end = Vec::new();
                            for i in 0..assign.left.len() {
                                // TODO: unneccessary clones, take assign.left and assign.right
                                let dst = assign.left[i].as_local().unwrap();
                                match &assign.right[i] {
                                    ast::RValue::Local(src) => {
                                        loc.insert(src.clone(), src.clone());
                                        pred.insert(dst.clone(), src.clone());
                                        to_do.push(dst.clone());
                                    }
                                    rvalue => {
                                        // The inliner only places side-effect-free,
                                        // non-upvalue rvalues into a parallel copy, so
                                        // pre-evaluating one cannot reorder effects.
                                        //
                                        // Interference is reading ANOTHER destination
                                        // (one a copy will clobber), not its OWN: a
                                        // self-update `x = x + c` reads `x` before it
                                        // writes `x` in the same statement, so it stays
                                        // a plain (compound) assign — only a coupled RHS
                                        // like Fibonacci's `y = x + y` (reads the other
                                        // destination `x`) needs the pre-spill.
                                        let reads_other_dst = rvalue
                                            .values_read()
                                            .iter()
                                            .any(|r| *r != dst && dst_set.contains(*r));
                                        if reads_other_dst {
                                            let tmp = RcLocal::default();
                                            result_head.push(ast::Assign::new(
                                                vec![tmp.clone().into()],
                                                vec![rvalue.clone()],
                                            ));
                                            result_end.push(ast::Assign::new(
                                                vec![dst.clone().into()],
                                                vec![tmp.into()],
                                            ));
                                        } else {
                                            result_end.push(ast::Assign::new(
                                                vec![dst.clone().into()],
                                                vec![rvalue.clone()],
                                            ));
                                        }
                                    }
                                }
                            }

                            for i in 0..assign.left.len() {
                                let dst = assign.left[i].as_local().unwrap();
                                if !loc.contains_key(dst) && assign.right[i].as_local().is_some() {
                                    ready.push(dst.clone());
                                }
                            }

                            // `"" .. "text"`: constants Luau concatenates, never
                            // folds; `{ 1, 2 }`: a table of constants.
                            fn constant(value: &ast::RValue) -> bool {
                                match value {
                                    ast::RValue::Literal(_) => true,
                                    ast::RValue::Binary(binary) => binary.operation == ast::BinaryOperation::Concat && constant(&binary.left) && constant(&binary.right),
                                    ast::RValue::Table(table) => table.0.iter().all(|(key, item)| key.as_ref().is_none_or(constant) && constant(item)),
                                    _ => false,
                                }
                            }
                            let number = |assign: &ast::Assign| match (&assign.left[..], &assign.right[..]) {
                                ([ast::LValue::Local(local)], [value]) if constant(value) => numbers.get(&local.stable_id()).copied(),
                                _ => None,
                            };
                            if result_end.iter().all(|assign| number(assign).is_some()) { result_end.sort_by_key(number); }
                            let mut spill = None;
                            // Head spills (pre-evaluated destination-reading rvalues)
                            // run BEFORE the local-to-local copy resolution; the tail
                            // (destination writes from temps / non-interfering rvalues)
                            // runs after.
                            let mut result = result_head;
                            while let Some(local_b) = to_do.pop() {
                                while let Some(local_b) = ready.pop() {
                                    let local_a = pred[&local_b].clone();
                                    let local_c = loc[&local_a].clone();
                                    result.push(ast::Assign::new(
                                        vec![local_b.clone().into()],
                                        vec![local_c.clone().into()],
                                    ));
                                    if local_a == local_c && pred.contains_key(&local_a) {
                                        ready.push(local_a.clone());
                                    }
                                    loc.insert(local_a, local_b);
                                }

                                if local_b != loc[&pred[&local_b]] {
                                    let spill = spill.get_or_insert_with(RcLocal::default);
                                    result.push(ast::Assign::new(
                                        vec![spill.clone().into()],
                                        vec![local_b.clone().into()],
                                    ));
                                    loc.insert(local_b.clone(), spill.clone());
                                    ready.push(local_b);
                                }
                            }
                            result.extend(result_end);

                            replace_map.push((stat_index, result))
                        }
                    }
                }
            }

            for (stat_index, mut assigns) in replace_map.into_iter().rev() {
                // A constant in a register below was loaded before.
                let mut loaded = Vec::new();
                for index in (0..assigns.len()).rev() {
                    if let Some(place) = self.loaded_at(node, stat_index, &assigns[..index], &assigns[index], &numbers) {
                        loaded.push((place, assigns.remove(index)));
                    }
                }
                loaded.reverse();
                let block = self.function.block_mut(node).unwrap();
                block.splice(
                    stat_index..stat_index + 1,
                    // TODO: pad with ast::Empty and then use retain
                    assigns.into_iter().map(|a| a.into()),
                );
                loaded.sort_by_key(|&(place, _)| place);
                for (place, assign) in loaded.into_iter().rev() { block.insert(place, assign.into()); }
            }
        }
    }

    /// Where the constant `assign` stores before the statement at `index` was
    /// loaded: above what went into registers above its own, which it is no
    /// operand of. One of the copies `before` it may still move the value the
    /// constant replaces (`b = c; c = 3`). A parallel copy above still waits to
    /// be replaced where it stands: nothing goes over it.
    fn loaded_at(&self, node: NodeIndex, index: usize, before: &[ast::Assign], assign: &ast::Assign, numbers: &FxHashMap<u64, u8>) -> Option<usize> {
        let ([ast::LValue::Local(target)], [ast::RValue::Literal(_)]) = (&assign.left[..], &assign.right[..]) else { return None };
        if before.iter().any(|copy| copy.values_read().contains(&target)) { return None; }
        let number = numbers.get(&target.stable_id())?;
        let block = self.function.block(node).unwrap();
        let above = block[..index].iter().rev().take_while(|statement| matches!(statement, ast::Statement::Assign(before)
            if !before.parallel && !matches!(before.right[..], [ast::RValue::Closure(_)]) && matches!(&before.left[..], [ast::LValue::Local(local)] if local != target
                && self.register_group(local).and_then(|group| self.register_groups?.numbers.get(group)).is_some_and(|other| other > number))
                && !statement.any_local_read(&mut |read| read == target)))
            .count();
        (above != 0).then_some(index - above)
    }

    /// [`Self::apply_classes`] when the only classes are the incoming cells:
    /// the cell comes into the function before any of its versions.
    fn name_incoming_cells(&mut self) {
        let captures = self.function.iteration_capture_proofs.keys().chain(self.function.iteration_capture_obligations.keys())
            .filter_map(|version| Some((version.clone(), self.upvalue_to_group.get(version)?.clone())))
            .collect();
        super::close_provenance::apply_local_map(self.function, &captures);
        let minted = self.function.minted_ids;
        let mut cells = vec![None; ast::current_local_id().saturating_sub(minted) as usize];
        for (version, cell) in &self.upvalue_to_group {
            cell.inherit_source_bindings(version);
            let hint = version.0.lock().1.clone();
            if let Some(hint) = hint {
                cell.0.lock().1.get_or_insert(hint);
            }
            if let Some(slot) = version_index(version.stable_id(), minted).and_then(|at| cells.get_mut(at)) { *slot = Some(cell); }
        }
        let mut rename = |local: &mut RcLocal| {
            let cell = match version_index(local.stable_id(), minted).and_then(|at| cells.get(at)) {
                Some(cell) => *cell,
                None => self.upvalue_to_group.get(local),
            };
            if let Some(cell) = cell { *local = cell.clone(); }
            true
        };
        self.function.parameters.iter_mut().for_each(|local| { rename(local); });
        for (_, closure) in &mut self.function.orphans {
            for capture in &mut closure.upvalues {
                let (ast::Upvalue::Copy(local) | ast::Upvalue::Ref(local)) = capture;
                rename(local);
            }
        }
        for block in self.function.blocks_mut() {
            for statement in block.iter_mut() {
                statement.visit_local_writes_mut(&mut rename);
                statement.visit_local_reads_mut(&mut rename);
            }
        }
    }

    /// Renames every local to the first member of its class.
    fn apply_classes(&mut self) {
        let mut targets = vec![NONE; self.locals.infos.len()];
        let mut renames = false;
        for (local, info) in self.locals.infos.iter().enumerate() {
            if info.class != NONE {
                let first = self.class(info.class).members.first().unwrap().1;
                // TODO: this shouldnt be necessary, why is it here?
                if first != local as Id {
                    targets[local] = first;
                    renames = true;
                }
            }
        }
        if !renames {
            return;
        }
        if let Some(trace) = &mut self.function.provenance {
            let mut entries = targets.iter().enumerate().filter(|&(_, &target)| target != NONE)
                .map(|(local, &target)| (&self.locals.names[local], self.locals.name(target)))
                .collect::<Vec<_>>();
            entries.sort_by_key(|(from, to)| (from.stable_id(), to.stable_id()));
            for (from, to) in entries { trace.local_map(trace.phase, from, to); }
        }
        let mut captures = FxHashMap::default();
        for capture in self.function.iteration_capture_proofs.keys().chain(self.function.iteration_capture_obligations.keys()) {
            let mut local = self.locals.find(capture);
            while let Some(from) = local && targets[from as usize] != NONE {
                let to = targets[from as usize];
                captures.insert(self.locals.name(from).clone(), self.locals.name(to).clone());
                local = Some(to);
            }
        }
        super::close_provenance::apply_local_map(self.function, &captures);
        for local in 0..targets.len() {
            if targets[local] == NONE {
                continue;
            }
            let mut target = targets[local];
            while targets[target as usize] != NONE {
                target = targets[target as usize];
            }
            let (from, to) = (&self.locals.names[local], self.locals.name(target));
            to.inherit_source_bindings(from);
            // A coalesced local inherits the bytecode-type naming hint of the
            // versions it absorbs (the hints of one source local agree).
            let hint = from.0.lock().1.clone();
            if let Some(hint) = hint {
                to.0.lock().1.get_or_insert(hint);
            }
        }
        let locals = &self.locals;
        let mut rename = |local: &mut RcLocal| {
            if let Some(number) = locals.find(local)
                && let mut target = targets[number as usize]
                && target != NONE
            {
                while targets[target as usize] != NONE {
                    target = targets[target as usize];
                }
                *local = locals.name(target).clone();
            }
            true
        };
        self.function.parameters.iter_mut().for_each(|local| { rename(local); });
        for (_, closure) in &mut self.function.orphans {
            for capture in &mut closure.upvalues {
                let (ast::Upvalue::Copy(local) | ast::Upvalue::Ref(local)) = capture;
                rename(local);
            }
        }
        debug_assert!(self.function.graph().edge_weights().all(|edge| edge.arguments.is_empty()));
        for block in self.function.blocks_mut() {
            for statement in block.iter_mut() {
                statement.visit_local_writes_mut(&mut rename);
                statement.visit_local_reads_mut(&mut rename);
            }
        }
    }

    /// Invariant I1, checked before the local map is applied: a closure made
    /// by a statement (at any depth of it) reads its by-value captures after
    /// the statement wrote its targets, so a capture may share a variable
    /// with another target of its statement only when both hold one value.
    /// Printed, `x = function() ... x ... end` always means the closure
    /// captures itself, which `materialize_value_captures` relies on.
    #[cfg(any(test, debug_assertions))]
    fn assert_captures_keep_their_values(&self) {
        let info = |local: &RcLocal| self.locals.find(local).map(|local| &self.locals[local]);
        let class = |local: &RcLocal| info(local).map(|info| info.class).filter(|&class| class != NONE);
        let value = |local: &RcLocal| info(local).map(|info| info.value).filter(|&value| value < ALONE);
        for (_, block) in self.function.blocks() {
            for statement in block.iter() {
                let mut captures = Vec::new();
                statement.traverse_rvalues_ref(&mut |rvalue| {
                    if let ast::RValue::Closure(closure) = rvalue {
                        captures.extend(closure.upvalues.iter().filter_map(|upvalue| match upvalue {
                            ast::Upvalue::Copy(local) => Some(local.clone()),
                            ast::Upvalue::Ref(_) => None,
                        }));
                    }
                });
                if captures.is_empty() {
                    continue;
                }
                statement.visit_local_writes(&mut |target| {
                    for capture in &captures {
                        let shared = capture != target && class(capture).is_some() && class(capture) == class(target);
                        let same_value = value(capture).is_some() && value(capture) == value(target);
                        assert!(
                            !shared || same_value,
                            "closure capture {capture} shares a variable with {target}, written by its own statement {statement}"
                        );
                    }
                    true
                });
            }
        }
    }

    /// Numbers the reachable blocks in dominator preorder, children of one
    /// block from the last CFG node to the first.
    fn order_blocks(&mut self) {
        let entry = self.function.entry().unwrap();
        self.order = vec![NONE; self.function.graph().node_bound()];
        if self.terminal_block.is_some() {
            self.order[entry.index()] = 0;
            self.blocks.push(entry);
            return;
        }
        let dominators = crate::dominators::Dominators::new(self.function.graph(), entry);
        let mut first_child = vec![NONE; self.order.len()];
        let mut sibling = vec![NONE; self.order.len()];
        for node in self.function.graph().node_indices() {
            if let Some(dominator) = dominators.immediate_dominator(node) {
                sibling[node.index()] = std::mem::replace(&mut first_child[dominator.index()], node.index() as u32);
            }
        }
        let mut node = entry.index() as u32;
        let mut parent = NONE;
        loop {
            let place = self.blocks.len() as u32;
            self.order[node as usize] = place;
            self.blocks.push(NodeIndex::new(node as usize));
            self.dominator_parent.push(parent);
            self.subtree_end.push(NONE);
            if first_child[node as usize] != NONE {
                node = first_child[node as usize];
                parent = place;
                continue;
            }
            loop {
                let place = self.order[node as usize] as usize;
                self.subtree_end[place] = self.blocks.len() as u32;
                parent = self.dominator_parent[place];
                if parent == NONE {
                    return;
                }
                if sibling[node as usize] != NONE {
                    node = sibling[node as usize];
                    break;
                }
                node = self.blocks[parent as usize].index() as u32;
            }
        }
    }

    /// Finds every definition and use; without `coalesces`, only the
    /// definitions of captured cells, all the classes there will be.
    fn build_def_use(&mut self, coalesces: bool) {
        self.order_blocks();
        let function = &*self.function;
        self.locals = Locals::new(function);
        let locals = &mut self.locals;
        let mut facts = Facts::default();
        let mut rewritten = Vec::new();
        // A later definition of a local takes the place of an earlier one.
        let mut define = |locals: &mut Locals, local: &RcLocal, point: Point| {
            let number = locals.number(local);
            let previous = std::mem::replace(&mut locals[number].definition, point);
            if previous != Point::NOWHERE && !previous.is_param()
                && (point.is_param() || point.order() != previous.order())
            {
                rewritten.push((number, previous.order()));
            }
            number
        };
        assert!(!function.edges_to_block(function.entry().unwrap()).any(|(_, edge)| !edge.arguments.is_empty()));
        for (index, local) in self.upvalues_in.iter()
            .chain(self.upvalue_to_group.iter().flat_map(|(upvalue, group)| [upvalue, group]))
            .chain(function.parameters.iter())
            .enumerate()
        {
            let number = locals.number(local);
            if locals[number].definition == Point::NOWHERE {
                locals[number].definition = Point::param(0, index);
            }
        }
        for local in &self.upvalues_in {
            let number = locals.number(local);
            locals[number].incoming = true;
        }
        for local in &function.parameters {
            let number = locals.number(local);
            locals[number].parameter = true;
        }
        for (local, group) in &self.upvalue_to_group {
            let number = locals.number(local);
            locals[number].cell = true;
            locals[number].unstable = self.unstable_cells.contains(group);
        }
        for (order, &node) in self.blocks.iter().enumerate() {
            let order = order as u32;
            if let Some((_, edge)) = function.edges_to_block(node).next() {
                for (index, (param, _)) in edge.arguments.iter().enumerate() {
                    let number = define(locals, param, Point::param(order, index));
                    let value = &mut locals[number].value;
                    if *value == NONE { *value = ALONE; }
                }
            }
            let mut copying = false;
            for (index, statement) in function.block(node).unwrap().iter().enumerate() {
                let mut writes_local = false;
                statement.visit_local_writes(&mut |local| {
                    writes_local = true;
                    if coalesces || locals.find(local).is_some() {
                        define(locals, local, Point::statement(order, index));
                    }
                    true
                });
                if !coalesces {
                    continue;
                }
                // Reads of a statement come before its writes; a closure's
                // by-value captures alone stay live past its statement's.
                if function.may_hold_closures {
                    visit_value_captures(statement, &mut |local| {
                        let number = locals.number(local);
                        if writes_local {
                            self.value_captures.insert((number, order, index as u32));
                        }
                        self.copy_captures.entry(number).or_default().push((node, index));
                    });
                }
                statement.visit_local_reads(&mut |local| {
                    locals.read(local, order, index);
                    true
                });
                if let ast::Statement::Assign(assign) = statement {
                    for (_, left, right) in local_copies(assign) {
                        copying = true;
                        let [left, right] = [left, right].map(|local| locals.find(local).unwrap());
                        self.values.record(locals, left, right);
                    }
                } else if statement.as_empty().is_some() {
                    copying = true;
                }
            }
            if copying {
                if self.copying.is_empty() {
                    self.copying.resize(self.blocks.len(), false);
                }
                self.copying[order as usize] = true;
            }
        }
        if !coalesces {
            return;
        }
        // Liveness flows from no unreachable block to a reachable one, but
        // their reads count as reads.
        if self.blocks.len() != function.graph().node_count() {
            let unreachable = function.blocks().filter(|(node, _)| self.order[node.index()] == NONE);
            for statement in unreachable.flat_map(|(_, block)| block.iter()) {
                statement.visit_local_writes(&mut |local| { locals.number(local); true });
                statement.visit_local_reads(&mut |local| {
                    let number = locals.number(local);
                    locals[number].reads += 1;
                    true
                });
            }
        }
        if self.terminal_block.is_none() {
            facts.rewritten = rewritten;
            facts.predecessors = self.blocks.iter().enumerate().map(|(order, &node)| {
                for (predecessor, edge) in function.edges_to_block(node) {
                    facts.params.extend(edge.arguments.iter().map(|(param, _)| (locals.number(param), order as u32)));
                    let predecessor = self.order[predecessor.index()];
                    if predecessor != NONE {
                        for (_, argument) in &edge.arguments {
                            argument.visit_local_reads(&mut |local| {
                                facts.arguments.push((locals.number(local), predecessor));
                                true
                            });
                        }
                    }
                }
                function.predecessor_blocks(node).map(|node| self.order[node.index()]).filter(|&place| place != NONE).collect()
            }).collect();
            facts.written = locals.infos.iter()
                .map(|info| if info.definition == Point::NOWHERE || info.definition.is_param() { NONE } else { info.definition.order() })
                .collect();
            self.liveness = Liveness::new(Uses::new(locals.infos.len(), &locals.reads), facts);
        }
        if ast::telemetry::enabled() {
            let mut blocks = vec![0u32; locals.infos.len()];
            locals.reads.iter().for_each(|&(local, ..)| blocks[local as usize] += 1);
            ast::telemetry::count("destruct_last_use_locals", blocks.iter().filter(|&&count| count != 0).count() as u64);
            ast::telemetry::count("destruct_last_use_block_entries", locals.reads.len() as u64);
            ast::telemetry::count("destruct_last_use_single_block_locals", blocks.iter().filter(|&&count| count == 1).count() as u64);
        }
    }

    fn definition(&self, local: Id) -> Point {
        let definition = self.locals[local].definition;
        assert!(definition != Point::NOWHERE, "no entry found for key");
        definition
    }

    // returns true if a is defined before b in the pre-order dominator tree
    fn check_pre_dom_order(&self, a: Id, b: Id) -> bool {
        self.definition(a) < self.definition(b)
    }

    // Transport classes are joined in node order, then incoming-edge
    // order. Only argument lists change, never the graph topology here.
    fn coalesce_params(&mut self) {
        let graph = self.function.graph();
        if graph.edge_weights().all(|edge| edge.arguments.is_empty()) {
            return;
        }
        let edges = graph.node_indices()
            .flat_map(|node| graph.edges_directed(node, Direction::Incoming))
            .filter(|edge| !edge.weight().arguments.is_empty())
            .map(|edge| edge.id())
            .collect::<Vec<_>>();
        for edge in edges {
            let args = std::mem::take(&mut self.function.graph_mut().edge_weight_mut(edge).unwrap().arguments);
            for (param, arg) in args {
                let arg = self.locals.number(&arg.into_local().unwrap());
                let param = self.locals.number(&param);
                let class = self.class_of(param);
                // A cell's transport already sits in the cell's class; the
                // parameter is one of its versions and joins it whole.
                let cell = self.locals[arg].class;
                if cell != NONE {
                    if cell != class {
                        self.merge_congruence_classes(cell, class);
                    }
                    continue;
                }
                let point = self.definition(arg);
                self.classes[class as usize].insert(point, arg, &self.locals.names);
                self.locals[arg].class = class;
            }
        }
    }

    /// The class of `local`, made when it has none.
    fn class_of(&mut self, local: Id) -> u32 {
        if self.locals[local].class == NONE {
            let mut members = Vec::with_capacity(4);
            members.push((self.definition(local), local));
            self.locals[local].class = self.classes.len() as u32;
            self.classes.push(CongruenceClass { members, ..Default::default() });
        }
        self.locals[local].class
    }

    fn bindings_compatible(&self, a: u32, b: u32) -> bool {
        self.class(a).bindings(&self.locals.names).compatible(self.class(b).bindings(&self.locals.names))
    }

    /// `value = child` on one path of a loop body, `value` captured: `for`
    /// declares its variables anew, so none is a variable declared elsewhere.
    fn would_make_loop_result_a_cell(&mut self, left: Id, right: Id) -> bool {
        if self.group(left) == self.group(right) {
            return false;
        }
        let classes = [self.class_of(left), self.class_of(right)];
        let holds_cell = classes.map(|class| self.class(class).holds_cell);
        holds_cell[0] != holds_cell[1] && self.class(classes[usize::from(holds_cell[0])]).locals().any(|local| {
            let definition = self.locals[local].definition;
            definition != Point::NOWHERE && {
                let node = self.blocks[definition.order() as usize];
                self.is_for_next(node) && self.function.block(node).unwrap().last().unwrap()
                    .values_written().contains(&self.locals.name(local))
            }
        })
    }

    /// The places in `blocks` of the body of the `for` that gives `local`.
    fn body_of_result(&self, local: Id) -> Option<std::ops::Range<u32>> {
        let definition = self.locals[local].definition;
        if definition == Point::NOWHERE || self.terminal_block.is_some() {
            return None;
        }
        let node = self.blocks[definition.order() as usize];
        if !self.is_for_next(node)
            || !self.function.block(node).unwrap().last().unwrap().values_written().contains(&self.locals.name(local))
        {
            return None;
        }
        let body = self.function.edges(node).find(|edge| edge.weight().branch_type == BranchType::Then)?.target();
        let first = self.order[body.index()];
        (self.function.predecessor_blocks(body).count() == 1).then(|| first..self.subtree_end[first as usize])
    }

    /// `frames, frame = frame, frames` in `for _, frame in frames`, or `value =
    /// child` on the way out: `for` declares its variables anew, so one is no
    /// variable that a value from outside the body goes into.
    fn takes_loop_result_out(&self, left: Id, right: Id) -> bool {
        self.group(left) != self.group(right)
            && [(left, right), (right, left)].into_iter().any(|(result, other)| {
                self.body_of_result(result).is_some_and(|body| {
                    let outside = |local: Id| {
                        let definition = self.locals[local].definition;
                        definition != Point::NOWHERE && !body.contains(&definition.order())
                    };
                    match self.locals[other].class {
                        NONE => outside(other),
                        class => self.class(class).locals().any(outside),
                    }
                })
            })
    }

    fn is_for_next(&self, node: NodeIndex) -> bool {
        self.function
            .block(node)
            .unwrap()
            .last()
            .map(|s| {
                matches!(
                    s,
                    ast::Statement::GenericForNext(_) | ast::Statement::NumForNext(_)
                )
            })
            .unwrap_or(false)
    }

    /// Return true only for a redundant transport. The read counts stay
    /// unchanged until all decisions for this parallel assignment are made.
    fn redundant_copy(&mut self, left: Id, right: Id, same_register_only: bool) -> bool {
        let (dest, source) = (&self.locals[left], &self.locals[right]);
        debug_assert!(!(dest.parameter && source.incoming) || source.parameter && dest.incoming);
        if dest.cell || source.cell {
            return self.coalesce_unwritten_cell_copy(left, right);
        }
        if same_register_only {
            if !self.group(left).is_some_and(|group| self.group(right) == Some(group)) {
                return false;
            }
        } else if self.locals.name(left).0.lock().4.assigned {
            return false;
        }
        !self.would_make_loop_result_a_cell(left, right)
            && !(self.function.loops_apart && self.takes_loop_result_out(left, right))
            && (self.try_coalesce_copy_by_value(left, right) || self.try_coalesce_copy_by_sharing(left, right))
    }

    /// Whether a copy between a variable closures share and a value of no cell
    /// may make them one: the value then lives in the cell from where it is
    /// made, and a closure that runs before the copy (`v = t` after
    /// `t = {}; t[2] = f()`, where `f` reads `v`) would see it early, half
    /// made. Statements of the copy's block that run code and fill the value
    /// may not stand between.
    fn cell_copy_in_place(&mut self, node: NodeIndex, stat_index: usize, left: Id, right: Id) -> bool {
        let classes = [self.class_of(left), self.class_of(right)];
        let cells = classes.map(|class| self.class(class).holds_cell);
        if cells[0] == cells[1] {
            return true;
        }
        let plain = classes[usize::from(cells[0])];
        let order = self.order[node.index()];
        let block = self.function.block(node).unwrap();
        self.class(plain).locals().all(|local| {
            let definition = self.locals[local].definition;
            let name = self.locals.name(local);
            let fills = |statement: &ast::Statement| statement.has_side_effects()
                && (statement.values_read().contains(&name) || statement.values_written().contains(&name));
            definition == Point::NOWHERE
                || definition.0 & Point::STATEMENT == 0
                || definition.0 >> 32 != u64::from(order)
                || {
                    let at = (definition.0 & (Point::STATEMENT - 1)) as usize;
                    !block.0.get(at + 1..stat_index).is_some_and(|between| between.iter().any(fills))
                }
        })
    }

    fn coalesce_copies_for_block(&mut self, node: NodeIndex, same_register_only: bool, copies: &mut Vec<(usize, Id, Id)>) {
        for stat_index in 0..self.function.block(node).unwrap().len() {
            let ast::Statement::Assign(assign) = &self.function.block(node).unwrap()[stat_index] else { continue };
            copies.clear();
            copies.extend(local_copies(assign).map(|(i, left, right)| {
                let number = |local| self.locals.find(local).unwrap();
                (i, number(left), number(right))
            }));
            copies.retain(|&(_, left, right)| {
                self.cell_copy_in_place(node, stat_index, left, right) && self.redundant_copy(left, right, same_register_only)
            });
            if copies.is_empty() { continue; }
            let block = self.function.block_mut(node).unwrap();
            let assign = block[stat_index].as_assign_mut().unwrap();
            for &(_, _, right) in copies.iter() {
                self.locals[right].reads -= 1;
            }
            remove_positions(&mut assign.left, copies);
            remove_positions(&mut assign.right, copies);
            if assign.left.is_empty() {
                block[stat_index] = ast::Empty {}.into();
            }
        }
        self.function.block_mut(node).unwrap().retain(|s| s.as_empty().is_none());
    }

    /// Greedy copy coalescing; every merge is still checked for interference,
    /// so the order changes only which copies survive, never correctness.
    ///
    /// With register groups, the first sweep merges only copies between
    /// versions of one bytecode register: the transports of that register's
    /// phi web. A copy between two registers (`last = now`) then stays an
    /// assignment instead of pulling the whole web into `now`, which would
    /// leave compensating copies on every other path and loop edge, and a
    /// reassigned source variable keeps one name (`x = min ... x = max`).
    fn coalesce_copies(&mut self) {
        if self.copying.is_empty() {
            // Assignments to a variable may still join what they replace.
            self.coalesce_assignments();
            return;
        }
        let graph = self.function.graph();
        let nodes = Dfs::new(graph, self.function.entry().unwrap()).iter(graph)
            .filter(|node| self.copying[self.order[node.index()] as usize])
            .collect::<Vec<_>>();
        let sweeps: &[bool] = if self.register_groups.is_some() { &[true, false] } else { &[false] };
        let mut copies = Vec::new();
        for &same_register_only in sweeps {
            for &node in &nodes {
                if self.undesirable_blocks.contains(&node) {
                    self.coalesce_copies_for_block(node, same_register_only, &mut copies);
                }
            }

            for &node in &nodes {
                self.coalesce_copies_for_block(node, same_register_only, &mut copies);
            }
            if same_register_only && !self.function.inlined_elsewhere {
                self.coalesce_parameters();
            }
            if same_register_only {
                self.coalesce_assignments();
            }
        }
    }

    /// Joins what is assigned to a variable to the values it replaces.
    fn coalesce_assignments(&mut self) {
        let Some(groups) = self.register_groups else { return };
        let mut representatives = FxHashMap::default();
        let defined = |this: &Self, local: &RcLocal| this.locals.find(local)
            .filter(|&local| this.locals[local].definition != Point::NOWHERE);
        let mut pairs = Vec::new();
        for (version, before) in &groups.assignments {
            let Some(version) = defined(self, version) else { continue };
            // A value no statement defines any more still names the variable.
            let before = match defined(self, before) {
                Some(before) => before,
                None => *representatives.entry(before.stable_id()).or_insert(version),
            };
            if version != before { pairs.push((self.locals[version].definition, version, before)); }
        }
        pairs.sort_unstable();
        for (_, version, before) in pairs {
            let (info, whole) = (&self.locals[version], &self.locals[before]);
            if !(info.cell || info.incoming || whole.cell || whole.incoming) {
                self.try_coalesce_copy_by_value(before, version);
            }
        }
    }

    /// Luau never reuses the register of a parameter: every value it holds is
    /// the parameter's, assigned anew.
    fn coalesce_parameters(&mut self) {
        let mut parameters = FxHashMap::default();
        for parameter in &self.function.parameters {
            if let Some(number) = self.locals.find(parameter)
                && let Some(group) = self.register_group(parameter)
            {
                parameters.insert(group, number);
            }
        }
        if parameters.is_empty() { return; }
        let mut versions = (0..self.locals.names.len() as Id)
            .filter(|&local| self.locals[local].definition != Point::NOWHERE && !self.locals[local].parameter)
            .filter_map(|local| Some((self.locals[local].definition, local, *parameters.get(&self.group(local)?)?)))
            .collect::<Vec<_>>();
        versions.sort_unstable();
        for (_, version, parameter) in versions {
            let (info, whole) = (&self.locals[version], &self.locals[parameter]);
            if info.cell || info.incoming || whole.cell || whole.incoming
                || !self.locals.name(version).source_bindings_compatible(self.locals.name(parameter))
            {
                continue;
            }
            self.try_coalesce_copy_by_value(parameter, version);
        }
    }

    /// A dead self-update `v = v + 1` (no statement reads its result and no
    /// phi rescues it, e.g. the last increment on one branch) is otherwise a
    /// singleton class and prints as `local _ = v + 1`, hiding the source
    /// `v += 1` (C13 self-update). When its value reads exactly one version of
    /// its own bytecode register, join that version's class if the ordinary
    /// interference and binding checks allow. The same-register read keeps
    /// every other `local _ =` (a discarded field read, call or unrelated
    /// closure reusing the register) out of reach.
    fn coalesce_dead_self_updates(&mut self) {
        if self.register_groups.is_none() {
            return;
        }
        let mut self_updates = Vec::new();
        for (_, block) in self.function.blocks() {
            for statement in block.iter() {
                let ast::Statement::Assign(assign) = statement else { continue };
                if assign.parallel || assign.left.len() != 1 {
                    continue;
                }
                let Some(dst) = assign.left[0].as_local() else { continue };
                let number = self.locals.find(dst).unwrap();
                let info = &self.locals[number];
                if info.last_read != NONE || info.incoming || info.cell {
                    continue;
                }
                let Some(group) = self.register_group(dst) else { continue };
                // One version of the register, possibly read twice (`v + v`);
                // two distinct versions are ambiguous.
                let mut operand: Option<&RcLocal> = None;
                let single = statement.visit_local_reads(&mut |read| {
                    if self.register_group(read) != Some(group) {
                        return true;
                    }
                    match operand {
                        Some(seen) => seen == read,
                        None => {
                            operand = Some(read);
                            true
                        }
                    }
                });
                if let Some(operand) = operand.filter(|_| single) {
                    self_updates.push((number, self.locals.find(operand).unwrap()));
                }
            }
        }
        self.sort_by_definition(&mut self_updates);
        for (dst, operand) in self_updates {
            if !self.locals.name(dst).source_bindings_compatible(self.locals.name(operand)) {
                continue;
            }
            let dead_class = self.class_of(dst);
            let live_class = self.class_of(operand);
            // A class holding a cell (its own versions, or a copy of it
            // `coalesce_unwritten_cell_copy` joined) is the captured variable:
            // the dead write would become a store closures observe
            // (`local y = x; y += 1` must not print as `x += 1`).
            if dead_class == live_class
                || self.class(dead_class).members.len() != 1
                || !self.bindings_compatible(live_class, dead_class)
                || self.class(live_class).locals().any(|version| self.locals[version].cell)
            {
                continue;
            }
            if !self.check_interfere(live_class, dead_class) {
                self.merge_congruence_classes(live_class, dead_class);
            }
        }
    }

    fn sort_by_definition(&self, updates: &mut [(Id, Id)]) {
        updates.sort_by_key(|&(dst, _)| Some(self.locals[dst].definition).filter(|&definition| definition != Point::NOWHERE));
    }

    /// `v2 = v + 1` where the source updated one variable in place: the new
    /// value reuses the operand's register and the operand is not read after
    /// it (interference), so both versions can share one local and print as
    /// `v += 1`. Standard copy-free coalescing, kept to simple update shapes
    /// (`v op k`, `v or e`, `math.f(v, ...)`), to a result read at least twice
    /// from an operand that is a parameter or read elsewhere too (a temporary
    /// stays for `inline_temps` to fold), and away from every captured value.
    fn coalesce_live_self_updates(&mut self) {
        if !self.live_self_updates || self.register_groups.is_none() {
            return;
        }
        let mut self_updates = Vec::new();
        for (_, block) in self.function.blocks() {
            for statement in block.iter() {
                let ast::Statement::Assign(assign) = statement else { continue };
                if assign.parallel || assign.left.len() != 1 || assign.right.len() != 1 {
                    continue;
                }
                let Some(dst) = assign.left[0].as_local() else { continue };
                let Some(operand) = update_operand(&assign.right[0]) else { continue };
                let [dst_number, operand_number] = [dst, operand].map(|local| self.locals.find(local).unwrap());
                let (dst_info, operand_info) = (&self.locals[dst_number], &self.locals[operand_number]);
                // A value read once, or an operand only this update reads, is a
                // temporary `inline_temps` folds (`f(p - 1)`, `local v = g() or d`).
                if dst_info.last_read == NONE || dst_info.incoming || dst_info.cell
                    || operand_info.incoming || operand_info.cell
                    || dst_info.reads < 2
                    || !operand_info.parameter && operand_info.reads < 2
                {
                    continue;
                }
                let Some(group) = self.register_group(operand) else { continue };
                // The result lands in the operand's register itself, or in a
                // temporary that a copy coalesced with a version there
                // (`MOVE R0 R2` after a call into R2).
                let same_register = self.register_group(dst) == Some(group)
                    || dst_info.class != NONE
                        && self.class(dst_info.class).locals().any(|version| self.group(version) == Some(group));
                // The operand is the one version of the register the update reads.
                if same_register
                    && statement.visit_local_reads(&mut |read| read == operand || self.register_group(read) != Some(group))
                {
                    self_updates.push((dst_number, operand_number));
                }
            }
        }
        self.sort_by_definition(&mut self_updates);
        for (dst, operand) in self_updates {
            if !self.locals.name(dst).source_bindings_compatible(self.locals.name(operand)) {
                continue;
            }
            let update_class = self.class_of(dst);
            let operand_class = self.class_of(operand);
            if update_class == operand_class
                || !self.bindings_compatible(operand_class, update_class)
                || share_definition_point(self.class(update_class), self.class(operand_class))
                || self.class(operand_class).locals().chain(self.class(update_class).locals())
                    .any(|version| self.locals[version].cell || self.locals[version].incoming)
            {
                continue;
            }
            if !self.check_interfere(operand_class, update_class) {
                self.merge_congruence_classes(operand_class, update_class);
            }
        }
    }

    fn try_coalesce_copy_by_value(&mut self, left: Id, right: Id) -> bool {
        if !self.locals.name(left).source_bindings_compatible(self.locals.name(right)) { return false; }
        let left_class = self.class_of(left);
        let right_class = self.class_of(right);
        let singles = self.class(left_class).members.len() == 1 && self.class(right_class).members.len() == 1;

        // Exact equivalent of the former pairwise cross-product, including
        // internally conflicting mandatory classes. Never accept a same-class
        // copy before checking these constraints. Cache invalidates on every
        // membership change; source metadata stays immutable during coalescing.
        // Two locals alone are the pair just compared.
        if !singles && !self.bindings_compatible(left_class, right_class) {
            return false;
        }

        // Congruence classes form a partition: two live classes share members
        // exactly when they are one.
        if left_class == right_class {
            true
        } else if share_definition_point(self.class(left_class), self.class(right_class)) {
            // Two values one statement defines (`local a, b, c = f()`) are
            // alive together from that point; the dominance-order test never
            // compares them, and one class could not even hold both.
            false
        } else if self.holds_entry_value(left_class) && self.holds_entry_value(right_class) {
            // Parameters and incoming upvalues are all defined at once, at
            // entry, each in a slot of its own: two of them never share a
            // local (`function(p, p)` would name the last one twice), however
            // the walk orders their positions.
            false
        } else if singles {
            if self.check_interfere_single(left_class, right_class) {
                false
            } else {
                self.merge_congruence_classes(left_class, right_class);
                true
            }
        } else if !self.check_interfere(left_class, right_class) {
            // The definition points are disjoint. Their sorted union (and
            // therefore the emitted representative) is independent of which
            // storage survives. Reassign only the smaller class's locals.
            let left = self.class(left_class);
            let right = self.class(right_class);
            if !left.holds_cell && !right.holds_cell && left.members.len() < right.members.len() {
                self.merge_congruence_classes(right_class, left_class);
            } else {
                self.merge_congruence_classes(left_class, right_class);
            }
            true
        } else {
            false
        }
    }

    // Process the copy local_a = local_b (destination first).
    fn try_coalesce_copy_by_sharing(&mut self, local_a: Id, local_b: Id) -> bool {
        if !self.locals.name(local_a).source_bindings_compatible(self.locals.name(local_b)) { return false; }
        let class_x = self.class_of(local_a);
        let class_y = self.class_of(local_b);

        let value = self.value_class(local_a);
        let mut members = self.values.members(value);
        while let Some(local_c) = members.next(&self.values) {
            if local_c == local_b
                || local_c == local_a
                || !self.check_pre_dom_order(local_c, local_a)
                || !self.intersect(local_a, local_c)
            {
                continue;
            }

            let class_z = self.class_of(local_c);
            if class_x == class_z && class_x != class_y {
                return true;
            }
            if class_y != class_x
                && class_y != class_z
                && class_x != class_z
                && self.try_coalesce_copy_by_value(local_a, local_c)
            {
                return true;
            }
        }

        false
    }

    /// Whether `class` holds a parameter or an incoming upvalue. Entry
    /// definitions hold the smallest positions (dominator order 0, before
    /// any statement), so only the front of the ordered members is read.
    fn holds_entry_value(&self, class: u32) -> bool {
        self.class(class).members.iter()
            .take_while(|(point, _)| *point < Point::statement(0, 0))
            .any(|&(_, local)| self.locals[local].incoming || self.locals[local].parameter)
    }

    fn check_interfere_single(&mut self, red: u32, blue: u32) -> bool {
        if self.breaks_copy_capture(red, blue) {
            return true;
        }
        let mut local_a = self.class(red).members[0].1;
        let mut local_b = self.class(blue).members[0].1;

        // we want a to dominate b
        if self.check_pre_dom_order(local_a, local_b) {
            std::mem::swap(&mut local_a, &mut local_b);
        }
        if self.intersect(local_a, local_b)
            // TODO: replace clone with get_many_mut
            && !self.same_value(local_a, local_b)
        {
            true
        } else {
            self.locals[local_a].equal_ancestor_in = local_b;
            false
        }
    }

    fn intersect(&self, local_a: Id, local_b: Id) -> bool {
        assert!(local_a != local_b);
        assert!(!self.dominates(local_a, local_b));

        let point = self.definition(local_a);
        let block = point.order();
        let terminal = self.terminal_block.is_some();
        // the block of `local_a`'s definition is `local_b`'s too, or
        // `local_b` is live into it or out of it
        if !terminal && self.liveness.live_out(block, local_b) {
            true
        } else if block != self.definition(local_b).order()
            && !terminal && !self.liveness.live_in(block, local_b)
        {
            false
        } else if let Some(last_use) = self.last_use(block, local_b) {
            let last_use_point = Point::statement(block, last_use as usize);
            last_use_point > point
                || last_use_point == point
                    && self.value_captures.contains(&(local_b, block, last_use))
        } else {
            false
        }
    }

    /// The last statement of `block` reading `local`.
    fn last_use(&self, block: u32, local: Id) -> Option<u32> {
        if self.terminal_block.is_some() {
            return self.locals.reads.get(self.locals[local].last_read as usize).map(|read| read.2);
        }
        self.liveness.last_use(block, local)
    }

    // returns true if a dominates b
    fn dominates(&self, local_a: Id, local_b: Id) -> bool {
        let (a, b) = (self.definition(local_a), self.definition(local_b));
        if a.order() == b.order() {
            a < b
        } else {
            a.order() <= b.order() && b.order() < self.subtree_end[a.order() as usize]
        }
    }

    /// Whether joining `red` and `blue` gives a local a closure copies
    /// another value later on the way out of the copy. Luau copies only a
    /// variable nothing assigns again; printed with that write, the closure
    /// would capture a cell and see it (`local final = cframe`, then `final
    /// = cframe * offset`, joined to the copied `cframe`). A write in a loop
    /// around the copy is the next iteration's, which the copy's own
    /// snapshot local shows (`materialize_value_captures`).
    fn breaks_copy_capture(&mut self, red: u32, blue: u32) -> bool {
        if self.copy_captures.is_empty() {
            return false;
        }
        let has_copy = |class: u32| self.class(class).locals().any(|local| self.copy_captures.contains_key(&local));
        if !has_copy(red) && !has_copy(blue) {
            return false;
        }
        // A block parameter writes nothing: each edge's transport, a member
        // too, writes its value, so neither it nor a copy of it is checked.
        let merged_params = self.class(red).locals().chain(self.class(blue).locals())
            .filter(|&member| self.locals[member].definition.is_param())
            .filter_map(|member| self.copy_value(member))
            .collect::<FxHashSet<_>>();
        // Reachability is memoized as we go, but the member rows stay fixed.
        for (copied, other) in [(red, blue), (blue, red)] {
            for i in 0..self.class(copied).members.len() {
                let local = self.class(copied).members[i].1;
                if !self.copy_captures.contains_key(&local) {
                    continue;
                }
                let value = self.copy_value(local);
                for j in 0..self.class(other).members.len() {
                    let member = self.class(other).members[j].1;
                    let member_value = self.copy_value(member);
                    if member_value.is_some_and(|v| Some(v) == value || merged_params.contains(&v)) {
                        continue;
                    }
                    if self.defined_after_copy(member, local) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The value `local` holds, seen through trivial block parameters: its
    /// value class, or past those the local alone in one.
    fn copy_value(&self, local: Id) -> Option<u64> {
        let mut value = match self.locals[local].value {
            NONE => return None,
            ALONE => 1 << 32 | u64::from(local),
            class => u64::from(class),
        };
        while let Some(&next) = self.value_alias.get(&value) {
            value = next;
        }
        Some(value)
    }

    /// A block parameter every edge fills with one value or itself (a loop's
    /// own version of a register it leaves alone, `φ(x, φ)`) holds that
    /// value. Without this, a copied parameter could not join its loop
    /// version ([`Self::breaks_copy_capture`]) and would print as a copy.
    fn alias_trivial_param_values(&mut self) {
        let blocks = self.function.graph().node_indices().collect_vec();
        let value = |destructor: &Self, local: &RcLocal| {
            let local = destructor.locals.find(local)?;
            (!destructor.locals[local].unstable).then(|| destructor.copy_value(local)).flatten()
        };
        loop {
            let mut changed = false;
            for &node in &blocks {
                let mut incoming = FxHashMap::<RcLocal, Vec<Option<RcLocal>>>::default();
                for (_, edge) in self.function.edges_to_block(node) {
                    for (param, argument) in &edge.arguments {
                        incoming.entry(param.clone()).or_default().push(argument.as_local().cloned());
                    }
                }
                for (param, arguments) in incoming {
                    let Some(own) = value(self, &param) else { continue };
                    let mut only = None;
                    let trivial = arguments.iter().all(|argument| {
                        match argument.as_ref().and_then(|argument| value(self, argument)) {
                            Some(found) if found == own => true,
                            Some(found) if only.is_none_or(|only| only == found) => { only = Some(found); true }
                            _ => false,
                        }
                    });
                    if trivial && let Some(only) = only {
                        self.value_alias.insert(own, only);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn reachable_from(&mut self, node: NodeIndex) -> &FxHashSet<NodeIndex> {
        if !self.reach.contains_key(&node) {
            let mut reach = FxHashSet::default();
            let mut stack = self.function.successor_blocks(node).collect_vec();
            while let Some(next) = stack.pop() {
                if reach.insert(next) {
                    stack.extend(self.function.successor_blocks(next));
                }
            }
            self.reach.insert(node, reach);
        }
        &self.reach[&node]
    }

    /// Whether `member` is defined after a closure copies `copied`, outside
    /// any loop around both: later in the copying statement's block (the
    /// statement itself included, as its closure reads what it wrote), or in
    /// a block reachable from it that cannot reach it back.
    fn defined_after_copy(&mut self, member: Id, copied: Id) -> bool {
        let point = self.locals[member].definition;
        if point == Point::NOWHERE {
            return true;
        }
        let block = self.blocks[point.order() as usize];
        for i in 0..self.copy_captures[&copied].len() {
            let (node, statement) = self.copy_captures[&copied][i];
            let later = if node == block {
                point >= Point::statement(point.order(), statement)
            } else {
                self.reachable_from(node).contains(&block)
            };
            if later && !self.reachable_from(block).contains(&node) {
                return true;
            }
        }
        false
    }

    fn check_interfere(&mut self, red: u32, blue: u32) -> bool {
        if self.breaks_copy_capture(red, blue) {
            return true;
        }
        // The walk changes the state of locals only, never the classes.
        let classes = [red, blue].map(|class| std::mem::take(&mut self.classes[class as usize]));
        let interfere = self.classes_interfere(&classes);
        for (class, members) in [red, blue].into_iter().zip(classes) {
            self.classes[class as usize] = members;
        }
        interfere
    }

    fn classes_interfere(&mut self, classes: &[CongruenceClass; 2]) -> bool {
        let [red, blue] = classes;
        // The walk below compares each member with the nearest member that
        // dominates it only, which is sound for classes whose members do
        // not interfere and sit at their real definition points. A cell's
        // class is joined without an interference walk (every version of a
        // captured variable is one storage), with its root and captured
        // parameters at artificial entry positions: a live member can hide
        // behind a nearer one there (a captured parameter live across the
        // candidate behind the cell's dead root). Every dominating pair is
        // compared instead.
        if red.holds_cell || blue.holds_cell {
            ast::telemetry::count("destruct_pairwise_cell_checks", 1);
            for x in red.locals() {
                for y in blue.locals() {
                    let (early, late) = if self.check_pre_dom_order(x, y) { (x, y) } else { (y, x) };
                    if !self.dominates(early, late) {
                        continue;
                    }
                    if self.intersect(late, early) && !self.same_value(late, early) {
                        return true;
                    }
                }
            }
            return false;
        }
        for class in classes {
            self.equal_ancestor_out.remove(&class.members.first().unwrap().1);
        }
        // Members of both classes in dominator preorder, each compared with
        // the nearest member that dominates it (the top of `interference_stack`).
        //
        // Out-state made during this walk sits only on members some member
        // of the smaller class dominates. So with none at the start, a member
        // of the larger class met while no smaller-class member is on the
        // stack is compared with its own class through absent out-state:
        // nothing found, nothing changed. Those runs are skipped; a
        // smaller-class member then takes the deepest larger-class member
        // dominating it as its comparand, as the full walk would. A class
        // grown one version or one small web at a time (a long `if` chain's
        // phi web) is thus walked in its dominator depth, not its size.
        #[cfg(test)]
        let skips = !copy_sharing_regressions::FULL_WALK.get();
        #[cfg(not(test))]
        let skips = true;
        let small = (skips && self.equal_ancestor_out.is_empty() && !self.subtree_end.is_empty())
            .then(|| usize::from(red.members.len() > blue.members.len()));
        // Per class, the members still to come.
        let mut members = [&red.members[..], &blue.members[..]];
        let mut counts = [0usize; 2];
        // An earlier comparison may have stopped at its first conflict.
        self.interference_stack.clear();
        let mut visits = 0u64;
        loop {
            if let Some(small) = small
                && counts[small] == 0
                && let Some(&(next, _)) = members[small].first()
                && members[1 - small].first().is_some_and(|&(point, _)| point < next)
            {
                let skipped = members[1 - small].partition_point(|member| member.0 < next);
                members[1 - small] = &members[1 - small][skipped..];
            }
            visits += 1;
            let side = match (members[0].first(), members[1].first()) {
                (Some(&(_, red)), Some(&(_, blue))) => usize::from(!self.check_pre_dom_order(red, blue)),
                (Some(_), None) => 0,
                _ => 1,
            };
            let (&(_, curr), rest) = members[side].split_first().unwrap();
            members[side] = rest;

            while let Some(&(top, top_side)) = self.interference_stack.last()
                && !self.dominates(top, curr)
            {
                self.interference_stack.pop();
                counts[top_side] -= 1;
            }
            if small == Some(side)
                && let Some(ancestor) = self.deepest_dominating(&classes[1 - side], curr)
                && self.interference_stack.last().is_none_or(|&(top, _)| self.check_pre_dom_order(top, ancestor))
            {
                self.interference_stack.push((ancestor, 1 - side));
                counts[1 - side] += 1;
            }

            if let Some(&(top, top_side)) = self.interference_stack.last()
                && self.interference(curr, top, side == top_side)
            {
                ast::telemetry::count("destruct_interference_visits", visits);
                return true;
            }

            self.interference_stack.push((curr, side));
            counts[side] += 1;

            let more = members.map(|members| !members.is_empty());
            if (more[0] && counts[1] > 0) || (more[1] && counts[0] > 0) || (more[0] && more[1]) {
                continue;
            }
            // A skipped larger-class member may still dominate `curr`.
            if let Some(small) = small
                && more[small]
                && self.deepest_dominating(&classes[1 - small], curr).is_some()
            {
                continue;
            }
            break;
        }

        ast::telemetry::count("destruct_interference_visits", visits);
        false
    }

    /// The member of `class` deepest in the dominator tree that dominates
    /// `local`: earlier in its block, else in the nearest dominating block
    /// holding one.
    fn deepest_dominating(&self, class: &CongruenceClass, local: Id) -> Option<Id> {
        let point = self.definition(local);
        let mut order = point.order();
        // Dominating blocks come earlier in preorder.
        let mut found = class.before(point)?;
        while found.0.order() != order {
            order = self.dominator_parent[order as usize];
            if order == NONE {
                return None;
            }
            if found.0.order() > order {
                found = class.before(Point::block(order + 1))?;
            }
        }
        Some(found.1)
    }

    fn interference(&mut self, local_a: Id, local_b: Id, same_con_class: bool) -> bool {
        self.equal_ancestor_out.remove(&local_a);
        let local_b = if same_con_class {
            self.equal_ancestor_out.get(&local_b).copied()
        } else {
            Some(local_b)
        };

        let Some(local_b) = local_b else { return false };
        assert!(!self.dominates(local_a, local_b));

        let mut tmp = local_b;
        while tmp != NONE && !self.intersect(local_a, tmp) {
            tmp = self.locals[tmp].equal_ancestor_in;
        }

        if !self.same_value(local_a, local_b) {
            tmp != NONE
        } else {
            if tmp != NONE {
                self.equal_ancestor_out.insert(local_a, tmp);
            } else {
                self.equal_ancestor_out.remove(&local_a);
            }
            false
        }
    }

    fn merge_congruence_classes(&mut self, class_a: u32, class_b: u32) {
        let class_b = std::mem::take(&mut self.classes[class_b as usize]);
        ast::telemetry::count("destruct_class_merges", 1);
        ast::telemetry::count("destruct_moved_members", class_b.members.len() as u64);
        for local in class_b.locals() {
            self.locals[local].class = class_a;
        }
        self.classes[class_a as usize].extend(class_b, &self.locals.names);

        let class = self.class(class_a);
        ast::telemetry::count("destruct_ancestor_refresh_members", class.members.len() as u64);
        if ast::telemetry::enabled() {
            let bucket = match class.members.len() {
                0..=15 => "destruct_merged_class_under_16",
                16..=63 => "destruct_merged_class_16_63",
                64..=255 => "destruct_merged_class_64_255",
                _ => "destruct_merged_class_ge_256",
            };
            ast::telemetry::count(bucket, 1);
        }
        if self.equal_ancestor_out.is_empty() {
            return;
        }
        let mut out_present = 0;
        let mut updates = 0;
        // Keep inspecting the complete class: failed interference attempts
        // can leave relevant out-state on any member. Only the members with
        // out-state can change, each on its own, so visit whichever of the
        // class and the out-state is smaller: a phi web merged one version
        // at a time would otherwise rescan its whole class per merge.
        let members = if self.equal_ancestor_out.len() < class.members.len() {
            self.equal_ancestor_out.iter()
                .filter(|&(&local, _)| class.find(self.locals[local].definition).is_ok_and(|at| class.members[at].1 == local))
                .map(|(&local, &local_out)| (local, local_out))
                .collect::<Vec<_>>()
        } else {
            class.locals()
                .filter_map(|local| Some((local, *self.equal_ancestor_out.get(&local)?)))
                .collect()
        };
        for (local, local_out) in members {
            // Only omit writes that would reinstall the exact ancestor
            // already held in `in`.
            out_present += 1;
            let local_in = self.locals[local].equal_ancestor_in;
            if local_in != NONE && !self.check_pre_dom_order(local_in, local_out) { continue; }
            self.locals[local].equal_ancestor_in = local_out;
            updates += 1;
        }
        ast::telemetry::count("destruct_ancestor_out_present", out_present);
        ast::telemetry::count("destruct_ancestor_updates", updates);
    }

    fn value_class(&mut self, local: Id) -> u32 {
        let value = &mut self.locals[local].value;
        if *value == NONE { *value = ALONE; }
        *value
    }

    /// Whether two locals hold one value.
    fn same_value(&mut self, a: Id, b: Id) -> bool {
        let value = self.value_class(a);
        value == self.value_class(b) && value != ALONE
    }

    fn sort_params(&mut self) {
        for edge in self.function.graph_mut().edge_weights_mut() {
            edge.arguments.sort_by(|(p0, _), (p1, _)| p0.cmp(p1));
        }
    }

    fn lift_params(&mut self) {
        let mut scratch = Transfers::default();
        for node in self.function.graph().node_indices().collect::<Vec<_>>() {
            let incoming = || self.function.graph().edges_directed(node, Direction::Incoming);
            if incoming().all(|edge| edge.weight().arguments.is_empty()) {
                // The only way out of a block is unconditional.
                assert!(incoming().all(|edge| edge.weight().branch_type == BranchType::Unconditional
                    || self.function.edges(edge.source()).count() != 1));
            } else {
                self.lift_block_params(node, &mut scratch);
            }
        }
    }

    // Note that the phi-functions do not have a circular dependency and are ordered accordingly (we have to do this before),
    // i.e., no variable that is defined by a Phi-function is used in a 'later' phi-function.
    fn lift_block_params(&mut self, node: NodeIndex, scratch: &mut Transfers) {
        let mut param_map = FxHashMap::default();
        if let Some((_, BlockEdge { arguments, .. })) = self.function.edges_to_block(node).next() {
            for param in arguments.iter().map(|(p, _)| p) {
                let temp_param = RcLocal::default();
                temp_param.inherit_source_bindings(param);
                if let Some(group) = self.register_group(param) {
                    self.transport_groups.push((temp_param.stable_id(), group));
                }
                if let Some(group) = self.upvalue_to_group.get(param) {
                    self.upvalue_to_group
                        .insert(temp_param.clone(), group.clone());
                }
                param_map.insert(param.clone(), temp_param);
            }
        }

        if let Some(trace) = &mut self.function.provenance {
            let mut mappings = param_map.iter().collect::<Vec<_>>();
            mappings.sort_by_key(|(from, _)| from.stable_id());
            for (from, to) in mappings { trace.local_map("phi_parameter_transport", from, to); }
        }

        if !param_map.is_empty() {
            self.function.block_mut(node).unwrap().insert(
                0,
                ast::Assign {
                    node_origin: Default::default(),
                    left: param_map.keys().map(|k| k.clone().into()).collect(),
                    right: param_map.values().map(|v| v.clone().into()).collect(),
                    prefix: false,
                    parallel: true, compound: false,
                }
                .into(),
            );
        }

        let mut preds = self.function.predecessor_blocks(node).detach();
        while let Some((_, pred)) = preds.next(self.function.graph()) {
            if !scratch.visit(pred, node) {
                continue;
            }
            // Snapshot IDs in outgoing order before mutating the graph.
            // Count all outgoing edges, including the ones to other blocks.
            scratch.edges.clear();
            let mut outgoing = 0;
            let mut has_branch = false;
            for edge in self.function.edges(pred) {
                outgoing += 1;
                has_branch |= edge.weight().branch_type != BranchType::Unconditional;
                if edge.target() == node { scratch.edges.push(edge.id()); }
            }
            let is_unconditional = outgoing == 1;
            assert!(!is_unconditional || !has_branch);
            for i in 0..scratch.edges.len() {
                let edge = scratch.edges[i];
                let trace_enabled = self.function.provenance.is_some();
                let transport_origins = &mut scratch.origins;
                let mut omitted_transports = 0;
                let args = self
                    .function
                    .graph_mut()
                    .edge_weight_mut(edge)
                    .unwrap()
                    .arguments
                    .iter_mut();

                let mut parallel_assign = ast::Assign {
                    node_origin: Default::default(),
                    left: Vec::with_capacity(args.len()),
                    right: Vec::with_capacity(args.len()),
                    prefix: false,
                    parallel: true, compound: false,
                };

                for (param, arg) in args {
                    let temp_local = RcLocal::default();
                    temp_local.inherit_source_bindings(param);
                    if let Some(group) = self.register_groups.and_then(|groups| groups.get(param)) {
                        self.transport_groups.push((temp_local.stable_id(), *group));
                    }
                    if trace_enabled {
                        if transport_origins.len() < crate::provenance::RECORD_LIMIT {
                            transport_origins.push((param.stable_id(), temp_local.stable_id()));
                        } else { omitted_transports += 1; }
                        if let Some(source) = arg.as_local() {
                            if transport_origins.len() < crate::provenance::RECORD_LIMIT {
                                transport_origins.push((source.stable_id(), temp_local.stable_id()));
                            } else { omitted_transports += 1; }
                        }
                    }

                    // A cell's value carried into another version of the same
                    // register stays that variable (one source local, captured
                    // on some paths only). Carried into another register's
                    // phi (`b = a`, `a` captured) it is a copy: as a member of
                    // the cell, `b` would become `a`.
                    if let ast::RValue::Local(arg) = arg
                        && let Some(group) = self.upvalue_to_group.get(arg)
                        && self.register_groups.is_some_and(|groups| {
                            groups.get(param).is_some_and(|register| groups.get(arg) == Some(register))
                        })
                    {
                        self.upvalue_to_group
                            .insert(temp_local.clone(), group.clone());
                    }

                    if let ast::RValue::Local(arg) = arg
                        && self.unwritten_cells.is_some_and(|cells| !cells.is_empty())
                    {
                        self.transported.insert(arg.clone());
                    }
                    parallel_assign.left.push(temp_local.clone().into());
                    parallel_assign
                        .right
                        .push(std::mem::replace(arg, temp_local.into()));
                    *param = param_map[param].clone();
                }

                if let Some(trace) = &mut self.function.provenance {
                    trace.dropped_records += omitted_transports;
                    for (from, to) in transport_origins.drain(..) {
                        trace.local_map_ids("phi_edge_transport", from, to);
                    }
                }

                if !parallel_assign.left.is_empty() {
                    let mut assign_block = pred;
                    // always insert a new block if the pred is conditional
                    // this is because it generates output that makes more sense
                    /*
                    local a, b = 1, 2
                    while p do
                        local t = a
                        a = b
                        b = t
                    end
                    return a, b
                    -- if we insert into the conditional block, we get weird output
                    local v1 = 1
                    local v2 = 2
                    repeat
                        local v3 = v1
                        v1 = v2
                        v2 = v3
                    until not p
                    return v2, v1
                    */
                    // A for step's edge into a body it alone enters runs exactly
                    // when the body does: its copies open the body, as a split
                    // block between the step and its body has no source spelling.
                    if !is_unconditional && self.is_for_next(pred)
                        && self.function.graph().neighbors_directed(node, petgraph::Direction::Incoming).count() == 1
                    {
                        self.function.block_mut(node).unwrap().insert(0, parallel_assign.into());
                        continue;
                    }
                    if !is_unconditional {
                        assign_block = self.function.new_block();
                        self.split_blocks.push(assign_block);
                        if self.is_for_next(self.function.graph().edge_endpoints(edge).unwrap().0) {
                            self.undesirable_blocks.insert(assign_block);
                        }
                        let edge = self.function.graph_mut().remove_edge(edge).unwrap();
                        self.function.set_edges(
                            assign_block,
                            vec![(
                                node,
                                BlockEdge {
                                    branch_type: BranchType::Unconditional,
                                    arguments: edge.arguments,
                                },
                            )],
                        );

                        self.function.graph_mut().add_edge(
                            pred,
                            assign_block,
                            BlockEdge::new(edge.branch_type),
                        );
                        scratch.visit(assign_block, node);
                    }

                    let block = self.function.block_mut(assign_block).unwrap();
                    let (before_prep, after_prep) =
                        Self::split_edge_transfer_around_for_prep(
                            block,
                            parallel_assign,
                            &self.upvalue_to_group,
                        );
                    if let Some(before_prep) = before_prep {
                        let marker_index = block.len() - 1;
                        block.insert(marker_index, before_prep.into());
                    }
                    if let Some(after_prep) = after_prep {
                        block.push(after_prep.into());
                    }
                }
            }
        }
    }

    /// Decide where an edge transfer (lowered phi copy) belongs inside `block`.
    ///
    /// A block whose last statement is a numeric/generic `for` preparation
    /// marker (`FORNPREP`/`FORGPREP`) is a block whose real terminator is that
    /// marker: the lifter always ends the block at the prep instruction.  The
    /// values transferred along the init edge were all produced *before* the
    /// preparation in the original bytecode (either by a plain register copy
    /// or by a definition the SSA inliner folded into the edge argument), so
    /// materializing the copy before the marker restores the bytecode order
    /// instead of leaving a spurious "post-prep suffix" that no source-level
    /// `for` can express.
    ///
    /// A transfer element stays after the marker only when it reads something
    /// the marker itself defines (a value that only exists after preparation,
    /// e.g. the loop-carried counter/control phi) or writes what the marker
    /// reads, a version of the same cell included.  A cell's other copies run
    /// before it: the bytecode wrote and read the cell there, so code the
    /// preparation runs (`__iter`/`__call`, a call among the operands) sees
    /// the same values.  Splitting the parallel copy is sound because every
    /// destination is a fresh temporary that no element reads.
    ///
    /// Check whether every copy in `head` can be placed before the trailing
    /// `GenericForInit` / `NumForInit` marker of `block`, snapshotting plain
    /// (non-upvalue) local inputs of the marker when a sunk copy overwrites
    /// them. Returns `None` if any copy reads or overwrites a marker output or
    /// touches a captured cell read by the marker.
    fn for_prep_snapshot_locals(
        block: &ast::Block,
        head: &[ast::Statement],
        upvalue_to_group: &IndexMap<RcLocal, RcLocal>,
    ) -> Option<Vec<RcLocal>> {
        let marker = block.last()?;
        let marker_outputs = marker.values_written();
        let marker_inputs = marker.values_read();
        let marker_cells = marker_inputs
            .iter()
            .filter_map(|read| upvalue_to_group.get(*read))
            .collect::<Vec<_>>();
        let mut snapshots = Vec::new();
        for copy in head.iter().filter_map(ast::Statement::as_assign) {
            for (left, right) in copy.left.iter().zip(copy.right.iter()) {
                if right
                    .values_read()
                    .into_iter()
                    .any(|read| marker_outputs.contains(&read))
                {
                    return None;
                }
                for written in left.values_written() {
                    if marker_outputs.contains(&written) {
                        return None;
                    }
                    if upvalue_to_group
                        .get(written)
                        .is_some_and(|cell| marker_cells.contains(&cell))
                    {
                        return None;
                    }
                    if marker_inputs.contains(&written) {
                        if upvalue_to_group.contains_key(written) {
                            return None;
                        }
                        if !snapshots.contains(written) {
                            snapshots.push(written.clone());
                        }
                    }
                }
            }
        }
        Some(snapshots)
    }

    /// Returns `(before_marker, after_marker)`; for a block that does not end
    /// in a prep marker everything is returned in `after_marker`.
    fn split_edge_transfer_around_for_prep(
        block: &ast::Block,
        transfer: ast::Assign,
        upvalue_to_group: &IndexMap<RcLocal, RcLocal>,
    ) -> (Option<ast::Assign>, Option<ast::Assign>) {
        let Some(marker) = block.last() else {
            return (None, Some(transfer));
        };
        if !matches!(
            marker,
            ast::Statement::GenericForInit(_) | ast::Statement::NumForInit(_)
        ) {
            return (None, Some(transfer));
        }
        let marker_outputs = marker.values_written();
        let marker_inputs = marker.values_read();
        // Every value on the edge was made before the preparation, a cell's
        // included, so its copy runs there too: the code a preparation may
        // run (`__iter`, a call among its operands) sees the cells as the
        // bytecode left them. Only a cell the marker itself reads keeps its
        // write after it.
        let marker_cells = marker_inputs.iter().filter_map(|read| upvalue_to_group.get(*read)).collect::<Vec<_>>();
        let mut before = ast::Assign {
            node_origin: Default::default(),
            left: Vec::new(),
            right: Vec::new(),
            prefix: false,
            parallel: true, compound: false,
        };
        let mut after = before.clone();
        for (left, right) in transfer.left.into_iter().zip(transfer.right) {
            let reads_marker_output = right.values_read().into_iter().any(|read| marker_outputs.contains(&read));
            let writes_marker_input = left.values_written().into_iter().any(|written| {
                marker_inputs.contains(&written)
                    || upvalue_to_group.get(written).is_some_and(|cell| marker_cells.contains(&cell))
            });
            let target = if reads_marker_output || writes_marker_input {
                &mut after
            } else {
                &mut before
            };
            target.left.push(left);
            target.right.push(right);
        }
        let non_empty = |assign: ast::Assign| (!assign.left.is_empty()).then_some(assign);
        (non_empty(before), non_empty(after))
    }
}

#[cfg(test)]
mod copy_sharing_regressions {
    use super::*;

    #[test]
    fn remove_matching_copy_positions_preserves_both_unpaired_tails() {
        for left in 0..=7 {
            for right in 0..=7 {
                for mask in 0..1 << left.min(right) {
                    let mut lhs = (0..left).collect::<Vec<usize>>();
                    let mut rhs = (100..100 + right).collect::<Vec<usize>>();
                    let copies = (0..left.min(right))
                        .filter(|&i| mask & (1 << i) != 0)
                        .map(|i| (i, 1, 2))
                        .collect::<Vec<_>>();
                    let (mut old_lhs, mut old_rhs) = (lhs.clone(), rhs.clone());
                    for &(i, _, _) in copies.iter().rev() {
                        old_lhs.remove(i);
                        old_rhs.remove(i);
                    }
                    remove_positions(&mut lhs, &copies);
                    remove_positions(&mut rhs, &copies);
                    assert_eq!((lhs, rhs), (old_lhs, old_rhs));
                }
            }
        }
    }

    #[test]
    fn parallel_edges_split_exactly_once_and_keep_their_own_inputs() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);
        let join = function.new_block();
        let param = RcLocal::default();
        let inputs = [RcLocal::default(), RcLocal::default()];
        let kinds = [BranchType::Then, BranchType::Else];
        let edges = kinds.iter().zip(&inputs).map(|(branch_type, input)| {
            (join, BlockEdge {
                branch_type: branch_type.clone(),
                arguments: vec![(param.clone(), input.clone().into())],
            })
        }).collect();
        function.set_edges(entry, edges);
        let mut destructor = Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
        destructor.lift_params();
        assert_eq!(destructor.split_blocks.len(), 2);
        let graph = destructor.function;
        let phi = graph.block(join).unwrap()[0].as_assign().unwrap();
        assert_eq!(phi.left[0].as_local(), Some(&param));
        for (kind, input) in kinds.iter().zip(&inputs) {
            let edge = graph.edges(entry).find(|edge| edge.weight().branch_type == *kind).unwrap();
            assert!(edge.weight().arguments.is_empty());
            let split = edge.target();
            let copy = graph.block(split).unwrap();
            assert_eq!(copy.len(), 1);
            let copy = copy[0].as_assign().unwrap();
            assert_eq!(copy.right[0].as_local(), Some(input));
            let edge = graph.edges(split).exactly_one().ok().unwrap();
            assert_eq!(edge.target(), join);
            let [(dest, source)] = edge.weight().arguments.as_slice() else { panic!() };
            assert_eq!(Some(dest), phi.right[0].as_local());
            assert_eq!(source.as_local(), copy.left[0].as_local());
        }
    }

    thread_local! {
        /// Makes [`Destructor::check_interfere`] walk every member.
        pub(super) static FULL_WALK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Chains of diamonds whose blocks define literals and copies of the
    /// values dominating them, with classes drawn at random: the walk that
    /// skips the larger class must answer, and leave the ancestor state,
    /// exactly as the walk over every member does.
    #[test]
    fn skipping_the_larger_class_matches_the_full_interference_walk() {
        use ast::{Assign, If, Literal, RValue, Return};
        let mut skipped_any = false;
        for seed in 0..400u64 {
            let mut state = seed;
            let mut next = |bound: u64| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 33) % bound
            };
            let mut function = Function::new(0);
            let entry = function.new_block();
            function.set_entry(entry);
            let flag = RcLocal::default();
            function.parameters = vec![flag.clone()];
            let mut locals = Vec::new();
            // Values defined in blocks dominating every later one.
            let mut dominating = vec![flag.clone()];
            let mut define = |function: &mut Function, block, dominating: &mut Vec<RcLocal>, shared: bool, next: &mut dyn FnMut(u64) -> u64| {
                let mut available = dominating.clone();
                for _ in 0..1 + next(3) {
                    let local = RcLocal::default();
                    let value = if next(3) == 0 {
                        RValue::Local(available[next(available.len() as u64) as usize].clone())
                    } else {
                        Literal::Number(next(4) as f64).into()
                    };
                    function.block_mut(block).unwrap().push(Assign::new(vec![local.clone().into()], vec![value]).into());
                    available.push(local.clone());
                    if shared {
                        dominating.push(local.clone());
                    }
                    locals.push(local);
                }
            };
            define(&mut function, entry, &mut dominating, true, &mut next);
            let mut current = entry;
            for _ in 0..2 + next(4) {
                let [then_block, else_block, join] = std::array::from_fn(|_| function.new_block());
                function.block_mut(current).unwrap().push(If::new(flag.clone().into(), Default::default(), Default::default()).into());
                function.set_edges(current, vec![
                    (then_block, BlockEdge::new(BranchType::Then)),
                    (else_block, BlockEdge::new(BranchType::Else)),
                ]);
                for arm in [then_block, else_block] {
                    define(&mut function, arm, &mut dominating.clone(), false, &mut next);
                    function.set_edges(arm, vec![(join, BlockEdge::new(BranchType::Unconditional))]);
                }
                define(&mut function, join, &mut dominating, true, &mut next);
                current = join;
            }
            let returned = locals.iter().filter(|_| next(3) != 0).cloned().map(Into::into).collect();
            function.block_mut(current).unwrap().push(Return::new(returned).into());

            let mut destructor = Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
            destructor.build_def_use(true);
            let mut classes = locals.iter().map(|local| {
                let local = destructor.locals.find(local).unwrap();
                destructor.class_of(local)
            }).collect::<Vec<_>>();
            let ancestors = |destructor: &Destructor| {
                let ancestors_in = destructor.locals.infos.iter().map(|info| info.equal_ancestor_in).collect::<Vec<_>>();
                (ancestors_in, destructor.equal_ancestor_out.clone())
            };
            for _ in 0..12 {
                let red = classes[next(classes.len() as u64) as usize];
                let blue = classes[next(classes.len() as u64) as usize];
                if red == blue {
                    continue;
                }
                skipped_any |= destructor.equal_ancestor_out.is_empty()
                    && destructor.class(red).members.len() != destructor.class(blue).members.len();
                let before = destructor.equal_ancestor_out.clone();
                FULL_WALK.set(true);
                let full = destructor.check_interfere(red, blue);
                FULL_WALK.set(false);
                let full_state = ancestors(&destructor);
                destructor.equal_ancestor_out = before;
                let skipping = destructor.check_interfere(red, blue);
                assert_eq!(full, skipping, "seed {seed}");
                assert!(full_state == ancestors(&destructor), "seed {seed}");
                if !full {
                    destructor.merge_congruence_classes(red, blue);
                    classes.retain(|&class| class != blue);
                }
            }
        }
        assert!(skipped_any);
    }

    #[test]
    fn compact_last_uses_match_hash_maps_for_sparse_blocks_and_repeated_reads() {
        for seed in 0..64u64 {
            let mut state = seed;
            let mut next = || {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (state >> 32) as usize
            };
            let names: [RcLocal; 12] = std::array::from_fn(|_| RcLocal::default());
            let mut locals = Locals::default();
            let mut expected: [FxHashMap<u32, u32>; 12] = std::array::from_fn(|_| FxHashMap::default());
            for order in 0..128 {
                if next() % 3 == 0 { continue; }
                for statement in 0..1 + next() % 8 {
                    let local = next() % names.len();
                    for _ in 0..1 + next() % 3 {
                        locals.read(&names[local], order, statement);
                        expected[local].insert(order, statement as u32);
                    }
                }
            }
            let uses = Uses::new(locals.infos.len(), &locals.reads);
            assert_eq!(locals.reads.len(), expected.iter().map(FxHashMap::len).sum::<usize>());
            for (name, expected) in names.iter().zip(&expected) {
                let local = locals.find(name);
                for order in 0..=128 {
                    assert_eq!(local.and_then(|local| uses.last(local, order)), expected.get(&order).copied(), "seed={seed}, block={order}");
                }
            }
        }
    }

    #[test]
    fn ancestor_refresh_matches_reinsertion_with_preexisting_refusal_state() {
        for seed in 0..64usize {
            let mut function = Function::new(0);
            let entry = function.new_block();
            function.set_entry(entry);
            let mut destructor = Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
            for index in 0..10 {
                let local = destructor.locals.number(&RcLocal::default());
                destructor.locals[local].definition = Point::statement(0, index);
            }
            // Distinct identities can share a parallel-definition position;
            // equal positions must retain `in`, not select the new `out`.
            destructor.locals[1].definition = Point::statement(0, 0);
            let (ancestors, members) = (0..4 as Id, 4..10 as Id);
            let mut classes = [CongruenceClass::default(), CongruenceClass::default()];
            for (index, local) in members.clone().enumerate() {
                classes[index % 2].insert(Point::statement(0, index + 4), local, &destructor.locals.names);
                let before = (seed + index * 3) % 5;
                let after = (seed / 5 + index * 2) % 5;
                if before < ancestors.len() {
                    destructor.locals[local].equal_ancestor_in = before as Id;
                }
                if after < ancestors.len() {
                    // Include old receiver members as well as donor members,
                    // as happens after an earlier refused interference query.
                    destructor.equal_ancestor_out.insert(local, after as Id);
                }
            }
            let expected = members.clone().map(|local| {
                let before = Some(destructor.locals[local].equal_ancestor_in).filter(|&before| before != NONE);
                match (before, destructor.equal_ancestor_out.get(&local).copied()) {
                    (Some(before), Some(after)) => Some(if destructor.check_pre_dom_order(before, after) { after } else { before }),
                    (before, after) => before.or(after),
                }
            }).collect::<Vec<_>>();
            let out_before = destructor.equal_ancestor_out.clone();
            destructor.classes.extend(classes);
            destructor.merge_congruence_classes(0, 1);
            let actual = members.clone().map(|local| Some(destructor.locals[local].equal_ancestor_in).filter(|&ancestor| ancestor != NONE));
            assert_eq!(actual.collect::<Vec<_>>(), expected, "seed {seed}");
            assert_eq!(destructor.equal_ancestor_out, out_before);
            assert_eq!(destructor.class(0).members.len(), members.len());
        }
    }

    #[test]
    fn interference_visit_oracle_covers_early_conflict_and_complete_merge_walk() {
        for equal_values in [false, true] {
            let mut function = Function::new(0);
            let entry = function.new_block();
            function.set_entry(entry);
            let locals: Vec<_> = (0..8).map(|_| RcLocal::default()).collect();
            for (index, local) in locals.iter().enumerate() {
                let value = if equal_values && index > 0 {
                    ast::RValue::Local(locals[index - 1].clone())
                } else {
                    ast::Literal::Number(index as f64).into()
                };
                function.block_mut(entry).unwrap().push(
                    ast::Assign::new(vec![local.clone().into()], vec![value]).into());
            }
            // All distinct values remain live, causing an early cross-class
            // conflict. The equal-value variant permits the complete walk.
            function.block_mut(entry).unwrap().push(
                ast::Return::new(locals.iter().cloned().map(Into::into).collect()).into());
            let mut destructor = Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
            destructor.build_def_use(true);
            let mut classes = [CongruenceClass::default(), CongruenceClass::default()];
            for (index, local) in locals.iter().enumerate() {
                let local = destructor.locals.find(local).unwrap();
                classes[index % 2].insert(destructor.definition(local), local, &destructor.locals.names);
            }
            destructor.classes.extend(classes);
            assert_eq!(destructor.check_interfere(0, 1), !equal_values);
            // Both exits leave entries in the walk's reusable stack.
            // Starting a new walk may not consult them in either direction.
            destructor.interference_stack.push((NONE, 0));
            assert_eq!(destructor.check_interfere(1, 0), !equal_values);
        }
    }

    #[test]
    fn copy_chains_keep_the_earliest_definition_when_class_storage_changes() {
        // Build two chains in interleaved definition order. The left class
        // can start earlier or later than the right class, independently of
        // their sizes. Compare against always keeping the left class.
        for (a, b) in [(1, 32), (7, 16), (17, 8), (5, 5)] {
            for first in [0, 1] {
                let mut function = Function::new(0);
                let block = function.new_block();
                function.set_entry(block);
                let values: Vec<_> = (0..a + b).map(|_| RcLocal::default()).collect();
                let mut chains = [Vec::new(), Vec::new()];
                for (i, local) in values.iter().enumerate() {
                    let side = if chains[0].len() == a { 1 }
                        else if chains[1].len() == b { 0 }
                        else { (i + first) % 2 };
                    chains[side].push(i);
                    let value = if i == 0 { ast::Literal::Number(1.0).into() }
                        else { ast::RValue::Local(values[i - 1].clone()) };
                    function.block_mut(block).unwrap().push(
                        ast::Assign::new(vec![local.clone().into()], vec![value]).into());
                }
                let mut d = Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
                d.build_def_use(true);
                let ids: Vec<_> = values.iter().map(|local| d.locals.find(local).unwrap()).collect();
                let [x, y] = chains.map(|chain| {
                    let root = ids[chain[0]];
                    for &i in &chain[1..] {
                        assert!(d.try_coalesce_copy_by_value(ids[i], root));
                    }
                    root
                });
                let (left, right) = (d.class_of(x), d.class_of(y));
                let storage = if a < b { right } else { left };
                let mut expected = d.class(left).members.clone();
                expected.extend(d.class(right).members.iter().copied());
                expected.sort_unstable_by_key(|&(point, _)| point);
                assert!(d.try_coalesce_copy_by_value(x, y));
                assert_eq!(d.class(storage).members, expected);
                assert!(ids.iter().all(|&id| d.locals[id].class == storage));
                assert_eq!(d.class(storage).members[0].1, ids[0]);
                let bindings = BindingSummary::from_locals(values.iter());
                assert_eq!(d.class(storage).bindings(&d.locals.names), &bindings);
            }
        }
    }

    #[test]
    fn a_shared_definition_prevents_absorption_by_a_larger_class() {
        let [a, b, c] = std::array::from_fn(|_| RcLocal::default());
        let mut function = Function::new(0);
        let block = function.new_block();
        function.set_entry(block);
        function.block_mut(block).unwrap().extend([
            ast::Assign::new(vec![a.clone().into(), b.clone().into()],
                vec![ast::Literal::Nil.into(), ast::Literal::Nil.into()]).into(),
            ast::Assign::new(vec![c.clone().into()], vec![b.clone().into()]).into(),
        ]);
        let mut d = Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
        d.build_def_use(true);
        let [a, b, c] = [a, b, c].map(|local| d.locals.find(&local).unwrap());
        assert!(d.try_coalesce_copy_by_value(c, b));
        assert!(!d.try_coalesce_copy_by_value(a, c));
        assert_ne!(d.class_of(a), d.class_of(b));
        assert_eq!(d.class_of(b), d.class_of(c));
    }

    #[test]
    fn singleton_copy_classes_merge_only_when_values_can_share_storage() {
        for equal_values in [false, true] {
            let (a, b) = (RcLocal::default(), RcLocal::default());
            let mut function = Function::new(0);
            let entry = function.new_block();
            function.set_entry(entry);
            let second = if equal_values {
                ast::RValue::Local(a.clone())
            } else {
                ast::Literal::Number(2.0).into()
            };
            function.block_mut(entry).unwrap().extend([
                ast::Assign::new(vec![a.clone().into()], vec![ast::Literal::Number(1.0).into()]).into(),
                ast::Assign::new(vec![b.clone().into()], vec![second]).into(),
                ast::Return::new(vec![a.clone().into(), b.clone().into()]).into(),
            ]);
            let mut destructor = Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
            destructor.build_def_use(true);
            let [a, b] = [a, b].map(|local| destructor.locals.find(&local).unwrap());
            assert_eq!(destructor.try_coalesce_copy_by_value(b, a), equal_values);
            let first = destructor.class_of(a);
            let second = destructor.class_of(b);
            assert_eq!(first == second, equal_values);
            assert_eq!(destructor.class(first).members.len(), if equal_values { 2 } else { 1 });
        }
    }

    #[test]
    fn deep_dominator_tree_uses_linear_storage() {
        let mut function = Function::new(0);
        let nodes: Vec<_> = (0..4096).map(|_| function.new_block()).collect();
        function.set_entry(nodes[0]);
        for pair in nodes.windows(2) {
            function.set_edges(pair[0], vec![(pair[1], BlockEdge::default())]);
        }
        let mut destructor =
            Destructor::new(&mut function, IndexMap::default(), FxHashSet::default());
        destructor.build_def_use(true);
        assert_eq!(destructor.subtree_end.len(), nodes.len());
        for pair in nodes.windows(2) {
            let [start, child] = [pair[0], pair[1]].map(|node| destructor.order[node.index()]);
            assert!(start < child && child < destructor.subtree_end[start as usize]);
        }
    }
    #[derive(Clone, Debug, PartialEq)]
    enum Value {
        Number(f64),
        Boolean(bool),
    }
    fn eval(f: &Function, input: &[Value]) -> Vec<Value> {
        fn value(v: &ast::RValue, m: &FxHashMap<RcLocal, Value>) -> Value {
            match v {
                ast::RValue::Local(x) => m
                    .get(x)
                    .expect("read of unassigned local after SSA destruction")
                    .clone(),
                ast::RValue::Literal(ast::Literal::Number(n)) => Value::Number(*n),
                _ => panic!("unexpected expression"),
            }
        }
        let mut m: FxHashMap<_, _> = f
            .parameters
            .iter()
            .cloned()
            .zip(input.iter().cloned())
            .collect();
        let mut node = f.entry().unwrap();
        for _ in 0..32 {
            let mut branch = BranchType::Unconditional;
            for stmt in f.block(node).unwrap().iter() {
                match stmt {
                    ast::Statement::Assign(a) => {
                        let vals = a.right.iter().map(|v| value(v, &m)).collect::<Vec<_>>();
                        for (l, v) in a.left.iter().zip(vals) {
                            m.insert(l.as_local().unwrap().clone(), v);
                        }
                    }
                    ast::Statement::If(i) => {
                        branch = if value(&i.condition, &m) != Value::Boolean(false) {
                            BranchType::Then
                        } else {
                            BranchType::Else
                        }
                    }
                    ast::Statement::Return(r) => {
                        return r.values.iter().map(|v| value(v, &m)).collect();
                    }
                    ast::Statement::Empty(_) => {}
                    _ => panic!("unexpected statement"),
                }
            }
            let e = f
                .edges(node)
                .find(|e| e.weight().branch_type == branch)
                .unwrap();
            let vals = e
                .weight()
                .arguments
                .iter()
                .map(|(k, v)| (k.clone(), value(v, &m)))
                .collect::<Vec<_>>();
            m.extend(vals);
            node = e.target();
        }
        panic!("too many steps")
    }
    #[test]
    fn review_full_destructor_phi_copies() {
        let mut failures = 0;
        for copies in 0..5 {
            for keep in 0..8 {
                let z = RcLocal::default();
                let flag = RcLocal::default();
                let p = RcLocal::default();
                let q = RcLocal::default();
                let mut f = Function::new(0);
                f.parameters = vec![z.clone(), flag.clone()];
                let entry = f.new_block();
                let left = f.new_block();
                let right = f.new_block();
                let join = f.new_block();
                f.set_entry(entry);
                let mut chain = vec![z.clone()];
                for _ in 0..copies {
                    let x = RcLocal::default();
                    f.block_mut(entry).unwrap().push(
                        ast::Assign::new(
                            vec![x.clone().into()],
                            vec![chain.last().unwrap().clone().into()],
                        )
                        .into(),
                    );
                    chain.push(x);
                }
                f.block_mut(entry).unwrap().push(
                    ast::If::new(flag.clone().into(), Default::default(), Default::default())
                        .into(),
                );
                f.block_mut(right).unwrap().push(
                    ast::Assign::new(
                        vec![q.clone().into()],
                        vec![ast::Literal::Number(42.0).into()],
                    )
                    .into(),
                );
                let mut out = vec![p.clone().into()];
                if keep & 1 != 0 {
                    out.push(z.clone().into());
                }
                if keep & 2 != 0 {
                    out.push(chain.last().unwrap().clone().into());
                }
                if keep & 4 != 0 {
                    let t = RcLocal::default();
                    f.block_mut(left).unwrap().push(
                        ast::Assign::new(
                            vec![t.clone().into()],
                            vec![chain.last().unwrap().clone().into()],
                        )
                        .into(),
                    );
                    chain.push(t);
                }
                f.block_mut(join)
                    .unwrap()
                    .push(ast::Return::new(out).into());
                f.set_edges(
                    entry,
                    vec![
                        (left, BlockEdge::new(BranchType::Then)),
                        (right, BlockEdge::new(BranchType::Else)),
                    ],
                );
                f.set_edges(
                    left,
                    vec![(
                        join,
                        BlockEdge {
                            branch_type: BranchType::Unconditional,
                            arguments: vec![(p.clone(), chain.last().unwrap().clone().into())],
                        },
                    )],
                );
                f.set_edges(
                    right,
                    vec![(
                        join,
                        BlockEdge {
                            branch_type: BranchType::Unconditional,
                            arguments: vec![(p.clone(), q.into())],
                        },
                    )],
                );
                let before = [
                    eval(&f, &[Value::Number(11.0), Value::Boolean(false)]),
                    eval(&f, &[Value::Number(11.0), Value::Boolean(true)]),
                ];
                Destructor::new(&mut f, IndexMap::default(), FxHashSet::default()).destruct();
                let after = [
                    eval(&f, &[Value::Number(11.0), Value::Boolean(false)]),
                    eval(&f, &[Value::Number(11.0), Value::Boolean(true)]),
                ];
                if before != after {
                    failures += 1;
                    println!(
                        "REVIEW full SSA copies={copies} keep={keep} before={before:?} after={after:?}"
                    );
                }
            }
        }
        println!("REVIEW full SSA variants=40 failures={failures}");
        assert_eq!(failures, 0);
    }

    #[test]
    fn collapse_empty_split_blocks_restores_direct_edge() {
        let mut f = Function::default();
        let entry = f.new_block();
        let split = f.new_block();
        let kept_split = f.new_block();
        let target_a = f.new_block();
        let target_b = f.new_block();
        f.set_entry(entry);
        f.block_mut(kept_split).unwrap().push(
            ast::Assign::new(
                vec![ast::LValue::Global(ast::Global::from("g"))],
                vec![ast::RValue::Literal(ast::Literal::Number(1.0))],
            )
            .into(),
        );
        f.block_mut(target_a)
            .unwrap()
            .push(ast::Return::new(vec![]).into());
        f.block_mut(target_b)
            .unwrap()
            .push(ast::Return::new(vec![]).into());
        f.set_edges(
            entry,
            vec![
                (split, BlockEdge::new(BranchType::Then)),
                (kept_split, BlockEdge::new(BranchType::Else)),
            ],
        );
        f.set_edges(split, vec![(target_a, BlockEdge::new(BranchType::Unconditional))]);
        f.set_edges(
            kept_split,
            vec![(target_b, BlockEdge::new(BranchType::Unconditional))],
        );

        let mut d = Destructor::new(&mut f, IndexMap::default(), FxHashSet::default());
        d.split_blocks.push(split);
        d.split_blocks.push(kept_split);
        d.collapse_empty_split_blocks();

        assert!(f.block(split).is_none(), "empty split block should be collapsed");
        assert!(f.block(kept_split).is_some(), "non-empty split block must remain");
        let (then_edge, else_edge) = f.conditional_edges(entry).unwrap();
        assert_eq!(then_edge.target(), target_a);
        assert_eq!(else_edge.target(), kept_split);
    }

    #[test]
    fn sink_for_step_copies_snapshots_plain_local_read_by_for_init() {
        let list_or_best = RcLocal::default();
        let next_best = RcLocal::default();
        let generator = RcLocal::default();
        let state = RcLocal::default();
        let control = RcLocal::default();
        let key = RcLocal::default();

        let mut f = Function::default();
        let prep = f.new_block();
        let step = f.new_block();
        let body = f.new_block();
        let exit = f.new_block();
        f.set_entry(prep);

        let mut init = ast::GenericForInit::new(generator.clone(), state.clone(), control.clone());
        init.0.right = vec![ast::RValue::Call(ast::Call::new(
            ast::RValue::Global(ast::Global::from("ipairs")),
            vec![list_or_best.clone().into()],
        ))];
        f.block_mut(prep).unwrap().push(
            ast::Assign::new(
                vec![next_best.clone().into()],
                vec![ast::RValue::Literal(ast::Literal::Number(-1e9))],
            )
            .into(),
        );
        f.block_mut(prep).unwrap().push(init.into());

        f.block_mut(step).unwrap().push(
            ast::Assign::new(
                vec![list_or_best.clone().into()],
                vec![next_best.clone().into()],
            )
            .into(),
        );
        f.block_mut(step).unwrap().push(
            ast::GenericForNext::new(
                vec![key, next_best.clone()],
                generator.into(),
                state,
                control,
            )
            .into(),
        );
        f.block_mut(exit)
            .unwrap()
            .push(ast::Return::new(vec![list_or_best.clone().into()]).into());

        f.set_edges(prep, vec![(step, BlockEdge::new(BranchType::Unconditional))]);
        f.set_edges(
            step,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        f.set_edges(body, vec![(step, BlockEdge::new(BranchType::Unconditional))]);

        let mut d = Destructor::new(&mut f, IndexMap::default(), FxHashSet::default());
        d.sink_for_step_copies();

        let step_block = f.block(step).unwrap();
        assert_eq!(
            step_block.len(),
            1,
            "GenericForNext must open its block after sinking copies"
        );
        assert!(matches!(step_block.0[0], ast::Statement::GenericForNext(_)));

        let prep_block = f.block(prep).unwrap();
        assert!(matches!(prep_block.last(), Some(ast::Statement::GenericForInit(_))));
        let init_reads = prep_block.last().unwrap().values_read();
        assert!(
            !init_reads.contains(&&list_or_best),
            "GenericForInit must read the saved snapshot instead of the overwritten local"
        );
        assert_eq!(init_reads.len(), 1);
        let saved = init_reads[0].clone();
        assert_eq!(prep_block.len(), 4);
        let snap_assign = prep_block.0[1].as_assign().expect("snapshot assignment");
        assert_eq!(snap_assign.left[0].as_local(), Some(&saved));
        assert_eq!(snap_assign.right[0].as_local(), Some(&list_or_best));
        let sunk_assign = prep_block.0[2].as_assign().expect("sunk copy");
        assert_eq!(sunk_assign.left[0].as_local(), Some(&list_or_best));
        assert_eq!(sunk_assign.right[0].as_local(), Some(&next_best));
    }

    #[test]
    fn sink_for_step_copies_keeps_captured_cell_read_by_for_init() {
        let cell = RcLocal::default();
        let next_val = RcLocal::default();
        let generator = RcLocal::default();
        let state = RcLocal::default();
        let control = RcLocal::default();
        let key = RcLocal::default();

        let mut f = Function::default();
        let prep = f.new_block();
        let step = f.new_block();
        let exit = f.new_block();
        f.set_entry(prep);

        let mut init = ast::GenericForInit::new(generator.clone(), state.clone(), control.clone());
        init.0.right = vec![ast::RValue::Call(ast::Call::new(
            ast::RValue::Global(ast::Global::from("pairs")),
            vec![cell.clone().into()],
        ))];
        f.block_mut(prep).unwrap().push(init.into());
        f.block_mut(step).unwrap().push(
            ast::Assign::new(vec![cell.clone().into()], vec![next_val.clone().into()]).into(),
        );
        f.block_mut(step).unwrap().push(
            ast::GenericForNext::new(vec![key, next_val], generator.into(), state, control).into(),
        );
        f.block_mut(exit).unwrap().push(ast::Return::new(vec![]).into());
        f.set_edges(prep, vec![(step, BlockEdge::new(BranchType::Unconditional))]);
        f.set_edges(step, vec![(exit, BlockEdge::new(BranchType::Else))]);

        let mut upvalues = IndexMap::default();
        upvalues.insert(cell.clone(), cell.clone());
        let mut d = Destructor::new(&mut f, upvalues, FxHashSet::default());
        d.sink_for_step_copies();

        assert_eq!(
            f.block(step).unwrap().len(),
            2,
            "captured cell read by GenericForInit must not be overwritten before preparation"
        );
    }
}

/// The local a simple in-place update reads: `v op k` / `k op v` for an
/// arithmetic or concatenation operator and a literal or local `k`,
/// `v or e`, or a `math` call taking `v` first (`math.clamp(v, 1, n)`).
fn update_operand(value: &ast::RValue) -> Option<&RcLocal> {
    use ast::BinaryOperation::*;
    let simple = |value: &ast::RValue| matches!(value, ast::RValue::Literal(_) | ast::RValue::Local(_));
    match value {
        ast::RValue::Binary(binary) => match (binary.operation, binary.left.as_ref(), binary.right.as_ref()) {
            (Add | Sub | Mul | Div | Mod | Pow | IDiv | Concat, ast::RValue::Local(operand), other)
            | (Add | Mul | Concat, other, ast::RValue::Local(operand))
                if simple(other) => Some(operand),
            (Or, ast::RValue::Local(operand), _) => Some(operand),
            _ => None,
        },
        ast::RValue::Call(call) | ast::RValue::Select(ast::Select::Call(call)) => {
            let ast::RValue::Index(callee) = call.value.as_ref() else { return None };
            let (ast::RValue::Global(library), ast::RValue::Literal(ast::Literal::String(_))) = (callee.left.as_ref(), callee.right.as_ref()) else {
                return None;
            };
            match (library.0.as_slice(), call.arguments.first()) {
                (b"math", Some(ast::RValue::Local(operand))) => Some(operand),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod copies_beside_constants {
    use super::*;
    use ast::{Assign, Index, Literal, RValue, Return, Statement};

    /// `a = a[b]; b = c; c = 3`: the constant goes into a register below that
    /// of `a`, but the copy before it still reads what it replaces.
    #[test]
    fn a_constant_stays_behind_the_copy_of_the_value_it_replaces() {
        let locals = (0..5).map(|_| RcLocal::default()).collect::<Vec<_>>();
        let [a, b, c, next, test] = &locals[..] else { unreachable!() };
        let mut groups = [(a, 0), (b, 1), (c, 2), (next, 0)]
            .map(|(local, group)| (local.clone(), group)).into_iter().collect::<RegisterGroups>();
        groups.numbers = vec![6, 1, 2];
        let mut function = Function::new(0);
        function.parameters = vec![test.clone()];
        let [entry, head, body, exit] = [(); 4].map(|()| function.new_block());
        function.set_entry(entry);
        let read = |local: &RcLocal| RValue::Local(local.clone());
        let branch = ast::If::new(read(test), Default::default(), Default::default());
        function.block_mut(head).unwrap().push(branch.into());
        function.block_mut(body).unwrap()
            .push(Assign::new(vec![next.clone().into()], vec![Index::new(read(a), read(b)).into()]).into());
        function.block_mut(exit).unwrap().push(Return::new(vec![read(a), read(b), read(c)]).into());
        let edge = |arguments| BlockEdge { branch_type: BranchType::Unconditional, arguments };
        let given = [a, b, c].map(|local| (local.clone(), Literal::Nil.into())).to_vec();
        function.set_edges(entry, vec![(head, edge(given))]);
        function.set_edges(head, vec![(body, BlockEdge::new(BranchType::Then)), (exit, BlockEdge::new(BranchType::Else))]);
        let three = RValue::Literal(Literal::Number(3.0));
        let given = vec![(a.clone(), read(next)), (b.clone(), read(c)), (c.clone(), three.clone())];
        function.set_edges(body, vec![(head, edge(given))]);

        Destructor::new(&mut function, IndexMap::default(), FxHashSet::default()).with_register_groups(&groups).destruct();

        let block = function.block(body).unwrap();
        let assigns = block.iter().map(|statement| match statement {
            Statement::Assign(assign) => (assign.left[0].as_local().unwrap(), &assign.right[0]),
            other => panic!("{other}"),
        }).collect::<Vec<_>>();
        let constant = assigns.iter().position(|(_, value)| **value == three).unwrap();
        let copy = assigns.iter().position(|(_, value)| value.as_local() == Some(assigns[constant].0)).unwrap();
        assert!(copy < constant, "{block}");
    }
}
