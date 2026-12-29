//! A conservative, source-shaped CFG structurer.
//!
//! The regular matcher is intentionally permissive because it is useful for
//! partially reduced graphs.  This pass is the opposite: it never mutates the
//! CFG and only returns an AST after proving that all reachable blocks have a
//! unique source-level owner.  Any uncertainty returns `None`, leaving the
//! existing structurer and its semantics-preserving dispatcher as fallbacks.

use ast::{
    Assign, Binary, Block, GenericFor, If, LValue, Literal, LocalRw, RValue, RcLocal, Reduce,
    Statement, Traverse, Unary, UnaryOperation,
};
use cfg::block::{BlockEdge, BranchType};
use cfg::function::Function;
use itertools::Itertools;
#[cfg(test)]
use petgraph::algo::dominators::simple_fast;
use petgraph::{
    stable_graph::{EdgeIndex, NodeIndex},
    visit::{EdgeRef, NodeIndexable},
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{cell::OnceCell, fmt};

mod chain;
mod growth;

/// A proof obligation whose failure makes it unsafe to try a weaker
/// source-shaping matcher on the same CFG.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnsafeStructureReason {
    CapturedCellReorder,
    CapturedLoopResultRef,
    LiveBranchRewrite,
    ForInitSuffixOrder,
    ForOriginMissing,
    ForOriginMismatch,
    ForOriginDuplicate,
    ForOriginPrepKindUnsupported,
    ForProtocolEdgeTransfer,
    ForInitEdgeTransferOrder,
    UnmodeledClose,
    UnmodeledControl,
}

impl fmt::Display for UnsafeStructureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::CapturedCellReorder => "captured-cell reorder across iterator preparation",
            Self::CapturedLoopResultRef => {
                "loop result is captured by reference without a proven iteration cell"
            }
            Self::LiveBranchRewrite => "live branch rewrite across a conditional join",
            Self::ForInitSuffixOrder => "observable FORGPREP suffix reorder",
            Self::ForOriginMissing => "generic-for provenance is missing",
            Self::ForOriginMismatch => "generic-for prep/step provenance mismatch",
            Self::ForOriginDuplicate => "duplicate generic-for provenance identity",
            Self::ForOriginPrepKindUnsupported => {
                "generic-for fast-path prep kind is not source-proven"
            }
            Self::ForProtocolEdgeTransfer => {
                "generic-for edge transfer touches hidden iterator protocol"
            }
            Self::ForInitEdgeTransferOrder => {
                "generic-for init edge transfer cannot preserve iterator evaluation order"
            }
            Self::UnmodeledClose => "explicit close event has no source-level representation",
            Self::UnmodeledControl => "VM loop marker has no source-level representation",
        };
        f.write_str(name)
    }
}

/// Result of the proof-driven source-like structurer.  `Unsupported` means
/// this pass has no representation for the graph; `Unsafe` means it found a
/// concrete semantic obstruction that weaker matchers must not bypass.
#[derive(Debug)]
pub enum StructureAttempt {
    Structured(Block),
    Unsupported,
    Unsafe(UnsafeStructureReason),
}

#[derive(Clone)]
struct LoopInfo {
    header: NodeIndex,
    init: NodeIndex,
    body_entry: NodeIndex,
    normal_exit: NodeIndex,
    join: NodeIndex,
    nodes: FxHashSet<NodeIndex>,
    res_locals: Vec<RcLocal>,
    right: Vec<RValue>,
    origin: Option<ast::ForOrigin>,
    while_condition: Option<RValue>,
    /// A natural cycle without a separate header test. The complete header
    /// belongs inside `while true`; a join equal to the header means no exit.
    whole_header: bool,
    /// Numeric-for loops do not carry the generic iterator provenance or
    /// result tuple.  Keep their semantic operands alongside the common
    /// region ownership so nested numeric loops can use the same path/exit
    /// machinery as generic-for loops.
    numeric: Option<NumericLoopInfo>,
}

#[derive(Clone)]
struct NumericLoopInfo {
    initial_counter: RcLocal,
    counter: RcLocal,
    initial: RValue,
    limit: RValue,
    step: RValue,
}

/// Live-in/live-out sets of the reachable blocks, per local on its first
/// query: a block × local matrix is quadratic in a long function.
///
/// * LiveIn(B) = uses(B) ⋃ [LiveOut(B) ∖ defs(B)], with `uses` the reads
///   before any write in the block;
/// * LiveOut(B) = ⋃ over each edge B → T of [LiveIn(T) ∖ dests(edge)] ⋃
///   sources(edge), the edge's arguments being one parallel copy.
struct Liveness {
    ids: FxHashMap<u64, u32>,
    slot: FxHashMap<NodeIndex, usize>,
    /// Per slot, its reachable incoming edges: (source slot, edge).
    incoming: Vec<Vec<(usize, usize)>>,
    /// `(local, slot)` facts sorted by local: upward-exposed reads, writes and
    /// the reads of the arguments a block passes on; `(local, edge)` for the
    /// locals an edge assigns.
    uses: Vec<(u32, u32)>,
    defs: Vec<(u32, u32)>,
    sources: Vec<(u32, u32)>,
    destinations: Vec<(u32, u32)>,
    /// Per local, the ascending slots it is live into and out of.
    rows: cfg::live_blocks::Rows,
    scratch: std::cell::RefCell<LivenessScratch>,
}

/// Per slot (or edge), the last local (plus one) found there: no clearing
/// between locals.
struct LivenessScratch {
    defined: Vec<u32>,
    assigned: Vec<u32>,
    entered: Vec<u32>,
    exited: Vec<u32>,
    work: Vec<usize>,
}

/// The slots (or edges) of `local`'s facts.
fn local_facts(facts: &[(u32, u32)], local: u32) -> impl Iterator<Item = usize> + '_ {
    facts[facts.partition_point(|&(id, _)| id < local)..].iter()
        .take_while(move |&&(id, _)| id == local)
        .map(|&(_, at)| at as usize)
}

impl Liveness {
    fn contains(&self, node: NodeIndex, local: &RcLocal, out: bool) -> bool {
        let (Some(&slot), Some(&id)) = (self.slot.get(&node), self.ids.get(&local.stable_id())) else {
            return false;
        };
        self.rows.contains(id, slot as u32, out, || self.walk(id))
    }

    fn live_in(&self, node: NodeIndex, local: &RcLocal) -> bool {
        self.contains(node, local, false)
    }

    #[cfg(test)]
    fn live_out(&self, node: NodeIndex, local: &RcLocal) -> bool {
        self.contains(node, local, true)
    }

    /// The blocks `local` is live into and out of: back from its reads to its
    /// writes, not across an edge assigning it.
    fn walk(&self, local: u32) -> (cfg::live_blocks::Blocks, cfg::live_blocks::Blocks) {
        let mut scratch = self.scratch.borrow_mut();
        let LivenessScratch { defined, assigned, entered, exited, work } = &mut *scratch;
        let mark = local + 1;
        for slot in local_facts(&self.defs, local) {
            defined[slot] = mark;
        }
        for edge in local_facts(&self.destinations, local) {
            assigned[edge] = mark;
        }
        let (mut live_in, mut live_out) = (cfg::live_blocks::Blocks::default(), cfg::live_blocks::Blocks::default());
        let mut exit = |slot: usize, work: &mut Vec<usize>| {
            if exited[slot] != mark {
                exited[slot] = mark;
                live_out.insert(slot as u32);
                if defined[slot] != mark {
                    work.push(slot);
                }
            }
        };
        for slot in local_facts(&self.sources, local) {
            exit(slot, work);
        }
        work.extend(local_facts(&self.uses, local));
        while let Some(slot) = work.pop() {
            if entered[slot] == mark {
                continue;
            }
            entered[slot] = mark;
            live_in.insert(slot as u32);
            for &(source, edge) in &self.incoming[slot] {
                if assigned[edge] != mark {
                    exit(source, work);
                }
            }
        }
        (live_in, live_out)
    }
}

/// A set of blocks.
#[derive(Default)]
struct NodeSet {
    present: Vec<bool>,
    nodes: Vec<NodeIndex>,
}

impl NodeSet {
    fn insert(&mut self, node: NodeIndex) -> bool {
        if node.index() >= self.present.len() {
            self.present.resize(node.index() + 1, false);
        }
        let absent = !std::mem::replace(&mut self.present[node.index()], true);
        if absent {
            self.nodes.push(node);
        }
        absent
    }

    fn contains(&self, node: &NodeIndex) -> bool {
        self.present.get(node.index()).is_some_and(|&present| present)
    }
}

impl FromIterator<NodeIndex> for NodeSet {
    fn from_iter<T: IntoIterator<Item = NodeIndex>>(nodes: T) -> Self {
        let mut set = Self::default();
        for node in nodes {
            set.insert(node);
        }
        set
    }
}

struct Analysis {
    reachable: NodeSet,
    nodes: Vec<NodeIndex>,
    post_dominators: PostDominators,
    // Whole-CFG fixed point is needed only for differing loop-export maps.
    liveness: OnceCell<Liveness>,
    loops_by_init: FxHashMap<NodeIndex, LoopInfo>,
    loops_by_header: FxHashMap<NodeIndex, LoopInfo>,
    numeric_loops_by_init: FxHashMap<NodeIndex, LoopInfo>,
    numeric_loops_by_header: FxHashMap<NodeIndex, LoopInfo>,
    while_loops_by_header: FxHashMap<NodeIndex, LoopInfo>,
    // Built only if exhaustion-path proof asks about a copied nil value.
    nil_definitions: OnceCell<FxHashMap<RcLocal, Option<NodeIndex>>>,
    proof_census: OnceCell<ProofCensus>,
    loop_census: OnceCell<ProofCensus>,
    /// Where closures capturing each local are made, inside structured
    /// statements and other closures too.
    captured_by: OnceCell<FxHashMap<RcLocal, Vec<ProofSite>>>,
    /// What the closures made in each block capture, their bodies' captures
    /// included, as first asked ([`Self::block_captures`]). Loop proofs ask
    /// again on every speculative traversal.
    block_captures: std::cell::RefCell<FxHashMap<NodeIndex, std::rc::Rc<FxHashSet<RcLocal>>>>,
    /// [`collect_statement_ref_captures_with_seen`] of each [`settled`]
    /// statement that creates closures, by block and index: every loop
    /// preparation asks for those before it, and the closures of a large
    /// function are large.
    statement_ref_captures: std::cell::RefCell<FxHashMap<(NodeIndex, usize), std::rc::Rc<FxHashSet<RcLocal>>>>,
    dominators: DominanceIndex,
}

const PROOF_READ: u8 = 1;
const PROOF_WRITE: u8 = 2;
const PROOF_CAPTURE: u8 = 4;
const PROOF_REF_CAPTURE: u8 = 8;

#[derive(Clone, Copy)]
enum ProofSite {
    Statement(NodeIndex, usize),
    Edge(NodeIndex, EdgeIndex, usize),
}

impl ProofSite {
    fn node(self) -> NodeIndex {
        match self { Self::Statement(node, _) | Self::Edge(node, _, _) => node }
    }
}

/// Only the outer CFG's owned values are immutable. Descendant closure and
/// structured-block bodies may be published through Arc<Mutex<_>> by another
/// function worker, so their capture answers are deliberately never cached.
#[derive(Default)]
struct ProofCensus {
    /// The locals recorded; `None` for all.
    tracked: Option<FxHashSet<u64>>,
    reads: FxHashMap<u64, Vec<NodeIndex>>,
    writes: FxHashMap<u64, Vec<NodeIndex>>,
    captures: FxHashMap<u64, Vec<NodeIndex>>,
    ref_captures: FxHashMap<u64, Vec<NodeIndex>>,
    dynamic_captures: Vec<ProofSite>,
    dynamic_nodes: Vec<NodeIndex>,
}

impl ProofCensus {
    fn record_node(tracked: &Option<FxHashSet<u64>>, index: &mut FxHashMap<u64, Vec<NodeIndex>>, local: u64, node: NodeIndex) {
        if tracked.as_ref().is_some_and(|tracked| !tracked.contains(&local)) { return; }
        let nodes = index.entry(local).or_default();
        // Analysis visits nodes in index order; repeated reads within a block
        // need only one node for these boolean membership queries.
        if nodes.last() != Some(&node) { nodes.push(node); }
    }

    fn record_dynamic(&mut self, site: ProofSite) {
        self.dynamic_captures.push(site);
        if self.dynamic_nodes.last() != Some(&site.node()) { self.dynamic_nodes.push(site.node()); }
    }

    fn record_closure(&mut self, site: ProofSite, closure: &ast::Closure) {
        for upvalue in &closure.upvalues {
            let (local, by_ref) = match upvalue {
                ast::Upvalue::Copy(local) => (local, false),
                ast::Upvalue::Ref(local) => (local, true),
            };
            Self::record_node(&self.tracked, &mut self.captures, local.stable_id(), site.node());
            if by_ref {
                Self::record_node(&self.tracked, &mut self.ref_captures, local.stable_id(), site.node());
            }
        }
    }

    fn new(function: &Function, nodes: &[NodeIndex], tracked: Option<FxHashSet<u64>>) -> Self {
        let mut census = Self { tracked, ..Default::default() };
        for &node in nodes {
            if let Some(block) = function.block(node) {
                for (index, statement) in block.iter().enumerate() {
                    let site = ProofSite::Statement(node, index);
                    statement.visit_local_reads(&mut |local| {
                        Self::record_node(&census.tracked, &mut census.reads, local.stable_id(), node);
                        true
                    });
                    statement.visit_local_writes(&mut |local| {
                        Self::record_node(&census.tracked, &mut census.writes, local.stable_id(), node);
                        true
                    });
                    let mut dynamic = matches!(statement, Statement::If(_) | Statement::While(_)
                        | Statement::Repeat(_) | Statement::NumericFor(_) | Statement::GenericFor(_));
                    if function.may_hold_closures {
                        statement.traverse_rvalues_ref(&mut |value| {
                            if let RValue::Closure(closure) = value {
                                census.record_closure(site, closure);
                                dynamic = true;
                            }
                        });
                    }
                    if dynamic { census.record_dynamic(site); }
                }
            }
            for edge in function.edges(node) {
                for (index, (destination, value)) in edge.weight().arguments.iter().enumerate() {
                    let site = ProofSite::Edge(node, edge.id(), index);
                    Self::record_node(&census.tracked, &mut census.writes, destination.stable_id(), node);
                    value.visit_local_reads(&mut |local| {
                        Self::record_node(&census.tracked, &mut census.reads, local.stable_id(), node);
                        true
                    });
                    let mut dynamic = false;
                    let mut visit = |value: &RValue| {
                        if let RValue::Closure(closure) = value {
                            census.record_closure(site, closure);
                            dynamic = true;
                        }
                    };
                    visit(value);
                    value.traverse_rvalues_ref(&mut visit);
                    if dynamic { census.record_dynamic(site); }
                }
            }
        }
        census
    }

    fn nodes(&self, locals: impl IntoIterator<Item = u64>, access: u8) -> Vec<NodeIndex> {
        let mut nodes = Vec::new();
        let mut queried = false;
        for local in locals {
            queried = true;
            for (bit, index) in [(PROOF_READ, &self.reads), (PROOF_WRITE, &self.writes),
                (PROOF_CAPTURE, &self.captures), (PROOF_REF_CAPTURE, &self.ref_captures)] {
                if access & bit != 0 {
                    if let Some(sites) = index.get(&local) {
                        nodes.extend(sites.iter().copied());
                    }
                }
            }
        }
        if queried && access & (PROOF_CAPTURE | PROOF_REF_CAPTURE) != 0 {
            nodes.extend(self.dynamic_nodes.iter().copied());
        }
        // Used only to narrow boolean membership searches, never to allocate
        // exports or select an owner. Preserve Analysis's original node order.
        nodes.sort_unstable_by_key(|node| node.index());
        nodes.dedup();
        nodes
    }
}

#[cfg(test)]
mod proof_census_regressions {
    use super::*;

    fn closure(local: &RcLocal, by_ref: bool) -> ast::Closure {
        ast::Closure {
            node_origin: Default::default(), function: Default::default(),
            upvalues: vec![if by_ref { ast::Upvalue::Ref(local.clone()) } else { ast::Upvalue::Copy(local.clone()) }],
        }
    }

    #[test]
    fn no_capture_fast_path_matches_original_reverse_scan() {
        let mut function = Function::new(0);
        let nodes: Vec<_> = (0..128).map(|_| function.new_block()).collect();
        function.set_entry(nodes[0]);
        for pair in nodes.windows(2) {
            function.set_edges(pair[0], vec![(pair[1], BlockEdge::default())]);
        }
        let analysis = Analysis::new(&function).unwrap();
        for &init in &nodes {
            assert_eq!(analysis.ref_captured_locals_before_init(&function, init),
                analysis.ref_captured_locals_before_init_reference(&function, init));
        }
        assert!(analysis.proof_census(&function).dynamic_captures.is_empty());
    }

    #[test]
    fn descendant_and_embedded_body_publication_cannot_stale_capture_candidates() {
        for embedded in [false, true] {
            let mut function = Function::new(0);
            let entry = function.new_block();
            let init = function.new_block();
            function.set_entry(entry);
            function.set_edges(entry, vec![(init, BlockEdge::default())]);
            let (copy, hidden) = (RcLocal::default(), RcLocal::default());
            let child = closure(&copy, false);
            let branch = If::new(Literal::Boolean(true).into(), Block::default(), Block::default());
            if embedded {
                function.block_mut(entry).unwrap().push(branch.clone().into());
            } else {
                function.block_mut(entry).unwrap().push(
                    Assign::new(vec![RcLocal::default().into()], vec![child.clone().into()]).into());
            }
            let analysis = Analysis::new(&function).unwrap();
            assert!(analysis.ref_captured_locals_before_init(&function, init).is_empty());
            // Build and reuse the index before publication. Even an empty child
            // or structured block remains a dynamic candidate, never a cached
            // negative answer about its future nested reference captures.
            let initial = analysis.proof_nodes(&function, [hidden.stable_id()], PROOF_REF_CAPTURE);
            assert!(initial.contains(&entry));
            let published: Statement = Assign::new(vec![RcLocal::default().into()], vec![closure(&hidden, true).into()]).into();
            if embedded {
                branch.then_block.lock().push(published);
            } else {
                child.function.lock().body.push(published);
            }
            let captured = analysis.ref_captured_locals_before_init(&function, init);
            assert_eq!(captured, [hidden.clone()].into_iter().collect());
            assert!(analysis.proof_nodes(&function, [hidden.stable_id()], PROOF_REF_CAPTURE).contains(&entry));
        }
    }

    #[test]
    fn pre_init_prefix_edges_and_capture_kind_match_original_reverse_query() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let init = function.new_block();
        let unrelated = function.new_block();
        function.set_entry(entry);
        let locals: Vec<_> = (0..6).map(|_| RcLocal::default()).collect();
        let assign_capture = |local: &RcLocal, by_ref| -> Statement {
            Assign::new(vec![RcLocal::default().into()], vec![closure(local, by_ref).into()]).into()
        };
        function.block_mut(entry).unwrap().push(assign_capture(&locals[0], false));
        function.block_mut(init).unwrap().push(assign_capture(&locals[1], true));
        let mut marker = ast::GenericForInit::new(RcLocal::default(), RcLocal::default(), RcLocal::default());
        marker.0.right = vec![ast::Global::from("items").into()];
        function.block_mut(init).unwrap().push(marker.into());
        function.block_mut(init).unwrap().push(assign_capture(&locals[2], true));
        function.set_edges(entry, vec![
            (init, BlockEdge { arguments: vec![(RcLocal::default(), closure(&locals[3], true).into())], ..Default::default() }),
            (unrelated, BlockEdge { arguments: vec![(RcLocal::default(), closure(&locals[4], true).into())], ..Default::default() }),
        ]);
        function.block_mut(unrelated).unwrap().push(assign_capture(&locals[5], true));
        let analysis = Analysis::new(&function).unwrap();
        assert_eq!(analysis.ref_captured_locals_before_init(&function, init),
            [locals[1].clone(), locals[3].clone()].into_iter().collect());
        assert!(analysis.proof_nodes(&function, [locals[0].stable_id()], PROOF_CAPTURE).contains(&entry));
    }

    #[test]
    fn loop_continuation_skips_enclosing_dominating_header() {
        let mut function = Function::new(0);
        let outer = function.new_block();
        let inner = function.new_block();
        let body = function.new_block();
        let after = function.new_block();
        let after_ret = function.new_block();
        let exit = function.new_block();
        function.set_entry(outer);
        function.set_edges(outer, vec![
            (inner, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (exit, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(inner, vec![
            (body, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (after, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(body, vec![
            (inner, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (outer, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(after, vec![
            (outer, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (after_ret, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        let dom = DominanceIndex::new(&function, outer);
        let analysis = Analysis::new(&function).unwrap();
        assert_eq!(
            loop_continuation(&function, inner, &[after, outer], after, &dom, &analysis.post_dominators, false),
            Some(after)
        );
    }

    #[test]
    fn loop_continuation_keeps_reentering_normal_exit_with_outer_break() {
        let mut function = Function::new(0);
        let outer = function.new_block();
        let inner = function.new_block();
        let body = function.new_block();
        let after = function.new_block();
        let exit = function.new_block();
        let ret = function.new_block();
        function.set_entry(outer);
        let call = ast::Call::new(ast::Global::from("side_effect").into(), Vec::new().into());
        let cond: RValue = ast::Global::from("flag").into();
        for &b in &[outer, body, after, exit] {
            function.block_mut(b).unwrap().push(call.clone().into());
        }
        for &b in &[inner, body] {
            function.block_mut(b).unwrap().push(
                If::new(cond.clone(), Block::default(), Block::default()).into(),
            );
        }
        function.block_mut(ret).unwrap().push(ast::Return::default().into());
        function.set_edges(outer, vec![(inner, BlockEdge::default())]);
        function.set_edges(inner, vec![
            (body, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (after, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(body, vec![
            (inner, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (exit, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(after, vec![(outer, BlockEdge::default())]);
        function.set_edges(exit, vec![(ret, BlockEdge::default())]);
        let dom = DominanceIndex::new(&function, outer);
        let analysis = Analysis::build(&function, true).unwrap();
        assert_eq!(
            loop_continuation(&function, inner, &[after, exit], after, &dom, &analysis.post_dominators, true),
            Some(after)
        );
        let protected = FxHashSet::default();
        assert!(matches!(
            lift_attempt(&function, &protected, false),
            StructureAttempt::Structured(_)
        ));
    }

    #[test]
    fn shared_tail_join_rejects_join_whose_continuation_rehits_bypass_arm() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let left = function.new_block();
        let bypass = function.new_block();
        let cand = function.new_block();
        let shared_post = function.new_block();
        let ret = function.new_block();
        function.set_entry(entry);
        for &b in &[left, bypass, cand, shared_post] {
            let call = ast::Call::new(ast::Global::from("side_effect").into(), Vec::new().into());
            function.block_mut(b).unwrap().push(call.clone().into());
            function.block_mut(b).unwrap().push(call.into());
        }
        function.block_mut(ret).unwrap().push(ast::Return::default().into());
        function.set_edges(entry, vec![
            (left, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (bypass, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(left, vec![
            (cand, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (ret, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(bypass, vec![
            (cand, BlockEdge { branch_type: BranchType::Then, ..Default::default() }),
            (shared_post, BlockEdge { branch_type: BranchType::Else, ..Default::default() }),
        ]);
        function.set_edges(cand, vec![(shared_post, BlockEdge::default())]);
        function.set_edges(shared_post, vec![(ret, BlockEdge::default())]);
        let analysis = Analysis::new(&function).unwrap();
        let protected = FxHashSet::default();
        let builder = Builder::new(&function, &analysis, &protected);
        assert_ne!(builder.shared_tail_join(left, bypass, None, None), Some(cand));
    }
}

/// Dominance is an ancestor query in the immediate-dominator tree. Walking
/// the parents for every CFG edge is quadratic even on an acyclic chain.
/// Half-open DFS intervals answer the same query in constant time. Missing
/// nodes (unreachable nodes and holes in StableDiGraph) never dominate a node.
struct DominanceIndex {
    /// Empty for a missing node.
    intervals: Vec<std::ops::Range<u32>>,
}

impl DominanceIndex {
    fn new(function: &Function, entry: NodeIndex) -> Self {
        let tree = cfg::dominators::Dominators::new(function.graph(), entry);
        let bound = function.graph().node_bound();
        // Each node's first child, and the next child of its parent.
        let mut children = vec![(None::<NodeIndex>, None::<NodeIndex>); bound];
        for node in function.graph().node_indices() {
            if let Some(parent) = tree.immediate_dominator(node) {
                children[node.index()].1 = children[parent.index()].0.replace(node);
            }
        }
        let mut intervals = vec![0..0; bound];
        let mut stack = vec![(entry, false)];
        let mut clock = 0;
        while let Some((node, exiting)) = stack.pop() {
            if exiting {
                intervals[node.index()].end = clock;
            } else {
                intervals[node.index()].start = clock;
                clock += 1;
                stack.push((node, true));
                let mut child = children[node.index()].0;
                while let Some(node) = child {
                    stack.push((node, false));
                    child = children[node.index()].1;
                }
            }
        }
        Self { intervals }
    }

    fn dominates(&self, ancestor: NodeIndex, node: NodeIndex) -> bool {
        self.intervals.get(ancestor.index()).zip(self.intervals.get(node.index()))
            .is_some_and(|(ancestor, node)| !node.is_empty() && ancestor.contains(&node.start))
    }
}

#[cfg(test)]
mod dominance_regressions {
    use super::*;

    #[test]
    fn intervals_match_parent_walk_with_cycles_unreachable_nodes_and_holes() {
        for seed in 0..96usize {
            let mut function = Function::new(0);
            let nodes: Vec<_> = (0..18).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            function.remove_block(nodes[7]);
            let mut random = seed + 1;
            for &source in &nodes[..15] {
                if source == nodes[7] { continue; }
                for _ in 0..3 {
                    random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                    let target = nodes[random % 15];
                    if target != nodes[7] {
                        function.graph_mut().add_edge(source, target, BlockEdge::default());
                    }
                }
            }
            let reference = simple_fast(function.graph(), nodes[0]);
            let index = DominanceIndex::new(&function, nodes[0]);
            for &ancestor in &nodes {
                for &node in &nodes {
                    let expected = reference.dominators(node)
                        .is_some_and(|mut parents| parents.any(|parent| parent == ancestor));
                    assert_eq!(index.dominates(ancestor, node), expected,
                        "seed={seed}, ancestor={ancestor:?}, node={node:?}");
                }
            }
        }
    }

    #[test]
    fn liveness_and_nil_index_match_reference_with_cycles_and_parallel_transfers() {
        for seed in 1..=192u64 {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((state >> 32) as usize) % limit
            };
            let mut function = Function::new(0);
            let nodes: Vec<_> = (0..9).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            let locals: Vec<_> = (0..6).map(|_| RcLocal::default()).collect();
            for &node in &nodes {
                for _ in 0..random(6) {
                    let destination = locals[random(locals.len())].clone();
                    let value: RValue = if random(2) == 0 {
                        Literal::Nil.into()
                    } else {
                        locals[random(locals.len())].clone().into()
                    };
                    function.block_mut(node).unwrap().push(
                        Assign::new(vec![destination.into()], vec![value]).into());
                }
                for _ in 0..random(4) {
                    let target = nodes[random(nodes.len())];
                    let mut edge = BlockEdge::default();
                    if random(2) == 0 {
                        let a = locals[random(locals.len())].clone();
                        let b = locals[random(locals.len())].clone();
                        edge.arguments = vec![(a.clone(), b.clone().into()), (b, a.into())];
                    }
                    function.graph_mut().add_edge(node, target, edge);
                }
            }
            let reachable = nodes.iter().copied().collect();
            let liveness = Analysis::compute_liveness(&function, &nodes, &reachable);
            let (live_in, live_out) = Analysis::liveness_reference(&function, &nodes, &reachable);
            for &node in &nodes {
                for local in &locals {
                    assert_eq!(liveness.live_in(node, local), live_in[&node].contains(local), "seed={seed}");
                    assert_eq!(liveness.live_out(node, local), live_out[&node].contains(local), "seed={seed}");
                }
            }
            let index = Analysis::nil_definition_index(&function, &nodes);
            for local in &locals {
                for &init in &nodes {
                    let mut saw_nil = false;
                    let mut invalid = false;
                    for &node in &nodes {
                        for statement in function.block(node).unwrap().iter() {
                            if statement.any_local_write(&mut |written| written == local) {
                                if node == init && Builder::is_nil_assignment(statement, local) {
                                    saw_nil = true;
                                } else {
                                    invalid = true;
                                }
                            }
                        }
                        invalid |= function.edges(node).any(|edge| edge.weight().arguments.iter()
                            .any(|(destination, _)| destination == local));
                    }
                    assert_eq!(index.get(local) == Some(&Some(init)), saw_nil && !invalid,
                        "nil seed={seed}, init={init:?}");
                }
            }
        }
    }

    #[test]
    fn deep_chain_has_one_interval_per_node_and_iterative_construction() {
        let mut function = Function::new(0);
        let nodes: Vec<_> = (0..20_000).map(|_| function.new_block()).collect();
        function.set_entry(nodes[0]);
        for pair in nodes.windows(2) {
            function.graph_mut().add_edge(pair[0], pair[1], BlockEdge::default());
        }
        let index = DominanceIndex::new(&function, nodes[0]);
        assert_eq!(index.intervals.len(), nodes.len());
        for pair in nodes.windows(2) {
            assert!(index.dominates(pair[0], pair[1]));
            assert!(!index.dominates(pair[1], pair[0]));
        }
    }
}

/// Immediate post-dominators of nodes whose paths cannot enter a closed,
/// non-terminating component. A virtual exit joins the real terminal blocks.
/// This preserves the previous fail-closed semantics without V squared sets.
struct PostDominators(Vec<PostDominator>);

/// A node's immediate post-dominator (a node index; the one past the last is
/// the virtual exit) and its depth in the tree, 0 for a node outside it.
#[derive(Clone, Copy, Default)]
struct PostDominator {
    parent: u32,
    depth: u32,
}

impl PostDominators {
    fn new(function: &Function, nodes: &[NodeIndex], reachable: &NodeSet) -> Self {
        let predecessors = |node| function.predecessor_blocks(node).filter(|prev| reachable.contains(prev));
        let is_terminal = |node| function.successor_blocks(node).next().is_none();
        let exit = function.graph().node_bound();
        let mut reaches_exit = vec![false; exit];
        let mut work = nodes.iter().copied().filter(|&node| is_terminal(node)).collect_vec();
        while let Some(node) = work.pop() {
            if !std::mem::replace(&mut reaches_exit[node.index()], true) {
                work.extend(predecessors(node));
            }
        }
        // A path that may enter a component never reaching the exit has no
        // post-dominator here; nor has any path into it.
        work.extend(nodes.iter().copied().filter(|node| !reaches_exit[node.index()]));
        let mut divergent = vec![false; exit];
        while let Some(node) = work.pop() {
            if !std::mem::replace(&mut divergent[node.index()], true) {
                work.extend(predecessors(node));
            }
        }

        // Cooper, Harvey and Kennedy over the reversed graph, whose root is
        // the virtual exit.
        const NONE: u32 = u32::MAX;
        let mut post = vec![NONE; exit + 1];
        let mut order = Vec::with_capacity(nodes.len());
        let mut stack = Vec::new();
        for &root in nodes.iter().filter(|&&node| !divergent[node.index()] && is_terminal(node)) {
            post[root.index()] = 0;
            stack.push((root, function.predecessor_blocks(root).detach()));
            while let Some((node, walker)) = stack.last_mut() {
                match walker.next_node(function.graph()) {
                    Some(next) => {
                        if post[next.index()] == NONE && reachable.contains(&next) && !divergent[next.index()] {
                            post[next.index()] = 0;
                            stack.push((next, function.predecessor_blocks(next).detach()));
                        }
                    }
                    None => {
                        post[node.index()] = order.len() as u32;
                        order.push(*node);
                        stack.pop();
                    }
                }
            }
        }
        post[exit] = order.len() as u32;
        let mut tree = vec![PostDominator { parent: NONE, depth: 0 }; exit + 1];
        tree[exit].parent = exit as u32;
        let mut changed = true;
        while changed {
            changed = false;
            for node in order.iter().rev() {
                let mut parent = if is_terminal(*node) { exit as u32 } else { NONE };
                for next in function.successor_blocks(*node) {
                    let mut next = next.index() as u32;
                    if tree[next as usize].parent == NONE { continue; }
                    if parent != NONE {
                        while next != parent {
                            while post[next as usize] < post[parent as usize] { next = tree[next as usize].parent; }
                            while post[parent as usize] < post[next as usize] { parent = tree[parent as usize].parent; }
                        }
                    }
                    parent = next;
                }
                if tree[node.index()].parent != parent {
                    tree[node.index()].parent = parent;
                    changed = true;
                }
            }
        }
        for node in order.iter().rev() {
            tree[node.index()].depth = tree[tree[node.index()].parent as usize].depth + 1;
        }
        tree.pop();
        Self(tree)
    }

    fn common(&self, mut a: NodeIndex, mut b: NodeIndex) -> Option<NodeIndex> {
        let depth = |node: NodeIndex| self.0.get(node.index()).map(|node| node.depth).filter(|&depth| depth != 0);
        let mut da = depth(a)?;
        let mut db = depth(b)?;
        let parent = |node: NodeIndex| Some(self.0[node.index()].parent as usize).filter(|&node| node < self.0.len()).map(NodeIndex::new);
        while a != b {
            if da >= db { a = parent(a)?; da -= 1; }
            else { b = parent(b)?; db -= 1; }
        }
        Some(a)
    }
}

#[cfg(test)]
mod postdom_regressions {
    use super::*;

    // Deliberately retain the former set-based definition as a small-graph
    // oracle, independent of the new reversed-graph tree implementation.
    fn reference(function: &Function, nodes: &[NodeIndex]) -> FxHashMap<NodeIndex, FxHashSet<NodeIndex>> {
        let universe: FxHashSet<_> = nodes.iter().copied().collect();
        let mut reaches = FxHashSet::default();
        let mut work: Vec<_> = nodes.iter().copied().filter(|&node| function.successor_blocks(node).next().is_none()).collect();
        while let Some(node) = work.pop() {
            if reaches.insert(node) { work.extend(function.predecessor_blocks(node)); }
        }
        let mut sets: FxHashMap<_, _> = nodes.iter().map(|&node|
            (node, if reaches.contains(&node) { universe.clone() } else { FxHashSet::default() })).collect();
        loop {
            let mut changed = false;
            for &node in nodes {
                let next: Vec<_> = function.successor_blocks(node).collect();
                let mut result = if next.is_empty() { [node].into_iter().collect() }
                    else if next.iter().any(|n| sets[n].is_empty()) { FxHashSet::default() }
                    else {
                        let mut result = sets[&next[0]].clone();
                        for other in next.iter().skip(1) { result.retain(|n| sets[other].contains(n)); }
                        result.insert(node); result
                    };
                if !reaches.contains(&node) { result.clear(); }
                if result != sets[&node] { sets.insert(node, result); changed = true; }
            }
            if !changed { return sets; }
        }
    }

    #[test]
    fn tree_matches_dataflow_on_branching_cycles_and_closed_components() {
        for seed in 0..96usize {
            let mut function = Function::new(0);
            let n = 2 + seed % 11;
            let all: Vec<_> = (0..n).map(|_| function.new_block()).collect();
            function.set_entry(all[0]);
            for i in 0..n {
                let mut edges = Vec::new();
                if (i * 13 + seed) % 4 != 0 { edges.push((all[(i + 1) % n], BlockEdge::new(BranchType::Then))); }
                if (i * 7 + seed) % 3 == 0 { edges.push((all[(i * 3 + seed) % n], BlockEdge::new(BranchType::Else))); }
                function.set_edges(all[i], edges);
            }
            let mut reachable = NodeSet::default(); let mut work = vec![all[0]];
            while let Some(node) = work.pop() { if reachable.insert(node) { work.extend(function.successor_blocks(node)); } }
            let nodes: Vec<_> = all.into_iter().filter(|node| reachable.contains(node)).collect();
            let tree = PostDominators::new(&function, &nodes, &reachable);
            let sets = reference(&function, &nodes);
            for &a in &nodes { for &b in &nodes {
                let expected = if a == b { Some(a) } else {
                    let common: FxHashSet<_> = sets[&a].intersection(&sets[&b]).copied().collect();
                    common.iter().copied().find(|candidate| common.iter().all(|other| sets[candidate].contains(other)))
                };
                assert_eq!(common_postdominator(&[a,b], &tree), expected, "seed={seed}, nodes={a:?}/{b:?}");
            } }
        }
    }

    #[test]
    fn long_chain_uses_one_parent_and_depth_per_node() {
        let mut function = Function::new(0);
        let nodes: Vec<_> = (0..4096).map(|_| function.new_block()).collect();
        function.set_entry(nodes[0]);
        for pair in nodes.windows(2) { function.set_edges(pair[0], vec![(pair[1], BlockEdge::default())]); }
        let tree = PostDominators::new(&function, &nodes, &nodes.iter().copied().collect());
        assert_eq!(tree.0.len(), nodes.len());
        assert_eq!(tree.common(nodes[0], nodes[2048]), Some(nodes[2048]));
    }
}

fn collect_closure_captures(
    closure: &ast::Closure,
    captured: &mut FxHashSet<RcLocal>,
    seen_closures: &mut FxHashSet<usize>,
) {
    // The same function body may be shared by multiple closure sites while
    // each site carries a distinct upvalue vector.  Account for this
    // occurrence's captures before using the body identity as a recursion
    // guard.
    captured.extend(closure.upvalues.iter().map(|upvalue| match upvalue {
        ast::Upvalue::Copy(local) | ast::Upvalue::Ref(local) => local.clone(),
    }));
    let identity = closure.function.0.as_ptr() as usize;
    if !seen_closures.insert(identity) {
        return;
    }
    let function = closure.function.lock();
    let body = &function.body;
    collect_block_captures_with_seen(&body, captured, seen_closures);
}

fn collect_block_captures_with_seen(
    block: &Block,
    captured: &mut FxHashSet<RcLocal>,
    seen_closures: &mut FxHashSet<usize>,
) {
    for statement in block.iter() {
        collect_statement_captures_with_seen(statement, captured, seen_closures);
    }
}

fn collect_rvalue_captures(value: &RValue, captured: &mut FxHashSet<RcLocal>) {
    let mut seen_closures = FxHashSet::default();
    collect_rvalue_captures_with_seen(value, captured, &mut seen_closures);
}

fn collect_rvalue_captures_with_seen(
    value: &RValue,
    captured: &mut FxHashSet<RcLocal>,
    seen_closures: &mut FxHashSet<usize>,
) {
    // The traversal visits nested expressions but not the root value.
    if let RValue::Closure(closure) = value {
        collect_closure_captures(closure, captured, seen_closures);
    }
    value.traverse_rvalues_ref(&mut |nested| {
        if let RValue::Closure(closure) = nested {
            collect_closure_captures(closure, captured, seen_closures);
        }
    });
}

fn collect_statement_captures(statement: &Statement, captured: &mut FxHashSet<RcLocal>) {
    let mut seen_closures = FxHashSet::default();
    collect_statement_captures_with_seen(statement, captured, &mut seen_closures);
}

fn collect_statement_captures_with_seen(
    statement: &Statement,
    captured: &mut FxHashSet<RcLocal>,
    seen_closures: &mut FxHashSet<usize>,
) {
    statement.traverse_rvalues_ref(&mut |value| {
        if let RValue::Closure(closure) = value {
            collect_closure_captures(closure, captured, seen_closures);
        }
    });
    match statement {
        // `Traverse` intentionally stops at structured statement bodies, so
        // inspect those blocks explicitly to find closures hidden behind an
        // `If`, loop, or already-structured generic-for node.
        Statement::If(node) => {
            collect_block_captures_with_seen(&node.then_block.lock(), captured, seen_closures);
            collect_block_captures_with_seen(&node.else_block.lock(), captured, seen_closures);
        }
        Statement::While(node) => {
            collect_block_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        Statement::Repeat(node) => {
            collect_block_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        Statement::NumericFor(node) => {
            collect_block_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        Statement::GenericFor(node) => {
            collect_block_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        _ => {}
    }
}

fn block_has_rewritten_closure(block: &Block, rewrite: &FxHashMap<RcLocal, RcLocal>) -> bool {
    !rewrite.is_empty() && block.iter().any(|statement|
        CaptureQuery::new(false, &|local| rewrite.contains_key(local)).statement(statement))
}

fn statement_captures_any(statement: &Statement, locals: &[RcLocal]) -> bool {
    !locals.is_empty() && CaptureQuery::new(false, &|local| locals.contains(local)).statement(statement)
}

fn rvalue_captures_any(value: &RValue, locals: &[RcLocal]) -> bool {
    !locals.is_empty() && CaptureQuery::new(false, &|local| locals.contains(local)).expression(value)
}

fn collect_closure_ref_captures(
    closure: &ast::Closure,
    captured: &mut FxHashSet<RcLocal>,
    seen_closures: &mut FxHashSet<usize>,
) {
    captured.extend(closure.upvalues.iter().filter_map(|upvalue| match upvalue {
        ast::Upvalue::Ref(local) => Some(local.clone()),
        ast::Upvalue::Copy(_) => None,
    }));
    let identity = closure.function.0.as_ptr() as usize;
    if !seen_closures.insert(identity) {
        return;
    }
    let function = closure.function.lock();
    let body = &function.body;
    collect_block_ref_captures_with_seen(&body, captured, seen_closures);
}

fn collect_block_ref_captures_with_seen(
    block: &Block,
    captured: &mut FxHashSet<RcLocal>,
    seen_closures: &mut FxHashSet<usize>,
) {
    for statement in block.iter() {
        collect_statement_ref_captures_with_seen(statement, captured, seen_closures);
    }
}

fn collect_statement_ref_captures_with_seen(
    statement: &Statement,
    captured: &mut FxHashSet<RcLocal>,
    seen_closures: &mut FxHashSet<usize>,
) {
    statement.traverse_rvalues_ref(&mut |value| {
        if let RValue::Closure(closure) = value {
            collect_closure_ref_captures(closure, captured, seen_closures);
        }
    });
    match statement {
        Statement::If(node) => {
            collect_block_ref_captures_with_seen(&node.then_block.lock(), captured, seen_closures);
            collect_block_ref_captures_with_seen(&node.else_block.lock(), captured, seen_closures);
        }
        Statement::While(node) => {
            collect_block_ref_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        Statement::Repeat(node) => {
            collect_block_ref_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        Statement::NumericFor(node) => {
            collect_block_ref_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        Statement::GenericFor(node) => {
            collect_block_ref_captures_with_seen(&node.block.lock(), captured, seen_closures);
        }
        _ => {}
    }
}

/// Whether nothing a statement of the outer CFG holds can still be published
/// (see [`ProofCensus`]): it has no block of its own, and every function it
/// creates, at any depth, has its lowered body already. A body lowered apart
/// appears once and whole, so only then may an answer about the statement's
/// captures be kept between queries.
fn settled(statement: &Statement) -> bool {
    fn body(block: &Block, seen: &mut FxHashSet<usize>) -> bool {
        block.iter().all(|statement| {
            closures(statement, seen)
                && match statement {
                    Statement::If(node) => body(&node.then_block.lock(), seen) && body(&node.else_block.lock(), seen),
                    Statement::While(node) => body(&node.block.lock(), seen),
                    Statement::Repeat(node) => body(&node.block.lock(), seen),
                    Statement::NumericFor(node) => body(&node.block.lock(), seen),
                    Statement::GenericFor(node) => body(&node.block.lock(), seen),
                    _ => true,
                }
        })
    }
    fn closures(statement: &Statement, seen: &mut FxHashSet<usize>) -> bool {
        let mut settled = true;
        statement.traverse_rvalues_ref(&mut |value| {
            if settled
                && let RValue::Closure(closure) = value
                && seen.insert(closure.function.0.as_ptr() as usize)
            {
                let function = closure.function.lock();
                settled = function.lowered && body(&function.body, seen);
            }
        });
        settled
    }
    !matches!(statement, Statement::If(_) | Statement::While(_) | Statement::Repeat(_)
        | Statement::NumericFor(_) | Statement::GenericFor(_))
        && closures(statement, &mut FxHashSet::default())
}

fn collect_rvalue_ref_captures(value: &RValue, captured: &mut FxHashSet<RcLocal>) {
    let mut seen_closures = FxHashSet::default();
    if let RValue::Closure(closure) = value {
        collect_closure_ref_captures(closure, captured, &mut seen_closures);
    }
    value.traverse_rvalues_ref(&mut |nested| {
        if let RValue::Closure(closure) = nested {
            collect_closure_ref_captures(closure, captured, &mut seen_closures);
        }
    });
}

fn statement_has_ref_capture_of(statement: &Statement, locals: &[RcLocal]) -> bool {
    !locals.is_empty() && CaptureQuery::new(true, &|local| locals.contains(local)).statement(statement)
}

fn rvalue_has_ref_capture_of(value: &RValue, locals: &[RcLocal]) -> bool {
    !locals.is_empty() && CaptureQuery::new(true, &|local| locals.contains(local)).expression(value)
}

/// Boolean queries do not need an owning set of every captured local. Keep body
/// observations scoped to this call: another worker may publish a descendant
/// between calls. In particular, check every site's upvalues before deduplicating
/// its shared body, exactly like the collectors above.
struct CaptureQuery<'a> {
    ref_only: bool,
    matches: &'a dyn Fn(&RcLocal) -> bool,
    seen_closures: FxHashSet<usize>,
}

impl<'a> CaptureQuery<'a> {
    fn new(ref_only: bool, matches: &'a dyn Fn(&RcLocal) -> bool) -> Self {
        Self { ref_only, matches, seen_closures: FxHashSet::default() }
    }

    fn closure(&mut self, closure: &ast::Closure) -> bool {
        if closure.upvalues.iter().any(|upvalue| match upvalue {
            ast::Upvalue::Ref(local) => (self.matches)(local),
            ast::Upvalue::Copy(local) => !self.ref_only && (self.matches)(local),
        }) { return true; }
        if !self.seen_closures.insert(closure.function.0.as_ptr() as usize) { return false; }
        self.block(&closure.function.lock().body)
    }

    fn nested(&mut self, owner: &impl Traverse) -> bool {
        !owner.visit_lvalues(&mut |value| !self.nested(value))
            || !owner.visit_rvalues(&mut |value| !self.expression(value))
    }

    fn expression(&mut self, value: &RValue) -> bool {
        if let RValue::Closure(closure) = value && self.closure(closure) { return true; }
        self.nested(value)
    }

    fn block(&mut self, block: &Block) -> bool {
        block.iter().any(|statement| self.statement(statement))
    }

    fn statement(&mut self, statement: &Statement) -> bool {
        if self.nested(statement) { return true; }
        match statement {
            Statement::If(node) => self.block(&node.then_block.lock()) || self.block(&node.else_block.lock()),
            Statement::While(node) => self.block(&node.block.lock()),
            Statement::Repeat(node) => self.block(&node.block.lock()),
            Statement::NumericFor(node) => self.block(&node.block.lock()),
            Statement::GenericFor(node) => self.block(&node.block.lock()),
            _ => false,
        }
    }
}

#[cfg(test)]
mod capture_query_tests {
    use super::*;

    #[test]
    fn boolean_capture_queries_match_collectors_and_observe_published_bodies() {
        let locals: Vec<_> = (0..6).map(|_| RcLocal::default()).collect();
        let shared = ast::Closure { node_origin: Default::default(), function: Default::default(),
            upvalues: vec![ast::Upvalue::Copy(locals[0].clone())] };
        let mut second = shared.clone();
        second.upvalues = vec![ast::Upvalue::Ref(locals[1].clone())];
        let nested = ast::Closure { node_origin: Default::default(), function: Default::default(),
            upvalues: vec![ast::Upvalue::Ref(locals[2].clone()), ast::Upvalue::Copy(locals[3].clone())] };
        let branch = If::new(Literal::Boolean(true).into(), Block(vec![
            ast::Return::new(vec![second.clone().into()]).into(),
        ]), Block::default());
        let expression: RValue = ast::Table(vec![(None, shared.clone().into()), (None, second.into())], Default::default(), Default::default()).into();
        let indexed: Statement = Assign::new(vec![ast::Index::new(ast::Global::from("items").into(), expression.clone()).into()],
            vec![Literal::Nil.into()]).into();
        for publish in [false, true] {
            if publish {
                shared.function.lock().body.push(ast::Return::new(vec![nested.clone().into()]).into());
            }
            for statement in [ast::Return::new(vec![expression.clone()]).into(), branch.clone().into(), indexed.clone()] {
                let mut all = FxHashSet::default();
                let mut refs = FxHashSet::default();
                collect_statement_captures(&statement, &mut all);
                collect_statement_ref_captures_with_seen(&statement, &mut refs, &mut FxHashSet::default());
                for mask in 0..(1 << locals.len()) {
                    let query: Vec<_> = locals.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, l)| l.clone()).collect();
                    assert_eq!(statement_captures_any(&statement, &query), query.iter().any(|l| all.contains(l)));
                    assert_eq!(statement_has_ref_capture_of(&statement, &query), query.iter().any(|l| refs.contains(l)));
                }
            }
            for value in [expression.clone(), shared.clone().into()] {
                let mut all = FxHashSet::default();
                let mut refs = FxHashSet::default();
                collect_rvalue_captures(&value, &mut all);
                collect_rvalue_ref_captures(&value, &mut refs);
                for local in &locals {
                    assert_eq!(rvalue_captures_any(&value, std::slice::from_ref(local)), all.contains(local));
                    assert_eq!(rvalue_has_ref_capture_of(&value, std::slice::from_ref(local)), refs.contains(local));
                }
            }
        }
        assert!(rvalue_has_ref_capture_of(&shared.into(), std::slice::from_ref(&locals[2])));
    }

    #[test]
    fn direct_capture_match_does_not_scan_or_lock_the_remaining_body() {
        let local = RcLocal::default();
        let closure = ast::Closure { node_origin: Default::default(), function: Default::default(),
            upvalues: vec![ast::Upvalue::Ref(local.clone())] };
        // The old eager collector would lock this body despite already finding
        // the answer. A borrowed, nonblocking predicate needs no such lock.
        let function = closure.function.clone();
        let _held = function.lock();
        let value: RValue = closure.into();
        assert!(rvalue_captures_any(&value, std::slice::from_ref(&local)));
        assert!(rvalue_has_ref_capture_of(&value, std::slice::from_ref(&local)));
    }
}

fn closure_contains_close(closure: &ast::Closure, seen_closures: &mut FxHashSet<usize>) -> bool {
    let identity = closure.function.0.as_ptr() as usize;
    if !seen_closures.insert(identity) {
        return false;
    }
    let function = closure.function.lock();
    let body = &function.body;
    block_contains_close_with_seen(&body, seen_closures)
}

fn block_contains_close(block: &Block) -> bool {
    block_contains_close_with_seen(block, &mut FxHashSet::default())
}

fn rvalue_contains_close(value: &RValue) -> bool {
    let mut seen_closures = FxHashSet::default();
    rvalue_contains_close_with_seen(value, &mut seen_closures)
}

fn rvalue_contains_close_with_seen(value: &RValue, seen_closures: &mut FxHashSet<usize>) -> bool {
    if let RValue::Closure(closure) = value {
        if closure_contains_close(closure, seen_closures) {
            return true;
        }
    }
    let mut nested_close = false;
    value.traverse_rvalues_ref(&mut |nested| {
        if !nested_close {
            if let RValue::Closure(closure) = nested {
                nested_close = closure_contains_close(closure, seen_closures);
            }
        }
    });
    nested_close
}

fn block_contains_close_with_seen(block: &Block, seen_closures: &mut FxHashSet<usize>) -> bool {
    block
        .iter()
        .any(|statement| statement_contains_close_with_seen(statement, seen_closures))
}

fn statement_contains_close_with_seen(
    statement: &Statement,
    seen_closures: &mut FxHashSet<usize>,
) -> bool {
    if matches!(statement, Statement::Close(_)) {
        return true;
    }
    let mut nested_close = false;
    statement.traverse_rvalues_ref(&mut |value| {
        if !nested_close {
            if let RValue::Closure(closure) = value {
                nested_close = closure_contains_close(closure, seen_closures);
            }
        }
    });
    if nested_close {
        return true;
    }
    match statement {
        Statement::If(node) => {
            block_contains_close_with_seen(&node.then_block.lock(), seen_closures)
                || block_contains_close_with_seen(&node.else_block.lock(), seen_closures)
        }
        Statement::While(node) => block_contains_close_with_seen(&node.block.lock(), seen_closures),
        Statement::Repeat(node) => {
            block_contains_close_with_seen(&node.block.lock(), seen_closures)
        }
        Statement::NumericFor(node) => {
            block_contains_close_with_seen(&node.block.lock(), seen_closures)
        }
        Statement::GenericFor(node) => {
            block_contains_close_with_seen(&node.block.lock(), seen_closures)
        }
        _ => false,
    }
}

fn closure_contains_unlowered_control(
    closure: &ast::Closure,
    seen_closures: &mut FxHashSet<usize>,
) -> bool {
    let identity = closure.function.0.as_ptr() as usize;
    if !seen_closures.insert(identity) {
        return false;
    }
    let function = closure.function.lock();
    let body = &function.body;
    block_contains_unlowered_control_with_seen(&body, seen_closures)
}

pub(crate) fn rvalue_contains_unlowered_control(value: &RValue) -> bool {
    let mut seen_closures = FxHashSet::default();
    rvalue_contains_unlowered_control_with_seen(value, &mut seen_closures)
}

fn rvalue_contains_unlowered_control_with_seen(
    value: &RValue,
    seen_closures: &mut FxHashSet<usize>,
) -> bool {
    if let RValue::Closure(closure) = value {
        if closure_contains_unlowered_control(closure, seen_closures) {
            return true;
        }
    }
    let mut nested_control = false;
    value.traverse_rvalues_ref(&mut |nested| {
        if !nested_control {
            if let RValue::Closure(closure) = nested {
                nested_control = closure_contains_unlowered_control(closure, seen_closures);
            }
        }
    });
    nested_control
}

fn block_contains_unlowered_control_with_seen(
    block: &Block,
    seen_closures: &mut FxHashSet<usize>,
) -> bool {
    block
        .iter()
        .any(|statement| statement_contains_unlowered_control_with_seen(statement, seen_closures))
}

/// Recursively detect VM loop markers in an arbitrary AST block.  This is
/// shared with the certified fallback, which must reject markers hidden in
/// closure bodies and edge expressions just as the source-like preflight does.
pub(crate) fn block_contains_unlowered_control(block: &Block) -> bool {
    let mut seen_closures = FxHashSet::default();
    block_contains_unlowered_control_with_seen(block, &mut seen_closures)
}

fn statement_contains_unlowered_control_with_seen(
    statement: &Statement,
    seen_closures: &mut FxHashSet<usize>,
) -> bool {
    statement_contains_unlowered_control_with_seen_mode(statement, seen_closures, true)
}

fn statement_contains_unlowered_control_with_seen_mode(
    statement: &Statement,
    seen_closures: &mut FxHashSet<usize>,
    include_root_marker: bool,
) -> bool {
    let is_root_marker = matches!(
        statement,
        Statement::NumForInit(_)
            | Statement::NumForNext(_)
            | Statement::GenericForInit(_)
            | Statement::GenericForNext(_)
    );
    // Even when the marker itself is consumed by the outer CFG pass, its RHS
    // may contain a closure.  Scan nested values before applying the
    // root-marker exception so hidden protocol markers cannot bypass the
    // preflight.
    let mut nested_control = false;
    statement.traverse_rvalues_ref(&mut |value| {
        if !nested_control {
            if let RValue::Closure(closure) = value {
                nested_control = closure_contains_unlowered_control(closure, seen_closures);
            }
        }
    });
    if nested_control || (include_root_marker && is_root_marker) {
        return true;
    }
    match statement {
        Statement::If(node) => {
            block_contains_unlowered_control_with_seen(&node.then_block.lock(), seen_closures)
                || block_contains_unlowered_control_with_seen(
                    &node.else_block.lock(),
                    seen_closures,
                )
        }
        Statement::While(node) => {
            block_contains_unlowered_control_with_seen(&node.block.lock(), seen_closures)
        }
        Statement::Repeat(node) => {
            block_contains_unlowered_control_with_seen(&node.block.lock(), seen_closures)
        }
        Statement::NumericFor(node) => {
            block_contains_unlowered_control_with_seen(&node.block.lock(), seen_closures)
        }
        Statement::GenericFor(node) => {
            block_contains_unlowered_control_with_seen(&node.block.lock(), seen_closures)
        }
        _ => false,
    }
}

/// Whether a statement of `block` closes upvalues or holds others: the
/// bodies of its closures (when any can hold a closure) or blocks of its own.
/// Nested functions are lowered apart, so the bodies seen here are empty
/// unless another worker published one already.
fn block_hides_statements(block: &Block, may_hold_closures: bool) -> bool {
    let nonempty = |block: &triomphe::Arc<parking_lot::Mutex<Block>>| !block.lock().is_empty();
    block.iter().any(|statement| {
        let nested = match statement {
            Statement::Close(_) => true,
            Statement::If(node) => nonempty(&node.then_block) || nonempty(&node.else_block),
            Statement::While(node) => nonempty(&node.block),
            Statement::Repeat(node) => nonempty(&node.block),
            Statement::NumericFor(node) => nonempty(&node.block),
            Statement::GenericFor(node) => nonempty(&node.block),
            _ => false,
        };
        let mut bodies = false;
        if may_hold_closures && !nested {
            statement.traverse_rvalues_ref(&mut |value| {
                if let RValue::Closure(closure) = value {
                    bodies |= !closure.function.lock().body.is_empty();
                }
            });
        }
        nested || bodies
    })
}

fn block_contains_hidden_unlowered_control(block: &Block) -> bool {
    let mut seen_closures = FxHashSet::default();
    block.iter().any(|statement| {
        // The top-level CFG markers are consumed by this pass; only markers
        // hidden in an already-structured child block or closure body make the
        // resulting source-like AST incomplete.
        let is_root_marker = matches!(
            statement,
            Statement::NumForInit(_)
                | Statement::NumForNext(_)
                | Statement::GenericForInit(_)
                | Statement::GenericForNext(_)
        );
        statement_contains_unlowered_control_with_seen_mode(
            statement,
            &mut seen_closures,
            !is_root_marker,
        )
    })
}

impl Analysis {
    fn new(function: &Function) -> Option<Self> {
        Self::build(function, false)
    }

    /// With `preparation_headers`, a `while` header may end with a nested
    /// loop's preparation (see `find_while_loops`).
    fn build(function: &Function, preparation_headers: bool) -> Option<Self> {
        let entry = function.entry().as_ref().copied()?;
        let mut reachable = NodeSet::default();
        let mut work = vec![entry];
        while let Some(node) = work.pop() {
            if !reachable.insert(node) {
                continue;
            }
            work.extend(function.successor_blocks(node));
        }
        let mut nodes = reachable.nodes.clone();
        nodes.sort_unstable();

        // Edge arguments are SSA phi copies.  They are sourceable when the
        // destination is a local and the source block actually branches; a
        // parallel assignment is emitted on the edge below.  Reject malformed
        // transfers (duplicate destinations or a transfer after a terminal
        // statement) instead of silently dropping a value.
        let transfers = function.graph().edge_weights().any(|edge| !edge.arguments.is_empty());
        for node in nodes.iter().filter(|_| transfers) {
            let has_terminal = function.block(*node).is_some_and(|block| {
                block.last().is_some_and(|statement| {
                    matches!(
                        statement,
                        Statement::Return(_)
                            | Statement::Break(_)
                            | Statement::Continue(_)
                            | Statement::Goto(_)
                    )
                })
            });
            for edge in function.edges(*node) {
                if edge.weight().arguments.is_empty() {
                    continue;
                }
                if has_terminal {
                    return None;
                }
                let mut destinations = FxHashSet::default();
                if edge
                    .weight()
                    .arguments
                    .iter()
                    .any(|(destination, _)| !destinations.insert(destination.clone()))
                {
                    return None;
                }
            }
        }

        let dominators = DominanceIndex::new(function, entry);
        let post_dominators = Self::post_dominators(function, &nodes, &reachable);
        let (loops_by_init, loops_by_header) =
            Self::find_generic_loops(function, &nodes, &reachable, &dominators, &post_dominators)?;
        let (numeric_loops_by_init, numeric_loops_by_header) =
            Self::find_numeric_loops(function, &nodes, &reachable, &dominators, &post_dominators);
        let while_loops_by_header = Self::find_while_loops(
            function, &nodes, &reachable, &dominators, &post_dominators, preparation_headers,
            [&loops_by_header, &numeric_loops_by_header],
        );
        Some(Self {
            reachable,
            nodes,
            post_dominators,
            liveness: OnceCell::new(),
            loops_by_init,
            loops_by_header,
            numeric_loops_by_init,
            numeric_loops_by_header,
            while_loops_by_header,
            nil_definitions: OnceCell::new(),
            proof_census: OnceCell::new(),
            loop_census: OnceCell::new(),
            captured_by: OnceCell::new(),
            block_captures: Default::default(),
            statement_ref_captures: Default::default(),
            dominators,
        })
    }

    fn liveness(&self, function: &Function) -> &Liveness {
        // Only the immutable outer CFG's reads and writes are examined; nested
        // block/closure bodies are deliberately opaque to LocalRw.
        self.liveness.get_or_init(|| Self::compute_liveness(function, &self.nodes, &self.reachable))
    }

    fn proof_census(&self, function: &Function) -> &ProofCensus {
        self.proof_census.get_or_init(|| ProofCensus::new(function, &self.nodes, None))
    }

    /// The census of the loops' own locals, which nearly all proofs ask about.
    fn loop_census(&self, function: &Function) -> &ProofCensus {
        self.loop_census.get_or_init(|| {
            let mut tracked = FxHashSet::default();
            for info in self.loops_by_init.values().chain(self.numeric_loops_by_init.values()) {
                tracked.extend(info.res_locals.iter().map(RcLocal::stable_id));
                tracked.extend(info.numeric.iter().flat_map(|numeric| [&numeric.initial_counter, &numeric.counter]).map(RcLocal::stable_id));
                let init = function.block(info.init).and_then(|block| block.iter().find_map(|statement| statement.as_generic_for_init()));
                tracked.extend(init.into_iter().flat_map(|init| &init.0.left).filter_map(LValue::as_local).map(RcLocal::stable_id));
            }
            ProofCensus::new(function, &self.nodes, Some(tracked))
        })
    }

    /// Whether a closure made in a node of `scope` captures one of `locals`;
    /// on an edge from one only where `edges`. A closure's body names the
    /// cells it shares with the function once the bodies are linked, after
    /// this: its captures stay those of its creation.
    fn captured_in(&self, function: &Function, locals: &[RcLocal], edges: bool, scope: impl Fn(NodeIndex) -> bool) -> bool {
        let captured_by = self.captured_by.get_or_init(|| {
            let mut captured_by: FxHashMap<RcLocal, Vec<ProofSite>> = FxHashMap::default();
            for &site in &self.loop_census(function).dynamic_captures {
                let mut captures = FxHashSet::default();
                match site {
                    ProofSite::Statement(node, index) => collect_statement_captures(&function.block(node).unwrap()[index], &mut captures),
                    ProofSite::Edge(_, edge, index) => collect_rvalue_captures(
                        &function.graph().edge_weight(edge).unwrap().arguments[index].1, &mut captures),
                }
                for local in captures {
                    captured_by.entry(local).or_default().push(site);
                }
            }
            captured_by
        });
        locals.iter().filter_map(|local| captured_by.get(local)).flatten()
            .any(|&site| (edges || matches!(site, ProofSite::Statement(..))) && scope(site.node()))
    }

    /// [`collect_block_captures_with_seen`] of `block`, the block of `node`,
    /// as it was when first asked. A body another worker publishes later is
    /// not seen: an answer from before it appeared is one the loop proof has
    /// to be right with anyway, since the body could as well appear after
    /// the last question.
    fn block_captures(&self, node: NodeIndex, block: &Block) -> std::rc::Rc<FxHashSet<RcLocal>> {
        if let Some(captures) = self.block_captures.borrow().get(&node) {
            return captures.clone();
        }
        let mut captures = FxHashSet::default();
        collect_block_captures_with_seen(block, &mut captures, &mut FxHashSet::default());
        let captures = std::rc::Rc::new(captures);
        self.block_captures.borrow_mut().insert(node, captures.clone());
        captures
    }

    fn proof_nodes(&self, function: &Function, locals: impl IntoIterator<Item = u64>, access: u8) -> Vec<NodeIndex> {
        #[cfg(test)]
        if REFERENCE_VISITED.with(std::cell::Cell::get) { return self.nodes.clone(); }
        let locals = locals.into_iter().collect_vec();
        let loops = self.loop_census(function);
        let tracked = loops.tracked.as_ref().unwrap();
        let census = if locals.iter().all(|local| tracked.contains(local)) { loops } else { self.proof_census(function) };
        let nodes = census.nodes(locals.iter().copied(), access);
        #[cfg(test)]
        self.assert_proof_nodes_cover_queries(function, &locals, access, &nodes);
        nodes
    }

    #[cfg(test)]
    fn assert_proof_nodes_cover_queries(&self, function: &Function, locals: &[u64], access: u8, candidates: &[NodeIndex]) {
        let contains = |local: &RcLocal| locals.contains(&local.stable_id());
        for &node in &self.nodes {
            if candidates.contains(&node) { continue; }
            let block_match = function.block(node).is_some_and(|block| block.iter().any(|statement| {
                (access & PROOF_READ != 0 && statement.values_read().into_iter().any(contains))
                    || (access & PROOF_WRITE != 0 && statement.values_written().into_iter().any(contains))
                    || {
                        let mut captures = FxHashSet::default();
                        if access & PROOF_CAPTURE != 0 { collect_statement_captures(statement, &mut captures); }
                        if access & PROOF_REF_CAPTURE != 0 {
                            collect_statement_ref_captures_with_seen(statement, &mut captures, &mut FxHashSet::default());
                        }
                        captures.iter().any(contains)
                    }
            }));
            let edge_match = function.edges(node).any(|edge| edge.weight().arguments.iter().any(|(destination, value)| {
                (access & PROOF_WRITE != 0 && contains(destination))
                    || (access & PROOF_READ != 0 && value.values_read().into_iter().any(contains))
                    || {
                        let mut captures = FxHashSet::default();
                        if access & PROOF_CAPTURE != 0 { collect_rvalue_captures(value, &mut captures); }
                        if access & PROOF_REF_CAPTURE != 0 { collect_rvalue_ref_captures(value, &mut captures); }
                        captures.iter().any(contains)
                    }
            }));
            assert!(!block_match && !edge_match, "proof census omitted node {node:?}, access={access}");
        }
    }

    fn nil_definition_index(
        function: &Function,
        nodes: &[NodeIndex],
    ) -> FxHashMap<RcLocal, Option<NodeIndex>> {
        let mut definitions = FxHashMap::default();
        for &node in nodes {
            if let Some(block) = function.block(node) {
                for candidate in block.iter() {
                    for written in candidate.values_written() {
                        let definition = Builder::is_nil_assignment(candidate, written).then_some(node);
                        definitions.entry(written.clone())
                            .and_modify(|previous| {
                                if *previous != definition { *previous = None; }
                            })
                            .or_insert(definition);
                    }
                }
            }
            for edge in function.edges(node) {
                for (destination, _) in &edge.weight().arguments {
                    definitions.insert(destination.clone(), None);
                }
            }
        }
        definitions
    }

    /// Standard backwards liveness over the complete reachable CFG.  Unlike
    /// the old `visited` heuristic, this fixed point follows loop backedges.
    /// Edge arguments are parallel transfers: their destinations are defined
    /// on the edge and their right-hand sides are read after branch selection.
    /// The least fixed point is unique, so dense bit rows give exactly the
    /// sets of the former hashed worklist.
    fn compute_liveness(function: &Function, nodes: &[NodeIndex], reachable: &NodeSet) -> Liveness {
        let mut ids = FxHashMap::<u64, u32>::default();
        let mut id = |local: &RcLocal| {
            let next = ids.len() as u32;
            *ids.entry(local.stable_id()).or_insert(next)
        };
        let slot = nodes.iter().enumerate().map(|(index, &node)| (node, index)).collect::<FxHashMap<_, _>>();
        let (mut uses, mut defs, mut sources, mut destinations) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut incoming = vec![Vec::new(); nodes.len()];
        let mut edges = 0;
        for (index, &node) in nodes.iter().enumerate() {
            let at = index as u32;
            if let Some(block) = function.block(node) {
                let mut written = FxHashSet::default();
                for statement in block.iter() {
                    statement.visit_local_reads(&mut |read| {
                        let read = id(read);
                        if !written.contains(&read) {
                            uses.push((read, at));
                        }
                        true
                    });
                    statement.visit_local_writes(&mut |local| {
                        let local = id(local);
                        written.insert(local);
                        defs.push((local, at));
                        true
                    });
                }
            }
            for edge in function.edges(node).filter(|edge| reachable.contains(&edge.target())) {
                for (destination, value) in &edge.weight().arguments {
                    destinations.push((id(destination), edges as u32));
                    value.visit_local_reads(&mut |read| {
                        sources.push((id(read), at));
                        true
                    });
                }
                incoming[slot[&edge.target()]].push((index, edges));
                edges += 1;
            }
        }
        for facts in [&mut uses, &mut defs, &mut sources, &mut destinations] {
            facts.sort_unstable();
            facts.dedup();
        }
        let scratch = LivenessScratch {
            defined: vec![0; nodes.len()],
            assigned: vec![0; edges],
            entered: vec![0; nodes.len()],
            exited: vec![0; nodes.len()],
            work: Vec::new(),
        };
        Liveness {
            rows: cfg::live_blocks::Rows::new(ids.len(), nodes.len()),
            ids,
            slot,
            incoming,
            uses,
            defs,
            sources,
            destinations,
            scratch: std::cell::RefCell::new(scratch),
        }
    }

    #[cfg(test)]
    fn liveness_reference(
        function: &Function,
        nodes: &[NodeIndex],
        reachable: &NodeSet,
    ) -> (
        FxHashMap<NodeIndex, FxHashSet<RcLocal>>,
        FxHashMap<NodeIndex, FxHashSet<RcLocal>>,
    ) {
        let mut uses = FxHashMap::default();
        let mut defs = FxHashMap::default();
        for node in nodes {
            let mut node_uses = FxHashSet::default();
            let mut node_defs = FxHashSet::default();
            if let Some(block) = function.block(*node) {
                for statement in block.iter() {
                    for read in statement.values_read() {
                        if !node_defs.contains(read) {
                            node_uses.insert(read.clone());
                        }
                    }
                    node_defs.extend(statement.values_written().into_iter().cloned());
                }
            }
            uses.insert(*node, node_uses);
            defs.insert(*node, node_defs);
        }

        let mut live_in = nodes
            .iter()
            .copied()
            .map(|node| (node, FxHashSet::default()))
            .collect::<FxHashMap<_, _>>();
        let mut live_out = live_in.clone();
        let mut work = std::collections::VecDeque::from(nodes.iter().rev().copied().collect_vec());
        let mut queued = nodes.iter().copied().collect::<FxHashSet<_>>();
        while let Some(node) = work.pop_front() {
            queued.remove(&node);
            let mut next_out = FxHashSet::default();
            for edge in function
                .edges(node)
                .filter(|edge| reachable.contains(&edge.target()))
            {
                let mut edge_live = live_in[&edge.target()].clone();
                // Edge arguments are simultaneous parallel copies.  Remove
                // every destination before adding any source, otherwise a
                // swap (`a <- b, b <- a`) would erase `b` while processing
                // the second pair and under-approximate edge liveness.
                for (destination, _) in &edge.weight().arguments {
                    edge_live.remove(destination);
                }
                for (_, value) in &edge.weight().arguments {
                    edge_live.extend(value.values_read().into_iter().cloned());
                }
                next_out.extend(edge_live);
            }
            let mut next_in = uses[&node].clone();
            next_in.extend(
                next_out
                    .iter()
                    .filter(|local| !defs[&node].contains(*local))
                    .cloned(),
            );
            if next_out != live_out[&node] || next_in != live_in[&node] {
                live_out.insert(node, next_out);
                live_in.insert(node, next_in);
                for predecessor in function
                    .predecessor_blocks(node)
                    .filter(|predecessor| reachable.contains(predecessor))
                {
                    if queued.insert(predecessor) {
                        work.push_back(predecessor);
                    }
                }
            }
        }
        (live_in, live_out)
    }

    /// Collect closure captures that can be established before a particular
    /// generic-for preparation executes.  A whole-function capture set is too
    /// broad: a closure created only in the loop body or after the loop cannot
    /// observe the iterator preparation.  Reverse reachability from the init
    /// block keeps the guard precise while still covering an indirect local
    /// callable initialized on any predecessor path.
    fn ref_captured_locals_before_init(
        &self,
        function: &Function,
        init: NodeIndex,
    ) -> FxHashSet<RcLocal> {
        #[cfg(test)]
        if REFERENCE_VISITED.with(std::cell::Cell::get) {
            return self.ref_captured_locals_before_init_reference(function, init);
        }
        let candidates = &self.loop_census(function).dynamic_captures;
        if candidates.is_empty() { return FxHashSet::default(); }
        // A dominating site certainly reaches init. Only ambiguous candidates
        // require the old reverse walk; retain at most one temporary set per
        // query, not a growing set for every loop preparation.
        let pre_nodes = OnceCell::new();
        let can_reach_init = |candidate| {
            self.dominators.dominates(candidate, init) || pre_nodes.get_or_init(|| {
                let mut nodes = FxHashSet::default();
                let mut work = vec![init];
                while let Some(node) = work.pop() {
                    if !self.reachable.contains(&node) || !nodes.insert(node) { continue; }
                    work.extend(function.predecessor_blocks(node)
                        .filter(|predecessor| self.reachable.contains(predecessor)));
                }
                nodes
            }).contains(&candidate)
        };
        let marker = function.block(init).map(|block| block.iter()
            .position(|statement| statement.as_generic_for_init().is_some()).unwrap_or(block.len()));
        let mut captured = FxHashSet::default();
        for &site in candidates {
            if !can_reach_init(site.node()) { continue; }
            match site {
                ProofSite::Statement(node, index) => {
                    if node == init && marker.is_some_and(|marker| index >= marker) { continue; }
                    let known = self.statement_ref_captures.borrow().get(&(node, index)).cloned();
                    if let Some(known) = &known && ast::env_flag!("MEDAL_CHECK_CAPTURES") {
                        let mut fresh = FxHashSet::default();
                        collect_statement_ref_captures_with_seen(&function.block(node).unwrap()[index],
                            &mut fresh, &mut FxHashSet::default());
                        if fresh != **known {
                            eprintln!("CAPTURE ANSWER DIFFERS at a kept statement: kept {} fresh {}", known.len(), fresh.len());
                        }
                    }
                    let captures = known.unwrap_or_else(|| {
                        let mut captures = FxHashSet::default();
                        collect_statement_ref_captures_with_seen(&function.block(node).unwrap()[index],
                            &mut captures, &mut FxHashSet::default());
                        let captures = std::rc::Rc::new(captures);
                        // Kept only once nothing in it can still be published.
                        if settled(&function.block(node).unwrap()[index]) {
                            self.statement_ref_captures.borrow_mut().insert((node, index), captures.clone());
                        }
                        captures
                    });
                    captured.extend(captures.iter().cloned());
                }
                ProofSite::Edge(_, edge, index) => {
                    let (_, target) = function.graph().edge_endpoints(edge).unwrap();
                    if can_reach_init(target) {
                        collect_rvalue_ref_captures(&function.graph().edge_weight(edge).unwrap()
                            .arguments[index].1, &mut captured);
                    }
                }
            }
        }
        #[cfg(test)]
        assert_eq!(captured, self.ref_captured_locals_before_init_reference(function, init));
        captured
    }

    #[cfg(test)]
    fn ref_captured_locals_before_init_reference(
        &self,
        function: &Function,
        init: NodeIndex,
    ) -> FxHashSet<RcLocal> {
        let mut pre_nodes = FxHashSet::default();
        let mut work = vec![init];
        while let Some(node) = work.pop() {
            if !self.reachable.contains(&node) || !pre_nodes.insert(node) {
                continue;
            }
            work.extend(
                function
                    .predecessor_blocks(node)
                    .filter(|predecessor| self.reachable.contains(predecessor)),
            );
        }

        let mut captured = FxHashSet::default();
        for node in &pre_nodes {
            let Some(block) = function.block(*node) else {
                continue;
            };
            let statements = if *node == init {
                let marker = block
                    .iter()
                    .position(|statement| statement.as_generic_for_init().is_some())
                    .unwrap_or(block.len());
                block.iter().take(marker).collect_vec()
            } else {
                block.iter().collect_vec()
            };
            for statement in statements {
                collect_statement_ref_captures_with_seen(
                    statement,
                    &mut captured,
                    &mut FxHashSet::default(),
                );
            }
            for edge in function.edges(*node) {
                if pre_nodes.contains(&edge.target()) {
                    for (_, value) in &edge.weight().arguments {
                        collect_rvalue_ref_captures(value, &mut captured);
                    }
                }
            }
        }
        captured
    }

    fn post_dominators(
        function: &Function,
        nodes: &[NodeIndex],
        reachable: &NodeSet,
    ) -> PostDominators {
        PostDominators::new(function, nodes, reachable)
    }

    fn find_generic_loops(
        function: &Function,
        nodes: &[NodeIndex],
        reachable: &NodeSet,
        dominators: &DominanceIndex,
        post_dominators: &PostDominators,
    ) -> Option<(
        FxHashMap<NodeIndex, LoopInfo>,
        FxHashMap<NodeIndex, LoopInfo>,
    )> {
        let steps = |node: &NodeIndex| function.block(*node)
            .is_some_and(|block| matches!(block.last(), Some(Statement::GenericForNext(_))));
        if !nodes.iter().any(steps) {
            return Some(Default::default());
        }
        let mut natural = FxHashMap::<NodeIndex, FxHashSet<NodeIndex>>::default();
        for source in nodes {
            for edge in function.edges(*source) {
                let header = edge.target();
                if !reachable.contains(&header)
                    || !dominators.dominates(header, *source)
                {
                    continue;
                }
                let set = natural.entry(header).or_default();
                set.insert(header);
                set.insert(*source);
                // An empty generic-for body is represented by a self-looping
                // FORGLOOP header.  There is no natural-loop predecessor to
                // walk in that case; walking the header's ordinary
                // predecessors would incorrectly absorb the init/tail chain
                // into the loop and make the candidate appear multi-entry.
                if *source == header {
                    continue;
                }
                let mut reverse = vec![*source];
                while let Some(node) = reverse.pop() {
                    for predecessor in function.predecessor_blocks(node) {
                        if !reachable.contains(&predecessor) || !set.insert(predecessor) {
                            continue;
                        }
                        if predecessor != header {
                            reverse.push(predecessor);
                        }
                    }
                }
            }
        }

        // A compiler-emitted generic-for is a semantic loop even when every
        // body path exits before reaching FORGLOOP again (for example an
        // always-break or always-return body).  Such a loop has no dominance
        // backedge and therefore does not occur in `natural`.  Seed those
        // candidates from the identity-bearing provenance as well.  The
        // ownership walk is deliberately conservative: every body node must
        // be dominated by the body entry, and traversal stops at the
        // exhaustion/follow edge or at an outer target.  This prevents a
        // straight-line tail after the loop from being swallowed by the body.
        let pc_index = OnceCell::new();
        let block_at_pc = |pc| pc_index.get_or_init(|| function.block_start_pc_index()).get(&pc).copied();
        // Whether the FORGLOOP body edge enters the block the compiler placed
        // at `body_pc`. An empty body (`body_pc == step_pc`) has none. When a
        // nested loop's back edge also targets `body_pc` (a `repeat` opening
        // the body), the lifter splits the FORGLOOP edge with an empty,
        // PC-less block that only forwards to it. A body that only breaks
        // (the backedge threaded to the instruction after FORGLOOP's AUX)
        // gets such a block too, forwarding where exhaustion goes: the AUX
        // word's block at `follow_pc`.
        let enters_body_at = |body_entry: NodeIndex, origin: &ast::ForOrigin, node: NodeIndex| {
            let forwarding = |block: &ast::Block| block.is_empty();
            let threaded_break = origin.body_pc == origin.step_pc + 2;
            node == body_entry
                || (origin.body_pc == origin.step_pc
                    && function.block(body_entry).is_some_and(forwarding))
                || (function.block(body_entry).is_some_and(forwarding)
                    && function.block_pc_range(body_entry).is_none()
                    && function.successor_blocks(body_entry).exactly_one().ok().is_some_and(|successor| {
                        successor == node || (threaded_break && Some(successor) == block_at_pc(origin.follow_pc))
                    }))
        };
        let mut candidates = natural;
        let semantic_headers = nodes
            .iter()
            .copied()
            .filter_map(|header| {
                let next = function
                    .block(header)
                    .and_then(|block| block.last())
                    .and_then(|statement| statement.as_generic_for_next())?;
                let origin = next.origin()?;
                let (then_edge, else_edge) = function.conditional_edges(header)?;
                let body_entry = then_edge.target();
                let normal_exit = else_edge.target();
                let direct_break = body_entry == normal_exit;
                if !reachable.contains(&body_entry) {
                    return None;
                }
                // Luau can compile an unconditional `break` without a
                // separate body block: both FORGLOOP arms target the follow
                // block, so the provenance body target aliases follow.  This
                // is still a source-level loop whose body is exactly
                // `break`; only accept the alias when the PC envelope agrees.
                if direct_break && origin.body_pc != origin.follow_pc {
                    return None;
                }
                // Production lifter output carries exact PC ranges.  Require
                // the CFG branch targets to agree with the provenance envelope
                // whenever ranges are available; this is what distinguishes a
                // direct outer exit from the source loop's own follow block.
                if block_at_pc(origin.step_pc)
                    .is_some_and(|node| node != header)
                    || block_at_pc(origin.body_pc)
                        .is_some_and(|node| !enters_body_at(body_entry, &origin, node))
                    || block_at_pc(origin.follow_pc)
                        .is_some_and(|node| node != normal_exit)
                {
                    return None;
                }
                let mut owned = FxHashSet::default();
                owned.insert(header);
                if direct_break {
                    return Some((header, owned, origin));
                }
                let mut work = vec![body_entry];
                while let Some(node) = work.pop() {
                    if node == header || node == normal_exit {
                        continue;
                    }
                    if !reachable.contains(&node) || !owned.insert(node) {
                        continue;
                    }
                    // A body node with an incoming path that bypasses the
                    // FORGLOOP header is a shared/multi-entry region, not a
                    // single source-level loop body.
                    if !dominators.dominates(body_entry, node)
                    {
                        return None;
                    }
                    if let Some(range) = function.block_pc_range(node)
                        && (range.start < origin.body_pc || range.start >= origin.follow_pc)
                    {
                        // A block outside the compiler-emitted body envelope
                        // belongs to an ancestor/tail region even when the
                        // whole-function dominator tree says it is reachable
                        // only through this body path.
                        return None;
                    }
                    for edge in function.edges(node) {
                        let target = edge.target();
                        if !reachable.contains(&target) || target == header || target == normal_exit
                        {
                            continue;
                        }
                        if dominators.dominates(body_entry, target)
                        {
                            work.push(target);
                        }
                        // Otherwise this is an outer/terminal target.  It is
                        // intentionally left outside the owned set so the
                        // normal path builder can classify it as break/return.
                    }
                }
                owned
                    .contains(&body_entry)
                    .then_some((header, owned, origin))
            })
            .collect_vec();
        for (header, owned, _origin) in semantic_headers {
            // Natural-loop discovery sees only paths that return to the
            // FORGLOOP header.  A body arm that terminates with `return` (or
            // another terminal transfer) is still owned by the source-level
            // loop, but is absent from that reverse backedge walk.  Merge the
            // provenance-seeded ownership into an existing natural candidate
            // so those terminal arms are represented instead of becoming
            // spurious external exits with no common post-dominator.
            candidates
                .entry(header)
                .and_modify(|existing| existing.extend(owned.iter().copied()))
                .or_insert(owned);
        }

        let mut infos = Vec::new();
        let mut seen_origins = FxHashSet::default();
        for (header, mut nodes_in_loop) in candidates {
            let Some(next) = function
                .block(header)
                .and_then(|block| block.last())
                .and_then(|statement| statement.as_generic_for_next())
            else {
                // Unmodelled numeric/irreducible cycles are handled by the
                // existing path and dispatcher structurers.
                continue;
            };
            // The provenance envelope identifies the bytecode interval owned
            // by this FORGLOOP body.  Natural-loop reverse walks can cross an
            // enclosing loop when a body branch exits early and later
            // re-enters the iterator preparation (the common `for` inside a
            // retry/while shape).  Trim only nodes whose concrete PC range is
            // outside that interval; unknown-range adapter blocks are kept
            // for the structural checks below.  This turns the compiler's
            // exact body/follow metadata into an ownership boundary instead
            // of rejecting an otherwise reducible nested loop.
            if let Some(origin) = next.origin() {
                nodes_in_loop.retain(|node| {
                    *node == header
                        || function.block_pc_range(*node).is_none_or(|range| {
                            range.start >= origin.body_pc && range.start < origin.follow_pc
                        })
                });
            }
            let (then_edge, else_edge) = function.conditional_edges(header)?;
            let body_entry = then_edge.target();
            let normal_exit = else_edge.target();
            let direct_break = body_entry == normal_exit;
            if direct_break {
                // The direct-break form has no body node: the follow block is
                // shared by both FORGLOOP arms and must remain outside the
                // loop so the surrounding path can consume it once.
                if nodes_in_loop.len() != 1 {
                    continue;
                }
            } else if !nodes_in_loop.contains(&body_entry) || nodes_in_loop.contains(&normal_exit) {
                continue;
            }
            // A natural loop with an entry other than its header cannot be
            // represented by a single source `for`.  Reject the candidate as
            // a whole; a `continue` inside this inner iterator would merely
            // advance to the next node and accidentally accept the region.
            if nodes_in_loop.iter().any(|node| {
                *node != header
                    && function
                        .predecessor_blocks(*node)
                        .any(|predecessor| !nodes_in_loop.contains(&predecessor))
            }) {
                continue;
            }
            let inits = function
                .predecessor_blocks(header)
                .filter(|predecessor| !nodes_in_loop.contains(predecessor))
                .filter(|predecessor| {
                    function.block(*predecessor).is_some_and(|block| {
                        block
                            .iter()
                            .any(|statement| statement.as_generic_for_init().is_some())
                    })
                })
                .collect_vec();
            if inits.len() != 1
                || function.predecessor_blocks(header).any(|predecessor| {
                    !nodes_in_loop.contains(&predecessor) && predecessor != inits[0]
                })
            {
                continue;
            }
            let init = inits[0];
            let init_statement = function
                .block(init)
                .and_then(|block| block.iter().find_map(|s| s.as_generic_for_init()))?;
            let init_locals = init_statement
                .0
                .left
                .iter()
                .map(LValue::as_local)
                .collect::<Option<Vec<_>>>()?;
            if init_locals.len() != 3
                || init_locals.iter().enumerate().any(|(index, local)| {
                    init_locals
                        .iter()
                        .skip(index + 1)
                        .any(|other| other == local)
                })
                || next.generator != RValue::Local(init_locals[0].clone())
                || next.state != RValue::Local(init_locals[1].clone())
                || next.control != init_locals[2].clone()
            {
                continue;
            }
            let res_locals = next
                .res_locals
                .iter()
                .map(|lvalue| lvalue.as_local().cloned())
                .collect::<Option<Vec<_>>>()?;
            if res_locals.is_empty() || init_statement.0.right.is_empty() {
                continue;
            }
            // Every production generic-for marker must carry an exact
            // prep/step pair.  A missing pair is indistinguishable from an
            // older/custom protocol encoding and is therefore fail-closed;
            // tests that construct markers by hand attach an explicit test
            // origin before entering this proof.
            let Some(origin) = (match (init_statement.origin(), next.origin()) {
                (Some(init_origin), Some(next_origin))
                    if init_origin == next_origin
                        && init_origin.result_count as usize == res_locals.len()
                        && (direct_break == (init_origin.body_pc == init_origin.follow_pc))
                        && init_origin.step_pc != init_origin.prep_pc =>
                {
                    if !seen_origins.insert(init_origin) {
                        continue;
                    }
                    Some(init_origin)
                }
                _ => None,
            }) else {
                continue;
            };
            // When the lifter supplied PC envelopes, every non-header node
            // owned by this candidate must lie between the compiler's body
            // target and the instruction after FORGLOOP.  Apply this check to
            // natural candidates too: otherwise a malformed/transformed CFG
            // whose semantic ownership proof failed could still be accepted
            // by the older backedge-only set and swallow an outer tail.
            if block_at_pc(origin.step_pc)
                .is_some_and(|node| node != header)
                || block_at_pc(origin.body_pc)
                    .is_some_and(|node| !enters_body_at(body_entry, &origin, node))
                || block_at_pc(origin.follow_pc)
                    .is_some_and(|node| node != normal_exit)
                || nodes_in_loop.iter().any(|node| {
                    *node != header
                        && function.block_pc_range(*node).is_some_and(|range| {
                            range.start < origin.body_pc || range.start >= origin.follow_pc
                        })
                })
            {
                continue;
            }
            let external_targets = nodes_in_loop
                .iter()
                .flat_map(|node| function.successor_blocks(*node))
                .filter(|target| !nodes_in_loop.contains(target))
                .unique()
                .collect_vec();
            let join = loop_continuation(function, header, &external_targets, normal_exit, dominators, post_dominators, false)?;
            if nodes_in_loop.contains(&join) {
                continue;
            }
            infos.push(LoopInfo {
                header,
                init,
                body_entry,
                normal_exit,
                join,
                nodes: nodes_in_loop,
                res_locals,
                right: init_statement.0.right.clone(),
                origin: Some(origin),
                while_condition: None,
                whole_header: false,
                numeric: None,
            });
        }
        if !loop_regions_are_nested(infos.iter().map(|info| &info.nodes)) {
            return None;
        }
        let mut by_init = FxHashMap::default();
        let mut by_header = FxHashMap::default();
        for info in infos {
            if by_init.insert(info.init, info.clone()).is_some()
                || by_header.insert(info.header, info).is_some()
            {
                continue;
            }
        }
        Some((by_init, by_header))
    }

    /// Discover reducible `while` regions from a conditional header and a
    /// natural backedge.  Luau's jump structuring may leave a source `while`
    /// as a plain `If` block whose body eventually reaches the header through
    /// a nested iterator; recovering that shape here prevents a harmless
    /// loop-carried condition from becoming a cross-loop goto.
    ///
    /// A header ending with a nested loop's preparation (the lifter keeps the
    /// code opening the body and a nested `for` prep in one block) is only a
    /// candidate with `preparation_headers`: the generic-for re-entry lowering
    /// handles the simple `while true do for ... end end` shapes more
    /// compactly, so these headers are a fallback when it cannot.
    fn find_while_loops(
        function: &Function,
        nodes: &[NodeIndex],
        reachable: &NodeSet,
        dominators: &DominanceIndex,
        post_dominators: &PostDominators,
        preparation_headers: bool,
        for_loops: [&FxHashMap<NodeIndex, LoopInfo>; 2],
    ) -> FxHashMap<NodeIndex, LoopInfo> {
        let mut candidates = FxHashMap::<NodeIndex, FxHashSet<NodeIndex>>::default();
        for source in nodes {
            for edge in function.edges(*source) {
                let header = edge.target();
                if !reachable.contains(&header)
                    || !dominators.dominates(header, *source)
                {
                    continue;
                }
                let Some(block) = function.block(header) else {
                    continue;
                };
                // A FORGLOOP/FORNLOOP block heads its own `for`.
                if block.iter().any(|statement| match statement {
                    Statement::GenericForNext(_) | Statement::NumForNext(_) => true,
                    Statement::GenericForInit(_) | Statement::NumForInit(_) => !preparation_headers,
                    _ => false,
                }) {
                    continue;
                }
                let owned = candidates.entry(header).or_default();
                owned.insert(header);
                owned.insert(*source);
                if *source == header {
                    continue;
                }
                let mut work = vec![*source];
                while let Some(node) = work.pop() {
                    for predecessor in function.predecessor_blocks(node) {
                        if reachable.contains(&predecessor)
                            && predecessor != header
                            && owned.insert(predecessor)
                        {
                            work.push(predecessor);
                        }
                    }
                }
            }
        }

        let mut result = FxHashMap::<NodeIndex, LoopInfo>::default();
        for (header, mut natural) in candidates.into_iter().sorted_by_key(|(header, natural)| (natural.len(), header.index())) {
            let read = |natural: &FxHashSet<NodeIndex>, whole: bool| {
                Self::read_while_candidate(function, header, natural, whole, preparation_headers, dominators, post_dominators)
            };
            // A header choosing between the body and code that only it enters
            // and that only ends the function (`repeat if c then return end
            // ... until d`) may fail as a conditional loop whose exit is that
            // code (`while not c`): read it again as `while true`, the
            // `return` then the body of an `if` inside the loop.
            let terminal_outside_arm = |natural: &FxHashSet<NodeIndex>| {
                function.conditional_edges(header).is_some_and(|(then_edge, else_edge)| {
                    let (then_target, else_target) = (then_edge.target(), else_edge.target());
                    let outside = match (natural.contains(&then_target), natural.contains(&else_target)) {
                        (true, false) => else_target,
                        (false, true) => then_target,
                        _ => return false,
                    };
                    function.predecessor_blocks(outside).all(|predecessor| predecessor == header)
                        && Self::exit_region_is_terminal(function, outside, header, dominators)
                })
            };
            while let Some(info) = read(&natural, false).or_else(|| terminal_outside_arm(&natural).then(|| read(&natural, true)).flatten()) {
                // What a nested loop owns (a `return` in its body) is inside
                // this one too.
                let size = natural.len();
                natural.extend(for_loops.into_iter().chain([&result]).flat_map(|loops| loops.values())
                    .filter(|nested| info.nodes.contains(&nested.header) && !nested.nodes.is_subset(&info.nodes))
                    .flat_map(|nested| nested.nodes.iter().copied()).collect_vec());
                if natural.len() == size {
                    result.insert(header, info);
                    break;
                }
            }
        }
        result
    }

    /// Whether the code a loop exit opens belongs to the loop alone: every
    /// block reachable from `exit` is dominated by `header`, so the region
    /// can only end the function (a `return` inside the body). An exit
    /// reaching a block other paths enter too (an enclosing loop's back
    /// edge, a shared tail) is code after the loop.
    fn exit_region_is_terminal(
        function: &Function,
        exit: NodeIndex,
        header: NodeIndex,
        dominators: &DominanceIndex,
    ) -> bool {
        let mut work = vec![exit];
        let mut seen = FxHashSet::default();
        while let Some(node) = work.pop() {
            if !seen.insert(node) {
                continue;
            }
            if node == header || !dominators.dominates(header, node) {
                return false;
            }
            work.extend(function.successor_blocks(node));
        }
        true
    }

    /// Reads one natural cycle (`natural`, from [`Self::find_while_loops`])
    /// as a `while` loop: conditional on its header's `if` when exactly one
    /// arm stays inside the cycle, else (or with `whole`) as `while true`.
    fn read_while_candidate(
        function: &Function,
        header: NodeIndex,
        natural: &FxHashSet<NodeIndex>,
        whole: bool,
        allow_terminal_regions: bool,
        dominators: &DominanceIndex,
        post_dominators: &PostDominators,
    ) -> Option<LoopInfo> {
        let mut owned = natural.clone();
        let conditional = if whole {
            None
        } else {
            function
                .conditional_edges(header)
                .and_then(|(then_edge, else_edge)| {
                    let then_inside = owned.contains(&then_edge.target());
                    let else_inside = owned.contains(&else_edge.target());
                    (then_inside != else_inside).then_some((
                        then_edge.target(),
                        else_edge.target(),
                        then_inside,
                    ))
                })
        };
        let whole_header = conditional.is_none();
        let (body_entry, normal_exit, then_inside) = match conditional {
            Some((then_target, else_target, true)) => (then_target, else_target, true),
            Some((then_target, else_target, false)) => (else_target, then_target, false),
            None => (header, header, true),
        };
        {
            // Whole-header cycles can have several terminal fringes
            // (for example two cleanup loops ending in different
            // returns). Own every header-dominated path until an entry
            // shared with code outside this cycle. Such a shared entry
            // remains the source loop's exit port.
            //
            // So does the join of the cycle's own exits, even where only
            // the cycle reaches it. `repeat ... continue ... break ...
            // until c` puts both arms of the header's `if` inside the cycle
            // (a whole-header loop), and the block after the loop, entered
            // from the `break` and from the `until` exit alone, is
            // dominated by the header: owned, it would sit in the body
            // twice. In a nested loop that join is the enclosing loop's code
            // after this one (its `until` test and back edge), which this
            // header dominates too. Exits that end the function (`return`)
            // may have no common join. The port is then the join of the
            // exits the body cannot own: one opening code that is not the
            // loop's alone (see `exit_region_is_terminal`), or, in a `while
            // true` reading, one entered by more than one edge (a `break`
            // and the `until` exit). The others are `return`s inside the
            // body, as before. (A conditional reading owns a shared
            // terminal exit as before: the walk may copy a small one.)
            let exit_port = {
                let exits = owned
                    .iter()
                    .flat_map(|node| function.successor_blocks(*node))
                    .filter(|target| !owned.contains(target))
                    .unique()
                    .collect_vec();
                loop_exit_join(function, header, &exits, post_dominators).or_else(|| {
                    let ports = exits
                        .iter()
                        .copied()
                        .filter(|&exit| {
                            (whole_header
                                && function
                                    .predecessor_blocks(exit)
                                    .filter(|predecessor| owned.contains(predecessor))
                                    .count()
                                    > 1)
                                || !Self::exit_region_is_terminal(function, exit, header, dominators)
                        })
                        .collect_vec();
                    (!ports.is_empty()).then(|| loop_exit_join(function, header, &ports, post_dominators)).flatten()
                })
            };
            let owner = if whole_header { header } else { body_entry };
            let mut work = if whole_header {
                function.successor_blocks(header).collect_vec()
            } else {
                vec![body_entry]
            };
            let mut seen = FxHashSet::default();
            while let Some(node) = work.pop() {
                if node == header
                    || node == normal_exit
                    || Some(node) == exit_port
                    || !seen.insert(node)
                    || !dominators.dominates(owner, node)
                {
                    continue;
                }
                owned.insert(node);
                work.extend(function.successor_blocks(node));
            }
        }
        // A body node with an incoming edge bypassing the header is a
        // multi-entry region and cannot be represented by one `while`.
        if owned.iter().any(|node| {
            *node != header
                && function
                    .predecessor_blocks(*node)
                    .any(|predecessor| !owned.contains(&predecessor))
        }) {
            return None;
        }
        // Keep ownership inside this candidate's natural interval.  A
        // nested source loop may contribute its own nodes, but a sibling
        // tail reached only after the loop must not be absorbed.
        owned.insert(body_entry);
        let external_targets = owned
            .iter()
            .flat_map(|node| function.successor_blocks(*node))
            .filter(|target| !owned.contains(target))
            .unique()
            .collect_vec();
        let join = if whole_header && external_targets.is_empty() {
            header
        } else {
            loop_continuation(
                function,
                header,
                &external_targets,
                normal_exit,
                dominators,
                post_dominators,
                allow_terminal_regions,
            )?
        };
        if join != header && owned.contains(&join) {
            return None;
        }
        let mut condition = if whole_header {
            Literal::Boolean(true).into()
        } else {
            function
                .block(header)
                .and_then(|block| block.last())
                .and_then(|statement| statement.as_if())
                .map(|if_statement| if_statement.condition.clone())?
        };
        if !then_inside {
            condition = Unary::new(condition, UnaryOperation::Not).reduce_condition();
        }
        Some(LoopInfo {
            header,
            init: header,
            body_entry,
            normal_exit,
            join,
            nodes: owned,
            res_locals: Vec::new(),
            right: Vec::new(),
            origin: None,
            while_condition: Some(condition),
            whole_header,
            numeric: None,
        })
    }

    /// Discover numeric-for regions from the explicit FORNPREP/FORNLOOP
    /// markers.  Numeric loops have no generic iterator protocol or
    /// provenance payload, but their marker pair still carries the complete
    /// source operands and a reducible CFG gives us an exact source-level
    /// representation.  Keep this analysis separate from generic-for
    /// discovery so a malformed numeric candidate cannot weaken the latter's
    /// provenance checks.
    fn find_numeric_loops(
        function: &Function,
        nodes: &[NodeIndex],
        reachable: &NodeSet,
        dominators: &DominanceIndex,
        post_dominators: &PostDominators,
    ) -> (
        FxHashMap<NodeIndex, LoopInfo>,
        FxHashMap<NodeIndex, LoopInfo>,
    ) {
        let steps = |node: &NodeIndex| function.block(*node)
            .is_some_and(|block| matches!(block.last(), Some(Statement::NumForNext(_))));
        if !nodes.iter().any(steps) {
            return Default::default();
        }
        let mut candidates = FxHashMap::<NodeIndex, FxHashSet<NodeIndex>>::default();
        for source in nodes {
            for edge in function.edges(*source) {
                let header = edge.target();
                if !reachable.contains(&header)
                    || function
                        .block(header)
                        .and_then(|block| block.last())
                        .and_then(|statement| statement.as_num_for_next())
                        .is_none()
                    || !dominators.dominates(header, *source)
                {
                    continue;
                }
                let set = candidates.entry(header).or_default();
                set.insert(header);
                set.insert(*source);
                if *source == header {
                    continue;
                }
                let mut reverse = vec![*source];
                while let Some(node) = reverse.pop() {
                    for predecessor in function.predecessor_blocks(node) {
                        if !reachable.contains(&predecessor) || !set.insert(predecessor) {
                            continue;
                        }
                        if predecessor != header {
                            reverse.push(predecessor);
                        }
                    }
                }
            }
        }

        let mut by_init = FxHashMap::default();
        let mut by_header = FxHashMap::default();
        // A numeric-for body can return on every path, so it need not have a
        // natural backedge. The explicit marker still identifies its header.
        for header in nodes {
            if function
                .block(*header)
                .and_then(|block| block.last())
                .is_some_and(|statement| statement.as_num_for_next().is_some())
            {
                candidates.entry(*header).or_default().insert(*header);
            }
        }
        for (header, mut nodes_in_loop) in candidates {
            let Some(next) = function
                .block(header)
                .and_then(|block| block.last())
                .and_then(|statement| statement.as_num_for_next())
            else {
                continue;
            };
            let Some((then_edge, else_edge)) = function.conditional_edges(header) else {
                continue;
            };
            let body_entry = then_edge.target();
            let normal_exit = else_edge.target();
            // A header whose body and exhaustion arms alias the same CFG node
            // has no source-level representation: emitting `break` would
            // execute one iteration, while an aliased branch can also denote
            // an empty/infinite protocol shape.  Keep this ambiguous marker
            // pair fail-closed rather than guessing a body.
            if body_entry == normal_exit {
                continue;
            }
            // Natural loops contain only paths returning to the header. Add
            // body-owned terminal arms before finding the external join;
            // otherwise an early return looks like a second post-loop exit.
            // Stop at normal exhaustion and at any node whose entry bypasses
            // the body. This cannot absorb an enclosing loop's continuation.
            let mut work = vec![body_entry];
            let mut seen = FxHashSet::default();
            while let Some(node) = work.pop() {
                if node == header
                    || node == normal_exit
                    || !seen.insert(node)
                    || !dominators.dominates(body_entry, node)
                {
                    continue;
                }
                nodes_in_loop.insert(node);
                work.extend(function.successor_blocks(node));
            }
            if !nodes_in_loop.contains(&body_entry) || nodes_in_loop.contains(&normal_exit) {
                continue;
            }

            // Every body node must be owned solely by this loop.  A shared
            // entry/tail would require a path-sensitive region split that the
            // source-like builder does not yet model.
            if nodes_in_loop.iter().any(|node| {
                *node != header
                    && function
                        .predecessor_blocks(*node)
                        .any(|predecessor| !nodes_in_loop.contains(&predecessor))
            }) {
                continue;
            }
            let inits = function
                .predecessor_blocks(header)
                .filter(|predecessor| !nodes_in_loop.contains(predecessor))
                .filter(|predecessor| {
                    function.block(*predecessor).is_some_and(|block| {
                        block
                            .iter()
                            .any(|statement| statement.as_num_for_init().is_some())
                    })
                })
                .collect_vec();
            if inits.len() != 1
                || function.predecessor_blocks(header).any(|predecessor| {
                    !nodes_in_loop.contains(&predecessor) && predecessor != inits[0]
                })
            {
                continue;
            }
            let init = inits[0];
            let Some(init_statement) = function
                .block(init)
                .and_then(|block| block.iter().find_map(|s| s.as_num_for_init()))
            else {
                continue;
            };
            let (Some(counter), Some(limit_local), Some(step_local)) = (
                init_statement.counter.0.as_local().cloned(),
                init_statement.limit.0.as_local().cloned(),
                init_statement.step.0.as_local().cloned(),
            ) else {
                continue;
            };
            let Some(next_counter) = next.counter.0.as_local() else {
                continue;
            };
            if next.counter.1 != RValue::Local(counter.clone())
                || next.limit != RValue::Local(limit_local)
                || next.step != RValue::Local(step_local)
            {
                continue;
            }
            if next_counter != &counter {
                // A body with no backedge can retain distinct SSA versions
                // for FORNPREP's hidden counter and the first FORNLOOP result.
                // With another step, a fixed input would repeat the same
                // value, so only the one-step shape can use source `for`.
                if function.predecessor_blocks(header).any(|node| node != init)
                    || nodes.iter().any(|node| {
                        if *node == init || *node == header {
                            return false;
                        }
                        let forbidden = |local: &RcLocal| local == &counter;
                        function.block(*node).is_some_and(|block| {
                            block
                                .iter()
                                .any(|statement| statement.values().into_iter().any(forbidden))
                        }) || function.edges(*node).any(|edge| {
                            edge.weight().arguments.iter().any(|(local, value)| {
                                forbidden(local) || value.values_read().into_iter().any(forbidden)
                            })
                        })
                    })
                {
                    continue;
                }
            }
            let external_targets = nodes_in_loop
                .iter()
                .flat_map(|node| function.successor_blocks(*node))
                .filter(|target| !nodes_in_loop.contains(target))
                .unique()
                .collect_vec();
            let Some(join) = loop_continuation(function, header, &external_targets, normal_exit, dominators, post_dominators, false) else {
                continue;
            };
            if nodes_in_loop.contains(&join) {
                continue;
            }
            let info = LoopInfo {
                header,
                init,
                body_entry,
                normal_exit,
                join,
                nodes: nodes_in_loop,
                res_locals: Vec::new(),
                right: Vec::new(),
                origin: None,
                while_condition: None,
                whole_header: false,
                numeric: Some(NumericLoopInfo {
                    initial_counter: counter,
                    counter: next_counter.clone(),
                    initial: init_statement.counter.1.clone(),
                    limit: init_statement.limit.1.clone(),
                    step: init_statement.step.1.clone(),
                }),
            };
            if by_init.insert(init, info.clone()).is_some()
                || by_header.insert(header, info).is_some()
            {
                // Ambiguous marker identity is unsupported; discard both
                // maps rather than selecting one candidate nondeterministically.
                return (FxHashMap::default(), FxHashMap::default());
            }
        }
        // Natural loops may be nested, but two partially-overlapping numeric
        // regions cannot each be represented by one source `for`.  Reject the
        // whole analysis rather than allowing hash-map iteration order to pick
        // one candidate and silently consume the other's body.
        if !loop_regions_are_nested(by_header.values().map(|info| &info.nodes)) {
            return (FxHashMap::default(), FxHashMap::default());
        }
        (by_init, by_header)
    }
}

/// Every overlapping pair of source loop regions must be nested. Indexing
/// membership avoids comparing all pairs of disjoint sibling loops. A pair
/// is checked once, on its first shared node; the same subset proof decides
/// acceptance, independent of the hash iteration order.
fn loop_regions_are_nested<'a>(regions: impl IntoIterator<Item = &'a FxHashSet<NodeIndex>>) -> bool {
    let regions = regions.into_iter().collect_vec();
    // A small number of loops needs no membership index, especially when one
    // outer region is large and the inner regions have only a few nodes.
    if regions.len() <= 8 {
        return regions.iter().enumerate().all(|(index, left)| {
            regions[index + 1..].iter().all(|right| {
                left.is_disjoint(right) || left.is_subset(right) || right.is_subset(left)
            })
        });
    }
    let mut owners = FxHashMap::<NodeIndex, Vec<usize>>::default();
    let mut checked_at = vec![usize::MAX; regions.len()];
    for (index, nodes) in regions.iter().enumerate() {
        for &node in *nodes {
            #[cfg(test)]
            LOOP_REGION_NODE_VISITS.with(|count| count.set(count.get() + 1));
            let previous = owners.entry(node).or_default();
            for &other in previous.iter() {
                if checked_at[other] == index {
                    continue;
                }
                checked_at[other] = index;
                #[cfg(test)]
                LOOP_REGION_PAIR_CHECKS.with(|count| count.set(count.get() + 1));
                if !(nodes.is_subset(regions[other]) || regions[other].is_subset(nodes)) {
                    return false;
                }
            }
            previous.push(index);
        }
    }
    true
}

#[cfg(test)]
thread_local! {
    static LOOP_REGION_NODE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOOP_REGION_PAIR_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod lazy_analysis_regressions {
    use super::*;

    #[test]
    fn diamonds_without_loop_exports_skip_liveness_until_first_query() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);
        let local = RcLocal::default();
        let mut current = entry;
        for _ in 0..64 {
            let then_node = function.new_block();
            let else_node = function.new_block();
            let join = function.new_block();
            function.block_mut(current).unwrap().push(
                If::new(local.clone().into(), Block::default(), Block::default()).into());
            function.set_edges(current, vec![
                (then_node, BlockEdge::new(BranchType::Then)),
                (else_node, BlockEdge::new(BranchType::Else)),
            ]);
            for (node, value) in [(then_node, true), (else_node, false)] {
                function.block_mut(node).unwrap().push(
                    Assign::new(vec![local.clone().into()], vec![Literal::Boolean(value).into()]).into());
                function.set_edges(node, vec![(join, BlockEdge::default())]);
            }
            current = join;
        }
        function.block_mut(current).unwrap().push(Statement::Return(Default::default()));
        let analysis = Analysis::new(&function).unwrap();
        assert!(analysis.liveness.get().is_none());
        for shared_tail in [true, false] {
            assert!(matches!(structure_once(&function, &analysis, &FxHashSet::default(), shared_tail, false, false, false),
                StructureAttempt::Structured(_)));
            assert!(analysis.liveness.get().is_none());
        }
        let cached = analysis.liveness(&function);
        assert!(cached.live_in(entry, &local));
        assert!(std::ptr::eq(cached, analysis.liveness(&function)));
        let (live_in, live_out) = Analysis::liveness_reference(&function, &analysis.nodes, &analysis.reachable);
        for &node in &analysis.nodes {
            assert_eq!(cached.live_in(node, &local), live_in[&node].contains(&local));
            assert_eq!(cached.live_out(node, &local), live_out[&node].contains(&local));
        }
    }

    #[test]
    fn loop_overlap_index_matches_pairwise_reference() {
        let reference = |regions: &[FxHashSet<NodeIndex>]| {
            regions.iter().enumerate().all(|(index, left)| {
                regions[index + 1..].iter().all(|right| {
                    left.is_disjoint(right) || left.is_subset(right) || right.is_subset(left)
                })
            })
        };
        for seed in 1..=512u64 {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((state >> 32) as usize) % limit
            };
            let regions: Vec<FxHashSet<_>> = (0..random(32)).map(|_| {
                (0..random(16)).map(|_| NodeIndex::new(random(64))).collect()
            }).collect();
            let expected = reference(&regions);
            assert_eq!(loop_regions_are_nested(&regions), expected, "seed={seed}");
            assert_eq!(loop_regions_are_nested(regions.iter().rev()), expected, "reversed seed={seed}");
        }
        // Nested regions, sibling regions, duplicates and empty regions all
        // remain valid; a partial overlap must still reject the entire set.
        let mut regions: Vec<FxHashSet<_>> = (0..6).flat_map(|level| {
            (0..64).step_by(1 << level).map(move |start| {
                (start..start + (1 << level)).map(NodeIndex::new).collect()
            })
        }).collect();
        regions.push(FxHashSet::default());
        regions.push(regions[0].clone());
        assert!(loop_regions_are_nested(&regions));
        assert!(loop_regions_are_nested(regions.iter().rev()));
        regions.push([NodeIndex::new(0), NodeIndex::new(2)].into_iter().collect());
        assert!(!reference(&regions));
        assert!(!loop_regions_are_nested(&regions));
        assert!(!loop_regions_are_nested(regions.iter().rev()));
    }

    #[test]
    fn disjoint_sibling_loop_work_grows_with_membership_count() {
        for count in [256, 1024, 4096] {
            let mut regions: Vec<FxHashSet<_>> = (0..count).map(|index| {
                (4 * index..4 * index + 4).map(NodeIndex::new).collect()
            }).collect();
            LOOP_REGION_NODE_VISITS.with(|visits| visits.set(0));
            LOOP_REGION_PAIR_CHECKS.with(|checks| checks.set(0));
            assert!(loop_regions_are_nested(&regions));
            assert_eq!(LOOP_REGION_NODE_VISITS.with(std::cell::Cell::get), 4 * count);
            assert_eq!(LOOP_REGION_PAIR_CHECKS.with(std::cell::Cell::get), 0);

            // An enclosing region introduces one subset check per sibling,
            // even though each sibling shares several nodes with it.
            regions.push((0..4 * count).map(NodeIndex::new).collect());
            LOOP_REGION_NODE_VISITS.with(|visits| visits.set(0));
            LOOP_REGION_PAIR_CHECKS.with(|checks| checks.set(0));
            assert!(loop_regions_are_nested(&regions));
            assert_eq!(LOOP_REGION_NODE_VISITS.with(std::cell::Cell::get), 8 * count);
            assert_eq!(LOOP_REGION_PAIR_CHECKS.with(std::cell::Cell::get), count);
        }
    }
}

#[cfg(test)]
thread_local! {
    static REFERENCE_SHARED_TAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SHARED_TAIL_REACH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SHARED_TAIL_NODE_POPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod shared_tail_regressions {
    use super::*;

    fn query(
        builder: &Builder<'_>,
        then_node: NodeIndex,
        else_node: NodeIndex,
        context: Option<&LoopContext<'_>>,
        stop: Option<NodeIndex>,
        reference: bool,
    ) -> (Option<NodeIndex>, usize, usize) {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) { REFERENCE_SHARED_TAIL.with(|flag| flag.set(self.0)); }
        }
        let _restore = Restore(REFERENCE_SHARED_TAIL.with(|flag| flag.replace(reference)));
        SHARED_TAIL_REACH_CALLS.with(|count| count.set(0));
        SHARED_TAIL_NODE_POPS.with(|count| count.set(0));
        let result = builder.shared_tail_join(then_node, else_node, context, stop);
        (result, SHARED_TAIL_REACH_CALLS.with(std::cell::Cell::get),
            SHARED_TAIL_NODE_POPS.with(std::cell::Cell::get))
    }

    #[test]
    fn shared_tail_candidate_budget_and_linear_reach_work() {
        for count in [1, 2, 8, 64, 255, 256, 257] {
            let mut function = Function::new(0);
            let entry = function.new_block();
            let left = function.new_block();
            let right = function.new_block();
            let tail: Vec<_> = (0..count).map(|_| function.new_block()).collect();
            function.set_entry(entry);
            function.set_edges(entry, vec![(left, BlockEdge::default()), (right, BlockEdge::default())]);
            for start in [left, right] {
                function.set_edges(start, vec![(tail[0], BlockEdge::default())]);
            }
            for pair in tail.windows(2) {
                function.set_edges(pair[0], vec![(pair[1], BlockEdge::default())]);
            }
            let analysis = Analysis::new(&function).unwrap();
            let protected = FxHashSet::default();
            let builder = Builder::new(&function, &analysis, &protected);
            let expected = query(&builder, left, right, None, None, true);
            let actual = query(&builder, left, right, None, None, false);
            assert_eq!(actual.0, expected.0);
            assert_eq!(actual.0, Some(tail[0]));
            // A longer tail is tried from its entries only.
            assert_eq!(expected.1, if count <= 256 { 2 + 2 * count } else { 4 });
            assert_eq!(actual.1, 4);
            assert_eq!(actual.2, 2 * count + 6);
        }
    }

    #[test]
    fn shared_tail_pruning_matches_unpruned_search_with_cycles_and_contexts() {
        for seed in 1..=512u64 {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((state >> 32) as usize) % limit
            };
            let mut function = Function::new(0);
            let nodes: Vec<_> = (0..16).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            function.set_edges(nodes[0], nodes[1..].iter().map(|&node| (node, BlockEdge::default())).collect());
            for &node in &nodes[1..] {
                for _ in 0..random(4) {
                    function.graph_mut().add_edge(node, nodes[random(nodes.len())], BlockEdge::default());
                }
            }
            let mut analysis = Analysis::new(&function).unwrap();
            let region = LoopInfo {
                header: nodes[0], init: nodes[0], body_entry: nodes[1],
                normal_exit: nodes[15], join: nodes[15],
                nodes: nodes.iter().copied().filter(|_| random(4) != 0).collect(),
                res_locals: Vec::new(), right: Vec::new(), origin: None,
                while_condition: None, whole_header: true, numeric: None,
            };
            // Header exclusions and loop ownership are search constraints even
            // when testing a graph that the emitter itself would decline.
            for &node in &nodes[1..] {
                if random(8) == 0 {
                    analysis.while_loops_by_header.insert(node, region.clone());
                }
            }
            let context = LoopContext {
                info: &region, exports: &[], exhaustion_flag: None,
                shared_adapters: &[], results: &[], adapter_entry: None, exit_dispatch: None,
            };
            let protected = FxHashSet::default();
            let mut builder = Builder::new(&function, &analysis, &protected);
            for &node in &nodes {
                if random(8) == 0 { builder.visited.insert(node); }
            }
            for _ in 0..8 {
                let left = nodes[random(nodes.len())];
                let right = nodes[random(nodes.len())];
                let stop = (random(2) == 0).then(|| nodes[random(nodes.len())]);
                for ctx in [None, Some(&context)] {
                    let expected = query(&builder, left, right, ctx, stop, true);
                    let actual = query(&builder, left, right, ctx, stop, false);
                    assert_eq!(actual.0, expected.0, "seed={seed}, left={left:?}, right={right:?}, stop={stop:?}");
                    assert!(actual.1 <= expected.1);
                }
            }
        }
    }
}

/// Where control continues after a loop whose exits leave for `targets`.
/// Exit-based post-dominance has no answer for a node that can reach a
/// non-terminating region (every node of a `while true` main loop), so fall
/// back to a local proof: the chain of single-successor blocks from a target
/// is taken on every path from it, and the first block that every chain
/// contains is passed through by all exits.
/// Visit `statement` and every statement nested in its blocks (`if`, loops),
/// not the bodies of closures, which are separate functions.
fn visit_nested_statements(statement: &Statement, visit: &mut dyn FnMut(&Statement)) {
    visit(statement);
    let blocks = match statement {
        Statement::If(node) => vec![node.then_block.clone(), node.else_block.clone()],
        Statement::While(node) => vec![node.block.clone()],
        Statement::Repeat(node) => vec![node.block.clone()],
        Statement::NumericFor(node) => vec![node.block.clone()],
        Statement::GenericFor(node) => vec![node.block.clone()],
        _ => return,
    };
    for block in blocks {
        for statement in block.lock().iter() {
            visit_nested_statements(statement, visit);
        }
    }
}

/// The blocks each local is read or written in, nested statements and edge
/// transfers included.
fn local_blocks(function: &Function) -> FxHashMap<RcLocal, FxHashSet<NodeIndex>> {
    let mut blocks: FxHashMap<RcLocal, FxHashSet<NodeIndex>> = FxHashMap::default();
    for (node, block) in function.blocks() {
        let mut record = |local: &RcLocal| {
            blocks.entry(local.clone()).or_default().insert(node);
            true
        };
        for statement in block.iter() {
            visit_nested_statements(statement, &mut |statement| {
                statement.visit_local_reads(&mut record);
                statement.visit_local_writes(&mut record);
            });
        }
        for edge in function.edges(node) {
            for (destination, value) in &edge.weight().arguments {
                record(destination);
                value.visit_local_reads(&mut record);
            }
        }
    }
    blocks
}

/// Give a conditional's else arm the fresh cells of `copied_cell_renames`:
/// its reads and writes and the captures of its closures, in every nested
/// block (unshared first: a statement cloned from the CFG may share its
/// nested blocks with the then arm's copy).
fn rename_copied_cells(block: &mut Block, renames: &FxHashMap<RcLocal, RcLocal>) {
    if renames.is_empty() {
        return;
    }
    for statement in block.iter_mut() {
        statement.visit_local_reads_mut(&mut |local| {
            if let Some(fresh) = renames.get(local) {
                *local = fresh.clone();
            }
            true
        });
        for local in statement.values_written_mut() {
            if let Some(fresh) = renames.get(local) {
                *local = fresh.clone();
            }
        }
        let nested = match statement {
            Statement::If(node) => vec![&mut node.then_block, &mut node.else_block],
            Statement::While(node) => vec![&mut node.block],
            Statement::Repeat(node) => vec![&mut node.block],
            Statement::NumericFor(node) => vec![&mut node.block],
            Statement::GenericFor(node) => vec![&mut node.block],
            _ => Vec::new(),
        };
        for shared in nested {
            let mut private = shared.lock().clone();
            rename_copied_cells(&mut private, renames);
            *shared = triomphe::Arc::new(parking_lot::Mutex::new(private));
        }
    }
}

fn loop_continuation(
    function: &Function,
    header: NodeIndex,
    targets: &[NodeIndex],
    normal_exit: NodeIndex,
    dominators: &DominanceIndex,
    post_dominators: &PostDominators,
    allow_terminal_regions: bool,
) -> Option<NodeIndex> {
    if let Some(join) = loop_exit_join(function, header, targets, post_dominators) {
        return Some(join);
    }
    // A return shared with an outer branch (or a direct `continue` jump to an
    // enclosing loop's dominating header) is not owned by the loop and ends
    // this loop's control flow without joining its continuation. Keep the
    // normal exit even when it matches so exhaustion still yields a join port.
    let continuing = targets.iter().copied()
        .filter(|&node| {
            node == normal_exit
                || (!is_return_block(function, node)
                    && !(node != header
                        && dominators.dominates(node, header)
                        && continues_directly(function, dominators, node, header)))
        })
        .collect_vec();
    if let Some(join) = (continuing.len() != targets.len())
        .then(|| loop_exit_join(function, header, &continuing, post_dominators))
        .flatten()
    {
        return Some(join);
    }
    if !allow_terminal_regions {
        return None;
    }
    let non_terminal = continuing.iter().copied()
        .filter(|&node| {
            node == normal_exit
                || !Analysis::exit_region_is_terminal(function, node, header, dominators)
        })
        .collect_vec();
    if let Some(join) = (non_terminal.len() != continuing.len())
        .then(|| loop_exit_join(function, header, &non_terminal, post_dominators))
        .flatten()
    {
        return Some(join);
    }
    // Under the fallback analysis, an exit arm that flows directly back to an
    // enclosing loop header (so `header` joins it via a later outer iteration)
    // is an outer `continue`, not a join with sibling inner-loop exits.
    let non_reentering = non_terminal.iter().copied()
        .filter(|&node| {
            node == normal_exit
                || post_dominators.common(node, header) != Some(header)
        })
        .collect_vec();
    if let Some(join) = (non_reentering.len() != non_terminal.len() && !non_reentering.is_empty())
        .then(|| loop_exit_join(function, header, &non_reentering, post_dominators))
        .flatten()
    {
        return Some(join);
    }
    // Conversely, when `normal_exit` itself flows back to an enclosing loop
    // header (`continue` of the outer loop) while another exit leaves that
    // enclosing loop, `normal_exit` is the inner loop's continuation inside
    // the enclosing loop and the outer break becomes an exit-dispatch target.
    if normal_exit != header
        && post_dominators.common(normal_exit, header) == Some(header)
        && non_terminal
            .iter()
            .any(|&node| node != normal_exit && post_dominators.common(node, header) != Some(header))
    {
        return Some(normal_exit);
    }
    // Inside a non-terminating outer loop (e.g. `while true do ... end`),
    // exit-rooted post-dominators are empty. Fall back to the nearest node
    // forward-reachable from every continuing exit without re-entering `header`.
    if non_terminal.len() >= 2 && common_postdominator(&non_terminal, post_dominators).is_none() {
        let bfs = |start: NodeIndex| {
            let mut dist = FxHashMap::<NodeIndex, usize>::default();
            let mut queue = std::collections::VecDeque::from([(start, 0usize)]);
            dist.insert(start, 0);
            while let Some((node, d)) = queue.pop_front() {
                for succ in function.successor_blocks(node) {
                    if succ != header && !dist.contains_key(&succ) {
                        dist.insert(succ, d + 1);
                        queue.push_back((succ, d + 1));
                    }
                }
            }
            dist
        };
        let maps = non_terminal.iter().copied().map(bfs).collect_vec();
        let nearest_common = |subset: &[usize]| -> Option<NodeIndex> {
            let first = &maps[*subset.first()?];
            first
                .keys()
                .copied()
                .filter(|node| subset[1..].iter().all(|&i| maps[i].contains_key(node)))
                .min_by_key(|node| (subset.iter().map(|&i| maps[i][node]).sum::<usize>(), node.index()))
        };
        let all_idx: Vec<usize> = (0..maps.len()).collect();
        if let Some(join) = nearest_common(&all_idx) {
            return Some(join);
        }
        // When some exits lead only to distinct shared `return` blocks while
        // the rest eventually rejoin an enclosing dominating loop header,
        // pick the nearest common node among the non-returning exits.
        let non_returning: Vec<usize> = (0..maps.len())
            .filter(|&i| maps[i].keys().any(|&n| n != header && dominators.dominates(n, header)))
            .collect();
        if let Some(join) = nearest_common(&non_returning) {
            return Some(join);
        }
    }
    None
}

/// Whether a jump from the loop at `header` to `outer`, which dominates it,
/// can be the `continue` of the loop at `outer`: no loop lies between them,
/// out of which that `continue` could not jump (`for ... while ... repeat
/// ... until c; break`, where Luau sends the `repeat`'s exit straight to the
/// `for`).
fn continues_directly(function: &Function, dominators: &DominanceIndex, outer: NodeIndex, header: NodeIndex) -> bool {
    !function.graph().node_indices().any(|between| {
        between != outer
            && between != header
            && dominators.dominates(outer, between)
            && dominators.dominates(between, header)
            && function.predecessor_blocks(between).any(|latch| dominators.dominates(between, latch))
    })
}

fn loop_exit_join(
    function: &Function,
    header: NodeIndex,
    targets: &[NodeIndex],
    post_dominators: &PostDominators,
) -> Option<NodeIndex> {
    // An enclosing loop with no exit of its own leaves through this one: a
    // join met only by running this loop again is not code after it.
    let met_again = |join: NodeIndex| join != header && targets.iter().any(|&target| {
        post_dominators.common(target, header) == Some(header) && post_dominators.common(header, join) == Some(join)
    });
    common_postdominator(targets, post_dominators).filter(|&join| !met_again(join)).or_else(|| {
        let forced_chain = |start: NodeIndex| {
            let mut chain = vec![start];
            let mut seen = FxHashSet::from_iter([start]);
            while let Ok(next) = function.successor_blocks(*chain.last().unwrap()).exactly_one() {
                if !seen.insert(next) {
                    break;
                }
                chain.push(next);
            }
            (chain, seen)
        };
        let (first, rest) = targets.split_first()?;
        let rest = rest.iter().map(|&target| forced_chain(target).1).collect_vec();
        forced_chain(*first).0.into_iter().find(|node| rest.iter().all(|seen| seen.contains(node)))
    })
}

/// A return can be emitted on each incoming path without giving that path
/// ownership of a shared tail. Restrict this to one explicit return; neither
/// a break (whose loop owner matters) nor arbitrary statements qualify.
fn is_return_block(function: &Function, node: NodeIndex) -> bool {
    if function.successor_blocks(node).next().is_some() {
        return false;
    }
    let Some(block) = function.block(node) else { return false };
    let mut statements = block.iter().filter(|statement| !is_ignorable(statement));
    matches!((statements.next(), statements.next()), (Some(Statement::Return(_)), None))
}

/// A block that stores a few values and jumps on (`r = -1`): an inlined
/// helper's `return -1`, or that only jumps (two `continue`s). Like a shared return, every path reaching it may run
/// its own copy, so a loop exit that lands in it beside an outside branch can
/// `r = -1; break` instead of failing the function.
fn is_copyable_block(function: &Function, node: NodeIndex) -> bool {
    let Some(block) = function.block(node) else { return false };
    let mut statements = block.iter().filter(|statement| !is_ignorable(statement));
    // Copies of a closure would share one body (see the v0.5 scope bug).
    let mut has_closure = false;
    let stores = statements.by_ref().take(3).all(|statement| {
        statement.traverse_rvalues_ref(&mut |value| has_closure |= matches!(value, RValue::Closure(_)));
        matches!(statement, Statement::Assign(store) if !store.prefix)
    });
    let mut edges = function.edges(node);
    stores
        && statements.next().is_none()
        && !has_closure
        && matches!((edges.next(), edges.next()), (Some(edge), None)
            if edge.weight().branch_type == BranchType::Unconditional && edge.weight().arguments.is_empty())
}

fn common_postdominator(
    targets: &[NodeIndex],
    post_dominators: &PostDominators,
) -> Option<NodeIndex> {
    let first = *targets.first()?;
    // A single exit port is its own join, including in a non-terminating
    // enclosing cycle where exit-based post-dominator sets are empty.
    if targets.iter().all(|target| *target == first) {
        return Some(first);
    }
    targets.iter().skip(1).try_fold(first, |join, target| post_dominators.common(join, *target))
}

struct LoopContext<'a> {
    info: &'a LoopInfo,
    exports: &'a [(RcLocal, RcLocal)],
    /// Set to `false` on a body-side `break` when the loop has an
    /// exhaustion-only adapter.  The adapter must not run for an explicit
    /// break: doing so can overwrite a value selected by the break path.
    exhaustion_flag: Option<RcLocal>,
    /// The loop's exhaustion adapter chain. A body `break` that lands in it
    /// (a helper's own `break` before its tail, inlined beside a `return`
    /// from the loop: `if x == nil then break end; if x == v then return i
    /// end ... return 0`) runs a copy of it before leaving: both the copy and
    /// the post-loop adapter run only on their own path, so it runs once.
    shared_adapters: &'a [NodeIndex],
    /// The loop-scoped locals the adapter stores (`res_locals`, a numeric
    /// counter): a shared adapter may store them but not read them, since a
    /// read would see the iteration's value on a `break` and the export's
    /// on exhaustion.
    results: &'a [RcLocal],
    /// The entry of an adapter that runs after the loop under
    /// `exhaustion_flag` ([`Builder::build_flagged_while_loop`]): a body exit
    /// to it is a bare `break`, which leaves the flag set.
    adapter_entry: Option<NodeIndex>,
    /// Multi-exit dispatch for `while` loops under `last_resort`: each
    /// external non-return target before `info.join` is mapped to a positive
    /// integer selector stored before `break`, then structured once after the
    /// loop in an `if / elseif` chain.
    exit_dispatch: Option<(RcLocal, &'a [(NodeIndex, usize)])>,
}

struct PathResult {
    block: Block,
    next: Option<NodeIndex>,
}

/// A post-loop tail that deterministically either re-enters a loop
/// preparation or terminates.  This narrow shape is how Luau represents a
/// source `while true` wrapped around a generic iterator.
struct ReentryTail {
    nodes: FxHashSet<NodeIndex>,
}

struct ReentryTailResult {
    block: Block,
    reenters: bool,
    terminates: bool,
}

/// A branch checkpoint needs only the length of the insertion trail. Coverage
/// queries never iterate the visited set, so restoring/merging arm-local deltas
/// preserves the ownership proof without copying the already-emitted prefix.
struct Visited {
    present: Vec<bool>,
    inserted: Vec<NodeIndex>,
    #[cfg(test)]
    reference: Option<FxHashSet<NodeIndex>>,
}

struct VisitCheckpoint {
    inserted: usize,
    #[cfg(test)]
    reference: Option<FxHashSet<NodeIndex>>,
}

enum VisitedBranch {
    Empty,
    One(NodeIndex),
    Many(Vec<NodeIndex>),
    #[cfg(test)]
    Reference(FxHashSet<NodeIndex>),
}

/// A few duplicated guard blocks are cheaper than a synthetic selector.
/// Beyond this many *shared* CFG nodes, try a second, bounded construction.
const SHARED_ARM_BUDGET: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArmCopies {
    Observe,
    LargeOverlap,
    Bounded,
}

impl VisitedBranch {
    fn large_overlap(&self, other: &Visited, _prefix: &VisitCheckpoint) -> bool {
        match self {
            Self::Empty | Self::One(_) => false,
            Self::Many(nodes) => {
                nodes.len() > SHARED_ARM_BUDGET
                    && nodes
                        .iter()
                        .filter(|n| other.contains(n))
                        .nth(SHARED_ARM_BUDGET)
                        .is_some()
            }
            #[cfg(test)]
            Self::Reference(nodes) => nodes
                .difference(_prefix.reference.as_ref().unwrap())
                .filter(|n| other.contains(n))
                .nth(SHARED_ARM_BUDGET)
                .is_some(),
        }
    }
}

impl VisitedBranch {
    fn nodes(&self) -> Vec<NodeIndex> {
        match self {
            Self::Empty => Vec::new(),
            Self::One(node) => vec![*node],
            Self::Many(nodes) => nodes.clone(),
            #[cfg(test)]
            Self::Reference(nodes) => nodes.iter().copied().collect(),
        }
    }
}

#[cfg(test)]
thread_local! {
    static REFERENCE_VISITED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static VISITED_SNAPSHOT_ITEMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn record_visited_snapshot_items(count: usize) {
    VISITED_SNAPSHOT_ITEMS.with(|items| items.set(items.get() + count));
}

impl Visited {
    fn new(bound: usize, capacity: usize) -> Self {
        #[cfg(test)]
        if REFERENCE_VISITED.with(std::cell::Cell::get) {
            return Self { present: Vec::new(), inserted: Vec::new(), reference: Some(FxHashSet::default()) };
        }
        Self {
            present: vec![false; bound],
            inserted: Vec::with_capacity(capacity),
            #[cfg(test)]
            reference: None,
        }
    }

    fn insert(&mut self, node: NodeIndex) -> bool {
        #[cfg(test)]
        if let Some(reference) = &mut self.reference { return reference.insert(node); }
        if std::mem::replace(&mut self.present[node.index()], true) { return false; }
        self.inserted.push(node);
        true
    }

    fn contains(&self, node: &NodeIndex) -> bool {
        #[cfg(test)]
        if let Some(reference) = &self.reference { return reference.contains(node); }
        self.present.get(node.index()).copied().unwrap_or(false)
    }

    fn contains_since(&self, node: &NodeIndex, checkpoint: &VisitCheckpoint) -> bool {
        #[cfg(test)]
        if let Some(reference) = &self.reference {
            return reference.contains(node)
                && !checkpoint.reference.as_ref().is_some_and(|saved| saved.contains(node));
        }
        self.contains(node) && self.inserted[checkpoint.inserted..].contains(node)
    }

    fn extend(&mut self, nodes: impl IntoIterator<Item = NodeIndex>) {
        for node in nodes { self.insert(node); }
    }

    /// The path walker tentatively owns a node, then delegates a just-found
    /// loop to its loop builder. No visit/checkpoint occurs between that insert
    /// and this undo; arbitrary removal is deliberately not exposed.
    fn undo_insert(&mut self, node: NodeIndex) {
        #[cfg(test)]
        if let Some(reference) = &mut self.reference {
            assert!(reference.remove(&node));
            return;
        }
        assert_eq!(self.inserted.pop(), Some(node));
        self.present[node.index()] = false;
    }

    fn checkpoint(&self) -> VisitCheckpoint {
        #[cfg(test)]
        if let Some(reference) = &self.reference {
            record_visited_snapshot_items(reference.len());
            return VisitCheckpoint { inserted: 0, reference: Some(reference.clone()) };
        }
        VisitCheckpoint {
            inserted: self.inserted.len(),
            #[cfg(test)]
            reference: None,
        }
    }

    fn restore(&mut self, checkpoint: &VisitCheckpoint) {
        #[cfg(test)]
        if let Some(reference) = &mut self.reference {
            let saved = checkpoint.reference.as_ref().unwrap();
            record_visited_snapshot_items(saved.len());
            *reference = saved.clone();
            return;
        }
        assert!(checkpoint.inserted <= self.inserted.len());
        #[cfg(test)]
        record_visited_snapshot_items(self.inserted.len() - checkpoint.inserted);
        for node in self.inserted.drain(checkpoint.inserted..) {
            self.present[node.index()] = false;
        }
    }

    /// Save this arm and restore the shared branch entry. Empty and single-node
    /// arms need no allocation, including each arm of a sequential diamond.
    fn take_branch(&mut self, checkpoint: &VisitCheckpoint) -> VisitedBranch {
        #[cfg(test)]
        if let Some(reference) = &mut self.reference {
            let saved = checkpoint.reference.as_ref().unwrap();
            record_visited_snapshot_items(reference.len() + saved.len());
            let branch = reference.clone();
            *reference = saved.clone();
            return VisitedBranch::Reference(branch);
        }
        let count = self.inserted.len().checked_sub(checkpoint.inserted).unwrap();
        #[cfg(test)]
        record_visited_snapshot_items(count);
        match count {
            0 => VisitedBranch::Empty,
            1 => {
                let node = self.inserted.pop().unwrap();
                self.present[node.index()] = false;
                VisitedBranch::One(node)
            }
            _ => {
                let nodes = self.inserted.split_off(checkpoint.inserted);
                for node in &nodes { self.present[node.index()] = false; }
                VisitedBranch::Many(nodes)
            }
        }
    }

    fn merge(&mut self, branch: VisitedBranch) {
        #[cfg(test)]
        if let Some(reference) = &mut self.reference {
            let VisitedBranch::Reference(branch) = branch else { unreachable!() };
            record_visited_snapshot_items(branch.len());
            reference.extend(branch);
            return;
        }
        match branch {
            VisitedBranch::Empty => {}
            VisitedBranch::One(node) => {
                #[cfg(test)]
                record_visited_snapshot_items(1);
                self.insert(node);
            }
            VisitedBranch::Many(nodes) => {
                #[cfg(test)]
                record_visited_snapshot_items(nodes.len());
                self.extend(nodes);
            }
            #[cfg(test)]
            VisitedBranch::Reference(_) => unreachable!(),
        }
    }

    fn matches(&self, reachable: &NodeSet) -> bool {
        #[cfg(test)]
        if let Some(reference) = &self.reference {
            return reference.len() == reachable.nodes.len() && reference.iter().all(|node| reachable.contains(node));
        }
        self.inserted.len() == reachable.nodes.len() && reachable.nodes.iter().all(|node| self.contains(node))
    }
}

#[cfg(test)]
mod visited_regressions {
    use super::*;

    fn with_reference<T>(enabled: bool, run: impl FnOnce() -> T) -> T {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) { REFERENCE_VISITED.with(|flag| flag.set(self.0)); }
        }
        let _restore = Restore(REFERENCE_VISITED.with(|flag| flag.replace(enabled)));
        run()
    }

    fn compare_with_work(
        function: &Function,
        protected: &FxHashSet<RcLocal>,
    ) -> (StructureAttempt, usize, usize) {
        let base = ast::current_local_id();
        VISITED_SNAPSHOT_ITEMS.with(|items| items.set(0));
        let expected = with_reference(true, || lift_attempt_borrowed_with_ignored_locals(function, protected));
        let reference_end = ast::current_local_id();
        let copied = VISITED_SNAPSHOT_ITEMS.with(std::cell::Cell::get);
        ast::set_local_id_base(base);
        VISITED_SNAPSHOT_ITEMS.with(|items| items.set(0));
        let actual = with_reference(false, || lift_attempt_borrowed_with_ignored_locals(function, protected));
        let touched = VISITED_SNAPSHOT_ITEMS.with(std::cell::Cell::get);
        assert_eq!(ast::current_local_id(), reference_end, "visited state changed fresh-local allocation");
        match (&expected, &actual) {
            (StructureAttempt::Structured(expected), StructureAttempt::Structured(actual)) => {
                // Several control AST nodes deliberately do not implement
                // structural Eq. Formatting also checks deterministic output.
                assert_eq!(actual.to_string(), expected.to_string());
            }
            (StructureAttempt::Unsupported, StructureAttempt::Unsupported) => {}
            (StructureAttempt::Unsafe(expected), StructureAttempt::Unsafe(actual)) => assert_eq!(actual, expected),
            _ => panic!("visited state changed proof outcome: expected {expected:?}, actual {actual:?}"),
        }
        ast::set_local_id_base(base);
        let mut source = function.deep_clone();
        let moved = lift_attempt_moving_with_ignored_locals(&mut source, protected);
        assert_eq!(ast::current_local_id(), reference_end, "moving statements changed fresh-local allocation");
        match (&actual, &moved) {
            (StructureAttempt::Structured(copied), StructureAttempt::Structured(moved)) => {
                assert_eq!(moved.to_string(), copied.to_string());
            }
            (StructureAttempt::Unsupported, StructureAttempt::Unsupported) => {}
            (StructureAttempt::Unsafe(copied), StructureAttempt::Unsafe(moved)) => assert_eq!(moved, copied),
            _ => panic!("moving statements changed the proof outcome: {actual:?}, {moved:?}"),
        }
        (actual, copied, touched)
    }

    pub(super) fn compare(function: &Function, protected: &FxHashSet<RcLocal>) -> StructureAttempt {
        compare_with_work(function, protected).0
    }

    #[test]
    fn copy_budget_counts_shared_arm_nodes_and_excludes_the_parent_path() {
        for reference in [false, true] {
            with_reference(reference, || {
                let mut visited = Visited::new(256, 256);
                for i in 0..64 {
                    visited.insert(NodeIndex::new(i));
                }
                let prefix = visited.checkpoint();
                for i in 64..128 {
                    visited.insert(NodeIndex::new(i));
                }
                let left = visited.take_branch(&prefix);
                for i in 128..192 {
                    visited.insert(NodeIndex::new(i));
                }
                assert!(!left.large_overlap(&visited, &prefix));
                for i in 64..64 + SHARED_ARM_BUDGET {
                    visited.insert(NodeIndex::new(i));
                }
                assert!(!left.large_overlap(&visited, &prefix));
                visited.insert(NodeIndex::new(64 + SHARED_ARM_BUDGET));
                assert!(left.large_overlap(&visited, &prefix));
            });
        }
    }

    #[test]
    fn bounded_retry_counts_deferred_statements_once_per_copy() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);
        let source = function.block_mut(entry).unwrap();
        for _ in 0..600 {
            source.push(call("observe"));
        }
        source.push(
            If::new(ast::Global::from("test").into(), Block::default(), Block::default()).into(),
        );
        let marker = deferred(entry, &source[..source.len() - 1]).unwrap();
        let mut output = Block::from(vec![marker.clone(), marker, source.last().unwrap().clone()]);
        let deferred_size = region_size(&function, &output, true).unwrap();
        assert!(deferred_size > 2_048);
        assert!(region_size(&function, &output, false).unwrap() < 2_048);
        fill_deferred(&mut output, &mut |node| function.block(node).unwrap().clone());
        assert_eq!(output.len(), 1_201);
        assert_eq!(Some(deferred_size), region_size(&function, &output, false));
    }

    #[test]
    fn bounded_retry_replaces_an_expanded_tree_with_one_proven_traversal() {
        let function = diamonds(80, true);
        let analysis = Analysis::new(&function).unwrap();
        let protected = FxHashSet::default();
        let base = ast::current_local_id();
        let mut builder = Builder::new(&function, &analysis, &protected);
        let StructureAttempt::Structured(original) = build_complete_region(&mut builder) else {
            panic!("expected a structured sequence")
        };
        let expected = original.to_string();
        // Simulate nested paths that each emit the same continuation.
        let mut expanded = original;
        for _ in 0..2 {
            let branch = If::new(ast::Literal::Boolean(true).into(), expanded.clone(), expanded);
            expanded = Block::from(vec![branch.into()]);
        }
        let compact = try_compact_region(
            &function, &protected, false, base, StructureAttempt::Structured(expanded),
            [(&analysis, true, true)],
        );
        let StructureAttempt::Structured(compact) = compact else {
            panic!("lost original structure")
        };
        assert_eq!(compact.to_string(), expected);
    }

    #[test]
    fn bounded_retry_skips_unproven_regions_and_restores_rejected_local_ids() {
        let function = diamonds(80, true);
        let analysis = Analysis::new(&function).unwrap();
        let protected = FxHashSet::default();
        let base = ast::current_local_id();
        let skip = std::iter::from_fn(|| panic!("unsafe result must not be retried"));
        let reason = UnsafeStructureReason::CapturedLoopResultRef;
        assert!(matches!(
            try_compact_region(&function, &protected, false, base, StructureAttempt::Unsafe(reason), skip),
            StructureAttempt::Unsafe(UnsafeStructureReason::CapturedLoopResultRef)
        ));

        let entry = *function.entry().as_ref().unwrap();
        let mut large = function.deep_clone();
        let block = large.block_mut(entry).unwrap();
        block.0.splice(0..0, (0..1_200).map(|_| call("observe")));
        let mut builder = Builder::new(&large, &analysis, &protected);
        let original = build_complete_region(&mut builder);
        let StructureAttempt::Structured(ref block) = original else {
            panic!("expected original diamonds")
        };
        let before = block.to_string();
        let _reserved = RcLocal::default();
        let saved = ast::current_local_id();
        let attempt = try_compact_region(
            &large, &protected, false, base, original, [(&analysis, true, true)],
        );
        let StructureAttempt::Structured(block) = attempt else {
            panic!("discarded original")
        };
        assert_eq!(ast::current_local_id(), saved);
        assert_eq!(before, block.to_string());
    }

    #[test]
    fn bounded_retry_does_not_change_disjoint_diamonds() {
        let function = diamonds(SHARED_ARM_BUDGET + 1, true);
        let StructureAttempt::Structured(block) = compare(&function, &FxHashSet::default()) else {
            panic!("expected sequential diamonds to structure");
        };
        let printed = block.to_string();
        assert_eq!(
            printed.matches("inner_left(").count(),
            SHARED_ARM_BUDGET + 1
        );
        assert_eq!(
            printed.matches("inner_right(").count(),
            SHARED_ARM_BUDGET + 1
        );
    }

    fn call(name: &str) -> Statement {
        ast::Call::new(ast::Global::from(name).into(), Vec::new()).into()
    }

    fn branch(function: &mut Function, node: NodeIndex, left: NodeIndex, right: NodeIndex) {
        function.block_mut(node).unwrap().push(
            If::new(ast::Global::from("condition").into(), Block::default(), Block::default()).into());
        function.set_edges(node, vec![
            (left, BlockEdge::new(BranchType::Then)),
            (right, BlockEdge::new(BranchType::Else)),
        ]);
    }

    fn diamonds(count: usize, nested: bool) -> Function {
        let mut function = Function::new(0);
        let mut header = function.new_block();
        function.set_entry(header);
        for _ in 0..count {
            let left = function.new_block();
            let right = function.new_block();
            let join = function.new_block();
            branch(&mut function, header, left, right);
            if nested {
                let inner_left = function.new_block();
                let inner_right = function.new_block();
                branch(&mut function, left, inner_left, inner_right);
                for (node, name) in [(inner_left, "inner_left"), (inner_right, "inner_right")] {
                    function.block_mut(node).unwrap().push(call(name));
                    function.set_edges(node, vec![(join, BlockEdge::default())]);
                }
            } else {
                function.block_mut(left).unwrap().push(call("left"));
                function.set_edges(left, vec![(join, BlockEdge::default())]);
            }
            function.block_mut(right).unwrap().push(call("right"));
            function.set_edges(right, vec![(join, BlockEdge::default())]);
            header = join;
        }
        function.block_mut(header).unwrap().push(ast::Return::default().into());
        function
    }

    #[test]
    fn single_terminator_copy_preserves_output_origin_flags_and_closure_identity() {
        type OriginView = Option<(Vec<ast::node_origins::Input>, bool, bool, Option<&'static str>, bool)>;
        fn origin(value: Option<&ast::node_origins::Origin>) -> OriginView {
            value.and_then(|origin| origin.0.as_ref()).map(|data| (
                data.inputs.iter().map(|input| (**input).clone()).collect(),
                data.inlined, data.cloned, data.synthesized, data.incomplete,
            ))
        }
        fn inventory(block: &Block) -> (Vec<OriginView>, Vec<usize>) {
            fn value(value: &RValue, origins: &mut Vec<OriginView>, closures: &mut Vec<usize>) {
                origins.push(origin(ast::node_origins::value(value)));
                if let RValue::Closure(closure) = value {
                    closures.push(closure.function.0.as_ptr() as usize);
                }
                value.visit_rvalues(&mut |child| { value_visit(child, origins, closures); true });
            }
            fn value_visit(item: &RValue, origins: &mut Vec<OriginView>, closures: &mut Vec<usize>) {
                value(item, origins, closures);
            }
            fn walk(block: &Block, origins: &mut Vec<OriginView>, closures: &mut Vec<usize>) {
                for statement in block.iter() {
                    origins.push(origin(ast::node_origins::statement(statement)));
                    statement.visit_rvalues(&mut |item| { value(item, origins, closures); true });
                    match statement {
                        Statement::If(branch) => {
                            walk(&branch.then_block.lock(), origins, closures);
                            walk(&branch.else_block.lock(), origins, closures);
                        }
                        Statement::While(node) => walk(&node.block.lock(), origins, closures),
                        Statement::Repeat(node) => walk(&node.block.lock(), origins, closures),
                        Statement::GenericFor(node) => walk(&node.block.lock(), origins, closures),
                        Statement::NumericFor(node) => walk(&node.block.lock(), origins, closures),
                        _ => {}
                    }
                }
            }
            let mut origins = Vec::new();
            let mut closures = Vec::new();
            walk(block, &mut origins, &mut closures);
            (origins, closures)
        }
        fn tag(serial: usize) -> ast::node_origins::Origin {
            let mut origin = ast::node_origins::Origin::input(ast::node_origins::Input {
                function: "clone-oracle".into(), block: serial / 8,
                statement: serial % 8, value: Some(serial),
            });
            let data = origin.0.as_mut().unwrap();
            data.inlined = serial % 2 == 0;
            data.cloned = serial % 3 == 0;
            data.incomplete = serial % 5 == 0;
            data.synthesized = (serial % 7 == 0).then_some("test-origin");
            origin
        }
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) { REFERENCE_TERMINATOR_COPY.with(|flag| flag.set(self.0)); }
        }
        for count in [1, 8, 32] {
            for nested in [false, true] {
                let mut function = diamonds(count, nested);
                let mut serial = 0;
                for block in function.blocks_mut() {
                    for statement in block.iter_mut() {
                        if let Some(branch) = statement.as_if_mut() {
                            branch.condition = ast::Call::new(ast::Global::from("guard").into(), vec![
                                ast::Binary::new(ast::Global::from("current").into(),
                                    Literal::String(b"expected".to_vec()).into(), ast::BinaryOperation::Equal).into(),
                                ast::Closure { node_origin: Default::default(), function: Default::default(), upvalues: Vec::new() }.into(),
                            ]).into();
                        }
                        if let Some(origin) = ast::node_origins::statement_mut(statement) {
                            *origin = tag(serial); serial += 1;
                        }
                        statement.traverse_rvalues(&mut |value| {
                            if let Some(origin) = ast::node_origins::value_mut(value) {
                                *origin = tag(serial); serial += 1;
                            }
                        });
                    }
                }
                let source = function.blocks().map(|(_, block)| inventory(block)).collect::<Vec<_>>();
                let base = ast::current_local_id();
                let expected = {
                    let _restore = Restore(REFERENCE_TERMINATOR_COPY.with(|flag| flag.replace(true)));
                    lift_attempt_borrowed_with_ignored_locals(&function, &FxHashSet::default())
                };
                let expected_end = ast::current_local_id();
                ast::set_local_id_base(base);
                let actual = lift_attempt_borrowed_with_ignored_locals(&function, &FxHashSet::default());
                let (StructureAttempt::Structured(expected), StructureAttempt::Structured(actual)) = (expected, actual)
                    else { panic!("condition-copy fixture must structure") };
                assert_eq!(ast::current_local_id(), expected_end);
                assert_eq!(actual.to_string(), expected.to_string());
                assert_eq!(inventory(&actual), inventory(&expected));
                assert_eq!(function.blocks().map(|(_, block)| inventory(block)).collect::<Vec<_>>(), source);
            }
        }
    }

    #[test]
    fn sequential_diamonds_match_full_snapshots_with_linear_arm_work() {
        for count in [128, 512, 2048] {
            let function = diamonds(count, false);
            let (result, copied, touched) = compare_with_work(&function, &FxHashSet::default());
            let StructureAttempt::Structured(block) = result else { panic!("diamond chain must structure") };
            assert_eq!(block.len(), count + 1);
            assert!(copied >= count * count, "oracle must reproduce growing-prefix work");
            assert!(touched <= 4 * count, "only arm-local visits may be copied/merged");
        }
    }

    #[test]
    fn nested_diamonds_and_random_cyclic_graphs_match_full_snapshots() {
        assert!(matches!(compare(&diamonds(128, true), &FxHashSet::default()), StructureAttempt::Structured(_)));
        for seed in 1..=192u64 {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((state >> 32) as usize) % limit
            };
            let mut function = Function::new(0);
            let mut nodes: Vec<_> = (0..12).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            function.remove_block(nodes[7]);
            nodes.remove(7);
            for &node in &nodes {
                function.block_mut(node).unwrap().push(call("effect"));
                match random(3) {
                    0 => function.block_mut(node).unwrap().push(ast::Return::default().into()),
                    1 => { function.set_edges(node, vec![(nodes[random(nodes.len())], BlockEdge::default())]); }
                    _ => {
                        let left = nodes[random(nodes.len())];
                        let right = nodes[random(nodes.len())];
                        branch(&mut function, node, left, right);
                    }
                }
            }
            compare(&function, &FxHashSet::default());
        }
    }

    #[test]
    fn failed_branch_attempt_restores_exact_coverage_before_retry() {
        let mut function = diamonds(1, false);
        let source = function.entry().unwrap();
        let (then_edge, else_edge) = function.conditional_edges(source).unwrap();
        let (left, right) = (then_edge.target(), else_edge.target());
        let join = function.successor_blocks(left).next().unwrap();
        let impossible_join = function.new_block();
        let analysis = Analysis::new(&function).unwrap();
        let condition = function.block(source).unwrap().last().unwrap().as_if().unwrap();
        let run = |reference| with_reference(reference, || {
            let protected = FxHashSet::default();
            let mut builder = Builder::new(&function, &analysis, &protected);
            builder.visited.insert(source);
            let checkpoint = builder.visited.checkpoint();
            assert!(builder.build_plain_conditional(source, condition, left, right, Some(impossible_join), false).is_none());
            let failed: Vec<_> = function.graph().node_indices().filter(|node| builder.visited.contains(node)).collect();
            builder.visited.restore(&checkpoint);
            assert!(builder.visited.matches(&NodeSet::from_iter([source])));
            let result = builder.build_plain_conditional(source, condition, left, right, Some(join), false).unwrap();
            let retried: Vec<_> = function.graph().node_indices().filter(|node| builder.visited.contains(node)).collect();
            (failed, retried, result.next, result.block.to_string())
        });
        assert_eq!(run(false), run(true));
    }

    #[test]
    fn nested_checkpoint_deltas_match_hashsets_after_cancel_failure_and_union() {
        fn next(state: &mut u64) -> usize {
            *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (*state >> 32) as usize
        }
        fn add(left: &mut Visited, right: &mut Visited, state: &mut u64) {
            let node = NodeIndex::new(next(state) % 64);
            let inserted = left.insert(node);
            assert_eq!(inserted, right.insert(node));
            if inserted && next(state) % 4 == 0 {
                left.undo_insert(node);
                right.undo_insert(node);
            }
        }
        fn walk(left: &mut Visited, right: &mut Visited, state: &mut u64, depth: usize) {
            let a = left.checkpoint();
            let b = right.checkpoint();
            for _ in 0..4 { add(left, right, state); }
            if depth != 0 { walk(left, right, state, depth - 1); }
            match next(state) % 3 {
                0 => { left.restore(&a); right.restore(&b); }
                1 => {
                    let a = left.take_branch(&a);
                    let b = right.take_branch(&b);
                    for _ in 0..4 { add(left, right, state); }
                    if depth != 0 { walk(left, right, state, depth - 1); }
                    left.merge(a);
                    right.merge(b);
                }
                _ => {}
            }
            for index in 0..64 {
                let node = NodeIndex::new(index);
                assert_eq!(left.contains(&node), right.contains(&node));
            }
        }
        for mut seed in 1..=192 {
            let mut actual = with_reference(false, || Visited::new(64, 64));
            let mut reference = with_reference(true, || Visited::new(64, 64));
            walk(&mut actual, &mut reference, &mut seed, 5);
        }
    }
}

#[cfg(test)]
thread_local! {
    static REFERENCE_TERMINATOR_COPY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Control owned by the surrounding region is emitted separately. A
/// loop prefix qualifies only if its marker is the final statement.
fn deferred_prefix_len(block: &Block) -> usize {
    block.len() - usize::from(matches!(
        block.last(), Some(Statement::If(_) | Statement::NumForInit(_) | Statement::GenericForInit(_))
    ))
}

/// What stands for a block's ordinary statements: a label, or a
/// `goto` when they end in a return. Structured code holds neither otherwise.
fn deferred(node: NodeIndex, statements: &[Statement]) -> Option<Statement> {
    let label = || ast::Label(node.index().to_string());
    match statements.last()? {
        Statement::Return(_) => Some(ast::Goto::new(label()).into()),
        _ => Some(label().into()),
    }
}

/// The block `statement` defers.
fn deferred_node(statement: &Statement) -> Option<NodeIndex> {
    match statement {
        Statement::Goto(ast::Goto(label)) | Statement::Label(label) => Some(NodeIndex::new(label.0.parse().unwrap())),
        _ => None,
    }
}

/// Calls `visit` on each block of an `if` in `block`, at any depth, then on
/// `block`.
fn each_arm(block: &mut Block, visit: &mut impl FnMut(&mut Block)) {
    for statement in block.iter_mut() {
        if let Statement::If(branch) = statement {
            each_arm(&mut branch.then_block.lock(), visit);
            each_arm(&mut branch.else_block.lock(), visit);
        }
    }
    visit(block);
}

/// Puts the statements of each deferred block, taken by `take`, in its place.
fn fill_deferred(block: &mut Block, take: &mut impl FnMut(NodeIndex) -> Block) {
    let mut statements = |node| {
        let mut block = take(node);
        let end = deferred_prefix_len(&block);
        block.truncate(end);
        block.0
    };
    each_arm(block, &mut |block| {
        if let [only] = &block[..] && let Some(node) = deferred_node(only) {
            block.0 = statements(node);
        } else if let Some(first) = block.iter().position(|statement| deferred_node(statement).is_some()) {
            for statement in block.0.split_off(first) {
                match deferred_node(&statement) {
                    Some(node) => block.extend(statements(node)),
                    None => block.push(statement),
                }
            }
        }
    });
}

/// The `if` ending a block. Its builder copies the condition once, keeping
/// nested block/closure identities shallow, as required by the normal AST
/// Clone contract.
fn if_terminator(statement: &Statement) -> Option<std::borrow::Cow<'_, If>> {
    #[cfg(test)]
    if REFERENCE_TERMINATOR_COPY.with(std::cell::Cell::get) {
        let statement = statement.clone();
        return statement.as_if().cloned().map(std::borrow::Cow::Owned);
    }
    statement.as_if().map(std::borrow::Cow::Borrowed)
}

struct Builder<'a> {
    function: &'a Function,
    analysis: &'a Analysis,
    visited: Visited,
    arm_copies: ArmCopies,
    growth: growth::Growth,
    rewrite: FxHashMap<RcLocal, RcLocal>,
    protected_locals: &'a FxHashSet<RcLocal>,
    unsafe_reason: Option<UnsafeStructureReason>,
    /// Structure a tail shared by both arms of a conditional once, after the
    /// `if`, instead of once per arm.  Disabled on the retry pass so the
    /// readability optimization can never turn a structurable function into
    /// an unsupported one.
    allow_shared_tail: bool,
    /// Also build the plainer shapes kept for functions nothing else
    /// structures: a `for` loop's exhaustion region
    /// ([`Self::may_build_exhaustion_region`]), which may repeat code other
    /// paths reach too, and arms that export one result each.
    last_resort: bool,
    /// Build a conditional whose arms share code before their join as a loop
    /// that runs once, its `break`s leading to the join.
    one_pass: bool,
    /// Joins of the shared-tail conditionals being built, innermost last.
    /// Such a join is emitted once after its `if`, so a nested conditional
    /// may target it as a guard even when it is a small terminal.
    shared_joins: Vec<NodeIndex>,
    /// The blocks each local occurs in (nested statements included), for
    /// `copied_cell_renames`; built on first use.
    local_blocks: OnceCell<FxHashMap<RcLocal, FxHashSet<NodeIndex>>>,
    /// Outside loops, stand [`Deferred`] blocks in for copies of their
    /// statements. Nothing reads those statements there.
    defer: bool,
    /// How many loops are being built.
    open_loops: usize,
    /// Blocks this attempt may still walk. A conditional with no join walks
    /// the code both arms reach once per arm, so a chain of them doubles its
    /// walk at every link (#10); past the budget the attempt is refused.
    steps_left: usize,
    /// Conditional roots where [`Self::build_topological_dag_diamond`] has
    /// already run in this attempt, preventing redundant retries.
    dag_tried: FxHashSet<NodeIndex>,
    /// Conditional roots that previously needed topological DAG linearization
    /// in this attempt (`bool` = whether `split_all_multipred` was required),
    /// letting rolled-back parents re-enter them without repeating backtracking.
    dag_hint: FxHashMap<NodeIndex, bool>,
    /// Per-attempt conditional visit counter under `last_resort`; once a node
    /// is re-entered repeatedly due to enclosing backtracking, switch straight
    /// to topological DAG linearization instead of duplicating retries.
    cond_visits: FxHashMap<NodeIndex, u16>,
    /// Remaining one-time fuel top-ups granted to the DAG fallback so nested
    /// retries remain strictly bounded.
    dag_refills_left: usize,
    /// Generation-stamped reachability scratch reused across `shared_tail_join`
    /// queries to avoid per-candidate `FxHashSet` allocations.
    tail_scratch: std::cell::RefCell<SharedTailScratch>,
}

#[derive(Default)]
struct SharedTailScratch {
    gen_all: u32,
    then_all: Vec<u32>,
    else_all: Vec<u32>,
    gen_pre: u32,
    pre_then: Vec<u32>,
    pre_else: Vec<u32>,
    gen_post: u32,
    post: Vec<u32>,
    gen_viable: u32,
    viable: Vec<u32>,
    work: Vec<NodeIndex>,
    common: Vec<NodeIndex>,
    pre_then_nodes: Vec<NodeIndex>,
    pre_else_nodes: Vec<NodeIndex>,
}

impl SharedTailScratch {
    fn ensure_len(&mut self, len: usize) {
        if self.then_all.len() < len {
            self.then_all.resize(len, 0);
            self.else_all.resize(len, 0);
            self.pre_then.resize(len, 0);
            self.pre_else.resize(len, 0);
            self.post.resize(len, 0);
            self.viable.resize(len, 0);
        }
    }

    fn next_all(&mut self) -> u32 {
        self.gen_all = self.gen_all.wrapping_add(1);
        if self.gen_all == 0 {
            self.then_all.fill(0);
            self.else_all.fill(0);
            self.gen_all = 1;
        }
        self.gen_all
    }

    fn next_pre(&mut self) -> u32 {
        self.gen_pre = self.gen_pre.wrapping_add(1);
        if self.gen_pre == 0 {
            self.pre_then.fill(0);
            self.pre_else.fill(0);
            self.gen_pre = 1;
        }
        self.gen_pre
    }

    fn next_post(&mut self) -> u32 {
        self.gen_post = self.gen_post.wrapping_add(1);
        if self.gen_post == 0 {
            self.post.fill(0);
            self.gen_post = 1;
        }
        self.gen_post
    }

    fn next_viable(&mut self) -> u32 {
        self.gen_viable = self.gen_viable.wrapping_add(1);
        if self.gen_viable == 0 {
            self.viable.fill(0);
            self.gen_viable = 1;
        }
        self.gen_viable
    }
}

impl<'a> Builder<'a> {
    fn new(
        function: &'a Function,
        analysis: &'a Analysis,
        protected_locals: &'a FxHashSet<RcLocal>,
    ) -> Self {
        let suffix_unsafe_reason = analysis
            .loops_by_init
            .values()
            .filter(|info| info.numeric.is_none())
            .find_map(|info| {
                let block = function.block(info.init)?;
                let marker = block
                    .iter()
                    .position(|statement| statement.as_generic_for_init().is_some())?;
                let suffix = block
                    .iter()
                    .skip(marker + 1)
                    .filter(|statement| !is_ignorable(statement));
                // No code crosses the iterator evaluation.
                suffix.clone().next()?;
                if suffix
                    .clone()
                    .any(|statement| !is_reorderable_for_init_suffix(statement))
                {
                    return Some(UnsafeStructureReason::ForInitSuffixOrder);
                }
                // A callable local on the iterator RHS may invoke any closure
                // reachable from this function.  Without a value-flow summary,
                // writes to a captured cell established before this preparation
                // must remain fail-closed even when the RHS contains no inline
                // closure node.  Captures created only after the loop are outside
                // the iterator's observation window.
                let pre_init_captures =
                    analysis.ref_captured_locals_before_init(function, info.init);
                if suffix.clone().any(|statement| {
                    statement
                        .any_local_write(&mut |written| pre_init_captures.contains(written))
                }) {
                    return Some(UnsafeStructureReason::CapturedCellReorder);
                }
                let right_captures =
                    info.right
                        .iter()
                        .fold(FxHashSet::default(), |mut captures, value| {
                            collect_rvalue_ref_captures(value, &mut captures);
                            captures
                        });
                if suffix.clone().any(|statement| {
                    statement
                        .any_local_write(&mut |written| right_captures.contains(written))
                }) {
                    return Some(UnsafeStructureReason::CapturedCellReorder);
                }
                None
            });
        let hides = analysis.nodes.iter().any(|node| {
            function.block(*node).is_some_and(|block| block_hides_statements(block, function.may_hold_closures))
                || function.edges(*node).any(|edge| !edge.weight().arguments.is_empty())
        });
        let unsafe_reason = suffix_unsafe_reason
            .or_else(|| {
                hides.then_some(())?;
                analysis
                    .nodes
                    .iter()
                    .any(|node| {
                        function
                            .block(*node)
                            .is_some_and(block_contains_hidden_unlowered_control)
                            || function.edges(*node).any(|edge| {
                                edge.weight()
                                    .arguments
                                    .iter()
                                    .any(|(_, value)| rvalue_contains_unlowered_control(value))
                            })
                    })
                    .then_some(UnsafeStructureReason::UnmodeledControl)
            })
            .or_else(|| {
                hides.then_some(())?;
                analysis
                    .nodes
                    .iter()
                    .any(|node| {
                        function.block(*node).is_some_and(block_contains_close)
                            || function.edges(*node).any(|edge| {
                                edge.weight()
                                    .arguments
                                    .iter()
                                    .any(|(_, value)| rvalue_contains_close(value))
                            })
                    })
                    .then_some(UnsafeStructureReason::UnmodeledClose)
            });
        Self {
            function,
            analysis,
            visited: Visited::new(function.graph().node_bound(), analysis.nodes.len()),
            rewrite: FxHashMap::default(),
            protected_locals,
            unsafe_reason,
            allow_shared_tail: true,
            last_resort: false,
            one_pass: false,
            shared_joins: Vec::new(),
            local_blocks: OnceCell::new(),
            defer: false,
            open_loops: 0,
            arm_copies: ArmCopies::Observe,
            growth: growth::Growth::new(analysis.nodes.len()),
            steps_left: analysis.nodes.len().saturating_mul(64).max(1 << 14),
            dag_tried: FxHashSet::default(),
            dag_hint: FxHashMap::default(),
            cond_visits: FxHashMap::default(),
            dag_refills_left: 256,
            tail_scratch: std::cell::RefCell::new(SharedTailScratch::default()),
        }
    }

    fn allow_arm_copy(&mut self, then_arm: &VisitedBranch, prefix: &VisitCheckpoint) -> bool {
        if self.arm_copies == ArmCopies::LargeOverlap
            || !then_arm.large_overlap(&self.visited, prefix)
        {
            return true;
        }
        if self.arm_copies == ArmCopies::Bounded {
            return false;
        }
        self.arm_copies = ArmCopies::LargeOverlap;
        true
    }

    /// Ordinary outer loop setup is in the caller's path. A re-entry
    /// wrapper inspects and moves individual statements, and nested
    /// loops can still rewrite locals, so keep those prefixes concrete.
    fn loop_prefix(&self, info: &LoopInfo, block: &Block, marker: usize, defer: bool, extra: usize) -> Block {
        let prefix = &block[..marker];
        if defer && marker + 1 == block.len() && !prefix.is_empty() {
            debug_assert_eq!(deferred_prefix_len(block), marker);
            let mut output = Block(Vec::with_capacity(1 + extra));
            output.extend(deferred(info.init, prefix));
            output
        } else {
            let mut output = Block(Vec::with_capacity(marker + extra));
            output.extend(prefix.iter().cloned().map(|statement| self.rewrite_statement(statement)));
            output
        }
    }

    /// Both arms of a conditional walked the nodes `then_visited` holds that
    /// the else arm visited too: with no join, code both arms reach is
    /// copied into each. A cell defined in that copied code and used nowhere
    /// else is one variable per copy, as it is in a single copy. Sharing one
    /// identity, the copies got one declaration hoisted above them all, out
    /// of the loop each copy's cell was fresh in every iteration of: three
    /// copies of `for k in pairs(t) do k = f(k); sink[#sink + 1] = function()
    /// return k end end` printed one `local v2` before them, so every
    /// closure shared the last value (fr-core F4). Returns fresh cells for
    /// the else arm's copy (`rename_copied_cells`).
    fn copied_cell_renames(&self, then_visited: &VisitedBranch) -> FxHashMap<RcLocal, RcLocal> {
        let cells = &self.function.local_capture_bindings;
        if cells.is_empty() {
            return FxHashMap::default();
        }
        let copied = then_visited
            .nodes()
            .into_iter()
            .filter(|node| self.visited.contains(node))
            .collect::<FxHashSet<_>>();
        if copied.is_empty() {
            return FxHashMap::default();
        }
        let mut captured = Vec::new();
        for &node in copied.iter().sorted_by_key(|node| node.index()) {
            for statement in self.function.block(node).into_iter().flat_map(|block| block.iter()) {
                visit_nested_statements(statement, &mut |statement| {
                    statement.visit_local_reads(&mut |local| {
                        if cells.contains(local) && !self.function.parameters.contains(local) {
                            captured.push(local.clone());
                        }
                        true
                    });
                });
            }
        }
        if captured.is_empty() {
            return FxHashMap::default();
        }
        let local_blocks = self.local_blocks.get_or_init(|| local_blocks(self.function));
        captured
            .into_iter()
            .unique()
            .filter(|cell| local_blocks.get(cell).is_some_and(|blocks| blocks.is_subset(&copied)))
            .map(|cell| {
                let fresh = RcLocal::new(cell.0.lock().clone());
                (cell, fresh)
            })
            .collect()
    }

    fn reject_unsafe<T>(&mut self, reason: UnsafeStructureReason) -> Option<T> {
        self.unsafe_reason.get_or_insert(reason);
        None
    }

    /// Appends `statements`, all of `node`'s but a final `if`.
    fn copy_statements(&self, node: NodeIndex, statements: &[Statement], context: Option<&LoopContext<'_>>, output: &mut Block) {
        if self.defer && context.is_none() && self.open_loops == 0 && self.rewrite.is_empty() {
            output.extend(deferred(node, statements));
        } else {
            output.extend(statements.iter().cloned().map(|statement| self.rewrite_statement(statement)));
        }
    }

    fn rewrite_statement(&self, mut statement: Statement) -> Statement {
        if self.rewrite.is_empty() {
            return statement;
        }
        for local in statement.values_read_mut() {
            if let Some(replacement) = self.rewrite.get(local) {
                *local = replacement.clone();
            }
        }
        for local in statement.values_written_mut() {
            if let Some(replacement) = self.rewrite.get(local) {
                *local = replacement.clone();
            }
        }
        statement
    }

    fn rewrite_rvalue(&self, value: RValue) -> RValue {
        self.rewrite_rvalue_with(value, &self.rewrite)
    }

    /// Reconcile rewrite maps after two conditional arms.  A nested loop may
    /// introduce an export only on one arm; that mapping is branch-local unless
    /// the continuation actually reads the exported SSA local.  The previous
    /// implementation rejected every such difference, which sent otherwise
    /// structured optimizer diamonds (including Pet's refresh path) to the
    /// synthetic dispatcher.  Keep common mappings, retain the incoming map
    /// for branch-local differences, and fail closed when a differing mapping
    /// is live at the actual continuation.  `Analysis::liveness` is a complete
    /// CFG fixed point, so enclosing-loop backedges are included even when the
    /// corresponding block was already emitted by this recursive traversal.
    fn reconcile_rewrite(
        &mut self,
        base: &FxHashMap<RcLocal, RcLocal>,
        then_map: &FxHashMap<RcLocal, RcLocal>,
        else_map: &FxHashMap<RcLocal, RcLocal>,
        continuation: Option<NodeIndex>,
    ) -> Option<FxHashMap<RcLocal, RcLocal>> {
        let mut keys = base.keys().cloned().collect::<FxHashSet<_>>();
        keys.extend(then_map.keys().cloned());
        keys.extend(else_map.keys().cloned());
        let mut merged = base.clone();
        for key in keys {
            let then_value = then_map.get(&key);
            let else_value = else_map.get(&key);
            if then_value == else_value {
                match then_value {
                    Some(value) => {
                        merged.insert(key, value.clone());
                    }
                    None => {
                        merged.remove(&key);
                    }
                }
                continue;
            }
            let used_after = continuation.is_some_and(|node| {
                self.analysis.liveness(self.function).live_in(node, &key)
            });
            if used_after {
                return self.reject_unsafe(UnsafeStructureReason::LiveBranchRewrite);
            }
            // No continuation observes this branch-local export.  Restore the
            // incoming mapping (if any), never leaking a child-only rewrite.
            match base.get(&key) {
                Some(value) => {
                    merged.insert(key, value.clone());
                }
                None => {
                    merged.remove(&key);
                }
            }
        }
        Some(merged)
    }

    /// A loop that is conditionally entered can introduce an export mapping
    /// on only one arm.  The loop arm initializes its fresh export to nil;
    /// materialize the bypass arm's incoming SSA value before the common
    /// continuation.  This preserves both the loop-result exhaustion value
    /// and the pre-existing value when the loop is skipped, without requiring
    /// the loop init block to dominate the join.  Existing mappings are
    /// intentionally left fail-closed: copying an outer mapping into the
    /// bypass arm would conflate two lexical loop-result cells.
    fn materialize_optional_export_gaps(
        &self,
        base: &FxHashMap<RcLocal, RcLocal>,
        then_map: &mut FxHashMap<RcLocal, RcLocal>,
        else_map: &mut FxHashMap<RcLocal, RcLocal>,
        continuation: Option<NodeIndex>,
        both_arms_reach_continuation: bool,
        then_block: &mut Block,
        else_block: &mut Block,
    ) -> Option<()> {
        let Some(join) = continuation else {
            return Some(());
        };
        let mut keys = base.keys().cloned().collect::<FxHashSet<_>>();
        keys.extend(then_map.keys().cloned());
        keys.extend(else_map.keys().cloned());
        for key in keys {
            let then_value = then_map.get(&key).cloned();
            let else_value = else_map.get(&key).cloned();
            if then_value == else_value {
                continue;
            }
            // A single `PathResult` successor cannot represent a conditional
            // whose arms leave through different ports (for example,
            // `continue` versus `break`).  Never synthesize a copy into the
            // non-reaching arm: doing so would publish a rewrite for a path
            // that cannot execute the assignment, and could append it after a
            // terminal statement.  The caller rejects this mixed-port rewrite
            // before constructing the conditional.
            let used_after = self.analysis.liveness(self.function).live_in(join, &key);
            if !used_after {
                continue;
            }
            if !both_arms_reach_continuation {
                return None;
            }
            match (then_value, else_value) {
                (Some(export), None) if !base.contains_key(&key) => {
                    if !Self::assigns_nil(then_block, &export) {
                        return None;
                    }
                    insert_before_terminal(
                        else_block,
                        Assign::new(
                            vec![LValue::Local(export.clone())],
                            vec![RValue::Local(key.clone())],
                        )
                        .into(),
                    );
                    else_map.insert(key, export);
                }
                (None, Some(export)) if !base.contains_key(&key) => {
                    if !Self::assigns_nil(else_block, &export) {
                        return None;
                    }
                    insert_before_terminal(
                        then_block,
                        Assign::new(
                            vec![LValue::Local(export.clone())],
                            vec![RValue::Local(key.clone())],
                        )
                        .into(),
                    );
                    then_map.insert(key, export);
                }
                // A loop in each arm carries the result out in an export of
                // its own: both store it back into the result they share.
                (Some(then_export), Some(else_export)) if self.last_resort && !base.contains_key(&key) => {
                    for (block, export) in [(&mut *then_block, then_export), (&mut *else_block, else_export)] {
                        insert_before_terminal(
                            block,
                            Assign::new(vec![LValue::Local(key.clone())], vec![RValue::Local(export)]).into(),
                        );
                    }
                    then_map.remove(&key);
                    else_map.remove(&key);
                }
                _ => return None,
            }
        }
        Some(())
    }

    /// Whether the code from `normal_exit` to the join, which a `break` skips
    /// (the rest of an inlined helper whose loop returned), may run under a
    /// flag after the loop however it branches or loops. It must read no
    /// iteration value it did not store itself: the VM's results are not
    /// defined on exhaustion. The walk that builds it proves the rest.
    fn may_build_exhaustion_region(&self, info: &LoopInfo, results: &[RcLocal]) -> bool {
        self.last_resort
            && info.normal_exit != info.join
            && info.normal_exit != info.body_entry
            && !info.nodes.contains(&info.normal_exit)
            && !results.iter().any(|result| self.analysis.liveness(self.function).live_in(info.normal_exit, result))
    }

    /// The code [`Self::may_build_exhaustion_region`] allowed, for the `if`
    /// that runs it after the loop. A loop inside it may carry a result out in an
    /// export of its own; the paths around the region store the result
    /// itself, so it is stored back where the join reads it.
    fn build_exhaustion_region(&mut self, info: &LoopInfo, outer: Option<&LoopContext<'_>>) -> Option<Block> {
        self.build_exit_region_from(info.normal_exit, info, outer)
    }

    fn build_exit_region_from(
        &mut self,
        start: NodeIndex,
        info: &LoopInfo,
        outer: Option<&LoopContext<'_>>,
    ) -> Option<Block> {
        if let Some(outer) = outer
            && let Some((selector, targets)) = &outer.exit_dispatch
            && let Some(&(_, code)) = targets.iter().find(|&&(t, _)| t == start)
        {
            return Some(Block::from(vec![
                Assign::new(
                    vec![LValue::Local(selector.clone())],
                    vec![Literal::Number(code as f64).into()],
                )
                .into(),
                Statement::Break(ast::Break {}),
            ]));
        }
        if let Some(outer) = outer
            && outer.info.header != NodeIndex::end()
            && start == outer.info.header
            && start != info.join
        {
            return Some(Block::from(vec![Statement::Continue(ast::Continue {})]));
        }
        if let Some(outer) = outer
            && outer.info.join != NodeIndex::end()
            && start == outer.info.join
            && start != info.join
            && !outer.info.nodes.contains(&outer.info.join)
            && outer.exports.is_empty()
            && outer.exhaustion_flag.is_none()
            && (outer.adapter_entry.is_none() || outer.adapter_entry == Some(outer.info.join))
        {
            return Some(Block::from(vec![Statement::Break(ast::Break {})]));
        }
        let base_rewrite = self.rewrite.clone();
        let region = self.build_path(start, Some(info.join), outer)?;
        // A `return` of an inlined helper out of two loops meets the code
        // after both; running out of the inner one goes on with the outer.
        let continues = outer.map(|outer| outer.info.header).filter(|&header| header != info.join && region.next == Some(header));
        let breaks_outer = outer.is_some_and(|outer| outer.info.join != info.join && region.next == Some(outer.info.join) && block_ends_terminal(&region.block));
        if region.next.is_some_and(|next| next != info.join && continues.is_none() && !breaks_outer) {
            return None;
        }
        let mut block = region.block;
        let exported = std::mem::replace(&mut self.rewrite, base_rewrite);
        if let Some(header) = continues {
            if exported.iter().any(|(local, export)| self.rewrite.get(local) != Some(export)
                && self.analysis.liveness(self.function).live_in(header, local))
            {
                return None;
            }
            if !block_ends_terminal(&block) {
                block.push(Statement::Continue(ast::Continue {}));
            }
            return Some(block);
        }
        if region.next == Some(info.join) {
            for (local, export) in exported.into_iter().sorted_by_key(|(local, _)| local.stable_id()) {
                let stored = self.rewrite.get(&local).unwrap_or(&local);
                if *stored != export && self.analysis.liveness(self.function).live_in(info.join, &local) {
                    block.push(Assign::new(vec![LValue::Local(stored.clone())], vec![RValue::Local(export)]).into());
                }
            }
        }
        Some(block)
    }

    fn exports_for(&self, info: &LoopInfo) -> Vec<(RcLocal, RcLocal)> {
        self.result_exports(info, &info.res_locals)
    }

    /// The loop-scoped `results` read (or captured) outside the loop, each
    /// paired with the fresh local that carries it past the loop.
    fn result_exports(&self, info: &LoopInfo, results: &[RcLocal]) -> Vec<(RcLocal, RcLocal)> {
        results
            .iter()
            .filter(|local| {
                self.analysis.proof_nodes(self.function, [local.stable_id()], PROOF_READ).iter().any(|node| {
                    !info.nodes.contains(node)
                        && (self.function.block(*node).is_some_and(|block| {
                            block.iter().any(|statement| statement.any_local_read(&mut |read| read == *local))
                        }) || self.function.edges(*node).any(|edge| {
                            edge.weight().arguments.iter().any(|(_, value)| value.any_local_read(&mut |read| read == *local))
                        }))
                }) || self.analysis.captured_in(self.function, std::slice::from_ref(*local), true, |node| !info.nodes.contains(&node))
            })
            .cloned()
            .map(|local| (local, RcLocal::default()))
            .collect()
    }

    /// Whether a loop of `block`, or of an arm of its conditionals, starts `export` at nil.
    fn assigns_nil(block: &Block, export: &RcLocal) -> bool {
        block.iter().any(|statement| Self::is_nil_assignment(statement, export) || matches!(statement, Statement::If(nested)
            if Self::assigns_nil(&nested.then_block.lock(), export) || Self::assigns_nil(&nested.else_block.lock(), export)))
    }

    fn is_nil_assignment(statement: &Statement, local: &RcLocal) -> bool {
        matches!(
            statement,
            Statement::Assign(assign)
                if assign.left.len() == 1
                    && assign.right.len() == 1
                    && assign.left[0].as_local() == Some(local)
                    && matches!(assign.right[0], RValue::Literal(Literal::Nil))
        )
    }

    /// Prove the value copied into a loop result on the exhaustion path is
    /// nil.  Luau commonly lowers a loop-scoped result that is reused by an
    /// outer register as `result = saved_nil` rather than an explicit literal
    /// nil store.  Treating every local copy as nil would be unsound, so the
    /// source local must have one explicit nil definition and no other writes
    /// (including edge-local SSA transfers).
    fn is_proven_nil_copy(&self, info: &LoopInfo, statement: &Statement, result: &RcLocal) -> bool {
        let Statement::Assign(assign) = statement else {
            return false;
        };
        if assign.left.len() != 1
            || assign.right.len() != 1
            || assign.left[0].as_local() != Some(result)
        {
            return false;
        }
        let RValue::Local(source) = &assign.right[0] else {
            return false;
        };
        let definitions = self.analysis.nil_definitions.get_or_init(|| {
            Analysis::nil_definition_index(self.function, &self.analysis.nodes)
        });
        definitions.get(source) == Some(&Some(info.init))
    }

    /// Whether `local` still holds nil when the loop is exhausted, the value
    /// it had on entering it: it is no parameter, and no store into it (but
    /// an exhaustion adapter's) and no closure capturing it can reach the
    /// loop's start or loop around inside the body. A store a `break` made
    /// reaches the start again only when an enclosing loop comes around.
    fn nil_on_loop_entry(&self, info: &LoopInfo, local: &RcLocal, adapters: &[NodeIndex]) -> bool {
        if self.function.parameters.contains(local) {
            return false;
        }
        // The nodes from which `target` can be reached, staying `within`.
        let reaching = |target: NodeIndex, within: Option<&FxHashSet<NodeIndex>>| {
            let mut found = FxHashSet::default();
            let mut pending = vec![target];
            while let Some(node) = pending.pop() {
                if within.is_none_or(|within| within.contains(&node)) && found.insert(node) {
                    pending.extend(self.function.predecessor_blocks(node));
                }
            }
            found
        };
        let reaches_start = reaching(info.init, None);
        let loops_around = reaching(info.header, Some(&info.nodes));
        let id = [local.stable_id()];
        let local = std::slice::from_ref(local);
        let captures_at = |node: NodeIndex| {
            self.function.block(node).is_some_and(|block| block.iter().any(|statement| statement_captures_any(statement, local)))
                || self.function.edges(node).any(|edge| {
                    edge.weight().arguments.iter().any(|(_, value)| rvalue_captures_any(value, local))
                })
        };
        let captured = self.analysis.proof_nodes(self.function, id, PROOF_CAPTURE).into_iter()
            .any(|node| (reaches_start.contains(&node) || info.nodes.contains(&node)) && captures_at(node));
        let stored = self.analysis.proof_nodes(self.function, id, PROOF_WRITE).into_iter().any(|node| {
            !adapters.contains(&node)
                && (reaches_start.contains(&node) || (node != info.header && loops_around.contains(&node)))
        });
        !captured && !stored
    }

    fn normal_adapter_nodes(
        &self,
        info: &LoopInfo,
        results: &[RcLocal],
        exports: &[(RcLocal, RcLocal)],
    ) -> Option<Vec<NodeIndex>> {
        let mut nil_writes = FxHashSet::default();
        let mut adapter_writes = FxHashSet::default();
        let mut nodes = Vec::new();
        let mut current = info.normal_exit;
        let mut seen = FxHashSet::default();
        while current != info.join {
            if !seen.insert(current) || info.nodes.contains(&current) {
                return None;
            }
            // The exhaustion adapter is emitted exactly once after the source
            // `for`.  Its only reachable entries must therefore be the
            // FORGLOOP exhaustion edge, a body-side break, or the preceding
            // adapter in this linear chain.  If an unrelated path shares the
            // adapter, emitting it unconditionally after the loop would move
            // its side effects across that path (and marking it visited would
            // make the other path disappear from the source-like walk).
            let predecessors = self
                .function
                .predecessor_blocks(current)
                .filter(|predecessor| self.analysis.reachable.contains(predecessor));
            if predecessors.into_iter().any(|predecessor| {
                !info.nodes.contains(&predecessor)
                    && !seen.contains(&predecessor)
                    && !(current == info.normal_exit && predecessor == info.header)
            }) {
                return None;
            }
            let block = self.function.block(current)?;
            for statement in block.iter() {
                for local in results {
                    if matches!(
                        statement,
                        Statement::Assign(assign)
                            if assign.left.len() == 1
                                && assign.right.len() == 1
                                && assign.left[0].as_local() == Some(local)
                    ) {
                        adapter_writes.insert(local.clone());
                    }
                    if Self::is_nil_assignment(statement, local)
                        || self.is_proven_nil_copy(info, statement, local)
                    {
                        nil_writes.insert(local.clone());
                    }
                }
                if !is_ignorable(statement)
                    && !results
                        .iter()
                        .any(|local| Self::is_nil_assignment(statement, local))
                    && !is_linear_statement(statement)
                {
                    return None;
                }
            }
            nodes.push(current);
            let edges = self.function.edges(current).collect_vec();
            if edges.len() != 1 || edges[0].weight().branch_type != BranchType::Unconditional {
                return None;
            }
            // This path represents the implicit exhaustion edge of the
            // source-level `for`.  Its outgoing edge is currently consumed
            // by the loop as a boundary, so there is no emitted statement
            // slot for an SSA transfer before the post-loop join.  Dropping
            // such a transfer would lose observable writes (for example
            // `sink = 42` on exhaustion); reject until the exhaustion port
            // models edge effects explicitly.
            if !edges[0].weight().arguments.is_empty() {
                return None;
            }
            current = edges[0].target();
        }
        // Every live result must receive the VM's exhaustion value before the
        // post-loop join.  A direct exhaustion edge has no separate adapter
        // block, so account for an explicit nil write in the normal-exit/join
        // block because the traversal above stops at the join boundary.
        // Otherwise a live result would be exported from the source-level
        // loop's nil-initialized outer binding even though FORGLOOP may retain
        // its last value.  Adapter paths are held to the same requirement;
        // the VM does not guarantee that even the first result slot is cleared
        // when iteration exhausts.
        let direct_exit_nil_writes = nodes.is_empty().then(|| {
            let mut writes = FxHashSet::default();
            if let Some(block) = self.function.block(info.normal_exit) {
                for statement in block.iter() {
                    if is_ignorable(statement) {
                        continue;
                    }
                    let Some(local) = results
                        .iter()
                        .find(|local| Self::is_nil_assignment(statement, local))
                    else {
                        // A later nil store cannot prove what an earlier read,
                        // call, or other observable statement saw.  Require a
                        // contiguous exhaustion-write prefix before exposing
                        // the rewritten export to the rest of the join.
                        break;
                    };
                    writes.insert(local.clone());
                }
            }
            writes
        });
        if exports.iter().any(|(local, _)| {
            let proven = if nodes.is_empty() {
                direct_exit_nil_writes
                    .as_ref()
                    .is_some_and(|writes| writes.contains(local))
            } else {
                nil_writes.contains(local)
            };
            !proven && !adapter_writes.contains(local)
        }) {
            return None;
        }
        Some(nodes)
    }

    fn has_unsafe_export_write(
        &self,
        info: &LoopInfo,
        exports: &[(RcLocal, RcLocal)],
        adapters: &[NodeIndex],
    ) -> bool {
        if exports.is_empty() { return false; }
        let adapters = adapters.iter().copied().collect::<FxHashSet<_>>();
        let direct_normal_exit = adapters.is_empty() && info.normal_exit == info.join;
        let mut pre_init_nodes = FxHashSet::default();
        let mut work = vec![info.init];
        while let Some(node) = work.pop() {
            if !self.analysis.reachable.contains(&node)
                || info.nodes.contains(&node)
                || !pre_init_nodes.insert(node)
            {
                continue;
            }
            work.extend(
                self.function
                    .predecessor_blocks(node)
                    .filter(|predecessor| self.analysis.reachable.contains(predecessor)),
            );
        }
        exports.iter().any(|(local, _)| {
            self.analysis.proof_nodes(self.function, [local.stable_id()], PROOF_WRITE).iter().any(|node| {
                // A value written before the preparation is the incoming
                // value that a bypass arm must preserve.  Writes after the
                // loop (other than the proven nil exhaustion adapter) remain
                // unsafe because they would alter the exported iteration
                // result before the common continuation. A later loop's own
                // result is one even where an enclosing back edge leads here.
                if pre_init_nodes.contains(node)
                    && !(self.analysis.dominators.dominates(info.init, *node)
                        && (self.analysis.loops_by_header.contains_key(node)
                            || self.analysis.numeric_loops_by_header.contains_key(node)))
                {
                    return false;
                }
                self.function.block(*node).is_some_and(|block| {
                    block.iter().any(|statement| {
                        if !statement
                            .any_local_write(&mut |written| written == local)
                        {
                            return false;
                        }
                        // The header marker is the VM write that creates the
                        // iterator result.  A normal-exhaustion adapter may
                        // write nil, and a body break can share that adapter;
                        // every other write would change the value observed
                        // by the post-loop export and is therefore rejected.
                        (*node != info.header || !matches!(statement, Statement::GenericForNext(_)))
                            && !((adapters.contains(node)
                                || (direct_normal_exit && *node == info.normal_exit))
                                && is_linear_statement(statement))
                    })
                })
            })
        })
    }

    fn has_unsafe_captured_result_write(&self, info: &LoopInfo) -> bool {
        let mut captures = FxHashSet::default();
        let mut seen = FxHashSet::default();
        for node in self.analysis.proof_nodes(self.function, info.res_locals.iter().map(RcLocal::stable_id),
            PROOF_CAPTURE).iter().filter(|node| info.nodes.contains(node)) {
            if let Some(block) = self.function.block(*node) {
                collect_block_captures_with_seen(block, &mut captures, &mut seen);
            }
            for edge in self.function.edges(*node) {
                for (_, value) in &edge.weight().arguments {
                    collect_rvalue_captures_with_seen(value, &mut captures, &mut seen);
                }
            }
        }
        info.res_locals.iter().any(|result| {
            let captured_in_loop = captures.contains(result);
            captured_in_loop
                && self.analysis.proof_nodes(self.function, [result.stable_id()], PROOF_WRITE).iter().any(|node| {
                    if info.nodes.contains(node) {
                        return false;
                    }
                    let block_write = self.function.block(*node).is_some_and(|block| {
                        block.iter().any(|statement| {
                            statement
                                .any_local_write(&mut |written| written == result)
                        })
                    });
                    let edge_write = self.function.edges(*node).any(|edge| {
                        edge.weight()
                            .arguments
                            .iter()
                            .any(|(destination, _)| destination == result)
                    });
                    block_write || edge_write
                })
        })
    }

    /// Reference-capturing a generic-for result requires a per-iteration cell.
    fn has_ref_captured_result(&self, info: &LoopInfo) -> bool {
        self.analysis.proof_nodes(self.function, info.res_locals.iter().map(RcLocal::stable_id), PROOF_REF_CAPTURE)
            .iter().filter(|node| info.nodes.contains(node)).any(|node| {
            self.function.block(*node).is_some_and(|block| {
                block
                    .iter()
                    .any(|statement| statement_has_ref_capture_of(statement, &info.res_locals))
            }) || self.function.edges(*node).any(|edge| {
                edge.weight()
                    .arguments
                    .iter()
                    .any(|(_, value)| rvalue_has_ref_capture_of(value, &info.res_locals))
            })
        })
    }

    /// A generic-for result captured by reference is exact as a plain source
    /// `for` body capture when the result local stays owned by the loop: it
    /// is declared by the emitted `for`, is not renamed or exported, and no
    /// statement or transfer outside the loop's own nodes reads, writes, or
    /// captures it. SSA must also carry a close-path certificate for every
    /// capture of this exact binding: loop ownership alone says nothing about
    /// whether custom bytecode closes its cell before the next iteration.
    fn captured_result_is_loop_owned(
        &self,
        info: &LoopInfo,
        exports: &[(RcLocal, RcLocal)],
    ) -> bool {
        info.res_locals.iter().all(|result| {
            let captured = self.analysis.proof_nodes(self.function, [result.stable_id()], PROOF_REF_CAPTURE)
            .iter().filter(|node| info.nodes.contains(node)).any(|node| {
                self.function.block(*node).is_some_and(|block| {
                    block.iter().any(|statement| {
                        statement_has_ref_capture_of(statement, std::slice::from_ref(result))
                    })
                })
            });
            if !captured {
                return true;
            }
            if self.function.parameters.contains(result)
                || !info.origin.is_some_and(|origin| {
                    self.function
                        .iteration_capture_proofs
                        .get(result)
                        .is_some_and(|proofs| proofs.contains(&origin.id()))
                })
            {
                return false;
            }
            // A ref-captured result is itself an upvalue cell, so it is always
            // in the protected set; that is expected here and is not an escape.
            if self.rewrite.contains_key(result) || exports.iter().any(|(local, _)| local == result)
            {
                return false;
            }
            !self.analysis.proof_nodes(self.function, [result.stable_id()], PROOF_READ | PROOF_WRITE | PROOF_CAPTURE).iter().any(|node| {
                if info.nodes.contains(node) {
                    return false;
                }
                self.function.block(*node).is_some_and(|block| {
                    block.iter().any(|statement| {
                        statement.any_local_read(&mut |read| read == result)
                            || statement
                                .any_local_write(&mut |written| written == result)
                            || statement_captures_any(statement, std::slice::from_ref(result))
                    })
                }) || self.function.edges(*node).any(|edge| {
                    edge.weight().arguments.iter().any(|(destination, value)| {
                        destination == result
                            || value.any_local_read(&mut |read| read == result)
                            || rvalue_captures_any(value, std::slice::from_ref(result))
                    })
                })
            })
        })
    }

    fn has_unsafe_captured_result_escape(&self, info: &LoopInfo) -> bool {
        self.analysis.captured_in(self.function, &info.res_locals, true, |node| !info.nodes.contains(&node))
    }

    /// Whether each iteration of the `outer` loop has its own results: no
    /// value or cell of one outlives it, so a closure that copied a result
    /// after this loop keeps the copy when the next iteration runs it again.
    fn results_start_anew(&self, info: &LoopInfo, outer: &LoopContext<'_>) -> bool {
        let results = &info.res_locals;
        // `proof_nodes` gives candidates; each is checked here.
        self.analysis.proof_nodes(self.function, results.iter().map(RcLocal::stable_id), PROOF_READ | PROOF_WRITE | PROOF_CAPTURE)
            .iter().all(|node| {
                let inside = outer.info.nodes.contains(node);
                self.function.block(*node).is_none_or(|block| block.iter().all(|statement| if inside {
                    !statement_has_ref_capture_of(statement, results)
                } else {
                    !statement.values().into_iter().any(|local| results.contains(local)) && !statement_captures_any(statement, results)
                })) && self.function.edges(*node).all(|edge| edge.weight().arguments.iter().all(|(destination, value)| if inside {
                    !rvalue_has_ref_capture_of(value, results)
                } else {
                    !results.contains(destination) && !value.any_local_read(&mut |read| results.contains(read))
                        && !rvalue_captures_any(value, results)
                }))
            })
            && !results.iter().any(|result| {
                [outer.info.header, info.init].iter().any(|&node| self.analysis.liveness(self.function).live_in(node, result))
            })
    }

    fn has_unsafe_pre_init_result_capture(
        &self, info: &LoopInfo, adapters: &[NodeIndex], init_index: usize,
    ) -> bool {
        #[cfg(test)]
        if REFERENCE_VISITED.with(std::cell::Cell::get) {
            return self.has_unsafe_pre_init_result_capture_reference(info, adapters, init_index);
        }
        let candidates = self.analysis.proof_nodes(self.function,
            info.res_locals.iter().map(RcLocal::stable_id), PROOF_WRITE | PROOF_CAPTURE);
        let pre_nodes = OnceCell::new();
        let unsafe_capture = candidates.iter().filter(|node| **node == info.init || !info.nodes.contains(node)).any(|node| {
            // Preserve reachability-before-deep-capture order: a future
            // dynamic closure must not incur a new descendant-body traversal.
            // Init itself is always in the original reverse set.
            if *node != info.init {
                let reachable = pre_nodes.get_or_init(|| {
                    let mut pre_init_nodes = FxHashSet::default();
                    pre_init_nodes.insert(info.init);
                    let mut pre_init_work = vec![info.init];
                    while let Some(node) = pre_init_work.pop() {
                        for predecessor in self
                            .function
                            .predecessor_blocks(node)
                            .filter(|predecessor| self.analysis.reachable.contains(predecessor))
                        {
                            if info.nodes.contains(&predecessor) || !pre_init_nodes.insert(predecessor) {
                                continue;
                            }
                            pre_init_work.push(predecessor);
                        }
                    }
                    pre_init_nodes
                });
                if !reachable.contains(node) { return false; }
            }
            let aliases = (|| {
                // Reverse reachability from an inner init can pass through an
                // enclosing loop's back edge and revisit the normal-exhaustion
                // adapter.  Those nodes are validated separately above; their
                // intentional nil writes are not pre-entry aliases.
                if adapters.contains(node)
                    || (*node == info.normal_exit
                        && info.normal_exit == info.join
                        && self.function.block(*node).is_some_and(|block| {
                            block.iter().any(|statement| {
                                info.res_locals
                                    .iter()
                                    .any(|local| Self::is_nil_assignment(statement, local))
                            })
                        }))
                {
                    return false;
                }
                self.function.block(*node).is_some_and(|block| {
                    let writes_result = *node == info.init
                        && block.iter().skip(init_index + 1).any(|statement| {
                            statement.any_local_write(&mut |local| info.res_locals.contains(local))
                        });
                    writes_result || {
                        let captures = self.analysis.block_captures(*node, block);
                        let kept = info.res_locals.iter().any(|result| captures.contains(result));
                        // MEDAL_CHECK_CAPTURES: the answer from a block read
                        // again, bodies published since included, is the same.
                        if ast::env_flag!("MEDAL_CHECK_CAPTURES") {
                            let mut fresh = FxHashSet::default();
                            collect_block_captures_with_seen(block, &mut fresh, &mut FxHashSet::default());
                            if info.res_locals.iter().any(|result| fresh.contains(result)) != kept {
                                eprintln!("CAPTURE ANSWER DIFFERS at a kept block: kept {kept}");
                            }
                        }
                        kept
                    }
                }) || (node != &info.init
                    && self.function.edges(*node).any(|edge| {
                        edge.weight().arguments.iter().any(|(_, value)| {
                            let mut captures = FxHashSet::default();
                            collect_rvalue_captures(value, &mut captures);
                            captures
                                .iter()
                                .any(|captured| info.res_locals.iter().any(|result| result == captured))
                        })
                    }))
            })();
            aliases
        });
        #[cfg(test)]
        assert_eq!(unsafe_capture, self.has_unsafe_pre_init_result_capture_reference(info, adapters, init_index));
        unsafe_capture
    }

    #[cfg(test)]
    fn has_unsafe_pre_init_result_capture_reference(
        &self, info: &LoopInfo, adapters: &[NodeIndex], init_index: usize,
    ) -> bool {
        let mut pre_init_nodes = FxHashSet::default();
        pre_init_nodes.insert(info.init);
        let mut pre_init_work = vec![info.init];
        while let Some(node) = pre_init_work.pop() {
            for predecessor in self
                .function
                .predecessor_blocks(node)
                .filter(|predecessor| self.analysis.reachable.contains(predecessor))
            {
                if info.nodes.contains(&predecessor) || !pre_init_nodes.insert(predecessor) {
                    continue;
                }
                pre_init_work.push(predecessor);
            }
        }
        pre_init_nodes.iter().any(|node| {
            // Reverse reachability from an inner init can pass through an
            // enclosing loop's back edge and revisit the normal-exhaustion
            // adapter.  Those nodes are validated separately above; their
            // intentional nil writes are not pre-entry aliases.
            if adapters.contains(node)
                || (*node == info.normal_exit
                    && info.normal_exit == info.join
                    && self.function.block(*node).is_some_and(|block| {
                        block.iter().any(|statement| {
                            info.res_locals
                                .iter()
                                .any(|local| Self::is_nil_assignment(statement, local))
                        })
                    }))
            {
                return false;
            }
            self.function.block(*node).is_some_and(|block| {
                let writes_result = *node == info.init
                    && block.iter().skip(init_index + 1).any(|statement| {
                        statement.any_local_write(&mut |local| info.res_locals.contains(local))
                    });
                let mut captures = FxHashSet::default();
                collect_block_captures_with_seen(block, &mut captures, &mut FxHashSet::default());
                writes_result || info.res_locals.iter().any(|result| captures.contains(result))
            }) || (node != &info.init
                && self.function.edges(*node).any(|edge| {
                    edge.weight().arguments.iter().any(|(_, value)| {
                        let mut captures = FxHashSet::default();
                        collect_rvalue_captures(value, &mut captures);
                        captures
                            .iter()
                            .any(|captured| info.res_locals.iter().any(|result| result == captured))
                    })
                }))
        })
    }

    /// Leave the enclosing loop from its body: publish its exports, record
    /// that this is an explicit break (the normal-exhaustion adapter must not
    /// run), then `break`.
    fn push_body_break(&self, block: &mut Block, context: &LoopContext<'_>) {
        // A break that stored the result last (a copied exhaustion adapter's
        // `i = 0`) publishes that value directly: `v = 0` for `i = 0; v = i`.
        // An exported result is never captured, and it is dead after `break`.
        if let [(result, export)] = context.exports
            && let Some(Statement::Assign(store)) = block.last_mut()
            && !store.prefix
            && !store.parallel
            && store.left.len() == 1
            && store.right.len() == 1
            && store.left[0].as_local() == Some(self.rewrite.get(result).unwrap_or(result))
            && !store.right[0].any_local_read(&mut |read| read == result)
        {
            store.left[0] = LValue::Local(export.clone());
        } else {
            self.append_export(block, context.exports);
        }
        if let Some(flag) = &context.exhaustion_flag {
            block.push(
                Assign::new(
                    vec![LValue::Local(flag.clone())],
                    vec![RValue::Literal(Literal::Boolean(false))],
                )
                .into(),
            );
        }
        block.push(Statement::Break(ast::Break {}).into());
    }

    fn append_export(&self, block: &mut Block, exports: &[(RcLocal, RcLocal)]) {
        if exports.is_empty() {
            return;
        }
        let mut assignment = Assign::new(
            exports
                .iter()
                .map(|(_, export)| LValue::Local(export.clone()))
                .collect(),
            exports
                .iter()
                .map(|(local, _)| {
                    RValue::Local(
                        self.rewrite
                            .get(local)
                            .cloned()
                            .unwrap_or_else(|| local.clone()),
                    )
                })
                .collect(),
        );
        assignment.parallel = exports.len() > 1;
        block.push(assignment.into());
    }

    /// Materialize an SSA phi transfer on the selected CFG edge.  Luau
    /// evaluates every right-hand side before assigning any destination, so a
    /// single `parallel` assignment preserves swaps and cycles without
    /// inventing an ordering between the copies.
    fn edge_transfer(
        &self,
        edge: &cfg::block::BlockEdge,
        rewrite: &FxHashMap<RcLocal, RcLocal>,
    ) -> Option<Block> {
        if edge.arguments.is_empty() {
            return Some(Block::default());
        }
        // Rewriting a closure's upvalue vector does not rewrite references in
        // its child function body (the traversal intentionally stops at the
        // closure boundary).  Emitting such an edge transfer would therefore
        // make the closure's metadata and body refer to different cells.
        // Reject the edge until closure-body rewriting has a scope-aware
        // implementation.
        if edge.arguments.iter().any(|(_, value)| {
            let mut captures = FxHashSet::default();
            collect_rvalue_captures(value, &mut captures);
            captures.iter().any(|local| rewrite.contains_key(local))
        }) {
            return None;
        }
        let left = edge
            .arguments
            .iter()
            .map(|(destination, _)| {
                LValue::Local(
                    rewrite
                        .get(destination)
                        .cloned()
                        .unwrap_or_else(|| destination.clone()),
                )
            })
            .collect_vec();
        let right = edge
            .arguments
            .iter()
            .map(|(_, value)| self.rewrite_rvalue_with(value.clone(), rewrite))
            .collect_vec();
        let mut assignment = Assign::new(left, right);
        assignment.parallel = true;
        Some(Block::from(vec![assignment.into()]))
    }

    fn rewrite_rvalue_with(
        &self,
        mut value: RValue,
        rewrite: &FxHashMap<RcLocal, RcLocal>,
    ) -> RValue {
        if rewrite.is_empty() {
            return value;
        }
        for local in value.values_read_mut() {
            if let Some(replacement) = rewrite.get(local) {
                *local = replacement.clone();
            }
        }
        value
    }

    /// Materialize one proven numeric-for region.  The marker pair already
    /// contains the VM's converted operands; unlike generic-for there is no
    /// hidden iterator state or exhaustion result to export.  We therefore
    /// reuse the typed exit handling while keeping the proof deliberately
    /// narrow (one init edge, one reducible body, and no post-prep suffix).
    fn build_numeric_loop(&mut self, info: &LoopInfo, outer: Option<&LoopContext<'_>>, defer_init: bool) -> Option<PathResult> {
        let numeric = info.numeric.as_ref()?;
        if !self.visited.insert(info.init) {
            return None;
        }
        let init_block = self.function.block(info.init)?;
        let init_index = init_block
            .iter()
            .position(|statement| statement.as_num_for_init().is_some())?;
        let init_edge = self.function.edges(info.init).exactly_one().ok()?;
        if init_edge.target() != info.header
            || init_edge.weight().branch_type != BranchType::Unconditional
            || !init_edge.weight().arguments.is_empty()
        {
            return None;
        }
        // FORNPREP has no source-level slot between preparation and the first
        // iteration.  Even a total local-only statement can observe one of
        // the hidden limit/step destinations, or a value changed while the
        // bounds are evaluated.  Until numeric tuple staging carries exact
        // ordering/provenance, a non-trivia suffix is therefore unsafe.
        if init_block[init_index + 1..].iter().any(|statement| !is_ignorable(statement)) {
            return self.reject_unsafe(UnsafeStructureReason::ForInitSuffixOrder);
        }
        if init_block
            .iter()
            .take(init_index)
            .any(|statement| !is_linear_statement(statement))
        {
            return None;
        }
        if [&numeric.counter, &numeric.initial_counter]
            .iter()
            .any(|counter| {
                self.rewrite.contains_key(*counter) || self.protected_locals.contains(*counter)
            })
        {
            // A numeric-for counter is a fresh loop binding.  Reusing a
            // function parameter, upvalue, or an already-exported SSA cell
            // would alter lexical scope/capture identity.
            return None;
        }
        if self
            .analysis
            .ref_captured_locals_before_init(self.function, info.init)
            .contains(&numeric.counter)
        {
            // A `for` counter introduces a fresh lexical binding.  Reusing a
            // register whose pre-loop cell is already captured by reference
            // would make closures observe the shadowing loop variable instead
            // of the original cell after source-level lowering.
            return None;
        }
        let header = self.function.block(info.header)?;
        let header_prefix = || header
            .iter()
            .take(header.len().saturating_sub(1))
            .filter(|statement| !is_ignorable(statement));
        if header_prefix().any(|statement| {
            !matches!(statement,
            Statement::Assign(assign) if !assign.prefix && !assign.parallel
                && assign.left.len() == 1 && assign.right.len() == 1
                && assign.left[0].as_local().is_some() && assign.right[0].as_local().is_some())
        }) || header
            .last()
            .and_then(|statement| statement.as_num_for_next())
            .is_none()
        {
            self.trace_unsupported("numeric-header-prefix", info.header, Some(info.join));
            return None;
        }
        if self
            .function
            .edges(info.header)
            .any(|edge| !edge.weight().arguments.is_empty())
        {
            // There is no transfer slot on a numeric loop's body/exhaustion
            // ports in the source syntax.  Preserve edge values via the
            // certified fallback instead of dropping them.
            return None;
        }
        // `build_path` stops at the numeric FORNLOOP header while constructing
        // the body.  Mark the marker block consumed here, mirroring the
        // generic-for builder, so the final reachability check cannot mistake
        // the protocol header for an unstructured residual node.
        if !self.visited.insert(info.header) {
            return None;
        }
        let init_statement = init_block
            .get(init_index)
            .and_then(|statement| statement.as_num_for_init())?;
        let counter = init_statement.counter.0.as_local()?;
        let limit_local = init_statement.limit.0.as_local()?.clone();
        let step_local = init_statement.step.0.as_local()?.clone();
        if counter != &numeric.initial_counter
            || init_statement.counter.1 != numeric.initial
            || init_statement.limit.1 != numeric.limit
            || init_statement.step.1 != numeric.step
        {
            return None;
        }
        // FORNPREP copies limit/step into hidden numeric-loop registers.  A
        // source `for` evaluates those expressions once and keeps the hidden
        // copies independent from the body.  If the CFG body touches either
        // marker register directly, emitting a NumericFor would instead make
        // those reads/writes observe the source-level outer locals.  Keep the
        // candidate fail-closed until register aliasing is modelled explicitly.
        let hidden_operands = [limit_local.clone(), step_local.clone()];
        // A total local copy independent of the numeric protocol can run at
        // the start of each body and once on normal exhaustion.  The numeric
        // test itself cannot observe it.  Counter/limit/step accesses cannot
        // cross that test because they would see a different step value.
        let protocol = |local: &RcLocal| local == &numeric.counter
            || local == &numeric.initial_counter || hidden_operands.contains(local);
        if header_prefix().any(|statement| {
            statement.any_local_read(&mut |local| protocol(local))
                || statement.any_local_write(&mut |local| protocol(local))
        }) {
            return None;
        }
        // The body may neither read nor write the hidden copies, nor may code
        // around the loop read them (only crafted bytecode reads a register
        // the loop has freed): the source has no name for them. Outside the
        // loop a write is the initialization that stores them.
        let touches_hidden = |statement: &Statement, in_body: bool| {
            statement.any_local_read(&mut |local| hidden_operands.contains(local))
                || (in_body && statement.any_local_write(&mut |local| hidden_operands.contains(local)))
        };
        if self.analysis.proof_nodes(self.function, hidden_operands.iter().map(RcLocal::stable_id),
            PROOF_READ | PROOF_WRITE).iter().filter(|node| **node != info.header).any(|node| {
            let in_body = info.nodes.contains(node);
            self.function.block(*node).is_some_and(|block| block.iter().any(|statement| touches_hidden(statement, in_body)))
        }) || self.analysis.captured_in(self.function, &hidden_operands, false, |node| node != info.header) {
            return None;
        }
        // Luau inlines `return i` from inside a numeric `for` as a copy of
        // the counter into the call's result register and a jump past the
        // rest of the helper; the destructor coalesces that register with
        // the counter, which the post-loop join then reads (`r = i; break`
        // on one path, `r = nil` on exhaustion). A source `for` scopes its
        // counter to the body, so a counter read after the loop is exported
        // as the generic-for builder exports its results: a fresh local,
        // `nil` before the loop, written by every body `break`.
        let counter = numeric.counter.clone();
        let results = std::slice::from_ref(&counter);
        let mut exports = self.result_exports(info, results);
        // The exhaustion path (FORNLOOP's exit, and FORNPREP's when the loop
        // never runs) may carry the rest of an inlined helper before the
        // join (`r = nil`, `print("miss"); r = -1`). It runs after the source
        // `for` only when no body `break` was taken, under a flag.
        let plain = self.normal_adapter_nodes(info, results, &exports)
            .filter(|adapters| exports.is_empty() || self.numeric_export_is_exact(info, &counter, adapters))
            .and_then(|adapters| Some((self.exhaustion_adapter_output(&adapters, results, &exports)?, adapters)));
        let exhaustion_region = plain.is_none();
        if exhaustion_region
            && !(self.may_build_exhaustion_region(info, results)
                && (exports.is_empty() || self.counter_can_be_private(info, &counter)))
        {
            self.trace_unsupported("numeric-exhaustion-adapter", info.normal_exit, Some(info.join));
            return None;
        }
        let (adapter_output, normal_adapters) = plain.unwrap_or_default();
        // An exhaustion region may store the counter's register itself, so a
        // `break` publishes a private counter to it.
        let private_counter = (exhaustion_region && !exports.is_empty()).then(RcLocal::default);
        if private_counter.is_some() {
            exports = vec![(counter.clone(), counter.clone())];
        }
        // Iterator operands are evaluated before entering the body.  Capture
        // their incoming rewrite environment now; a nested loop may publish
        // an export mapping while the body is structured, but that mapping
        // must not retroactively rewrite the outer loop's bounds.
        let initial = self.rewrite_rvalue(numeric.initial.clone());
        let limit = self.rewrite_rvalue(numeric.limit.clone());
        let step = self.rewrite_rvalue(numeric.step.clone());
        // Copy only the accepted prefix. Its rewrites are still the
        // incoming ones, before exports from inside the body exist.
        let mut output = self.loop_prefix(info, init_block, init_index, defer_init, 1 + exports.len());
        let header_output: Block = header_prefix()
            .cloned()
            .map(|statement| self.rewrite_statement(statement))
            .collect_vec()
            .into();
        for (_, export) in exports.iter().filter(|_| !exhaustion_region) {
            output.push(Assign::new(vec![LValue::Local(export.clone())], vec![RValue::Literal(Literal::Nil)]).into());
        }
        // An adapter of trivia alone needs no guard; one with statements gets
        // the flag even where they all vanish (`r = nil` into an export), as
        // the generic-for builder does, so both loops give one shape.
        let adapter_statements = normal_adapters.iter().any(|node| {
            self.function.block(*node).is_some_and(|block| block.iter().any(|statement| !is_ignorable(statement)))
        });
        let exhaustion_flag =
            (!header_output.is_empty() || adapter_statements || exhaustion_region).then(RcLocal::default);
        if let Some(flag) = &exhaustion_flag {
            output.push(
                Assign::new(vec![LValue::Local(flag.clone())], vec![RValue::Literal(
                    Literal::Boolean(true),
                )])
                .into(),
            );
        }
        let context = LoopContext {
            info,
            exports: &exports,
            exhaustion_flag: exhaustion_flag.clone(),
            shared_adapters: &normal_adapters,
            results,
            // A bare `break` would run the header copies the region starts with.
            adapter_entry: (exhaustion_region && header_output.is_empty()).then_some(info.normal_exit),
            exit_dispatch: None,
        };
        if let Some(private) = &private_counter {
            self.rewrite.insert(counter.clone(), private.clone());
        }
        let body_result = match self.build_path(info.body_entry, Some(info.header), Some(&context))
        {
            Some(result) => result,
            None => return None,
        };
        if private_counter.is_some() {
            self.rewrite.remove(&counter);
        }
        if body_result.next != Some(info.header)
            && body_result.next != Some(info.join)
            && body_result.next.is_some()
        {
            return None;
        }
        let mut body = header_output.clone();
        body.extend_block(body_result.block);
        strip_trailing_continues(&mut body);
        output
            .push(ast::NumericFor::new(initial, limit, step, private_counter.unwrap_or(counter), body).into());
        if let Some(flag) = exhaustion_flag {
            let mut exhausted = header_output;
            exhausted.extend_block(adapter_output);
            if exhaustion_region {
                exhausted.extend_block(self.build_exhaustion_region(info, outer)?);
            }
            if !exhausted.is_empty() {
                output.push(If::new(RValue::Local(flag), exhausted, Block::default()).into());
            }
        }
        // A body break may share the exhaustion adapter; the break path has
        // then emitted it already (see the generic-for builder).
        self.visited.extend(normal_adapters);
        for (local, export) in exports.into_iter().filter(|_| !exhaustion_region) {
            self.rewrite.insert(local, export);
        }
        Some(PathResult {
            block: output,
            next: Some(info.join),
        })
    }

    /// Whether no closure in the loop captures `counter` and no edge there
    /// carries it, so a private counter can stand for it in the loop body.
    fn counter_can_be_private(&self, info: &LoopInfo, counter: &RcLocal) -> bool {
        let one = std::slice::from_ref(counter);
        // `proof_nodes` gives candidates; each is checked here.
        self.analysis.proof_nodes(self.function, [counter.stable_id()], PROOF_READ | PROOF_WRITE | PROOF_CAPTURE).iter().filter(|node| {
            **node == info.init || info.nodes.contains(node)
        }).all(|node| {
            self.function.block(*node).is_none_or(|block| !block.iter().any(|statement| statement_captures_any(statement, one)))
                && self.function.edges(*node).all(|edge| {
                    edge.weight().arguments.iter().all(|(destination, value)| {
                        destination != counter
                            && !value.any_local_read(&mut |read| read == counter)
                            && !rvalue_captures_any(value, one)
                    })
                })
        })
    }

    /// A numeric counter exported past its loop holds, at the join, the
    /// value of the iteration a `break` left, or what the exhaustion adapter
    /// stored: never the VM's hidden post-exhaustion counter, which no source
    /// can name. So the counter is written only by the loop markers and the
    /// adapter (each adapter write a whole store whose value does not read
    /// it), read in the adapter only after such a store, captured nowhere,
    /// and the adapter is a separate block (a direct exit would share the
    /// join with the breaks, where a store is path-sensitive).
    fn numeric_export_is_exact(&self, info: &LoopInfo, counter: &RcLocal, adapters: &[NodeIndex]) -> bool {
        if adapters.is_empty() {
            return false;
        }
        let one = std::slice::from_ref(counter);
        // `proof_nodes` gives candidates; each is checked here.
        let candidates = self.analysis.proof_nodes(self.function, [counter.stable_id()], PROOF_READ | PROOF_WRITE | PROOF_CAPTURE);
        let markers_and_adapters = |node: &NodeIndex| {
            *node == info.init || *node == info.header || info.nodes.contains(node) || adapters.contains(node)
        };
        let accesses_ok = candidates.iter().all(|node| {
            let block_ok = self.function.block(*node).is_none_or(|block| {
                block.iter().all(|statement| {
                    !statement_captures_any(statement, one)
                        && (markers_and_adapters(node)
                            || !statement.any_local_write(&mut |written| written == counter))
                })
            });
            let edges_ok = self.function.edges(*node).all(|edge| {
                edge.weight().arguments.iter().all(|(destination, value)| {
                    destination != counter
                        && !value.any_local_read(&mut |read| read == counter)
                        && !rvalue_captures_any(value, one)
                })
            });
            block_ok && edges_ok
        });
        let mut stored = false;
        let adapter_ok = adapters.iter().all(|node| {
            self.function.block(*node).is_some_and(|block| {
                block.iter().all(|statement| {
                    let store = matches!(statement, Statement::Assign(assign)
                        if assign.left.len() == 1 && assign.right.len() == 1
                            && assign.left[0].as_local() == Some(counter));
                    let reads = statement.any_local_read(&mut |read| read == counter);
                    let writes = statement.any_local_write(&mut |written| written == counter);
                    if store && !reads {
                        stored = true;
                        true
                    } else {
                        !writes && (!reads || stored)
                    }
                })
            })
        });
        accesses_ok && adapter_ok && stored
    }

    /// The statements of the exhaustion adapter nodes as they run after the
    /// source loop: a store of `nil` into an exported result is the value the
    /// export already holds and is dropped, every other access to a result
    /// goes to its export, and a store into a result read nowhere after the
    /// loop (so not exported) is dead. `None` when a result is read there
    /// without an export.
    fn exhaustion_adapter_output(
        &self,
        adapters: &[NodeIndex],
        results: &[RcLocal],
        exports: &[(RcLocal, RcLocal)],
    ) -> Option<Block> {
        let mut rewrite = self.rewrite.clone();
        for (local, export) in exports {
            rewrite.insert(local.clone(), export.clone());
        }
        let exported = |local: &RcLocal| exports.iter().any(|(result, _)| result == local);
        let touches = |statement: &Statement, local: &RcLocal| {
            statement.values_read().into_iter().chain(statement.values_written()).any(|touched| touched == local)
        };
        let mut output = Block::default();
        for node in adapters {
            for statement in self.function.block(*node)?.iter() {
                if is_ignorable(statement) {
                    continue;
                }
                let store = results.iter().find(|result| {
                    matches!(statement, Statement::Assign(assign)
                        if assign.left.len() == 1 && assign.right.len() == 1
                            && assign.left[0].as_local() == Some(*result))
                });
                if let Some(result) = store {
                    let Statement::Assign(assign) = statement else { unreachable!() };
                    if exported(result) {
                        if Self::is_nil_assignment(statement, result) {
                            continue;
                        }
                    } else if matches!(assign.right[0], RValue::Literal(_) | RValue::Local(_)) {
                        // Dead: nothing after the loop reads the result.
                        continue;
                    } else {
                        return None;
                    }
                } else if results.iter().any(|result| !exported(result) && touches(statement, result)) {
                    return None;
                }
                let mut statement = statement.clone();
                for local in statement.values_read_mut() {
                    if let Some(replacement) = rewrite.get(local) {
                        *local = replacement.clone();
                    }
                }
                for local in statement.values_written_mut() {
                    if let Some(replacement) = rewrite.get(local) {
                        *local = replacement.clone();
                    }
                }
                output.push(statement);
            }
        }
        Some(output)
    }

    /// `outer`: the loop this one is nested in, which owns the code after it.
    fn build_while_loop(&mut self, info: &LoopInfo, outer: Option<&LoopContext<'_>>) -> Option<PathResult> {
        if info.whole_header {
            let attempt_visited = self.visited.checkpoint();
            let attempt_rewrite = self.rewrite.clone();
            let context = LoopContext {
                info,
                exports: &[],
                exhaustion_flag: None,
                shared_adapters: &[],
                results: &[],
                adapter_entry: None,
                exit_dispatch: None,
            };
            let needs_ancestor_dispatch = self.last_resort
                && info.join != info.header
                && self.loop_needs_direct_dispatch(info, outer);
            let Some(result) = (!needs_ancestor_dispatch)
                .then(|| {
                    self.build_path_inner_with_entry(
                        info.header,
                        Some(info.header),
                        Some(&context),
                        true,
                    )
                })
                .flatten()
            else {
                self.visited.restore(&attempt_visited);
                self.rewrite = attempt_rewrite;
                return self.build_dispatched_while_loop(info, outer, None, Block::default());
            };
            if result
                .next
                .is_some_and(|next| next != info.header && next != info.join)
            {
                return None;
            }
            let mut body = result.block;
            strip_trailing_continues(&mut body);
            let mut next = (info.join != info.header).then_some(info.join);
            if !ends_with_break_test(&body) && let Some(ret) = next.and_then(|join| self.join_return(join, info)) {
                breaks_as(&mut body, &ret);
                next = None;
            }
            return Some(PathResult {
                block: Block::from(vec![
                    ast::While::new(Literal::Boolean(true).into(), body).into(),
                ]),
                next,
            });
        }
        let condition = info.while_condition.clone()?;
        // The condition is evaluated at the loop header, before any nested
        // loop in the body can publish an export rewrite.  Capture its
        // incoming binding now; rewriting it after building the body would
        // let a nested generic-for result alias the header register and turn
        // `while tail do` into a test of an uninitialised post-loop export.
        let rewritten_condition = self.rewrite_rvalue(condition.clone());
        if !self.visited.insert(info.header) {
            return None;
        }
        let header = self.function.block(info.header)?;
        let if_statement = header.last()?.as_if()?;
        let (then_edge, else_edge) = self.function.conditional_edges(info.header)?;
        let expected_condition = if then_edge.target() == info.body_entry
            && else_edge.target() == info.normal_exit
        {
            if_statement.condition.clone()
        } else if else_edge.target() == info.body_entry && then_edge.target() == info.normal_exit {
            Unary::new(if_statement.condition.clone(), UnaryOperation::Not).reduce_condition()
        } else {
            return None;
        };
        if expected_condition != condition
            || !if_statement.then_block.lock().is_empty()
            || !if_statement.else_block.lock().is_empty()
            || header
                .iter()
                .take(header.len().saturating_sub(1))
                .any(|statement| !is_linear_statement(statement))
            || self
                .function
                .edges(info.header)
                .any(|edge| !edge.weight().arguments.is_empty())
        {
            return None;
        }
        let prefix: Block = header
            .iter()
            .take(header.len().saturating_sub(1))
            .cloned()
            .map(|statement| self.rewrite_statement(statement))
            .collect_vec()
            .into();
        let has_prefix = prefix.iter().any(|statement| !is_ignorable(statement));
        let mut output = Block::default();
        let context = LoopContext {
            info,
            exports: &[],
            exhaustion_flag: None,
            shared_adapters: &[],
            results: &[],
            adapter_entry: None,
            exit_dispatch: None,
        };
        let attempt_visited = self.visited.checkpoint();
        let attempt_rewrite = self.rewrite.clone();
        let needs_ancestor_dispatch = self.last_resort
            && info.join != info.header
            && self.loop_needs_direct_dispatch(info, outer);
        let Some((normal_adapter, body_result)) = (!needs_ancestor_dispatch)
            .then(|| self.while_body_with_exit_adapter(&context))
            .flatten()
        else {
            self.visited.restore(&attempt_visited);
            self.rewrite = attempt_rewrite.clone();
            if let Some(flagged) = self.build_flagged_while_loop(info, outer, rewritten_condition.clone(), prefix.clone()) {
                return Some(flagged);
            }
            self.visited.restore(&attempt_visited);
            self.rewrite = attempt_rewrite;
            return self.build_dispatched_while_loop(info, outer, Some((condition, rewritten_condition)), prefix);
        };
        if body_result.next != Some(info.header)
            && body_result.next != Some(info.join)
            && body_result.next.is_some()
        {
            return None;
        }
        let mut body = body_result.block;
        let mut loop_condition = rewritten_condition;
        // A nested generic-for may reuse the enclosing while condition's SSA
        // register for its result tuple.  In bytecode the FORGLOOP result is
        // visible on a break-to-header edge, but a source-level `for` binds
        // its result locals only inside the loop body.  Materialize the
        // carried value explicitly: keep a fresh `carry` cell for the while
        // test, copy it to a stable `current` cell before resetting it, and
        // feed the nested iterator from `current`.
        if let RValue::Local(condition_local) = &condition {
            let has_aliasing_generic = body.iter().any(|statement| {
                matches!(statement, Statement::GenericFor(for_loop)
                    if for_loop.res_locals.iter().any(|result| result == condition_local))
            });
            if has_aliasing_generic {
                if has_prefix {
                    // The prefix needs a separate carried-cell proof before
                    // it can share this specialized nested-result rewrite.
                    return None;
                }
                let Some(carry) = self.rewrite.get(condition_local).cloned() else {
                    // Without an export mapping there is no distinct
                    // carry-cell to bridge the nested loop's result binding
                    // back to the enclosing while condition.  The formatter
                    // would otherwise shadow the shared SSA local and drop
                    // the loop-carried update (the Shenron tail-chain CFG).
                    return None;
                };
                if carry != *condition_local {
                    let current = RcLocal::default();
                    rewrite_while_carried_alias(&mut body, condition_local, &carry, &current);
                    body.0.insert(
                        0,
                        Assign::new(
                            vec![LValue::Local(current.clone())],
                            vec![RValue::Local(carry.clone())],
                        )
                        .into(),
                    );
                    output.push(
                        Assign::new(
                            vec![LValue::Local(carry.clone())],
                            vec![loop_condition.clone()],
                        )
                        .into(),
                    );
                    loop_condition = RValue::Local(carry);
                }
            }
        }
        strip_trailing_continues(&mut body);
        if has_prefix || !normal_adapter.block.is_empty() {
            // Header effects execute before every test, including the final
            // false test. Put them inside a while-true body and guard the
            // original body; moving them to the preheader executes them only
            // once, and placing them after the body loses the final test.
            let mut guarded = prefix;
            let mut exit_block = normal_adapter.block;
            exit_block.push(Statement::Break(ast::Break {}));
            guarded.push(
                If::new(
                    Unary::new(loop_condition, UnaryOperation::Not).reduce_condition(),
                    exit_block,
                    Block::default(),
                )
                .into(),
            );
            guarded.extend_block(body);
            body = guarded;
            loop_condition = Literal::Boolean(true).into();
            if !ends_with_break_test(&body) && let Some(ret) = self.join_return(info.join, info) {
                breaks_as(&mut body, &ret);
                output.push(ast::While::new(loop_condition, body).into());
                return Some(PathResult { block: output, next: None });
            }
        } else {
            output.extend_block(prefix);
        }
        output.push(ast::While::new(loop_condition, body).into());
        Some(PathResult {
            block: output,
            next: Some(info.join),
        })
    }

    /// The value `return` a `while true` loop's exits all lead straight to,
    /// reached from nowhere else: each exit may return there (`if found then
    /// return i end`) rather than `break` before a `return` after the loop.
    /// A bare `return`, the end of the function, stays a `break`; a return
    /// other code shares stays the join it is.
    fn join_return(&mut self, join: NodeIndex, info: &LoopInfo) -> Option<Statement> {
        if info.nodes.contains(&join)
            || !is_return_block(self.function, join)
            || !self.function.predecessor_blocks(join).all(|predecessor| info.nodes.contains(&predecessor))
        {
            return None;
        }
        let statement = self.function.block(join)?.iter()
            .find(|statement| matches!(statement, Statement::Return(ret) if !ret.values.is_empty()))?.clone();
        self.visited.insert(join);
        Some(self.rewrite_statement(statement))
    }

    /// The false header edge may run an adapter before the shared join. Put
    /// it on that exact edge inside the loop; a body-side break must bypass
    /// it or run its own linear copy. Snapshot coverage because a different
    /// break edge can legitimately reach the same adapter and needs its copy.
    fn while_body_with_exit_adapter(&mut self, context: &LoopContext<'_>) -> Option<(PathResult, PathResult)> {
        let info = context.info;
        let base_visited = self.visited.checkpoint();
        let normal_adapter =
            self.build_exit_adapter(info.normal_exit, info.join, context, Some(info.header))?;
        let normal_visited = self.visited.take_branch(&base_visited);
        let body_result = self.build_path(info.body_entry, Some(info.header), Some(context))?;
        self.visited.merge(normal_visited);
        Some((normal_adapter, body_result))
    }

    /// A `while` whose exits part ways before its join: the false test and
    /// some body `break`s run the code from `normal_exit` on (the adapter),
    /// other exits skip it, as a helper's `return` from inside its loop,
    /// inlined, jumps past the rest of the helper. When no `break` can carry
    /// a linear copy of that adapter, it runs once after the loop, under a
    /// flag the skipping exits clear, and may branch like any other code:
    ///
    /// ```text
    /// local flag = true
    /// while condition do ... flag = false break ... break ... end
    /// if flag then <adapter> end
    /// ```
    fn build_flagged_while_loop(
        &mut self,
        info: &LoopInfo,
        outer: Option<&LoopContext<'_>>,
        condition: RValue,
        prefix: Block,
    ) -> Option<PathResult> {
        if info.normal_exit == info.join {
            return None;
        }
        let flag = RcLocal::default();
        let context = LoopContext {
            info,
            exports: &[],
            exhaustion_flag: Some(flag.clone()),
            shared_adapters: &[],
            results: &[],
            adapter_entry: Some(info.normal_exit),
            exit_dispatch: None,
        };
        let body_result = self.build_path(info.body_entry, Some(info.header), Some(&context))?;
        if body_result.next.is_some_and(|next| next != info.header && next != info.join) {
            return None;
        }
        // A nested generic-for reusing the condition's register needs the
        // carried-cell rewrite of the unflagged lowering.
        if let RValue::Local(condition_local) = &condition
            && body_result.block.iter().any(|statement| matches!(statement, Statement::GenericFor(for_loop)
                if for_loop.res_locals.contains(condition_local)))
        {
            return None;
        }
        let adapter = self.build_exhaustion_region(info, outer)?;
        let mut body = body_result.block;
        strip_trailing_continues(&mut body);
        let mut output = Block::from(vec![
            Assign::new(vec![LValue::Local(flag.clone())], vec![Literal::Boolean(true).into()]).into(),
        ]);
        let mut loop_condition = condition;
        if prefix.iter().any(|statement| !is_ignorable(statement)) {
            // Header effects run before every test (see `build_while_loop`).
            let mut guarded = prefix;
            guarded.push(If::new(
                Unary::new(loop_condition, UnaryOperation::Not).reduce_condition(),
                Block::from(vec![Statement::Break(ast::Break {})]),
                Block::default(),
            ).into());
            guarded.extend_block(body);
            body = guarded;
            loop_condition = Literal::Boolean(true).into();
        } else {
            output.extend_block(prefix);
        }
        output.push(ast::While::new(loop_condition, body).into());
        output.push(If::new(RValue::Local(flag), adapter, Block::default()).into());
        Some(PathResult {
            block: output,
            next: Some(info.join),
        })
    }

    /// Generalize [`Self::build_flagged_while_loop`] to loops (including
    /// `whole_header` loops) with multiple non-linear exit targets before
    /// `info.join`. Each exiting edge records its target's selector before
    /// `break`, keeping iteration-local reference captures inside the native
    /// `while` body without falling back to a state-machine dispatcher.
    fn is_outer_dispatch_target(target: NodeIndex, outer: Option<&LoopContext<'_>>) -> bool {
        outer.is_some_and(|o| {
            target == o.info.header
                || o.exit_dispatch
                    .as_ref()
                    .is_some_and(|(_, ts)| ts.iter().any(|&(dt, _)| dt == target))
        })
    }

    fn loop_needs_direct_dispatch(&self, info: &LoopInfo, outer: Option<&LoopContext<'_>>) -> bool {
        let mut ext_non_ret = FxHashSet::default();
        for &node in &info.nodes {
            for target in self.function.successor_blocks(node) {
                if info.nodes.contains(&target) || target == info.join {
                    continue;
                }
                if Self::is_outer_dispatch_target(target, outer) {
                    return true;
                }
                if !is_return_block(self.function, target) {
                    ext_non_ret.insert(target);
                    if ext_non_ret.len() >= 4 {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn build_dispatched_while_loop(
        &mut self,
        info: &LoopInfo,
        outer: Option<&LoopContext<'_>>,
        cond: Option<(RValue, RValue)>,
        prefix: Block,
    ) -> Option<PathResult> {
        if !self.last_resort || info.join == info.header {
            return None;
        }
        let probe_ctx = LoopContext {
            info,
            exports: &[],
            exhaustion_flag: None,
            shared_adapters: &[],
            results: &[],
            adapter_entry: None,
            exit_dispatch: None,
        };
        let mut raw_targets = info
            .nodes
            .iter()
            .flat_map(|&node| self.function.successor_blocks(node))
            .filter(|&target| {
                !info.nodes.contains(&target)
                    && target != info.join
                    && target != info.header
                    && !is_return_block(self.function, target)
                    && (Self::is_outer_dispatch_target(target, outer)
                        || !self.external_region_reaches_header(target, &probe_ctx))
            })
            .unique()
            .sorted_by_key(|node| node.index())
            .collect_vec();
        const MAX_DISPATCH_TARGETS: usize = 128;
        if raw_targets.is_empty() || raw_targets.len() > MAX_DISPATCH_TARGETS {
            return None;
        }
        // If `info.join` itself flows into one of the sibling exit targets
        // (for instance when `loop_continuation` fell back to `normal_exit`
        // across multi-block terminal exits), promote that downstream target
        // to the post-loop join so `info.join` is structured up to it once
        // instead of emitting the downstream target twice.
        let mut effective_join = info.join;
        let can_reach_outside = |from: NodeIndex, goal: NodeIndex, limit: Option<NodeIndex>| {
            let mut seen = FxHashSet::default();
            let mut work = vec![from];
            while let Some(node) = work.pop() {
                if node == goal {
                    return true;
                }
                if Some(node) == limit
                    || !self.analysis.reachable.contains(&node)
                    || info.nodes.contains(&node)
                    || outer.is_some_and(|o| node == o.info.header || !o.info.nodes.contains(&node))
                    || !seen.insert(node)
                {
                    continue;
                }
                work.extend(self.function.successor_blocks(node));
            }
            false
        };
        if let Some(pos) = raw_targets.iter().position(|&t| {
            !Self::is_outer_dispatch_target(t, outer)
                && can_reach_outside(effective_join, t, None)
                && !can_reach_outside(t, effective_join, None)
        }) {
            let promoted = raw_targets[pos];
            raw_targets[pos] = effective_join;
            raw_targets.sort_by_key(|node| node.index());
            effective_join = promoted;
        }
        let inside_inner_loop = |node: NodeIndex| {
            self.analysis
                .while_loops_by_header
                .values()
                .chain(self.analysis.loops_by_header.values())
                .chain(self.analysis.numeric_loops_by_header.values())
                .any(|l| {
                    l.header != info.header
                        && !l.nodes.contains(&info.header)
                        && node != l.header
                        && (l.nodes.contains(&node)
                            || (self.analysis.dominators.dominates(l.header, node)
                                && can_reach_outside(l.header, node, Some(effective_join))
                                && can_reach_outside(node, l.header, Some(effective_join))
                                && !self.visited.contains(&l.header)))
                })
        };
        // Promote any outermost loop header outside `info` that multiple sibling
        // exit targets can reach before `effective_join` into its own dispatch
        // arm so neither arm swallows or duplicates the shared post-loop cycle.
        // Skip nested loop headers (owned by an enclosing external loop), which
        // would otherwise split the enclosing loop across two dispatch arms.
        let shared_headers = self
            .analysis
            .while_loops_by_header
            .keys()
            .copied()
            .filter(|&h| {
                h != effective_join
                    && !info.nodes.contains(&h)
                    && !raw_targets.contains(&h)
                    && !self.visited.contains(&h)
                    && !inside_inner_loop(h)
                    && outer.is_none_or(|o| h != o.info.header && o.info.nodes.contains(&h))
                    && raw_targets.iter().filter(|&&t| can_reach_outside(t, h, Some(effective_join))).count() >= 2
            })
            .sorted_by_key(|node| node.index())
            .collect_vec();
        for h in shared_headers {
            if raw_targets.len() >= MAX_DISPATCH_TARGETS {
                break;
            }
            raw_targets.push(h);
        }
        // Similarly promote any nearest shared merge node (outside inner loop
        // interiors) reachable from at least two sibling exit targets before
        // `effective_join`, so sibling dispatch arms forward to it instead of
        // colliding on `revisited-node`.
        while raw_targets.len() < MAX_DISPATCH_TARGETS {
            let bfs_out = |start: NodeIndex| {
                let mut dist = FxHashMap::<NodeIndex, usize>::default();
                let mut queue = std::collections::VecDeque::from([(start, 0usize)]);
                dist.insert(start, 0);
                while let Some((node, d)) = queue.pop_front() {
                    if node == effective_join || (node != start && raw_targets.contains(&node)) {
                        continue;
                    }
                    for succ in self.function.successor_blocks(node) {
                        if succ == effective_join
                            || !self.analysis.reachable.contains(&succ)
                            || info.nodes.contains(&succ)
                            || self.visited.contains(&succ)
                            || outer.is_some_and(|o| succ == o.info.header || !o.info.nodes.contains(&succ))
                            || dist.contains_key(&succ)
                        {
                            continue;
                        }
                        dist.insert(succ, d + 1);
                        queue.push_back((succ, d + 1));
                    }
                }
                dist
            };
            let maps = raw_targets.iter().copied().map(bfs_out).collect_vec();
            let mut best_merge: Option<(usize, usize, NodeIndex)> = None;
            for i in 0..maps.len() {
                for (&node, &di) in &maps[i] {
                    if di == 0
                        || raw_targets.contains(&node)
                        || is_return_block(self.function, node)
                        || is_copyable_block(self.function, node)
                        || inside_inner_loop(node)
                    {
                        continue;
                    }
                    for m_j in &maps[i + 1..] {
                        if let Some(&dj) = m_j.get(&node) && dj > 0 {
                            let key = (di + dj, node.index(), node);
                            if best_merge.is_none_or(|cur| (key.0, key.1) < (cur.0, cur.1)) {
                                best_merge = Some(key);
                            }
                        }
                    }
                }
            }
            let Some((_, _, merge)) = best_merge else {
                break;
            };
            raw_targets.push(merge);
        }
        let mut eff_info = info.clone();
        eff_info.join = effective_join;
        let targets = raw_targets
            .into_iter()
            .enumerate()
            .map(|(index, target)| (target, index + 1))
            .collect_vec();
        let selector = RcLocal::default();
        let context = LoopContext {
            info: &eff_info,
            exports: &[],
            exhaustion_flag: None,
            shared_adapters: &[],
            results: &[],
            adapter_entry: None,
            exit_dispatch: Some((selector.clone(), &targets)),
        };
        let body_result = if cond.is_some() {
            self.build_path(info.body_entry, Some(info.header), Some(&context))?
        } else {
            self.build_path_inner_with_entry(info.header, Some(info.header), Some(&context), true)?
        };
        if body_result.next.is_some_and(|next| next != info.header && next != effective_join) {
            return None;
        }
        if let Some((raw_cond, _)) = &cond
            && let RValue::Local(condition_local) = raw_cond
            && body_result.block.iter().any(|statement| matches!(statement, Statement::GenericFor(for_loop)
                if for_loop.res_locals.contains(condition_local)))
        {
            return None;
        }
        // Order sibling exit targets upstream-first so that when one exit
        // flows into another before `effective_join`, the upstream region
        // stops at the downstream target and forwards `selector` instead of
        // duplicating or revisiting it.
        let mut ordered_targets = Vec::with_capacity(targets.len());
        let mut remaining = targets.clone();
        while !remaining.is_empty() {
            let pick = remaining
                .iter()
                .position(|&(t, _)| {
                    !remaining
                        .iter()
                        .any(|&(other, _)| other != t && can_reach_outside(other, t, Some(effective_join)) && !can_reach_outside(t, other, Some(effective_join)))
                })
                .unwrap_or(0);
            ordered_targets.push(remaining.remove(pick));
        }
        let mut arms = Vec::with_capacity(ordered_targets.len());
        let mut uses_forwarding = false;
        for (pos, &(target, code)) in ordered_targets.iter().enumerate() {
            let downstream = &ordered_targets[pos + 1..];
            let mut stop_candidates = Vec::new();
            let reachable_downstream = downstream
                .iter()
                .copied()
                .filter(|&(dt, _)| can_reach_outside(target, dt, Some(effective_join)))
                .collect_vec();
            let arm_ckpt = self.visited.checkpoint();
            let arm_rw = self.rewrite.clone();
            let mut built = None;
            // When an exit region branches toward multiple later dispatch
            // targets (e.g. a guard chain routing into both an upstream tail
            // loop and its downstream join), wrap just that region in a single-
            // shot `repeat ... until true` that forwards `selector` and breaks
            // at each downstream target so downstream loops are emitted once.
            let sentinel = NodeIndex::end();
            let mut fwd_dispatch = reachable_downstream.clone();
            let mut outer_forwards: Vec<(usize, Block)> = Vec::new();
            if let Some(outer) = outer {
                if let Some((outer_sel, outer_targets)) = &outer.exit_dispatch {
                    for &(ot, ocode) in *outer_targets {
                        if ot != effective_join && !fwd_dispatch.iter().any(|&(t, _)| t == ot) {
                            let fcode = targets.len() + 1 + outer_forwards.len();
                            fwd_dispatch.push((ot, fcode));
                            outer_forwards.push((
                                fcode,
                                Block::from(vec![
                                    Assign::new(
                                        vec![LValue::Local(outer_sel.clone())],
                                        vec![Literal::Number(ocode as f64).into()],
                                    )
                                    .into(),
                                    Statement::Break(ast::Break {}),
                                ]),
                            ));
                        }
                    }
                }
                if outer.info.header != sentinel
                    && outer.info.header != effective_join
                    && !fwd_dispatch.iter().any(|&(t, _)| t == outer.info.header)
                {
                    let fcode = targets.len() + 1 + outer_forwards.len();
                    fwd_dispatch.push((outer.info.header, fcode));
                    outer_forwards.push((fcode, Block::from(vec![Statement::Continue(ast::Continue {})])));
                }
                if outer.info.join != sentinel
                    && outer.info.join != effective_join
                    && !outer.info.nodes.contains(&outer.info.join)
                    && outer.exports.is_empty()
                    && outer.exhaustion_flag.is_none()
                    && (outer.adapter_entry.is_none() || outer.adapter_entry == Some(outer.info.join))
                    && !fwd_dispatch.iter().any(|&(t, _)| t == outer.info.join)
                {
                    let fcode = targets.len() + 1 + outer_forwards.len();
                    fwd_dispatch.push((outer.info.join, fcode));
                    outer_forwards.push((fcode, Block::from(vec![Statement::Break(ast::Break {})])));
                }
            }
            if reachable_downstream.len() >= 2
                || (!reachable_downstream.is_empty() && !outer_forwards.is_empty())
            {
                let mut fwd_nodes = FxHashSet::default();
                let mut work = vec![target];
                while let Some(node) = work.pop() {
                    if node == effective_join
                        || fwd_dispatch.iter().any(|&(dt, _)| dt == node)
                        || !self.analysis.reachable.contains(&node)
                        || info.nodes.contains(&node)
                        || (self.visited.contains(&node) && !is_copyable_block(self.function, node))
                        || is_return_block(self.function, node)
                        || outer.is_some_and(|o| node == o.info.header || !o.info.nodes.contains(&node))
                        || !fwd_nodes.insert(node)
                    {
                        continue;
                    }
                    work.extend(self.function.successor_blocks(node));
                }
                if fwd_nodes.contains(&target) {
                    let fwd_info = LoopInfo {
                        header: sentinel,
                        init: target,
                        body_entry: target,
                        normal_exit: sentinel,
                        join: effective_join,
                        nodes: fwd_nodes,
                        res_locals: Vec::new(),
                        right: Vec::new(),
                        origin: None,
                        while_condition: None,
                        whole_header: false,
                        numeric: None,
                    };
                    let fwd_ctx = LoopContext {
                        info: &fwd_info,
                        exports: &[],
                        exhaustion_flag: None,
                        shared_adapters: &[],
                        results: &[],
                        adapter_entry: None,
                        exit_dispatch: Some((selector.clone(), &fwd_dispatch)),
                    };
                    let res_opt = self.build_path(target, Some(effective_join), Some(&fwd_ctx));
                    let rw_conflict = self.rewrite.iter().any(|(local, export)| {
                        arm_rw.get(local) != Some(export)
                            && std::iter::once(effective_join)
                                .chain(fwd_dispatch.iter().map(|&(dt, _)| dt))
                                .filter(|&port| port != sentinel)
                                .any(|port| self.analysis.liveness(self.function).live_in(port, local))
                    });
                    if let Some(res) = res_opt
                        && res.next.is_none_or(|n| n == effective_join || n == sentinel)
                        && !rw_conflict
                    {
                        self.rewrite = arm_rw.clone();
                        let mut arm_stmts = vec![
                            ast::Repeat::new(Literal::Boolean(true).into(), res.block).into(),
                        ];
                        for (fcode, fblock) in outer_forwards {
                            let test = ast::Binary::new(
                                RValue::Local(selector.clone()),
                                Literal::Number(fcode as f64).into(),
                                ast::BinaryOperation::Equal,
                            )
                            .into();
                            arm_stmts.push(If::new(test, fblock, Block::default()).into());
                        }
                        built = Some(Block(arm_stmts));
                        uses_forwarding = true;
                    } else {
                        self.visited.restore(&arm_ckpt);
                        self.rewrite = arm_rw.clone();
                    }
                }
            }
            if built.is_none() {
                for &(dt, dcode) in &reachable_downstream {
                    stop_candidates.push((dt, Some(dcode)));
                }
                stop_candidates.push((effective_join, None));
                for (stop_node, fwd_code) in stop_candidates {
                    let mut step_info = eff_info.clone();
                    step_info.join = stop_node;
                    if let Some(mut arm_block) = self.build_exit_region_from(target, &step_info, outer) {
                        if let Some(next_code) = fwd_code && !block_ends_terminal(&arm_block) {
                            arm_block.push(Assign::new(
                                vec![LValue::Local(selector.clone())],
                                vec![Literal::Number(next_code as f64).into()],
                            ).into());
                            uses_forwarding = true;
                        }
                        built = Some(arm_block);
                        break;
                    }
                    self.visited.restore(&arm_ckpt);
                    self.rewrite = arm_rw.clone();
                }
            }
            let Some(arm_block) = built else {
                return None;
            };
            arms.push((code, arm_block));
        }
        let mut body = body_result.block;
        strip_trailing_continues(&mut body);
        let mut output = Block::from(vec![
            Assign::new(vec![LValue::Local(selector.clone())], vec![Literal::Number(0.0).into()]).into(),
        ]);
        let loop_condition = if let Some((_, rewritten_condition)) = cond {
            let normal_code = targets.iter().find(|&&(t, _)| t == info.normal_exit).map(|&(_, c)| c);
            if prefix.iter().any(|statement| !is_ignorable(statement)) || normal_code.is_some() {
                let mut guarded = prefix;
                let mut exit_block = Block::default();
                if let Some(code) = normal_code {
                    exit_block.push(Assign::new(
                        vec![LValue::Local(selector.clone())],
                        vec![Literal::Number(code as f64).into()],
                    ).into());
                }
                exit_block.push(Statement::Break(ast::Break {}));
                guarded.push(If::new(
                    Unary::new(rewritten_condition, UnaryOperation::Not).reduce_condition(),
                    exit_block,
                    Block::default(),
                ).into());
                guarded.extend_block(body);
                body = guarded;
                Literal::Boolean(true).into()
            } else {
                output.extend_block(prefix);
                rewritten_condition
            }
        } else {
            Literal::Boolean(true).into()
        };
        output.push(ast::While::new(loop_condition, body).into());
        if uses_forwarding {
            for (code, arm_block) in arms {
                let test = ast::Binary::new(
                    RValue::Local(selector.clone()),
                    Literal::Number(code as f64).into(),
                    ast::BinaryOperation::Equal,
                ).into();
                output.push(If::new(test, arm_block, Block::default()).into());
            }
        } else {
            let mut chain = Block::default();
            for (code, arm_block) in arms.into_iter().rev() {
                let test = ast::Binary::new(
                    RValue::Local(selector.clone()),
                    Literal::Number(code as f64).into(),
                    ast::BinaryOperation::Equal,
                ).into();
                chain = Block::from(vec![If::new(test, arm_block, chain).into()]);
            }
            output.extend_block(chain);
        }
        Some(PathResult {
            block: output,
            next: Some(effective_join),
        })
    }

    fn build_loop(
        &mut self,
        info: &LoopInfo,
        context: Option<&LoopContext<'_>>,
    ) -> Option<PathResult> {
        // A post-loop re-entry tail can only be lowered as a top-level
        // `while true` wrapper.  Inside an enclosing loop, returning `next =
        // None` would escape the nested path and alter the parent's control
        // flow, so keep the conservative generic-for lowering there.
        self.open_loops += 1;
        let result = self.build_loop_inner_with_reentry(info, context.is_none(), context);
        self.open_loops -= 1;
        if result.is_none() {
            self.trace_unsupported("loop", info.init, Some(info.join));
        }
        result
    }

    /// Prove a post-loop tail that either terminates or re-enters this
    /// generic-for's preparation block.  Luau emits this shape when a source
    /// `while true` wraps a `for`: an iteration can break to the tail,
    /// exhaustion reaches the same tail, and the tail prepares the next
    /// iterator.  Every node/edge is checked before AST construction.
    fn reentry_tail(&self, info: &LoopInfo) -> Option<ReentryTail> {
        if info.while_condition.is_some() {
            return None;
        }
        let mut scoped_locals = info.res_locals.clone();
        if let Some(numeric) = &info.numeric {
            scoped_locals.extend([numeric.counter.clone(), numeric.initial_counter.clone()]);
            let init = self
                .function
                .block(info.init)?
                .iter()
                .find_map(|s| s.as_num_for_init())?;
            scoped_locals.extend([
                init.limit.0.as_local()?.clone(),
                init.step.0.as_local()?.clone(),
            ]);
        }
        let mut nodes = FxHashSet::default();
        let mut work = vec![info.join];
        let mut reenters = false;
        while let Some(current) = work.pop() {
            if current == info.init {
                reenters = true;
                continue;
            }
            if !self.analysis.reachable.contains(&current)
                || info.nodes.contains(&current)
                || !nodes.insert(current)
            {
                return None;
            }
            let block = self.function.block(current)?;
            // A re-entry tail that reads one of the generic-for result
            // registers needs the value that was live before the first
            // iteration (for example `tail = FindFirstChild(...); while
            // tail do ...`).  The generic-for builder deliberately exports
            // those registers into fresh locals initialized to `nil`; this
            // wrapper has no transfer slot to seed them from the preheader.
            // Reject the shape until that seed assignment is represented,
            // rather than silently turning a non-empty loop into `while nil`.
            if block.iter().any(|statement| {
                statement
                    .any_local_read(&mut |read| scoped_locals.iter().any(|local| local == read))
                    || statement_captures_any(statement, &scoped_locals)
            }) {
                return None;
            }
            if block.iter().any(|statement| {
                matches!(
                    statement,
                    Statement::GenericForInit(_)
                        | Statement::GenericForNext(_)
                        | Statement::NumForInit(_)
                        | Statement::NumForNext(_)
                )
            }) {
                return None;
            }
            let successors = self.function.successor_blocks(current).collect_vec();
            let edges = self.function.edges(current).collect_vec();
            match successors.as_slice() {
                [] => {
                    // A terminal tail without an explicit return is merely
                    // function fallthrough.  Wrapping it in `while true`
                    // would turn that fallthrough into an infinite loop.
                    // Require a real return and keep any preceding prefix
                    // linear so the wrapper owns exactly the proven tail.
                    if !matches!(block.last(), Some(Statement::Return(_)))
                        || block
                            .iter()
                            .take(block.len().saturating_sub(1))
                            .any(|statement| !is_linear_statement(statement))
                    {
                        return None;
                    }
                }
                [target] => {
                    if edges.len() != 1
                        || edges[0].target() != *target
                        || edges[0].weight().branch_type != BranchType::Unconditional
                        || !edges[0].weight().arguments.is_empty()
                        || block
                            .iter()
                            .any(|statement| !is_linear_statement(statement))
                    {
                        return None;
                    }
                    work.push(*target);
                }
                [_, _] => {
                    let Some(if_statement) = block.last().and_then(|statement| statement.as_if())
                    else {
                        return None;
                    };
                    if !if_statement.then_block.lock().is_empty()
                        || !if_statement.else_block.lock().is_empty()
                        || block
                            .iter()
                            .take(block.len().saturating_sub(1))
                            .any(|statement| !is_linear_statement(statement))
                        || edges.len() != 2
                        || edges.iter().any(|edge| !edge.weight().arguments.is_empty())
                    {
                        return None;
                    }
                    let (then_edge, else_edge) = self.function.conditional_edges(current)?;
                    if then_edge.weight().branch_type != BranchType::Then
                        || else_edge.weight().branch_type != BranchType::Else
                    {
                        return None;
                    }
                    work.push(then_edge.target());
                    work.push(else_edge.target());
                }
                _ => return None,
            }
        }
        if !reenters {
            return None;
        }
        // The join may be entered from the generic body and its exhaustion
        // adapter only.  Every later tail node must have all predecessors in
        // the tail; otherwise a sibling branch could execute it without
        // passing through this loop's enclosing iteration.
        for node in &nodes {
            if self
                .function
                .predecessor_blocks(*node)
                .filter(|predecessor| self.analysis.reachable.contains(predecessor))
                .any(|predecessor| {
                    if *node == info.join {
                        !info.nodes.contains(&predecessor)
                            && predecessor != info.normal_exit
                            && !self.is_body_exit_adapter(info, predecessor, *node)
                    } else {
                        !nodes.contains(&predecessor)
                    }
                })
            {
                return None;
            }
        }
        Some(ReentryTail { nodes })
    }

    /// Prove that a linear block immediately before the re-entry tail is the
    /// unique adapter for an explicit body-side break.  Such a block is not
    /// part of the loop's FORGLOOP body region, but it is still semantically
    /// owned by the loop and must be allowed as a predecessor of its join.
    fn is_body_exit_adapter(&self, info: &LoopInfo, node: NodeIndex, target: NodeIndex) -> bool {
        if info.nodes.contains(&node) || node == info.normal_exit {
            return false;
        }
        let Some(block) = self.function.block(node) else {
            return false;
        };
        if block.is_empty()
            || block.iter().any(|statement| {
                !is_linear_statement(statement)
                    || matches!(statement, Statement::Assign(assign) if assign.prefix)
            })
        {
            return false;
        }
        let edges = self.function.edges(node).collect_vec();
        if edges.len() != 1
            || edges[0].target() != target
            || edges[0].weight().branch_type != BranchType::Unconditional
            || !edges[0].weight().arguments.is_empty()
        {
            return false;
        }
        let predecessors = self
            .function
            .predecessor_blocks(node)
            .filter(|predecessor| self.analysis.reachable.contains(predecessor))
            .collect_vec();
        !predecessors.is_empty()
            && predecessors
                .iter()
                .all(|predecessor| info.nodes.contains(predecessor))
    }

    /// Build a previously proven re-entry tail.  Branch rewrites must agree
    /// exactly; a path-sensitive export would need a richer result than this
    /// wrapper can carry and remains unsupported.
    fn build_reentry_tail(
        &mut self,
        current: NodeIndex,
        init: NodeIndex,
        allowed: &FxHashSet<NodeIndex>,
        stack: &mut FxHashSet<NodeIndex>,
    ) -> Option<ReentryTailResult> {
        if current == init {
            return Some(ReentryTailResult {
                block: Block::default(),
                reenters: true,
                terminates: false,
            });
        }
        if !allowed.contains(&current) || !stack.insert(current) || !self.visited.insert(current) {
            return None;
        }
        let block = self.function.block(current)?;
        let successors = self.function.successor_blocks(current).collect_vec();
        let edges = self.function.edges(current).collect_vec();
        match successors.as_slice() {
            [] => {
                if !matches!(block.last(), Some(Statement::Return(_)))
                    || block
                        .iter()
                        .take(block.len().saturating_sub(1))
                        .any(|statement| !is_linear_statement(statement))
                {
                    return None;
                }
                Some(ReentryTailResult {
                    block: block
                        .iter()
                        .cloned()
                        .map(|statement| self.rewrite_statement(statement))
                        .collect_vec()
                        .into(),
                    reenters: false,
                    terminates: true,
                })
            }
            [target] => {
                if edges.len() != 1
                    || edges[0].target() != *target
                    || edges[0].weight().branch_type != BranchType::Unconditional
                    || !edges[0].weight().arguments.is_empty()
                {
                    return None;
                }
                let mut result = self.build_reentry_tail(*target, init, allowed, stack)?;
                let mut output: Block = block
                    .iter()
                    .cloned()
                    .map(|statement| self.rewrite_statement(statement))
                    .collect_vec()
                    .into();
                output.extend_block(result.block);
                result.block = output;
                Some(result)
            }
            [_, _] => {
                let if_statement = block.last()?.as_if()?.clone();
                if !if_statement.then_block.lock().is_empty()
                    || !if_statement.else_block.lock().is_empty()
                {
                    return None;
                }
                let (then_edge, else_edge) = self.function.conditional_edges(current)?;
                if then_edge.weight().branch_type != BranchType::Then
                    || else_edge.weight().branch_type != BranchType::Else
                    || !then_edge.weight().arguments.is_empty()
                    || !else_edge.weight().arguments.is_empty()
                {
                    return None;
                }
                let base_rewrite = self.rewrite.clone();
                let then_result =
                    self.build_reentry_tail(then_edge.target(), init, allowed, stack)?;
                let then_rewrite = self.rewrite.clone();
                self.rewrite = base_rewrite.clone();
                let else_result =
                    self.build_reentry_tail(else_edge.target(), init, allowed, stack)?;
                let else_rewrite = self.rewrite.clone();
                if then_rewrite != else_rewrite {
                    return None;
                }
                let mut output: Block = block
                    .iter()
                    .take(block.len().saturating_sub(1))
                    .cloned()
                    .map(|statement| self.rewrite_statement(statement))
                    .collect_vec()
                    .into();
                let mut condition = self.rewrite_rvalue(if_statement.condition.clone());
                let mut then_block = then_result.block;
                let mut else_block = else_result.block;
                simplify_conditional(&mut condition, &mut then_block, &mut else_block);
                output.push(If::new(condition, then_block, else_block).from_branch(if_statement.node_origin.clone()).into());
                Some(ReentryTailResult {
                    block: output,
                    reenters: then_result.reenters || else_result.reenters,
                    terminates: then_result.terminates || else_result.terminates,
                })
            }
            _ => None,
        }
    }

    /// Move the exhaustion-only boolean write that the compiler places after
    /// a generic-for before the loop itself when lowering a re-entry wrapper.
    ///
    /// A FORGLOOP body can break directly to the shared join, bypassing the
    /// normal-exhaustion adapter.  Emitting that adapter's `flag = true`
    /// unconditionally after the source-level `for` would therefore erase a
    /// body-side `flag = false` and make the tail take the wrong branch.  The
    /// write is safe to move only for the narrow sentinel shape below: one
    /// trailing `local = true`, the tail's first condition reads that exact
    /// local, no pre-loop/body code reads or captures it, and body writes are
    /// exclusively `local = false`.  Any other adapter remains fail-closed.
    fn move_reentry_reset_before_for(&self, generic: &mut Block, tail: &Block) -> Option<()> {
        fn block_reads_or_captures(block: &Block, local: &RcLocal) -> bool {
            block.iter().any(|statement| {
                statement
                    .any_local_read(&mut |read| read == local)
                    || statement_captures_any(statement, std::slice::from_ref(local))
                    || match statement {
                        Statement::If(node) => {
                            block_reads_or_captures(&node.then_block.lock(), local)
                                || block_reads_or_captures(&node.else_block.lock(), local)
                        }
                        Statement::While(node) => {
                            block_reads_or_captures(&node.block.lock(), local)
                        }
                        Statement::Repeat(node) => {
                            block_reads_or_captures(&node.block.lock(), local)
                        }
                        Statement::NumericFor(node) => {
                            block_reads_or_captures(&node.block.lock(), local)
                        }
                        Statement::GenericFor(node) => {
                            block_reads_or_captures(&node.block.lock(), local)
                        }
                        _ => false,
                    }
            })
        }

        fn is_bool_assignment(statement: &Statement, local: &RcLocal, value: bool) -> bool {
            matches!(
                statement,
                Statement::Assign(assign)
                    if assign.left.len() == 1
                        && assign.right.len() == 1
                        && !assign.prefix
                        && !assign.parallel
                        && assign.left[0].as_local() == Some(local)
                        && matches!(assign.right[0], RValue::Literal(Literal::Boolean(v)) if v == value)
            )
        }

        fn block_has_bad_writes(block: &Block, local: &RcLocal) -> bool {
            block.iter().any(|statement| {
                (statement
                    .any_local_write(&mut |written| written == local)
                    && !is_bool_assignment(statement, local, false))
                    || match statement {
                        Statement::If(node) => {
                            block_has_bad_writes(&node.then_block.lock(), local)
                                || block_has_bad_writes(&node.else_block.lock(), local)
                        }
                        Statement::While(node) => block_has_bad_writes(&node.block.lock(), local),
                        Statement::Repeat(node) => block_has_bad_writes(&node.block.lock(), local),
                        Statement::NumericFor(node) => {
                            block_has_bad_writes(&node.block.lock(), local)
                        }
                        Statement::GenericFor(node) => {
                            block_has_bad_writes(&node.block.lock(), local)
                        }
                        _ => false,
                    }
            })
        }

        fn block_writes_local(block: &Block, local: &RcLocal) -> bool {
            block.iter().any(|statement| {
                statement
                    .any_local_write(&mut |written| written == local)
                    || match statement {
                        Statement::If(node) => {
                            block_writes_local(&node.then_block.lock(), local)
                                || block_writes_local(&node.else_block.lock(), local)
                        }
                        Statement::While(node) => block_writes_local(&node.block.lock(), local),
                        Statement::Repeat(node) => block_writes_local(&node.block.lock(), local),
                        Statement::NumericFor(node) => {
                            block_writes_local(&node.block.lock(), local)
                        }
                        Statement::GenericFor(node) => {
                            block_writes_local(&node.block.lock(), local)
                        }
                        _ => false,
                    }
            })
        }

        fn block_has_unanchored_false_write(
            block: &Block,
            local: &RcLocal,
            allowed_intervening: Option<&RcLocal>,
        ) -> bool {
            block.0.iter().enumerate().any(|(index, statement)| {
                let false_write = is_bool_assignment(statement, local, false);
                let anchored = false_write && {
                    let mut suffix = block.0.get(index + 1..).unwrap_or_default().iter();
                    loop {
                        let Some(next) = suffix.find(|next| !is_ignorable(next)) else {
                            break false;
                        };
                        if matches!(next, Statement::Break(_)) {
                            break true;
                        }
                        if allowed_intervening
                            .is_some_and(|allowed| is_bool_assignment(next, allowed, false))
                        {
                            continue;
                        }
                        break false;
                    }
                };
                (false_write && !anchored)
                    || match statement {
                        Statement::If(node) => {
                            block_has_unanchored_false_write(
                                &node.then_block.lock(),
                                local,
                                allowed_intervening,
                            ) || block_has_unanchored_false_write(
                                &node.else_block.lock(),
                                local,
                                allowed_intervening,
                            )
                        }
                        Statement::While(node) => block_writes_local(&node.block.lock(), local),
                        Statement::Repeat(node) => block_writes_local(&node.block.lock(), local),
                        Statement::NumericFor(node) => {
                            block_writes_local(&node.block.lock(), local)
                        }
                        Statement::GenericFor(node) => {
                            block_writes_local(&node.block.lock(), local)
                        }
                        _ => false,
                    }
            })
        }

        /// Remove the compiler's private exhaustion sentinel write when it is
        /// immediately before a break.  In the re-entry shape the source
        /// value write (`result = false`) is followed by this private write
        /// (`exhausted = false`) and only then by `break`; accepting the
        /// sentinel as part of the proof lets us move the real result reset
        /// before the `for` without changing the break path.
        fn remove_guard_false_before_break(block: &mut Block, guard: &RcLocal) -> usize {
            let mut removed = 0;
            let mut index = 0;
            while index < block.0.len() {
                match &mut block.0[index] {
                    Statement::If(node) => {
                        removed += remove_guard_false_before_break(
                            &mut node.then_block.lock(),
                            guard,
                        );
                        removed += remove_guard_false_before_break(
                            &mut node.else_block.lock(),
                            guard,
                        );
                        index += 1;
                    }
                    statement if is_bool_assignment(statement, guard, false) => {
                        let anchored = block
                            .0
                            .get(index + 1..)
                            .unwrap_or_default()
                            .iter()
                            .find(|next| !is_ignorable(next))
                            .is_some_and(|next| matches!(next, Statement::Break(_)));
                        if anchored {
                            block.0.remove(index);
                            removed += 1;
                        } else {
                            index += 1;
                        }
                    }
                    _ => index += 1,
                }
            }
            removed
        }

        fn count_bool_assignments(block: &Block, local: &RcLocal, value: bool) -> usize {
            block.iter().fold(0, |count, statement| {
                count
                    + usize::from(is_bool_assignment(statement, local, value))
                    + match statement {
                        Statement::If(node) => {
                            count_bool_assignments(&node.then_block.lock(), local, value)
                                + count_bool_assignments(&node.else_block.lock(), local, value)
                        }
                        // A private exhaustion sentinel captured by a nested
                        // loop is not owned by this generic-for; reject such
                        // a shape instead of moving its write across scope.
                        Statement::While(node) => {
                            count_bool_assignments(&node.block.lock(), local, value)
                        }
                        Statement::Repeat(node) => {
                            count_bool_assignments(&node.block.lock(), local, value)
                        }
                        Statement::NumericFor(node) => {
                            count_bool_assignments(&node.block.lock(), local, value)
                        }
                        Statement::GenericFor(node) => {
                            count_bool_assignments(&node.block.lock(), local, value)
                        }
                        _ => 0,
                    }
            })
        }

        fn count_local_writes(block: &Block, local: &RcLocal) -> usize {
            block.iter().fold(0, |count, statement| {
                count
                    + usize::from(
                        statement
                            .any_local_write(&mut |written| written == local),
                    )
                    + match statement {
                        Statement::If(node) => {
                            count_local_writes(&node.then_block.lock(), local)
                                + count_local_writes(&node.else_block.lock(), local)
                        }
                        Statement::While(node) => count_local_writes(&node.block.lock(), local),
                        Statement::Repeat(node) => count_local_writes(&node.block.lock(), local),
                        Statement::NumericFor(node) => {
                            count_local_writes(&node.block.lock(), local)
                        }
                        Statement::GenericFor(node) => {
                            count_local_writes(&node.block.lock(), local)
                        }
                        _ => 0,
                    }
            })
        }

        let mut for_index = generic
            .0
            .iter()
            .position(|statement| matches!(statement, Statement::GenericFor(_)))?;
        // Most wrappers have no exhaustion adapter to reposition.  Their
        // proven tail already follows the loop on every exit path.
        if generic.0.len() == for_index + 1 {
            return Some(());
        }
        // The generic builder protects normal-exhaustion adapters with its
        // own `exhausted` flag.  A re-entry sentinel is the one narrow case
        // where that adapter is intentionally moved before the loop; unwrap
        // the guard after proving it contains exactly the sentinel write.
        // CutsceneUtil has one extra compiler write to that private flag on
        // the body-side break (`result=false; exhausted=false; break`).  Keep
        // the distinction between the semantic result local and that private
        // guard so only the proven sentinel writes are removed below.
        let mut wrapped_guard: Option<RcLocal> = None;
        if generic.0.len() == for_index + 2 {
            let guarded_reset = match generic.0.get(for_index + 1) {
                Some(Statement::If(node))
                    if node.else_block.lock().is_empty()
                        && node.then_block.lock().len() == 1
                        && matches!(node.condition, RValue::Local(_)) =>
                {
                    let then_block = node.then_block.lock();
                    then_block.0.first().cloned().and_then(|statement| {
                        let guard = match &node.condition {
                            RValue::Local(local) => local,
                            _ => unreachable!(),
                        };
                        if is_bool_assignment(&statement, guard, true) {
                            None
                        } else if matches!(statement, Statement::Assign(_)) {
                            // A guarded result reset is valid only when the
                            // branch consists of one literal-true local
                            // assignment.  Return it below after recording
                            // the separate exhausted flag.
                            let valid = matches!(
                                &statement,
                                Statement::Assign(assign)
                                    if assign.left.len() == 1
                                        && assign.right.len() == 1
                                        && !assign.prefix
                                        && !assign.parallel
                                        && assign.left[0].as_local().is_some()
                                        && matches!(assign.right[0], RValue::Literal(Literal::Boolean(true)))
                            );
                            if valid {
                                if let Statement::Assign(assign) = &statement {
                                    if assign.left[0].as_local() != Some(guard) {
                                        wrapped_guard = Some(guard.clone());
                                    }
                                }
                                Some(statement)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    })
                }
                _ => None,
            };
            if let Some(reset) = guarded_reset {
                generic.0.pop();
                generic.0.push(reset);
            }
        }
        // The adapter must consist of exactly one sentinel write.  Moving a
        // call or any additional assignment would change observable order on
        // body-side breaks.
        if generic.0.len() != for_index + 2 {
            return None;
        }
        let reset = generic.0.get(for_index + 1)?.clone();
        let Statement::Assign(assign) = &reset else {
            return None;
        };
        if assign.left.len() != 1
            || assign.right.len() != 1
            || assign.prefix
            || assign.parallel
            || assign.left[0].as_local().is_none()
            || !matches!(assign.right[0], RValue::Literal(Literal::Boolean(true)))
        {
            return None;
        }
        let local = assign.left[0].as_local()?.clone();
        let tail_local = match tail.0.first()? {
            Statement::If(node) => match &node.condition {
                RValue::Local(condition_local) => condition_local,
                _ => return None,
            },
            _ => return None,
        };
        if *tail_local != local {
            return None;
        }
        let prefix = Block::from(generic.0[..for_index].to_vec());
        if block_reads_or_captures(&prefix, &local)
            || block_writes_local(&prefix, &local)
            || block_writes_local(tail, &local)
            || statement_captures_any(&reset, std::slice::from_ref(&local))
        {
            return None;
        }
        if let Some(guard) = wrapped_guard.clone() {
            // The private guard must be initialized exactly once before the
            // loop and must never be read/captured by the iterator or body.
            // Its only body write is the false assignment immediately before
            // this loop's break; otherwise moving it would alter a visible
            // cell or a nested-loop protocol.
            let guard_shape_valid = {
                let Statement::GenericFor(for_loop) = &generic.0[for_index] else {
                    return None;
                };
                count_local_writes(&prefix, &guard) == 1
                    && count_bool_assignments(&prefix, &guard, true) == 1
                    && count_bool_assignments(&prefix, &guard, false) == 0
                    && !block_reads_or_captures(&prefix, &guard)
                    && !for_loop
                        .right
                        .iter()
                        .any(|value| value.any_local_read(&mut |read| read == &guard))
                    && !for_loop
                        .right
                        .iter()
                        .any(|value| rvalue_captures_any(value, std::slice::from_ref(&guard)))
                    && !block_reads_or_captures(&for_loop.block.lock(), &guard)
                    && count_bool_assignments(&for_loop.block.lock(), &guard, false) == 1
                    && count_bool_assignments(&for_loop.block.lock(), &guard, true) == 0
                    && !block_has_bad_writes(&for_loop.block.lock(), &guard)
                    && !block_has_unanchored_false_write(&for_loop.block.lock(), &guard, None)
            };
            if !guard_shape_valid {
                return None;
            }
            // Drop the guard's pre-loop initialization and body-side write;
            // both are compiler protocol, not source-visible state.  The
            // suffix guarded reset was already normalized to `local=true`.
            let init_index = generic
                .0
                .iter()
                .position(|statement| is_bool_assignment(statement, &guard, true))?;
            generic.0.remove(init_index);
            for_index -= usize::from(init_index < for_index);
            let Statement::GenericFor(for_loop) = &mut generic.0[for_index] else {
                return None;
            };
            if remove_guard_false_before_break(&mut for_loop.block.lock(), &guard) != 1 {
                return None;
            }
            // `for_loop` was only borrowed to strip the guard.  Continue with
            // the existing semantic-result checks below using the adjusted
            // index and block.
        }
        // The iterator RHS and body must not observe the reset value.  The
        // body may only clear it to false on a break path.
        let Statement::GenericFor(for_loop) = &generic.0[for_index] else {
            return None;
        };
        if for_loop
            .right
            .iter()
            .any(|value| value.any_local_read(&mut |read| read == &local))
            || for_loop
                .right
                .iter()
                .any(|value| rvalue_captures_any(value, std::slice::from_ref(&local)))
            || block_reads_or_captures(&for_loop.block.lock(), &local)
            || block_has_bad_writes(&for_loop.block.lock(), &local)
            || block_has_unanchored_false_write(
                &for_loop.block.lock(),
                &local,
                wrapped_guard.as_ref(),
            )
        {
            return None;
        }
        let reset = generic.0.remove(for_index + 1);
        generic.0.insert(for_index, reset);
        Some(())
    }

    fn build_reentry_loop(&mut self, info: &LoopInfo, tail: ReentryTail) -> Option<PathResult> {
        let generic = match self.build_loop_inner_with_reentry(info, false, None) {
            Some(generic) => generic,
            None => return None,
        };
        if generic.next != Some(info.join) {
            return None;
        }
        let mut stack = FxHashSet::default();
        let tail_result =
            match self.build_reentry_tail(info.join, info.init, &tail.nodes, &mut stack) {
                Some(result) => result,
                None => return None,
            };
        if !tail_result.reenters {
            return None;
        }
        let mut generic = generic.block;
        // Numeric lowering already requires an empty exhaustion adapter and
        // ends in its source loop.  Only generic sentinel adapters move.
        if info.numeric.is_none()
            && self
                .move_reentry_reset_before_for(&mut generic, &tail_result.block)
                .is_none()
        {
            return None;
        }
        let mut body = generic;
        body.extend_block(tail_result.block);
        Some(PathResult {
            block: Block::from(vec![
                ast::While::new(RValue::Literal(Literal::Boolean(true)), body).into(),
            ]),
            next: None,
        })
    }

    fn build_loop_inner(&mut self, info: &LoopInfo) -> Option<PathResult> {
        self.build_loop_inner_with_reentry(info, true, None)
    }

    fn build_loop_inner_with_reentry(
        &mut self,
        info: &LoopInfo,
        allow_reentry: bool,
        outer: Option<&LoopContext<'_>>,
    ) -> Option<PathResult> {
        if allow_reentry {
            let tail = self.reentry_tail(info);
            if let Some(tail) = tail {
                let result = self.build_reentry_loop(info, tail);
                if result.is_none() {
                    self.trace_unsupported("reentry-loop", info.init, Some(info.join));
                }
                return result;
            }
        }
        if info.while_condition.is_some() {
            return self.build_while_loop(info, outer);
        }
        let defer_init = self.defer && allow_reentry && outer.is_none()
            && self.open_loops == 1 && self.rewrite.is_empty();
        if info.numeric.is_some() {
            return self.build_numeric_loop(info, outer, defer_init);
        }
        if !self.visited.insert(info.init) {
            return None;
        }
        let init_block = self.function.block(info.init)?;
        if block_has_rewritten_closure(init_block, &self.rewrite) {
            return None;
        }
        let init_index = init_block
            .iter()
            .position(|statement| statement.as_generic_for_init().is_some())?;
        let init_edge = self.function.edges(info.init).exactly_one().ok()?;
        if init_edge.target() != info.header
            || !matches!(
                init_edge.weight().branch_type,
                cfg::block::BranchType::Unconditional
            )
        {
            return None;
        }
        // The two FORGLOOP exits are consumed by the source-level `for`
        // node itself.  Their edge-local phi copies would have to be placed
        // before either the body entry or the exhaustion adapter; emitting
        // them in the surrounding path would be too late.  Reject this shape
        // until those two protocol ports have explicit transfer slots.
        if self
            .function
            .edges(info.header)
            .any(|edge| !edge.weight().arguments.is_empty())
        {
            return None;
        }
        // Optimized Luau may leave a small, pure setup suffix in the same
        // FORGPREP block after the marker (for example `local seen = {}`).
        // The source `for` evaluates its iterator expression before this
        // suffix in the bytecode, so moving the suffix before the emitted
        // `for` is only legal when it is total/pure and independent of the
        // iterator RHS. Calls, metamethod-sensitive expressions, dynamic
        // table keys, and data dependencies remain fail-closed.
        let init_suffix = || init_block[init_index + 1..].iter().filter(|statement| !is_ignorable(statement));
        // A suffix is emitted before the source-level `for`, so accept it only
        // after the explicit purity/dependency/cell checks below prove that
        // this tuple-staging commute cannot change an observable event.  The
        // checks reject calls, reads, protocol/result aliases, protected or
        // captured writes, and every non-local assignment.
        if init_suffix()
            .any(|statement| !is_reorderable_for_init_suffix(statement))
        {
            return self.reject_unsafe(UnsafeStructureReason::ForInitSuffixOrder);
        }
        if init_block
            .iter()
            .take(init_index)
            .any(|statement| !is_linear_statement(statement))
        {
            return None;
        }
        let mut output = self.loop_prefix(info, init_block, init_index, defer_init, 1);
        if init_suffix().next().is_some() {
            let right_reads = info
                .right
                .iter()
                .flat_map(|value| value.values_read())
                .cloned()
                .collect::<FxHashSet<_>>();
            let right_captures = info
                .right
                .iter()
                .fold(FxHashSet::default(), |mut captures, value| {
                    // Only reference captures retain a mutable cell identity.
                    // `Upvalue::Copy` snapshots the value at closure construction,
                    // so rebinding that local in the init suffix cannot be
                    // observed through the iterator RHS.
                    collect_rvalue_ref_captures(value, &mut captures);
                    captures
                });
            let pre_init_captures = self
                .analysis
                .ref_captured_locals_before_init(self.function, info.init);
            // A total/pure suffix expression may read an ordinary local when the
            // iterator RHS cannot observe or mutate that local.  The previous
            // read-free restriction rejected common optimizer output such as
            // `local count = flag and 2 or 1`, even though the value-flow proof
            // below establishes that `flag` is independent of the iterator tuple.
            // Captured locals remain fail-closed because an indirect callable RHS
            // has no effect summary precise enough to prove their stability.
            if init_suffix().any(|statement| {
                statement
                    .any_local_read(&mut |read| pre_init_captures.contains(read) || right_captures.contains(read))
            }) {
                return None;
            }
            if init_suffix().any(|statement| {
                statement.any_local_write(&mut |written| {
                    right_reads.contains(written) || self.protected_locals.contains(written)
                })
            }) {
                return None;
            }
            if init_suffix().any(|statement| {
                statement
                    .any_local_write(&mut |written| right_captures.contains(written))
            }) {
                // A closure in the iterator RHS may observe this cell while the
                // iterator is prepared.  Moving the suffix write before that call
                // would change the captured value.  Captures that occur only in
                // the loop body are safe: the suffix already executes before the
                // first FORGLOOP iteration, so moving it before the source-level
                // `for` preserves the value seen when those closures are created.
                return self.reject_unsafe(UnsafeStructureReason::CapturedCellReorder);
            }
            // The RHS can call through an existing local closure.  Since this
            // structurer cannot summarize indirect callable effects precisely,
            // keep any write to a closure-captured cell established before this
            // preparation fail-closed.  Closures created only in the loop body or
            // after it cannot observe the iterator call and are safe to ignore.
            if init_suffix().any(|statement| {
                statement
                    .any_local_write(&mut |written| pre_init_captures.contains(written))
            }) {
                return self.reject_unsafe(UnsafeStructureReason::CapturedCellReorder);
            }
            output.extend(
                init_suffix()
                    .cloned()
                    .map(|statement| self.rewrite_statement(statement)),
            );
        }
        let mut exports = self.exports_for(info);
        let (adapters, exhaustion_region) = match self.normal_adapter_nodes(info, &info.res_locals, &exports) {
            Some(adapters) => (adapters, false),
            None if self.may_build_exhaustion_region(info, &info.res_locals) => (Vec::new(), true),
            None => {
                self.trace_unsupported(
                    "generic-exhaustion-adapter",
                    info.normal_exit,
                    Some(info.join),
                );
                return None;
            }
        };
        let loop_owned_cells = self.captured_result_is_loop_owned(info, &exports);
        if self.has_ref_captured_result(info) && !loop_owned_cells {
            return self.reject_unsafe(UnsafeStructureReason::CapturedLoopResultRef);
        }
        // Keep a source-visible outer cell when it is a parameter, is used by
        // later closures, or receives writes on a bypass/continuation path.
        // The VM result is emitted as a private for-binding; explicit exit
        // copies publish it to the original cell. This avoids rewriting any
        // closure body or making sibling paths share a branch-local export.
        // An exhaustion region stores the original binding too.
        let preserve_export_bindings = exhaustion_region
            || self.has_unsafe_export_write(info, &exports, &adapters)
            || self.has_unsafe_captured_result_escape(info)
            || exports
                .iter()
                .any(|(local, _)| self.protected_locals.contains(local));
        let mut iteration_bindings = FxHashMap::default();
        if preserve_export_bindings {
            for (local, private) in &exports {
                if info.nodes.iter().any(|node| {
                    self.function.block(*node).is_some_and(|block| {
                        block.iter().any(|statement| {
                            statement_captures_any(statement, std::slice::from_ref(local))
                        })
                    }) || self.function.edges(*node).any(|edge| {
                        edge.weight().arguments.iter().any(|(_, value)| {
                            rvalue_captures_any(value, std::slice::from_ref(local))
                        })
                    })
                }) {
                    return None;
                }
                iteration_bindings.insert(local.clone(), private.clone());
            }
        }
        let failed_obligation = [
            (
                !preserve_export_bindings
                    && self.has_unsafe_export_write(info, &exports, &adapters),
                "generic-export-write",
            ),
            (
                exports
                    .iter()
                    .any(|(local, _)| self.rewrite.contains_key(local)),
                "generic-export-reuse",
            ),
            (
                self.has_unsafe_captured_result_write(info),
                "generic-captured-result-write",
            ),
            (
                !preserve_export_bindings && self.has_unsafe_captured_result_escape(info),
                "generic-captured-result-escape",
            ),
        ]
        .into_iter()
        .find_map(|(failed, reason)| failed.then_some(reason));
        if let Some(reason) = failed_obligation {
            self.trace_unsupported(reason, info.header, Some(info.join));
            return None;
        }
        if preserve_export_bindings {
            for (local, export) in &mut exports {
                *export = local.clone();
            }
        }
        for (_, export) in exports.iter().filter(|_| !preserve_export_bindings) {
            output.push(
                Assign::new(vec![LValue::Local(export.clone())], vec![RValue::Literal(
                    Literal::Nil,
                )])
                .into(),
            );
        }
        if !self.visited.insert(info.header) {
            return None;
        }
        let header = self.function.block(info.header)?;
        if header
            .iter()
            .take(header.len().saturating_sub(1))
            .any(|statement| !is_ignorable(statement))
        {
            return None;
        }
        let next = header.last()?.as_generic_for_next()?;
        let init_locals = init_block
            .get(init_index)?
            .as_generic_for_init()?
            .0
            .left
            .iter()
            .map(LValue::as_local)
            .collect::<Option<Vec<_>>>()?;
        if next.res_locals.len() != info.res_locals.len()
            || init_locals.len() != 3
            || next.generator != RValue::Local(init_locals[0].clone())
            || next.state != RValue::Local(init_locals[1].clone())
            || next.control != init_locals[2].clone()
        {
            return None;
        }
        let protocol_locals = [
            init_locals[0].clone(),
            init_locals[1].clone(),
            init_locals[2].clone(),
        ];
        // Edge-local SSA transfers are ordinary source assignments only when
        // their values are visible to the source-level construct.  A
        // FORGLOOP updates the hidden control register as part of the VM
        // iterator protocol; materialising an edge argument that reads or
        // writes any protocol local would turn that hidden update into a
        // visible assignment (or feed a stale visible value back into the
        // next iterator call).  In particular, a body -> header backedge can
        // carry a phi copy into `control`; there is no source `for` transfer
        // slot at that point, so reject the candidate until the protocol edge
        // effects are modelled explicitly.
        let edge_touches_protocol = |edge: &BlockEdge| {
            edge.arguments.iter().any(|(destination, value)| {
                protocol_locals
                    .iter()
                    .any(|protocol| protocol == destination)
                    || value
                        .any_local_read(&mut |read| protocol_locals.iter().any(|protocol| protocol == read))
                    || rvalue_captures_any(value, &protocol_locals)
            })
        };
        // The init marker evaluates the iterator RHS in its block.  An
        // init -> header phi copy executes only after that evaluation, but a
        // source-shaped `for` has no pre-loop transfer slot: emitting it in
        // the surrounding path would run it before the RHS, while emitting it
        // in the body would run it once per iteration.  Reject every such
        // transfer until tuple staging gives it an exact placement.
        if !init_edge.weight().arguments.is_empty() {
            return self.reject_unsafe(UnsafeStructureReason::ForInitEdgeTransferOrder);
        }
        if self.analysis.proof_nodes(self.function, protocol_locals.iter().map(RcLocal::stable_id),
            PROOF_READ | PROOF_WRITE | PROOF_CAPTURE).iter().any(|node| {
            self.function
                .edges(*node)
                .any(|edge| edge_touches_protocol(edge.weight()))
        }) {
            return self.reject_unsafe(UnsafeStructureReason::ForProtocolEdgeTransfer);
        }
        if init_suffix().any(|statement| {
            statement
                .values_read()
                .into_iter()
                .chain(statement.values_written())
                .any(|local| {
                    protocol_locals.iter().any(|protocol| protocol == local)
                        || info.res_locals.iter().any(|result| result == local)
                })
                || statement_captures_any(statement, &protocol_locals)
        }) {
            return None;
        }
        // Export rewrites are intentionally persistent after a loop so later
        // straight-line code observes the live-out binding.  A subsequent
        // loop must nevertheless never reuse one of those SSA identities:
        // doing so would rewrite its own iterator/result references to the
        // previous loop's export and silently merge two distinct lexical
        // cells (especially visible through a closure in the second body).
        if protocol_locals
            .iter()
            .chain(info.res_locals.iter())
            .any(|local| self.rewrite.contains_key(local))
        {
            return None;
        }
        // Function parameters and existing upvalue cells must retain their
        // scope. A source `for` introduces fresh loop
        // bindings for its result tuple and hides the VM protocol locals;
        // accepting an SSA register that aliases one of those protected
        // cells would turn a parameter/upvalue mutation into a shadowed local
        // and change what callers or closures observe after the loop.
        if protocol_locals
            .iter()
            .chain(info.res_locals.iter())
            .any(|local| {
                self.protected_locals.contains(local)
                    && !(iteration_bindings.contains_key(local)
                        && (self.function.parameters.contains(local)
                            || self.function.local_capture_bindings.contains(local)))
                    && !(info.res_locals.contains(local)
                        && loop_owned_cells
                        && info.origin.is_some_and(|origin| {
                            self.function
                                .iteration_capture_proofs
                                .get(local)
                                .is_some_and(|proofs| proofs.contains(&origin.id()))
                        }))
            })
        {
            self.trace_unsupported("generic-protected-binding", info.header, Some(info.join));
            return None;
        }
        // Result registers are distinct VM slots from the iterator protocol
        // tuple.  If malformed SSA/local rewriting aliases one of them, a
        // source `for` would introduce a child-scoped binding that shadows a
        // live generator/state/control value; rejecting the candidate is the
        // only semantics-preserving choice.
        if next.res_locals.iter().any(|lvalue| {
            lvalue
                .as_local()
                .is_none_or(|result| protocol_locals.iter().any(|protocol| protocol == result))
        }) || info.res_locals.iter().enumerate().any(|(index, result)| {
            info.res_locals
                .iter()
                .skip(index + 1)
                .any(|other| other == result)
        }) {
            return None;
        }
        // `GenericFor` intentionally hides the VM iterator protocol.  The
        // FORGLOOP instruction nevertheless updates its hidden control
        // register on every iteration, so a read/capture of generator/state/
        // control anywhere outside the two marker statements cannot be
        // represented by ordinary source syntax without changing its value.
        // Reject the whole shape instead of silently emitting a stale local.
        let touches_protocol = |statement: &Statement| {
            statement
                .values_read()
                .into_iter()
                .chain(statement.values_written())
                .any(|local| protocol_locals.iter().any(|protocol| protocol == local))
                || statement_captures_any(statement, &protocol_locals)
        };
        let inside = |node: NodeIndex| node == info.header || node == info.init;
        if self.analysis.proof_nodes(self.function, protocol_locals.iter().map(RcLocal::stable_id),
            PROOF_READ | PROOF_WRITE).iter().any(|node| {
            !inside(*node) && self.function.block(*node).is_some_and(|block| block.iter().any(touches_protocol))
        }) || self.analysis.captured_in(self.function, &protocol_locals, false, |node| !inside(node)) {
            return None;
        }
        if init_block.iter().take(init_index).any(touches_protocol)
            || init_block
                .iter()
                .any(|statement| statement_captures_any(statement, &protocol_locals))
            || init_block
                .iter()
                .find_map(|statement| statement.as_generic_for_init())
                .is_some_and(|init| {
                    init.any_local_read(&mut |local| protocol_locals.iter().any(|protocol| protocol == local))
                })
        {
            return None;
        }
        if info.nodes.iter().any(|node| {
            *node != info.header
                && self.function.block(*node).is_some_and(|block| {
                    block.iter().any(|statement| {
                        statement.any_local_write(&mut |written| {
                            protocol_locals.iter().any(|protocol| written == protocol)
                        })
                    })
                })
        }) {
            return None;
        }
        // A result register must not be captured by a closure before loop
        // entry: a post-loop rewrite would then change which cell that closure
        // observes.  Ordinary writes before init are allowed when the loop is
        // conditionally bypassed; the bypass arm copies that incoming value to
        // the fresh export.  Writes in the init suffix remain rejected by the
        // suffix protocol checks below.
        // Walk backwards from the init rather than relying only on dominance:
        // a closure created on one branch of a preheader need not dominate the
        // init, but it is still able to retain the old register.
        if self.has_unsafe_pre_init_result_capture(info, &adapters, init_index)
            && !(preserve_export_bindings && outer.is_some_and(|outer| self.results_start_anew(info, outer)))
        {
            return None;
        }
        // An exhaustion adapter is a post-loop CFG path.  Source-level
        // `break` exits the loop before that path, so retain a small,
        // source-readable sentinel to guard the adapter when the body has an
        // explicit break.  The flag is local to this lowered loop and is
        // never used as a dispatcher/state-machine program counter.
        let exhaustion_flag = (exhaustion_region || !adapters.is_empty()).then(RcLocal::default);
        if let Some(flag) = &exhaustion_flag {
            output.push(
                Assign::new(
                    vec![LValue::Local(flag.clone())],
                    vec![RValue::Literal(Literal::Boolean(true))],
                )
                .into(),
            );
        }
        let context = LoopContext {
            info,
            exports: &exports,
            exhaustion_flag: exhaustion_flag.clone(),
            shared_adapters: &adapters,
            results: &info.res_locals,
            adapter_entry: exhaustion_region.then_some(info.normal_exit),
            exit_dispatch: None,
        };
        // The iterator RHS is evaluated before the loop body.  Capture its
        // rewrite environment now; nested loops in the body may introduce
        // exports for locals that happen to share an SSA identity, but those
        // exports must not retroactively rewrite the outer iterator setup.
        let mut right: Vec<RValue> = info
            .right
            .iter()
            .cloned()
            .map(|value| self.rewrite_rvalue(value))
            .collect();
        // Generalized iteration (`for k, v in table do`) is lowered as a
        // three-value iterator tuple with two synthetic nil operands.  Those
        // operands are VM protocol details, not source expressions; retaining
        // them would print `in table, nil, nil`, which is legal-looking but
        // not source-like and invokes the wrong iterator protocol at runtime.
        if matches!(
            info.origin.map(|origin| origin.prep_kind),
            Some(ast::ForPrepKind::Generic)
        ) && right.len() == 3
            && right[1..]
                .iter()
                .all(|value| matches!(value, RValue::Literal(Literal::Nil)))
            && !info.origin.is_some_and(|origin| origin.explicit_nil_args)
            && !matches!(
                right.first(),
                Some(RValue::Call(_) | RValue::VarArg(_) | RValue::Select(_))
            )
        {
            right.truncate(1);
        }
        self.rewrite.extend(iteration_bindings.clone());
        let body_result = if info.body_entry == info.normal_exit {
            // The compiler's unconditional-break shape aliases the body and
            // follow targets.  Do not walk the follow block into the loop;
            // materialise the source-level break and let the outer path visit
            // that block after the loop.
            PathResult {
                block: {
                    let mut block = Block::default();
                    if let Some(flag) = &exhaustion_flag {
                        block.push(
                            Assign::new(
                                vec![LValue::Local(flag.clone())],
                                vec![RValue::Literal(Literal::Boolean(false))],
                            )
                            .into(),
                        );
                    }
                    block.push(Statement::Break(ast::Break {}).into());
                    block
                },
                next: Some(info.join),
            }
        } else {
            match self.build_path(info.body_entry, Some(info.header), Some(&context)) {
                Some(result) => result,
                None => return None,
            }
        };
        // A terminal body path (e.g. `return value`) has no successor.  It is
        // still a valid source-level loop body; the outer path resumes at the
        // exhaustion join for any remaining CFG path.
        if body_result.next != Some(info.header)
            && body_result.next != Some(info.join)
            && body_result.next.is_some()
        {
            return None;
        }
        // A direct normal-exit block is also the join when the FORGLOOP
        // exhaustion edge has no separate adapter node.  If a body-side
        // `break` can reach that same block, any result-register write there
        // is path-sensitive: the exhaustion path may need a nil/phi value,
        // while the break path must retain the value selected in the body.
        // There is no source-level slot to condition that write in this
        // direct shape, so reject it rather than emitting an unconditional
        // copy that erases the break result (the Forge/GameModifiers/
        // Disassembly nil-phi CFGs).
        let direct_normal_exit = adapters.is_empty() && info.normal_exit == info.join;
        if direct_normal_exit
            && block_has_owned_break(&body_result.block)
            && self.function.block(info.normal_exit).is_some_and(|block| {
                block.iter().any(|statement| {
                    info.res_locals.iter().any(|local| {
                        statement.any_local_write(&mut |written| {
                            written == local && !Self::is_nil_assignment(statement, local)
                        })
                    })
                })
            })
        {
            return None;
        }
        let mut body = body_result.block;
        strip_trailing_continues(&mut body);
        let iteration_locals = info
            .res_locals
            .iter()
            .map(|local| iteration_bindings.get(local).unwrap_or(local).clone())
            .collect();
        let mut generic_for = GenericFor::new(iteration_locals, right, body);
        generic_for.origin = info.origin;
        output.push(generic_for.into());
        for local in iteration_bindings.keys() {
            self.rewrite.remove(local);
        }
        if exhaustion_region {
            let region = self.build_exhaustion_region(info, outer)?;
            output.push(If::new(RValue::Local(exhaustion_flag?), region, Block::default()).into());
            return Some(PathResult { block: output, next: Some(info.join) });
        }
        // Exhaustion adapters run after the VM FORGLOOP marker and may copy a
        // live result register (for example, the lower interpolation
        // candidate) into the value consumed by the post-loop join.  Apply
        // the fresh export mapping while materialising those adapter writes;
        // otherwise the copy lands in the hidden loop binding and the
        // source-like join still observes the export's initial nil.
        let mut adapter_rewrite = self.rewrite.clone();
        for (local, export) in &exports {
            adapter_rewrite.insert(local.clone(), export.clone());
        }
        // A result is nil after exhaustion without a store when it is the
        // loop's own binding (dead after it) or a fresh export, nil until a
        // `break` writes it. An outer cell the loop only publishes to
        // (`iteration_bindings`) holds its value from before the loop, which
        // is nil only when nothing else ever stores into it.
        let implicit_nil = info
            .res_locals
            .iter()
            .filter(|local| !iteration_bindings.contains_key(*local) || self.nil_on_loop_entry(info, local, &adapters))
            .collect_vec();
        let mut adapter_output = Block::default();
        for node in adapters {
            // Preserve source-visible linear statements on an exhaustion
            // adapter (for example, clearing a sentinel used by an enclosing
            // while condition), except nil stores to results that are nil
            // there anyway (`implicit_nil`).
            if let Some(block) = self.function.block(node) {
                adapter_output.extend(
                    block
                        .iter()
                        .filter(|statement| {
                            !implicit_nil.iter().any(|local| Self::is_nil_assignment(statement, local))
                        })
                        .cloned()
                        .map(|statement| {
                            let mut statement = statement;
                            for local in statement.values_read_mut() {
                                if let Some(replacement) = adapter_rewrite.get(local) {
                                    *local = replacement.clone();
                                }
                            }
                            for local in statement.values_written_mut() {
                                if let Some(replacement) = adapter_rewrite.get(local) {
                                    *local = replacement.clone();
                                }
                            }
                            statement
                        }),
                );
            }
            // A body-side break may legally share the normal-exhaustion
            // adapter (for example, a compiler-generated `result = nil`
            // block can be the target of both the header's Else edge and a
            // nested condition).  The break path has already consumed that
            // node and emitted its statements; consuming it a second time
            // would reject a semantically valid CFG.  Any other duplicate is
            // still rejected by build_path/build_exit_adapter before this
            // point.
            self.visited.insert(node);
        }
        if !adapter_output.0.is_empty() {
            if let Some(flag) = exhaustion_flag {
                output.push(If::new(RValue::Local(flag), adapter_output, Block::default()).into());
            } else {
                output.extend_block(adapter_output);
            }
        }
        for (local, export) in exports.iter().filter(|_| !preserve_export_bindings) {
            self.rewrite.insert(local.clone(), export.clone());
        }
        Some(PathResult {
            block: output,
            next: Some(info.join),
        })
    }

    fn build_path(
        &mut self,
        start: NodeIndex,
        stop: Option<NodeIndex>,
        context: Option<&LoopContext<'_>>,
    ) -> Option<PathResult> {
        if !self.growth.enter() {
            self.trace_unsupported("region-depth-or-size", start, stop);
            return None;
        }
        let result = self.build_path_inner(start, stop, context);
        self.growth.leave();
        if result.is_none() {
            self.trace_unsupported("path", start, stop);
        }
        result
    }

    /// Keep failed proof locations visible without changing the public routing
    /// result or enabling the much larger full-CFG dump.
    fn trace_unsupported(&self, reason: &str, node: NodeIndex, stop: Option<NodeIndex>) {
        if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
            eprintln!(
                "source-like unsupported id={} shared_tail={} reason={} node={} stop={:?}",
                self.function.id,
                self.allow_shared_tail,
                reason,
                node.index(),
                stop.map(|node| node.index()),
            );
        }
    }

    fn build_path_inner(
        &mut self,
        start: NodeIndex,
        stop: Option<NodeIndex>,
        context: Option<&LoopContext<'_>>,
    ) -> Option<PathResult> {
        self.build_path_inner_with_entry(start, stop, context, false)
    }

    fn build_path_inner_with_entry(
        &mut self,
        start: NodeIndex,
        stop: Option<NodeIndex>,
        context: Option<&LoopContext<'_>>,
        mut enter_header: bool,
    ) -> Option<PathResult> {
        let mut output = Block::default();
        let mut current = start;
        loop {
            let Some(steps_left) = self.steps_left.checked_sub(1) else {
                self.trace_unsupported("step-budget", current, stop);
                return None;
            };
            self.steps_left = steps_left;
            let entering = std::mem::take(&mut enter_header);
            if !entering
                && (Some(current) == stop || context.is_some_and(|ctx| current == ctx.info.header))
            {
                return Some(PathResult {
                    block: output,
                    next: Some(current),
                });
            }
            if !entering
                && let Some(ctx) = context
                && ctx.info.header == NodeIndex::end()
                && current == ctx.info.join
            {
                output.push(Statement::Break(ast::Break {}));
                return Some(PathResult {
                    block: output,
                    next: Some(ctx.info.join),
                });
            }
            if !entering
                && let Some(ctx) = context
                && let Some((selector, targets)) = &ctx.exit_dispatch
                && let Some(&(_, code)) = targets.iter().find(|&&(t, _)| t == current)
            {
                output.push(Assign::new(
                    vec![LValue::Local(selector.clone())],
                    vec![Literal::Number(code as f64).into()],
                ).into());
                output.push(Statement::Break(ast::Break {}));
                return Some(PathResult {
                    block: output,
                    next: Some(ctx.info.join),
                });
            }
            if self.analysis.loops_by_header.contains_key(&current)
                || self.analysis.numeric_loops_by_header.contains_key(&current)
            {
                self.trace_unsupported("unowned-loop-header", current, stop);
                return None;
            }
            // A shared return can be reached by sequential loops as well as
            // sibling branches. It has no continuation or declarations to
            // claim twice, so each incoming path may emit its own return.
            if !self.visited.insert(current)
                && (self.analysis.while_loops_by_header.contains_key(&current)
                    || !is_return_block(self.function, current)
                        && !is_copyable_block(self.function, current))
            {
                self.trace_unsupported("revisited-node", current, stop);
                return None;
            }
            if let Some(mut info) = self
                .analysis
                .while_loops_by_header
                .get(&current)
                .filter(|_| {
                    !entering
                        || context.is_some_and(|ctx| {
                            ctx.info.header == NodeIndex::end() && current == ctx.info.init
                        })
                })
                .or_else(|| self.analysis.loops_by_init.get(&current))
                .or_else(|| self.analysis.numeric_loops_by_init.get(&current))
                .cloned()
            {
                if let Some(ctx) = context
                    && self.last_resort
                    && info.while_condition.is_some()
                    && info.nodes.is_subset(&ctx.info.nodes)
                    && info.join != ctx.info.header
                    && ctx.info.join != info.header
                {
                    let outside_owner = !ctx.info.nodes.contains(&info.join)
                        && info.join != ctx.info.join
                        && !ctx.exit_dispatch.as_ref().is_some_and(|(_, ts)| ts.iter().any(|&(t, _)| t == info.join));
                    let valid_stop = stop.filter(|&s| {
                        ctx.info.nodes.contains(&s)
                            && s != info.header
                            && s != ctx.info.header
                            && !info.nodes.contains(&s)
                            && s != info.join
                    });
                    if outside_owner {
                        info.join = valid_stop.unwrap_or(ctx.info.join);
                    } else if let Some(s) = valid_stop
                        && self.loop_needs_direct_dispatch(&info, Some(ctx))
                        && self.reaches_in_iteration(s, info.join, ctx.info)
                    {
                        info.join = s;
                    }
                }
                // A nested loop whose exit is the enclosing loop's own exit is
                // the source `inner loop; break`: Luau threads the jump of the
                // `break` after the inner loop, so every inner exit targets the
                // parent's exit directly. Each exit leaves the inner loop and
                // the following `break` leaves the parent.
                let breaks_enclosing = context.is_some_and(|ctx| {
                    info.join == ctx.info.join && !ctx.info.nodes.contains(&info.join)
                });
                let dispatches_enclosing = context.and_then(|ctx| {
                    ctx.exit_dispatch.as_ref().and_then(|(sel, ts)| {
                        ts.iter()
                            .find(|&&(t, _)| t == info.join)
                            .map(|&(_, code)| (sel.clone(), code, ctx.info.join))
                    })
                });
                let continues_enclosing = context.and_then(|ctx| {
                    (info.join == ctx.info.header && info.header != ctx.info.header)
                        .then_some(ctx.info.header)
                });
                if let Some(ctx) = context {
                    if !info.nodes.is_subset(&ctx.info.nodes)
                        || !(ctx.info.nodes.contains(&info.join)
                            || breaks_enclosing
                            || dispatches_enclosing.is_some()
                            || continues_enclosing.is_some())
                    {
                        self.trace_unsupported("nested-loop-outside-owner", current, stop);
                        return None;
                    }
                }
                self.visited.undo_insert(current);
                let nested = match self.build_loop(&info, context) {
                    Some(nested) => nested,
                    None => return None,
                };
                output.extend_block(nested.block);
                let Some(next) = nested.next else {
                    // A terminal structured loop (currently the proven
                    // generic-for re-entry wrapper) owns the remainder of
                    // this path.  Preserve its terminal result instead of
                    // rejecting it via `?` on `next`.
                    return Some(PathResult {
                        block: output,
                        next: None,
                    });
                };
                if let Some((selector, code, outer_join)) = dispatches_enclosing {
                    output.push(Assign::new(
                        vec![LValue::Local(selector)],
                        vec![Literal::Number(code as f64).into()],
                    ).into());
                    output.push(Statement::Break(ast::Break {}));
                    return Some(PathResult {
                        block: output,
                        next: Some(outer_join),
                    });
                }
                if let Some(outer_header) = continues_enclosing {
                    output.push(Statement::Continue(ast::Continue {}));
                    return Some(PathResult {
                        block: output,
                        next: Some(outer_header),
                    });
                }
                if let Some(ctx) = context.filter(|_| breaks_enclosing) {
                    self.push_body_break(&mut output, ctx);
                    return Some(PathResult {
                        block: output,
                        next: Some(ctx.info.join),
                    });
                }
                current = next;
                continue;
            }
            let block = self.function.block(current)?;
            if !self.growth.visit(current.index(), block) {
                self.trace_unsupported("region-copy-budget", current, stop);
                return None;
            }
            if block_has_rewritten_closure(block, &self.rewrite) {
                self.trace_unsupported("rewritten-closure", current, stop);
                return None;
            }
            if block.iter().any(|statement| {
                matches!(
                    statement,
                    Statement::GenericForInit(_) | Statement::GenericForNext(_)
                )
            }) {
                self.trace_unsupported("unowned-for-marker", current, stop);
                return None;
            }
            let successors = self.function.successor_blocks(current).collect_vec();
            match successors.as_slice() {
                [] => {
                    if block.iter().enumerate().any(|(index, statement)| {
                        !is_linear_statement(statement)
                            && !(index + 1 == block.len()
                                && matches!(statement, Statement::Return(_)))
                    }) {
                        // A structured statement here owns mutable nested
                        // blocks, but this path has no CFG branch metadata with
                        // which to rebuild those blocks.  In particular,
                        // `If::values_read/values_written` intentionally only
                        // expose the condition, so copying it would make loop
                        // export/liveness analysis unsound.  Let the existing
                        // semantics-preserving structurer handle the shape.
                        self.trace_unsupported("nonlinear-terminal", current, stop);
                        return None;
                    }
                    self.copy_statements(current, block, context, &mut output);
                    if context.is_some() && !block_ends_terminal(&output) {
                        // CFG fallthrough terminates the function. Inside a
                        // source loop it needs an explicit return, otherwise
                        // falling out of the body would start another step.
                        output.push(ast::Return::default().into());
                    }
                    return Some(PathResult {
                        block: output,
                        next: None,
                    });
                }
                [target] => {
                    let edges = self.function.edges(current).collect_vec();
                    if edges.len() != 1
                        || edges[0].target() != *target
                        || edges[0].weight().branch_type != BranchType::Unconditional
                    {
                        // A one-successor block is only a straight-line
                        // region when its edge is explicitly unconditional;
                        // accepting a malformed Then/Else edge would erase
                        // branch semantics while still looking readable.
                        self.trace_unsupported("invalid-linear-edge", current, stop);
                        return None;
                    }
                    if block
                        .iter()
                        .any(|statement| !is_linear_statement(statement))
                    {
                        // Do not pass through a pre-structured If/loop when
                        // the CFG has only one successor.  Its nested body is
                        // not represented by this edge and cannot safely be
                        // rewritten under a loop-result export map.
                        self.trace_unsupported("nonlinear-single-successor", current, stop);
                        return None;
                    }
                    self.copy_statements(current, block, context, &mut output);
                    output.extend_block(self.edge_transfer(edges[0].weight(), &self.rewrite)?);
                    if let Some(ctx) = context {
                        // A legitimate inner `break` may first land in a
                        // linear adapter block that belongs to an enclosing
                        // loop.  Ownership is proven by `build_exit_adapter`
                        // below (single successor, no unsafe statements, and
                        // the exact inner join); rejecting every node inside
                        // an ancestor would reject the Pet-shaped CFG.
                        if *target == ctx.info.header {
                            // A straight-line backedge is ordinary loop
                            // fall-through, not an explicit source-level
                            // `continue`.  Conditional transfer arms still
                            // materialize `Continue` below, where it carries
                            // real branch-control information.
                            return Some(PathResult {
                                block: output,
                                next: Some(*target),
                            });
                        }
                        if !ctx.info.nodes.contains(target)
                            && self.external_region_reaches_header(*target, ctx)
                        {
                            // Proven continuation region whose PC envelope
                            // was widened away by an optimizer-generated
                            // shared tail.  It has no path to the loop join,
                            // so it is an ordinary source-level fallthrough
                            // to the next iteration rather than a break.
                            current = *target;
                            continue;
                        }
                        if let Some((selector, targets)) = &ctx.exit_dispatch
                            && let Some(&(_, code)) = targets.iter().find(|&&(t, _)| t == *target)
                        {
                            output.push(Assign::new(
                                vec![LValue::Local(selector.clone())],
                                vec![Literal::Number(code as f64).into()],
                            ).into());
                            output.push(Statement::Break(ast::Break {}));
                            return Some(PathResult {
                                block: output,
                                next: Some(ctx.info.join),
                            });
                        }
                        if ctx.adapter_entry == Some(*target) {
                            output.push(Statement::Break(ast::Break {}));
                            return Some(PathResult {
                                block: output,
                                next: Some(ctx.info.join),
                            });
                        }
                        if !ctx.info.nodes.contains(target) {
                            if *target != ctx.info.join && is_return_block(self.function, *target) {
                                let terminal = self.build_path(*target, None, Some(ctx))?;
                                output.extend_block(terminal.block);
                                return Some(PathResult { block: output, next: None });
                            }
                            // This edge originates in the loop body, not in
                            // the FORGLOOP header. Even when it happens to
                            // target the header's normal-exhaustion adapter,
                            // that adapter is part of the body break path and
                            // must execute before the break.
                            let adapter = match self.build_exit_adapter(
                                *target,
                                ctx.info.join,
                                ctx,
                                Some(current),
                            ) {
                                Some(a) => a,
                                None => {
                                    self.trace_unsupported("exit-adapter", *target, Some(ctx.info.join));
                                    return None;
                                }
                            };
                            output.extend_block(adapter.block);
                            // A one-successor break path bypasses
                            // `build_transfer_arm_inner`, so it marks the
                            // explicit break itself.  Without the flag write
                            // the normal-exhaustion adapter is emitted
                            // unconditionally and can overwrite a
                            // body-selected result (the Lerp/GameModifiers
                            // phi shapes).
                            self.push_body_break(&mut output, ctx);
                            return Some(PathResult {
                                block: output,
                                next: Some(ctx.info.join),
                            });
                        }
                    }
                    current = *target;
                }
                [_, _] => {
                    let if_statement = if_terminator(block.last()?)?;
                    // The CFG owns the branch bodies.  A pre-populated AST
                    // body here would be discarded when we rebuild the If,
                    // so let the existing structurer handle that shape.
                    if !if_statement.then_block.lock().is_empty()
                        || !if_statement.else_block.lock().is_empty()
                    {
                        self.trace_unsupported("populated-conditional", current, stop);
                        return None;
                    }
                    // Branch order in a StableDiGraph is not semantic.  Always
                    // use the explicit Then/Else tags from the CFG edge.
                    let (then_edge, else_edge) = self.function.conditional_edges(current)?;
                    let then_target = then_edge.target();
                    let else_target = else_edge.target();
                    let prefix = &block[..block.len() - 1];
                    if prefix
                        .iter()
                        .any(|statement| !is_linear_statement(statement))
                    {
                        self.trace_unsupported("nonlinear-conditional-prefix", current, stop);
                        return None;
                    }
                    self.copy_statements(current, prefix, context, &mut output);
                    let conditional = self.build_conditional(
                        current,
                        &if_statement,
                        then_target,
                        else_target,
                        context,
                        stop,
                    )?;
                    output.extend_block(conditional.block);
                    // A conditional consumes both arms up to their common
                    // post-dominator.  Continue at that join so a normal
                    // top-level diamond can be followed by its tail, and so a
                    // nested conditional can be followed by the rest of its
                    // enclosing loop body.  The loop/header stop check at the
                    // top of this loop turns the next boundary into the
                    // appropriate `PathResult` for the caller.
                    let Some(next) = conditional.next else {
                        return Some(PathResult {
                            block: output,
                            next: None,
                        });
                    };
                    current = next;
                }
                _ => return None,
            }
        }
    }

    /// Prove that every path from an owner-external target returns to the
    /// enclosing loop header before reaching its join or a terminal.  This
    /// is deliberately a small acyclic proof: cycles are rejected unless the
    /// cycle closes at the enclosing header, and nested loop headers are
    /// handled by their own typed region before this predicate is consulted.
    fn external_region_reaches_header(&self, start: NodeIndex, context: &LoopContext<'_>) -> bool {
        fn visit(
            builder: &Builder<'_>,
            node: NodeIndex,
            context: &LoopContext<'_>,
            active: &mut FxHashSet<NodeIndex>,
            memo: &mut FxHashMap<NodeIndex, bool>,
        ) -> bool {
            if node == context.info.header {
                return true;
            }
            if node == context.info.join || !builder.analysis.reachable.contains(&node) {
                return false;
            }
            if let Some(result) = memo.get(&node) {
                return *result;
            }
            if !active.insert(node) {
                return false;
            }
            let successors = builder.function.successor_blocks(node).collect_vec();
            let result = !successors.is_empty()
                && successors
                    .iter()
                    .all(|target| visit(builder, *target, context, active, memo));
            active.remove(&node);
            memo.insert(node, result);
            result
        }

        visit(
            self,
            start,
            context,
            &mut FxHashSet::default(),
            &mut FxHashMap::default(),
        )
    }

    fn build_exit_adapter(
        &mut self,
        start: NodeIndex,
        join: NodeIndex,
        context: &LoopContext<'_>,
        source: Option<NodeIndex>,
    ) -> Option<PathResult> {
        let mut output = Block::default();
        let mut current = start;
        let mut previous = source;
        let mut path_nodes = Vec::new();
        while current != join {
            let shared = context.shared_adapters.contains(&current);
            let copyable = is_copyable_block(self.function, current);
            if context.info.nodes.contains(&current) || (self.visited.contains(&current) && !shared && !copyable) {
                return None;
            }
            let predecessors = self
                .function
                .predecessor_blocks(current)
                .filter(|predecessor| self.analysis.reachable.contains(predecessor))
                .collect_vec();
            let unique_entry = previous
                .is_some_and(|expected| predecessors.len() == 1 && predecessors[0] == expected);
            let block = self.function.block(current)?;
            if block_has_rewritten_closure(block, &self.rewrite) {
                return None;
            }
            let trivia_or_nil = block.iter().all(|statement| {
                is_ignorable(statement)
                    || context
                        .info
                        .res_locals
                        .iter()
                        .any(|local| Self::is_nil_assignment(statement, local))
            });
            let linear_tail = unique_entry
                && block.iter().all(is_linear_statement)
                // A declaration in an adapter would be scoped to the
                // enclosing loop body when cloned behind `break`, while the
                // original CFG exposes it at the post-loop join.  Keep the
                // adapter fail-closed rather than producing an out-of-scope
                // or accidentally-global read after the loop.
                && !block.iter().any(|statement| {
                    matches!(statement, Statement::Assign(assign) if assign.prefix)
                })
                && !block.iter().any(|statement| {
                    matches!(
                        statement,
                        Statement::GenericForInit(_)
                            | Statement::GenericForNext(_)
                            | Statement::NumForInit(_)
                            | Statement::NumForNext(_)
                    )
                });
            let shared_copy = shared
                && block.iter().all(is_linear_statement)
                && !block.iter().any(|statement| {
                    matches!(statement, Statement::Assign(assign) if assign.prefix)
                        || statement.any_local_read(&mut |read| context.results.contains(read))
                        || statement_captures_any(statement, context.results)
                });
            if !trivia_or_nil && !linear_tail && !shared_copy && !copyable {
                return None;
            }
            let successors = self.function.successor_blocks(current).collect_vec();
            let edges = self.function.edges(current).collect_vec();
            if successors.len() != 1
                || edges.len() != 1
                || edges[0].target() != successors[0]
                || edges[0].weight().branch_type != BranchType::Unconditional
                || !edges[0].weight().arguments.is_empty()
            {
                return None;
            }
            path_nodes.push(current);
            output.extend(
                block
                    .iter()
                    .cloned()
                    .map(|statement| self.rewrite_statement(statement)),
            );
            output.extend_block(self.edge_transfer(edges[0].weight(), &self.rewrite)?);
            previous = Some(current);
            current = successors[0];
        }
        self.visited.extend(path_nodes);
        Some(PathResult {
            block: output,
            next: Some(join),
        })
    }

    fn build_conditional(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        context: Option<&LoopContext<'_>>,
        stop: Option<NodeIndex>,
    ) -> Option<PathResult> {
        if let Some(ctx) = context
            && let Some(result) = self.loop_chain(source, ctx, stop)
        {
            return Some(result);
        }
        let one_pass = self.one_pass
            .then(|| self.build_one_pass_region(source, statement, then_target, else_target, context, stop)).flatten();
        let result = one_pass.or_else(|| self.build_conditional_inner(
            source,
            statement,
            then_target,
            else_target,
            context,
            stop,
        ));
        if result.is_none() {
            self.trace_unsupported("conditional", source, stop);
        }
        result
    }

    /// A long `elseif` chain whose tests hold an inlined call (`elseif c == "="
    /// and peek() == "="`): each test's parts lead to the next test, which
    /// nested conditionals can only copy into every one of them.
    fn build_one_pass_region(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        outer: Option<&LoopContext<'_>>,
        stop: Option<NodeIndex>,
    ) -> Option<PathResult> {
        // In a loop nothing leaves, the next iteration is the join.
        let (join, nodes) = common_postdominator(&[then_target, else_target], &self.analysis.post_dominators)
            .into_iter().chain(stop).chain(outer.map(|outer| outer.info.header)).find_map(|join| {
                let arm = |start: NodeIndex| {
                    let mut nodes = FxHashSet::default();
                    let mut work = vec![start];
                    while let Some(node) = work.pop() {
                        let returns = outer.is_some_and(|outer| !outer.info.nodes.contains(&node)) && is_return_block(self.function, node);
                        if node != join && !returns && nodes.insert(node) {
                            work.extend(self.function.successor_blocks(node));
                        }
                    }
                    nodes
                };
                let (mut nodes, else_nodes) = (arm(then_target), arm(else_target));
                if nodes.is_disjoint(&else_nodes) {
                    return None;
                }
                nodes.extend(else_nodes);
                let owned = !nodes.contains(&source)
                    && outer.is_none_or(|outer| (join == outer.info.header || outer.info.nodes.contains(&join))
                        && !nodes.contains(&outer.info.header) && nodes.is_subset(&outer.info.nodes))
                    && nodes.iter().all(|node| !self.visited.contains(node)
                        && self.function.predecessor_blocks(*node).all(|previous| previous == source || nodes.contains(&previous)));
                owned.then_some((join, nodes))
            })?;
        // No path leads back to its start.
        let header = NodeIndex::end();
        let info = LoopInfo {
            header,
            init: source,
            body_entry: source,
            normal_exit: header,
            join,
            nodes,
            res_locals: Vec::new(),
            right: Vec::new(),
            origin: None,
            while_condition: None,
            whole_header: false,
            numeric: None,
        };
        let context = LoopContext {
            info: &info,
            exports: &[],
            exhaustion_flag: None,
            shared_adapters: &[],
            results: &[],
            adapter_entry: None,
            exit_dispatch: None,
        };
        let base_rewrite = self.rewrite.clone();
        let base_visited = self.visited.checkpoint();
        let mut result = self.build_conditional_inner(source, statement, then_target, else_target, Some(&context), None);
        if let Some(PathResult { block, next: Some(next) }) = &mut result && info.nodes.contains(next) {
            let mut body = std::mem::take(block);
            result = self.build_path(*next, Some(join), Some(&context)).map(|rest| {
                body.extend_block(rest.block);
                PathResult { block: body, next: rest.next }
            });
        }
        let result = result.filter(|result| result.next.is_none_or(|next| next == join || next == header)
            && !self.rewrite.iter().any(|(local, export)| base_rewrite.get(local) != Some(export)
                && self.analysis.liveness(self.function).live_in(join, local)));
        self.rewrite = base_rewrite;
        let Some(result) = result else {
            self.visited.restore(&base_visited);
            return None;
        };
        Some(PathResult {
            block: Block(vec![ast::Repeat::new(Literal::Boolean(true).into(), result.block).into()]),
            next: Some(join),
        })
    }

    /// When both arms of a post-dominated diamond inside a loop can jump into
    /// the same inner `while` loop before `join` (such as a long `if/elseif`
    /// chain feeding one shared tail loop), factor that loop out after a
    /// single-shot `repeat ... until true` so it is structured once instead of
    /// once per branch.
    fn build_shared_loop_diamond(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        join: NodeIndex,
        outer: &LoopContext<'_>,
        allow_non_loop: bool,
    ) -> Option<PathResult> {
        let reach_before = |start: NodeIndex, stop_a: NodeIndex, stop_b: Option<NodeIndex>, keep_returns: bool| {
            let mut seen = FxHashSet::default();
            let mut work = vec![start];
            while let Some(node) = work.pop() {
                if node == stop_a
                    || Some(node) == stop_b
                    || node == outer.info.header
                    || !outer.info.nodes.contains(&node)
                    || !self.analysis.reachable.contains(&node)
                    || (!keep_returns && is_return_block(self.function, node))
                    || !seen.insert(node)
                {
                    continue;
                }
                work.extend(self.function.successor_blocks(node));
            }
            seen
        };
        let then_reach = reach_before(then_target, join, None, false);
        let else_reach = reach_before(else_target, join, None, false);
        let inside_unvisited_loop = |node: NodeIndex| {
            self.analysis
                .while_loops_by_header
                .values()
                .chain(self.analysis.loops_by_header.values())
                .chain(self.analysis.numeric_loops_by_header.values())
                .any(|enc| {
                    enc.header != node
                        && enc.header != outer.info.header
                        && !self.visited.contains(&enc.header)
                        && enc.nodes.is_subset(&outer.info.nodes)
                        && enc.nodes.contains(&node)
                })
        };
        let candidates = then_reach
            .intersection(&else_reach)
            .copied()
            .filter(|&node| {
                node != source
                    && node != join
                    && !self.visited.contains(&node)
                    && !inside_unvisited_loop(node)
                    && if let Some(linfo) = self.analysis.while_loops_by_header.get(&node) {
                        linfo.nodes.is_subset(&outer.info.nodes)
                            && self.function.predecessor_blocks(node).filter(|p| {
                                !linfo.nodes.contains(p)
                                    && (*p == source || then_reach.contains(p) || else_reach.contains(p))
                            }).count() >= 2
                    } else {
                        allow_non_loop
                            && !is_return_block(self.function, node)
                            && !is_copyable_block(self.function, node)
                            && !self.analysis.loops_by_header.contains_key(&node)
                            && !self.analysis.numeric_loops_by_header.contains_key(&node)
                            && self.function.predecessor_blocks(node).filter(|p| {
                                *p == source || then_reach.contains(p) || else_reach.contains(p)
                            }).count() >= 2
                    }
            })
            .collect_vec();
        let cand_reach: Vec<(NodeIndex, FxHashSet<NodeIndex>)> = candidates
            .into_iter()
            .map(|c| (c, reach_before(c, join, None, false)))
            .collect();
        let shared_loop = cand_reach
            .iter()
            .min_by_key(|(node, reach)| {
                let downstream_cands = cand_reach
                    .iter()
                    .filter(|(other, _)| other != node && reach.contains(other))
                    .count();
                (downstream_cands, reach.len(), node.index())
            })
            .map(|(node, _)| *node)?;
        let mut fwd_nodes = reach_before(then_target, join, Some(shared_loop), true);
        fwd_nodes.extend(reach_before(else_target, join, Some(shared_loop), true));
        if fwd_nodes.contains(&source)
            || fwd_nodes.iter().any(|n| {
                self.visited.contains(n)
                    && (self.analysis.while_loops_by_header.contains_key(n)
                        || (!is_return_block(self.function, *n)
                            && !is_copyable_block(self.function, *n)))
            })
        {
            return None;
        }
        let sentinel = NodeIndex::end();
        let selector = RcLocal::default();
        let mut dispatch = vec![(shared_loop, 1usize)];
        let mut outer_forwards: Vec<(usize, Block)> = Vec::new();
        if let Some((outer_sel, outer_targets)) = &outer.exit_dispatch {
            for &(ot, ocode) in *outer_targets {
                if ot != join && !dispatch.iter().any(|&(t, _)| t == ot) {
                    let code = dispatch.len() + 1;
                    dispatch.push((ot, code));
                    outer_forwards.push((
                        code,
                        Block::from(vec![
                            Assign::new(
                                vec![LValue::Local(outer_sel.clone())],
                                vec![Literal::Number(ocode as f64).into()],
                            )
                            .into(),
                            Statement::Break(ast::Break {}),
                        ]),
                    ));
                }
            }
        }
        if outer.info.header != sentinel
            && outer.info.header != join
            && !dispatch.iter().any(|&(t, _)| t == outer.info.header)
        {
            let code = dispatch.len() + 1;
            dispatch.push((outer.info.header, code));
            outer_forwards.push((code, Block::from(vec![Statement::Continue(ast::Continue {})])));
        }
        if outer.info.join != sentinel
            && outer.info.join != join
            && !outer.info.nodes.contains(&outer.info.join)
            && outer.exports.is_empty()
            && outer.exhaustion_flag.is_none()
            && (outer.adapter_entry.is_none() || outer.adapter_entry == Some(outer.info.join))
            && !dispatch.iter().any(|&(t, _)| t == outer.info.join)
        {
            let code = dispatch.len() + 1;
            dispatch.push((outer.info.join, code));
            outer_forwards.push((code, Block::from(vec![Statement::Break(ast::Break {})])));
        }
        let fwd_info = LoopInfo {
            header: sentinel,
            init: source,
            body_entry: source,
            normal_exit: sentinel,
            join,
            nodes: fwd_nodes,
            res_locals: Vec::new(),
            right: Vec::new(),
            origin: None,
            while_condition: None,
            whole_header: false,
            numeric: None,
        };
        let fwd_ctx = LoopContext {
            info: &fwd_info,
            exports: &[],
            exhaustion_flag: None,
            shared_adapters: &[],
            results: &[],
            adapter_entry: None,
            exit_dispatch: Some((selector.clone(), &dispatch)),
        };
        let base_ckpt = self.visited.checkpoint();
        let base_rw = self.rewrite.clone();
        let mut res = self.build_conditional_inner(
            source,
            statement,
            then_target,
            else_target,
            Some(&fwd_ctx),
            Some(join),
        );
        if let Some(PathResult { block, next: Some(next) }) = &mut res
            && fwd_info.nodes.contains(next)
        {
            let mut body = std::mem::take(block);
            res = self.build_path(*next, Some(join), Some(&fwd_ctx)).map(|rest| {
                body.extend_block(rest.block);
                PathResult { block: body, next: rest.next }
            });
        }
        let rw_conflict = self.rewrite.iter().any(|(local, export)| {
            base_rw.get(local) != Some(export)
                && [join, shared_loop]
                    .into_iter()
                    .any(|port| self.analysis.liveness(self.function).live_in(port, local))
        });
        let Some(res) = res.filter(|r| {
            !rw_conflict
                && !self.visited.contains(&shared_loop)
                && r.next.is_none_or(|n| n == join || n == sentinel)
        }) else {
            self.visited.restore(&base_ckpt);
            self.rewrite = base_rw;
            return None;
        };
        self.rewrite = base_rw.clone();
        let mut step_info = outer.info.clone();
        step_info.join = join;
        let Some(tail_block) = self.build_exit_region_from(shared_loop, &step_info, Some(outer)) else {
            self.visited.restore(&base_ckpt);
            self.rewrite = base_rw;
            return None;
        };
        let test = ast::Binary::new(
            RValue::Local(selector.clone()),
            Literal::Number(1.0).into(),
            ast::BinaryOperation::Equal,
        )
        .into();
        let mut chain = Block::default();
        for (code, fwd_block) in outer_forwards.into_iter().rev() {
            let ftest = ast::Binary::new(
                RValue::Local(selector.clone()),
                Literal::Number(code as f64).into(),
                ast::BinaryOperation::Equal,
            )
            .into();
            chain = Block::from(vec![If::new(ftest, fwd_block, chain).into()]);
        }
        let output = Block::from(vec![
            Assign::new(vec![LValue::Local(selector)], vec![Literal::Number(0.0).into()]).into(),
            ast::Repeat::new(Literal::Boolean(true).into(), res.block).into(),
            If::new(test, tail_block, chain).into(),
        ]);
        Some(PathResult {
            block: output,
            next: Some(join),
        })
    }

    /// Linearize an acyclic loop-contracted conditional DAG inside `outer` in
    /// one topological pass using a forward-only selector variable and a
    /// single-shot `repeat ... until true` per segment. Every inner natural
    /// loop remains intact as its own native structured loop inside its
    /// segment, avoiding exponential backtracking and preserving iteration-
    /// local reference captures without falling back to a dispatcher loop.
    fn build_topological_dag_diamond(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        join: NodeIndex,
        outer: &LoopContext<'_>,
    ) -> Option<PathResult> {
        if outer.info.header == NodeIndex::end() && source == outer.info.init {
            return None;
        }
        if !self.dag_tried.insert(source) {
            return None;
        }
        if let Some(&mp) = self.dag_hint.get(&source) {
            let res = self.build_topological_dag_diamond_mode(
                source, statement, then_target, else_target, join, outer, mp,
            );
            if res.is_some() {
                self.dag_tried.remove(&source);
            }
            return res;
        }
        let saved_dag_tried = self.dag_tried.clone();
        if let Some(res) = self.build_topological_dag_diamond_mode(
            source, statement, then_target, else_target, join, outer, false,
        ) {
            self.dag_tried.remove(&source);
            self.dag_hint.insert(source, false);
            return Some(res);
        }
        // With copying bounded, an internal join can have several owners
        // even with steps left. Give each such join its own segment.
        if self.steps_left == 0
            || (self.last_resort && self.one_pass && self.arm_copies == ArmCopies::Bounded)
        {
            self.dag_tried = saved_dag_tried;
            let res = self.build_topological_dag_diamond_mode(
                source, statement, then_target, else_target, join, outer, true,
            );
            if res.is_some() {
                self.dag_tried.remove(&source);
                self.dag_hint.insert(source, true);
            }
            return res;
        }
        None
    }

    fn build_topological_dag_diamond_mode(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        join: NodeIndex,
        outer: &LoopContext<'_>,
        split_all_multipred: bool,
    ) -> Option<PathResult> {
        let sentinel = NodeIndex::end();
        let is_outer_exit = |node: NodeIndex| {
            node == join
                || node == outer.info.header
                || !outer.info.nodes.contains(&node)
                || !self.analysis.reachable.contains(&node)
                || outer
                    .exit_dispatch
                    .as_ref()
                    .is_some_and(|(_, ts)| ts.iter().any(|&(t, _)| t == node))
        };
        let mut region = FxHashSet::default();
        let mut work = vec![then_target, else_target];
        while let Some(node) = work.pop() {
            if is_outer_exit(node) || is_return_block(self.function, node) || !region.insert(node) {
                continue;
            }
            if node == source {
                return None;
            }
            if self.visited.contains(&node)
                && (self.analysis.while_loops_by_header.contains_key(&node)
                    || !is_copyable_block(self.function, node))
            {
                return None;
            }
            work.extend(self.function.successor_blocks(node));
        }
        if region.is_empty() {
            return None;
        }
        // Contract each outermost unvisited inner loop inside `region` to its entry node.
        let inner_loops: Vec<&LoopInfo> = self
            .analysis
            .while_loops_by_header
            .values()
            .chain(self.analysis.loops_by_init.values())
            .chain(self.analysis.numeric_loops_by_init.values())
            .filter(|l| {
                l.init != outer.info.header
                    && l.header != outer.info.header
                    && region.contains(&l.init)
                    && !self.visited.contains(&l.init)
                    && l.nodes.is_subset(&outer.info.nodes)
            })
            .collect();
        let mut rep_map = FxHashMap::<NodeIndex, NodeIndex>::default();
        let mut loop_by_entry = FxHashMap::<NodeIndex, &LoopInfo>::default();
        for &l in &inner_loops {
            let enclosed = inner_loops.iter().any(|other| {
                other.init != l.init
                    && other.nodes.contains(&l.init)
                    && (other.nodes.len() > l.nodes.len() || other.init.index() < l.init.index())
            });
            if enclosed {
                continue;
            }
            loop_by_entry.insert(l.init, l);
            for &n in &l.nodes {
                if region.contains(&n) {
                    rep_map.insert(n, l.init);
                }
            }
        }
        let rep = |n: NodeIndex| rep_map.get(&n).copied().unwrap_or(n);
        let mut dag_nodes = FxHashSet::default();
        for &n in &region {
            dag_nodes.insert(rep(n));
        }
        let mut succs = FxHashMap::<NodeIndex, Vec<NodeIndex>>::default();
        let mut indeg = FxHashMap::<NodeIndex, usize>::default();
        let mut raw_preds = FxHashMap::<NodeIndex, usize>::default();
        for &u in &dag_nodes {
            succs.insert(u, Vec::new());
            indeg.insert(u, 0);
            raw_preds.insert(u, 0);
        }
        for t in [then_target, else_target] {
            if region.contains(&t) {
                *raw_preds.entry(rep(t)).or_default() += 1;
            }
        }
        for &n in &region {
            let u = rep(n);
            for s in self.function.successor_blocks(n) {
                if !region.contains(&s) {
                    continue;
                }
                let v = rep(s);
                if u == v {
                    continue;
                }
                *raw_preds.entry(v).or_default() += 1;
                let list = succs.get_mut(&u).unwrap();
                if !list.contains(&v) {
                    list.push(v);
                    *indeg.get_mut(&v).unwrap() += 1;
                }
            }
        }
        let mut ready: Vec<NodeIndex> = indeg
            .iter()
            .filter_map(|(&u, &d)| (d == 0).then_some(u))
            .sorted_by_key(|u| std::cmp::Reverse(u.index()))
            .collect();
        let mut topo = Vec::with_capacity(dag_nodes.len());
        while let Some(u) = ready.pop() {
            topo.push(u);
            if let Some(list) = succs.get(&u) {
                let mut newly_ready = Vec::new();
                for &v in list {
                    let d = indeg.get_mut(&v).unwrap();
                    *d -= 1;
                    if *d == 0 {
                        newly_ready.push(v);
                    }
                }
                newly_ready.sort_by_key(|v| std::cmp::Reverse(v.index()));
                ready.extend(newly_ready);
            }
        }
        let is_cyclic = topo.len() != dag_nodes.len();
        let mut cycle_cuts = FxHashSet::default();
        if is_cyclic {
            while topo.len() < dag_nodes.len() {
                let Some(&cut) = dag_nodes
                    .iter()
                    .filter(|u| indeg.get(u).copied().unwrap_or(0) > 0)
                    .max_by(|a, b| {
                        let ka = (
                            raw_preds.get(a).copied().unwrap_or(0),
                            indeg.get(a).copied().unwrap_or(0),
                            std::cmp::Reverse(a.index()),
                        );
                        let kb = (
                            raw_preds.get(b).copied().unwrap_or(0),
                            indeg.get(b).copied().unwrap_or(0),
                            std::cmp::Reverse(b.index()),
                        );
                        ka.cmp(&kb)
                    })
                else {
                    return None;
                };
                cycle_cuts.insert(cut);
                indeg.insert(cut, 0);
                ready.push(cut);
                while let Some(u) = ready.pop() {
                    topo.push(u);
                    if let Some(list) = succs.get(&u) {
                        let mut newly_ready = Vec::new();
                        for &v in list {
                            let d = indeg.get_mut(&v).unwrap();
                            if *d > 0 {
                                *d -= 1;
                                if *d == 0 {
                                    newly_ready.push(v);
                                }
                            }
                        }
                        newly_ready.sort_by_key(|v| std::cmp::Reverse(v.index()));
                        ready.extend(newly_ready);
                    }
                }
            }
        }
        // Minimal owner-cut: assign every node in topological order the single
        // segment owner that can reach it; promote a node to `shared_ordered`
        // only when edges from at least two distinct owners meet there (or it
        // breaks a cycle inside an irreducible subregion). This guarantees
        // pairwise-disjoint segments (no cross-segment revisits) while keeping
        // every single-owner diamond intact as structured `if`.
        let (shared_ordered, shared_set) = if split_all_multipred {
            let ordered: Vec<NodeIndex> = topo
                .into_iter()
                .filter(|u| cycle_cuts.contains(u) || raw_preds.get(u).copied().unwrap_or(0) >= 2)
                .collect();
            let set: FxHashSet<NodeIndex> = ordered.iter().copied().collect();
            (ordered, set)
        } else {
            let then_owner = usize::MAX - 1;
            let else_owner = usize::MAX - 2;
            let mut owner = FxHashMap::<NodeIndex, usize>::default();
            let mut shared_ordered = Vec::new();
            let mut shared_set = FxHashSet::default();
            let mut dag_preds = FxHashMap::<NodeIndex, Vec<NodeIndex>>::default();
            for (&u, list) in &succs {
                for &v in list {
                    dag_preds.entry(v).or_default().push(u);
                }
            }
            for &u in &topo {
                let mut single: Option<usize> = None;
                let mut mixed = cycle_cuts.contains(&u);
                let mut feed = |o: usize| match single {
                    None => single = Some(o),
                    Some(prev) if prev != o => mixed = true,
                    _ => {}
                };
                if region.contains(&then_target) && rep(then_target) == u {
                    feed(then_owner);
                }
                if region.contains(&else_target) && rep(else_target) == u {
                    feed(else_owner);
                }
                if let Some(ps) = dag_preds.get(&u) {
                    for &p in ps {
                        if shared_set.contains(&p) || cycle_cuts.contains(&p) {
                            feed(p.index());
                        } else if let Some(&po) = owner.get(&p) {
                            feed(po);
                        }
                    }
                }
                if mixed {
                    shared_set.insert(u);
                    shared_ordered.push(u);
                    owner.insert(u, u.index());
                } else if let Some(o) = single {
                    owner.insert(u, o);
                }
            }
            (shared_ordered, shared_set)
        };
        if shared_ordered.is_empty() || shared_ordered.len() > 1024 {
            return None;
        }
        let selector = RcLocal::default();
        let mut all_dispatch: Vec<(NodeIndex, usize)> = shared_ordered
            .iter()
            .enumerate()
            .map(|(i, &u)| (u, i + 1))
            .collect();
        let mut outer_forwards: Vec<(usize, Block)> = Vec::new();
        if let Some((outer_sel, outer_targets)) = &outer.exit_dispatch {
            for &(ot, ocode) in *outer_targets {
                if ot != join && !all_dispatch.iter().any(|&(t, _)| t == ot) {
                    let code = all_dispatch.len() + 1;
                    all_dispatch.push((ot, code));
                    outer_forwards.push((
                        code,
                        Block::from(vec![
                            Assign::new(
                                vec![LValue::Local(outer_sel.clone())],
                                vec![Literal::Number(ocode as f64).into()],
                            )
                            .into(),
                            Statement::Break(ast::Break {}),
                        ]),
                    ));
                }
            }
        }
        if outer.info.header != sentinel
            && outer.info.header != join
            && !all_dispatch.iter().any(|&(t, _)| t == outer.info.header)
        {
            let code = all_dispatch.len() + 1;
            all_dispatch.push((outer.info.header, code));
            outer_forwards.push((code, Block::from(vec![Statement::Continue(ast::Continue {})])));
        }
        if outer.info.join != sentinel
            && outer.info.join != join
            && !outer.info.nodes.contains(&outer.info.join)
            && outer.exports.is_empty()
            && outer.exhaustion_flag.is_none()
            && (outer.adapter_entry.is_none() || outer.adapter_entry == Some(outer.info.join))
            && !all_dispatch.iter().any(|&(t, _)| t == outer.info.join)
        {
            let code = all_dispatch.len() + 1;
            all_dispatch.push((outer.info.join, code));
            outer_forwards.push((code, Block::from(vec![Statement::Break(ast::Break {})])));
        }
        let collect_segment = |starts: &[NodeIndex], entry_node: Option<NodeIndex>| {
            let mut seg = FxHashSet::default();
            let mut q = starts.to_vec();
            while let Some(node) = q.pop() {
                if is_outer_exit(node) {
                    continue;
                }
                if Some(node) != entry_node && shared_set.contains(&node) {
                    continue;
                }
                if !seg.insert(node) {
                    continue;
                }
                if let Some(linfo) = loop_by_entry.get(&node) {
                    for &ln in &linfo.nodes {
                        if seg.insert(ln) {
                            q.extend(self.function.successor_blocks(ln));
                        }
                    }
                }
                q.extend(self.function.successor_blocks(node));
            }
            seg
        };
        let base_ckpt = self.visited.checkpoint();
        let base_rw = self.rewrite.clone();
        // Prior backtracking in `build_transfer_arm` may have drained
        // `steps_left` right before this single-pass topological fallback.
        let is_loop_root = outer.info.header != sentinel && source == outer.info.header;
        let min_dag_steps = region.len().saturating_mul(256).max(32768);
        if self.steps_left < min_dag_steps
            && (self.dag_refills_left > 16 || (is_loop_root && self.dag_refills_left > 0))
        {
            self.dag_refills_left -= 1;
            self.steps_left = min_dag_steps;
        }
        let has_live_rw_conflict = |this: &Self, ports: &[(NodeIndex, usize)]| {
            this.rewrite.iter().any(|(local, export)| {
                base_rw.get(local) != Some(export)
                    && std::iter::once(join)
                        .chain(ports.iter().map(|&(p, _)| p))
                        .filter(|&p| p != sentinel)
                        .any(|port| this.analysis.liveness(this.function).live_in(port, local))
            })
        };
        let entry_nodes = collect_segment(&[then_target, else_target], None);
        if is_cyclic {
            let mut ref_caps = FxHashSet::<RcLocal>::default();
            let mut written_in_region = FxHashSet::<RcLocal>::default();
            let collect_rval_caps = |value: &RValue, out: &mut FxHashSet<RcLocal>| {
                if let RValue::Closure(closure) = value {
                    for upv in &closure.upvalues {
                        if let ast::Upvalue::Ref(local) = upv {
                            out.insert(local.clone());
                        }
                    }
                }
                value.traverse_rvalues_ref(&mut |nested| {
                    if let RValue::Closure(closure) = nested {
                        for upv in &closure.upvalues {
                            if let ast::Upvalue::Ref(local) = upv {
                                out.insert(local.clone());
                            }
                        }
                    }
                });
            };
            for &node in &region {
                if let Some(block) = self.function.block(node) {
                    for stmt in &block.0 {
                        written_in_region.extend(stmt.values_written().into_iter().cloned());
                        stmt.traverse_rvalues_ref(&mut |value| {
                            if let RValue::Closure(closure) = value {
                                for upv in &closure.upvalues {
                                    if let ast::Upvalue::Ref(local) = upv {
                                        ref_caps.insert(local.clone());
                                    }
                                }
                            }
                        });
                    }
                }
                for edge in self.function.edges(node) {
                    for (param, value) in &edge.weight().arguments {
                        written_in_region.insert(param.clone());
                        collect_rval_caps(value, &mut ref_caps);
                    }
                }
            }
            if !ref_caps.is_empty() {
                let liveness = self.analysis.liveness(self.function);
                let seg_sets: Vec<FxHashSet<NodeIndex>> = std::iter::once(entry_nodes.clone())
                    .chain(shared_ordered.iter().map(|&u| collect_segment(&[u], Some(u))))
                    .collect();
                let seg_touches = |nodes: &FxHashSet<NodeIndex>, target: &RcLocal| {
                    nodes.iter().any(|&node| {
                        let in_block = self.function.block(node).is_some_and(|block| {
                            block.0.iter().any(|stmt| {
                                stmt.values_read().into_iter().any(|l| l == target)
                                    || stmt.values_written().into_iter().any(|l| l == target)
                            })
                        });
                        in_block
                            || self.function.edges(node).any(|edge| {
                                edge.weight().arguments.iter().any(|(p, v)| {
                                    p == target || v.values_read().into_iter().any(|l| l == target)
                                })
                            })
                    })
                };
                let max_internal = shared_ordered.len();
                for local in &ref_caps {
                    if !written_in_region.contains(local) || liveness.live_in(source, local) {
                        continue;
                    }
                    let hits = seg_sets.iter().filter(|s| seg_touches(s, local)).count();
                    let escapes = (join != sentinel && liveness.live_in(join, local))
                        || all_dispatch[max_internal..]
                            .iter()
                            .any(|&(port, _)| port != sentinel && liveness.live_in(port, local));
                    if hits > 1 || escapes {
                        return None;
                    }
                }
            }
        }
        let entry_info = LoopInfo {
            header: sentinel,
            init: source,
            body_entry: source,
            normal_exit: sentinel,
            join,
            nodes: entry_nodes,
            res_locals: Vec::new(),
            right: Vec::new(),
            origin: None,
            while_condition: None,
            whole_header: false,
            numeric: None,
        };
        let entry_ctx = LoopContext {
            info: &entry_info,
            exports: &[],
            exhaustion_flag: None,
            shared_adapters: &[],
            results: &[],
            adapter_entry: None,
            exit_dispatch: Some((selector.clone(), &all_dispatch)),
        };
        let stop_opt = (join != sentinel).then_some(join);
        let mut entry_res = self.build_conditional_inner(
            source,
            statement,
            then_target,
            else_target,
            Some(&entry_ctx),
            stop_opt,
        );
        if let Some(PathResult { block, next: Some(next) }) = &mut entry_res
            && entry_info.nodes.contains(next)
        {
            let mut body = std::mem::take(block);
            entry_res = self.build_path(*next, stop_opt, Some(&entry_ctx)).map(|rest| {
                body.extend_block(rest.block);
                PathResult { block: body, next: rest.next }
            });
        }
        let Some(entry_res) = entry_res.filter(|r| {
            !has_live_rw_conflict(self, &all_dispatch)
                && r.next.is_none_or(|n| n == join || n == sentinel)
        }) else {
            self.visited.restore(&base_ckpt);
            self.rewrite = base_rw;
            return None;
        };
        self.rewrite = base_rw.clone();
        let mut output = Block::from(vec![
            Assign::new(vec![LValue::Local(selector.clone())], vec![Literal::Number(0.0).into()]).into(),
            ast::Repeat::new(Literal::Boolean(true).into(), entry_res.block).into(),
        ]);
        let mut cyclic_arms: Vec<(usize, Block)> = Vec::new();
        for (i, &u) in shared_ordered.iter().enumerate() {
            let code = i + 1;
            let seg_dispatch = if is_cyclic { &all_dispatch[..] } else { &all_dispatch[i + 1..] };
            let seg_nodes = collect_segment(&[u], Some(u));
            let min_seg_steps = seg_nodes.len().saturating_mul(32).max(2048);
            if self.steps_left < min_seg_steps
                && (self.dag_refills_left > 16 || (is_loop_root && self.dag_refills_left > 0))
            {
                self.dag_refills_left -= 1;
                self.steps_left = min_seg_steps;
            }
            let seg_info = LoopInfo {
                header: sentinel,
                init: u,
                body_entry: u,
                normal_exit: sentinel,
                join,
                nodes: seg_nodes,
                res_locals: Vec::new(),
                right: Vec::new(),
                origin: None,
                while_condition: None,
                whole_header: false,
                numeric: None,
            };
            let seg_ctx = LoopContext {
                info: &seg_info,
                exports: &[],
                exhaustion_flag: None,
                shared_adapters: &[],
                results: &[],
                adapter_entry: None,
                exit_dispatch: Some((selector.clone(), seg_dispatch)),
            };
            let built = if is_cyclic {
                self.build_path_inner_with_entry(u, stop_opt, Some(&seg_ctx), true)
            } else {
                self.build_path(u, stop_opt, Some(&seg_ctx))
            };
            let Some(seg_res) = built.filter(|r| {
                !has_live_rw_conflict(self, seg_dispatch)
                    && r.next.is_none_or(|n| n == join || n == sentinel)
            }) else {
                self.visited.restore(&base_ckpt);
                self.rewrite = base_rw;
                return None;
            };
            self.rewrite = base_rw.clone();
            let arm_block = Block::from(vec![
                Assign::new(vec![LValue::Local(selector.clone())], vec![Literal::Number(0.0).into()]).into(),
                ast::Repeat::new(Literal::Boolean(true).into(), seg_res.block).into(),
            ]);
            if is_cyclic {
                cyclic_arms.push((code, arm_block));
            } else {
                let test = ast::Binary::new(
                    RValue::Local(selector.clone()),
                    Literal::Number(code as f64).into(),
                    ast::BinaryOperation::Equal,
                )
                .into();
                output.push(If::new(test, arm_block, Block::default()).into());
            }
        }
        if is_cyclic && !cyclic_arms.is_empty() {
            // Only wrap the minimal slice containing cyclic back-edges in a
            // `while` loop so leading and trailing acyclic dispatch segments
            // stay outside loop scope during local coalescing.
            let n_int = shared_ordered.len();
            let mut in_cycle_band = vec![false; n_int];
            for (i, &u) in shared_ordered.iter().enumerate() {
                if cycle_cuts.contains(&u) {
                    in_cycle_band[i] = true;
                }
            }
            let code_of: FxHashMap<NodeIndex, usize> = shared_ordered
                .iter()
                .enumerate()
                .map(|(i, &u)| (u, i))
                .collect();
            for (i, &u) in shared_ordered.iter().enumerate() {
                let seg = collect_segment(&[u], Some(u));
                for &n in &seg {
                    for s in self.function.successor_blocks(n) {
                        if let Some(&j) = code_of.get(&rep(s))
                            && j <= i
                        {
                            for k in j..=i {
                                in_cycle_band[k] = true;
                            }
                        }
                    }
                }
            }
            let first_cyc = in_cycle_band.iter().position(|&b| b).unwrap_or(0);
            let last_cyc = in_cycle_band.iter().rposition(|&b| b).unwrap_or(n_int - 1);
            let mut mid_arms = Vec::new();
            let mut post_arms = Vec::new();
            for (idx, (code, arm_block)) in cyclic_arms.into_iter().enumerate() {
                if idx < first_cyc {
                    let test = ast::Binary::new(
                        RValue::Local(selector.clone()),
                        Literal::Number(code as f64).into(),
                        ast::BinaryOperation::Equal,
                    )
                    .into();
                    output.push(If::new(test, arm_block, Block::default()).into());
                } else if idx <= last_cyc {
                    mid_arms.push((code, arm_block));
                } else {
                    post_arms.push((code, arm_block));
                }
            }
            if !mid_arms.is_empty() {
                let mut body_chain = Block::default();
                for (code, arm_block) in mid_arms.into_iter().rev() {
                    let test = ast::Binary::new(
                        RValue::Local(selector.clone()),
                        Literal::Number(code as f64).into(),
                        ast::BinaryOperation::Equal,
                    )
                    .into();
                    body_chain = Block::from(vec![If::new(test, arm_block, body_chain).into()]);
                }
                let lo_code = (first_cyc + 1) as f64;
                let hi_code = (last_cyc + 1) as f64;
                let ge_lo: RValue = ast::Binary::new(
                    RValue::Local(selector.clone()),
                    Literal::Number(lo_code).into(),
                    ast::BinaryOperation::GreaterThanOrEqual,
                )
                .into();
                let le_hi: RValue = ast::Binary::new(
                    RValue::Local(selector.clone()),
                    Literal::Number(hi_code).into(),
                    ast::BinaryOperation::LessThanOrEqual,
                )
                .into();
                let cond = ast::Binary::new(ge_lo, le_hi, ast::BinaryOperation::And).into();
                output.push(ast::While::new(cond, body_chain).into());
            }
            for (code, arm_block) in post_arms {
                let test = ast::Binary::new(
                    RValue::Local(selector.clone()),
                    Literal::Number(code as f64).into(),
                    ast::BinaryOperation::Equal,
                )
                .into();
                output.push(If::new(test, arm_block, Block::default()).into());
            }
        }
        if !outer_forwards.is_empty() {
            let mut chain = Block::default();
            for (code, fwd_block) in outer_forwards.into_iter().rev() {
                let ftest = ast::Binary::new(
                    RValue::Local(selector.clone()),
                    Literal::Number(code as f64).into(),
                    ast::BinaryOperation::Equal,
                )
                .into();
                chain = Block::from(vec![If::new(ftest, fwd_block, chain).into()]);
            }
            output.extend_block(chain);
        }
        Some(PathResult {
            block: output,
            next: stop_opt,
        })
    }

    fn reaches_in_iteration(&self, start: NodeIndex, join: NodeIndex, info: &LoopInfo) -> bool {
        let mut work = vec![start];
        let mut seen = FxHashSet::default();
        while let Some(node) = work.pop() {
            if node == join {
                return true;
            }
            if node == info.header || !info.nodes.contains(&node) || !seen.insert(node) {
                continue;
            }
            work.extend(self.function.successor_blocks(node));
        }
        false
    }

    /// `stop` is the node at which the enclosing path walk ends.  When one arm
    /// targets it directly, the conditional is a guard (`if c then ... end`)
    /// followed by the stop node rather than a diamond.
    fn build_conditional_inner(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        context: Option<&LoopContext<'_>>,
        stop: Option<NodeIndex>,
    ) -> Option<PathResult> {
        if let Some(ctx) = context {
            if self.last_resort
                && self.allow_shared_tail
                && !(ctx.info.header == NodeIndex::end() && source == ctx.info.init)
            {
                let visits = self.cond_visits.entry(source).or_insert(0);
                *visits = visits.saturating_add(1);
                if self.dag_hint.contains_key(&source)
                    || (!self.dag_hint.is_empty() && *visits >= 20)
                {
                    let hint_join = stop
                        .filter(|&j| j != NodeIndex::end() && (j == ctx.info.header || ctx.info.nodes.contains(&j)))
                        .unwrap_or_else(|| if ctx.info.header != NodeIndex::end() { ctx.info.header } else { ctx.info.join });
                    if hint_join != NodeIndex::end()
                        && let Some(res) = self.build_topological_dag_diamond(
                            source, statement, then_target, else_target, hint_join, ctx,
                        )
                    {
                        return Some(res);
                    }
                }
            }
            // A common compiler diamond can expose a shared tail through one
            // arm of a nested conditional:
            //
            //     if outer then if inner then T else C end else T end
            //
            // The post-dominator of the outer arms is the enclosing loop
            // header (not `T`), so the ordinary path walk would consume `T`
            // once and then reject the second entry as already visited.  The
            // boolean equivalent `if outer and not inner then C else T end`
            // evaluates the same conditions (with short-circuiting) and lets
            // us consume each CFG region exactly once.  Apply this only when
            // the nested node is a pure conditional terminator and all four
            // edges carry no phi transfers; edge-sensitive variants remain
            // on the certified fallback path.
            // Both arms are walked to the header, so a nested conditional that
            // meets its caller's stop on the way must leave that node to it.
            if let Some((inner, common_target, alternate_target, inner_then_is_common)) = self
                .shared_tail_shape(source, then_target, else_target, ctx)
                .filter(|&(_, common, alternate, _)| {
                    stop.is_none_or(|stop| {
                        stop == ctx.info.header
                            || !ctx.info.nodes.contains(&stop)
                            || !(self.reaches_in_iteration(common, stop, ctx.info)
                                || self.reaches_in_iteration(alternate, stop, ctx.info))
                    })
                })
            {
                let st_rw = self.rewrite.clone();
                let st_vis = self.visited.checkpoint();
                let st_sj = self.shared_joins.len();
                if let Some(result) = self.build_shared_tail_conditional(
                    source,
                    statement,
                    then_target,
                    common_target,
                    &inner,
                    alternate_target,
                    inner_then_is_common,
                    ctx,
                ) {
                    return Some(result);
                }
                self.rewrite = st_rw;
                self.visited.restore(&st_vis);
                self.shared_joins.truncate(st_sj);
            }
            let inside_join =
                common_postdominator(&[then_target, else_target], &self.analysis.post_dominators)
                    .filter(|join| *join != ctx.info.header && ctx.info.nodes.contains(join))
                    // Exit-based post-dominance can reach a candidate only
                    // in a later iteration. That is not a join of the current
                    // arms; prefer their actual shared continuation instead.
                    .filter(|join| {
                        self.reaches_in_iteration(then_target, *join, ctx.info)
                            && self.reaches_in_iteration(else_target, *join, ctx.info)
                    });
            if let Some(join) = inside_join {
                if self.last_resort
                    && self.allow_shared_tail
                    && let Some(factored) = self.build_shared_loop_diamond(
                        source,
                        statement,
                        then_target,
                        else_target,
                        join,
                        ctx,
                        false,
                    )
                {
                    return Some(factored);
                }
                let ij_rw = self.rewrite.clone();
                let ij_vis = self.visited.checkpoint();
                let skip_ij = self.arm_copies == ArmCopies::Bounded
                    && self.last_resort
                    && self.allow_shared_tail
                    && self.arms_overlap_exceeds_budget(
                        then_target,
                        else_target,
                        Some(join),
                        Some(ctx),
                        SHARED_ARM_BUDGET,
                    );
                if !skip_ij
                    && let Some(res) = self.build_inside_join_conditional(
                        source,
                        statement,
                        then_target,
                        else_target,
                        join,
                        ctx.info.whole_header,
                        ctx,
                    )
                {
                    return Some(res);
                }
                if self.last_resort && self.allow_shared_tail {
                    self.rewrite = ij_rw;
                    self.visited.restore(&ij_vis);
                    return self.build_topological_dag_diamond(
                        source,
                        statement,
                        then_target,
                        else_target,
                        join,
                        ctx,
                    );
                }
                return None;
            }
            // No post-dominator join exists when an arm terminates (`return`,
            // `break`, `continue`).  If the arms still share a tail inside the
            // loop, structure it once after the `if` instead of once per arm.
            // Candidate joins, earliest first: the shared node both arms flow
            // into, then the enclosing walk's own stop (an arm that does not
            // reach it must terminate).  Each attempt is rolled back on
            // failure.
            let stop_join = stop.filter(|join| {
                self.allow_shared_tail
                    && *join != ctx.info.header
                    && ctx.info.nodes.contains(join)
                    && self.may_guard_to(*join)
                    && (self.reaches_in_iteration(then_target, *join, ctx.info)
                        || self.reaches_in_iteration(else_target, *join, ctx.info))
            });
            let candidates = [
                self.shared_tail_join(then_target, else_target, Some(ctx), stop),
                stop_join,
            ];
            let mut tried = None;
            for join in candidates.into_iter().flatten() {
                if tried == Some(join)
                    || ctx
                        .exit_dispatch
                        .as_ref()
                        .is_some_and(|(_, ts)| ts.iter().any(|&(t, _)| t == join))
                {
                    continue;
                }
                tried = Some(join);
                if self.arm_copies == ArmCopies::Bounded
                    && self.last_resort
                    && self.allow_shared_tail
                    && self.arms_overlap_exceeds_budget(
                        then_target,
                        else_target,
                        Some(join),
                        Some(ctx),
                        SHARED_ARM_BUDGET,
                    )
                {
                    continue;
                }
                let base_rewrite = self.rewrite.clone();
                let base_visited = self.visited.checkpoint();
                self.shared_joins.push(join);
                let result = self.build_inside_join_conditional(
                    source,
                    statement,
                    then_target,
                    else_target,
                    join,
                    true,
                    ctx,
                );
                self.shared_joins.pop();
                let can_reenter_join = !self.visited.contains(&join)
                    || (!self.analysis.while_loops_by_header.contains_key(&join)
                        && (is_return_block(self.function, join)
                            || is_copyable_block(self.function, join)));
                if let Some(result) = result
                    // The continuation must still be able to walk from the
                    // join without colliding with non-copyable nodes that a
                    // bypassing arm just consumed.
                    && can_reenter_join
                    && !self.continuation_hits_branch(join, Some(ctx), stop, &base_visited)
                {
                    if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
                        eprintln!(
                            "shared tail (loop): source={} join={}",
                            source.index(),
                            join.index()
                        );
                    }
                    return Some(result);
                }
                if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
                    eprintln!(
                        "shared tail (loop) FAILED: source={} join={}",
                        source.index(),
                        join.index()
                    );
                }
                self.rewrite = base_rewrite;
                self.visited.restore(&base_visited);
            }
            let base_rewrite = self.rewrite.clone();
            let base_visited = self.visited.checkpoint();
            let then_edge = self
                .function
                .edges(source)
                .find(|edge| {
                    edge.target() == then_target && edge.weight().branch_type == BranchType::Then
                })?
                .weight()
                .clone();
            let then_transfer = self.edge_transfer(&then_edge, &base_rewrite)?;
            let try_shared_loop_fallback = |this: &mut Self,
                                            base_rw: &FxHashMap<RcLocal, RcLocal>,
                                            base_vis: &VisitCheckpoint| {
                this.rewrite = base_rw.clone();
                this.visited.restore(base_vis);
                if !(this.last_resort && this.allow_shared_tail) {
                    return None;
                }
                let fallback_join = stop
                    .filter(|&j| j != NodeIndex::end() && (j == ctx.info.header || ctx.info.nodes.contains(&j)))
                    .unwrap_or_else(|| {
                        if ctx.info.header != NodeIndex::end() {
                            ctx.info.header
                        } else {
                            ctx.info.join
                        }
                    });
                if fallback_join == NodeIndex::end() && ctx.info.header != NodeIndex::end() {
                    return None;
                }
                this.build_topological_dag_diamond(
                    source,
                    statement,
                    then_target,
                    else_target,
                    fallback_join,
                    ctx,
                )
            };
            if self.arm_copies == ArmCopies::Bounded
                && self.last_resort
                && self.allow_shared_tail
                && self.arms_overlap_exceeds_budget(
                    then_target,
                    else_target,
                    stop,
                    Some(ctx),
                    SHARED_ARM_BUDGET,
                )
            {
                return try_shared_loop_fallback(self, &base_rewrite, &base_visited);
            }
            let Some(then_result) = self.build_transfer_arm(source, then_target, ctx) else {
                return try_shared_loop_fallback(self, &base_rewrite, &base_visited);
            };
            let mut then_rewrite = self.rewrite.clone();
            self.rewrite = base_rewrite.clone();
            let then_visited = self.visited.take_branch(&base_visited);
            let else_edge = self
                .function
                .edges(source)
                .find(|edge| {
                    edge.target() == else_target && edge.weight().branch_type == BranchType::Else
                })?
                .weight()
                .clone();
            let else_transfer = self.edge_transfer(&else_edge, &base_rewrite)?;
            let Some(else_result) = self.build_transfer_arm(source, else_target, ctx) else {
                return try_shared_loop_fallback(self, &base_rewrite, &base_visited);
            };
            let mut else_rewrite = self.rewrite.clone();
            if !self.allow_arm_copy(&then_visited, &base_visited) {
                return try_shared_loop_fallback(self, &base_rewrite, &base_visited);
            }
            let copied_cells = self.copied_cell_renames(&then_visited);
            self.visited.merge(then_visited);
            let continuation = (then_result.next == Some(ctx.info.header)
                || else_result.next == Some(ctx.info.header))
            .then_some(ctx.info.header);
            let both_reach_continuation = continuation.is_some_and(|join| {
                then_result.next == Some(join) && else_result.next == Some(join)
            });
            // `PathResult` carries one successor, while a loop conditional can
            // in reality have multiple terminal ports (for example,
            // `continue` on one arm and `break` on the other).  A rewrite
            // created by only one such arm cannot be published globally: the
            // non-reaching arm has no continuation environment to receive the
            // export, and the post-loop path is distinct from the header.
            // Reject a mixed-port rewrite some port reads before optional-gap
            // materialization so no assignment can be appended after a
            // terminal statement.
            if !both_reach_continuation && then_rewrite.keys().chain(else_rewrite.keys()).any(|key| {
                then_rewrite.get(key) != else_rewrite.get(key)
                    && [ctx.info.header, ctx.info.normal_exit, ctx.info.join].into_iter()
                        .any(|port| self.analysis.liveness(self.function).live_in(port, key))
            }) {
                return self.reject_unsafe(UnsafeStructureReason::LiveBranchRewrite);
            }
            let mut then_block = then_transfer;
            then_block.extend_block(then_result.block);
            let mut else_block = else_transfer;
            else_block.extend_block(else_result.block);
            rename_copied_cells(&mut else_block, &copied_cells);
            self.materialize_optional_export_gaps(
                &base_rewrite,
                &mut then_rewrite,
                &mut else_rewrite,
                continuation,
                both_reach_continuation,
                &mut then_block,
                &mut else_block,
            )?;
            self.rewrite =
                self.reconcile_rewrite(&base_rewrite, &then_rewrite, &else_rewrite, continuation)?;
            let mut condition = self.rewrite_rvalue_with(statement.condition.clone(), &base_rewrite);
            strip_terminal_continue(&mut then_block);
            strip_terminal_continue(&mut else_block);
            simplify_conditional(&mut condition, &mut then_block, &mut else_block);
            Some(PathResult {
                block: Block::from(vec![If::new(condition, then_block, else_block).from_branch(statement.node_origin.clone()).into()]),
                next: Some(ctx.info.header),
            })
        } else {
            let join =
                common_postdominator(&[then_target, else_target], &self.analysis.post_dominators);
            if join.is_none() {
                // A returning arm has no common post-dominator with its
                // sibling.  When both arms still flow into one tail (or one
                // arm flows into the enclosing walk's stop while the other
                // terminates), build the arms up to that node and emit the
                // tail once after the `if`.  Each attempt is rolled back on
                // failure.
                let stop_join =
                    stop.filter(|join| self.allow_shared_tail && self.may_guard_to(*join));
                let candidates = [
                    self.shared_tail_join(then_target, else_target, None, stop),
                    stop_join,
                ];
                let mut tried = None;
                for shared in candidates.into_iter().flatten() {
                    if tried == Some(shared) {
                        continue;
                    }
                    tried = Some(shared);
                    if self.arm_copies == ArmCopies::Bounded
                        && self.last_resort
                        && self.allow_shared_tail
                        && self.arms_overlap_exceeds_budget(
                            then_target,
                            else_target,
                            Some(shared),
                            None,
                            SHARED_ARM_BUDGET,
                        )
                    {
                        continue;
                    }
                    let base_rewrite = self.rewrite.clone();
                    let base_visited = self.visited.checkpoint();
                    self.shared_joins.push(shared);
                    let result = self.build_plain_conditional(
                        source,
                        statement,
                        then_target,
                        else_target,
                        Some(shared),
                        true,
                    );
                    self.shared_joins.pop();
                    let can_reenter_shared = !self.visited.contains(&shared)
                        || (!self.analysis.while_loops_by_header.contains_key(&shared)
                            && (is_return_block(self.function, shared)
                                || is_copyable_block(self.function, shared)));
                    if let Some(result) = result
                        && can_reenter_shared
                        && !self.continuation_hits_branch(shared, None, stop, &base_visited)
                    {
                        if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
                            eprintln!(
                                "shared tail: source={} join={}",
                                source.index(),
                                shared.index()
                            );
                        }
                        return Some(result);
                    }
                    if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
                        eprintln!(
                            "shared tail FAILED: source={} join={}",
                            source.index(),
                            shared.index()
                        );
                    }
                    self.rewrite = base_rewrite;
                    self.visited.restore(&base_visited);
                }
            }
            let plain_base_rw = self.rewrite.clone();
            let plain_base_vis = self.visited.checkpoint();
            let skip_plain = self.arm_copies == ArmCopies::Bounded
                && self.last_resort
                && self.allow_shared_tail
                && self.arms_overlap_exceeds_budget(
                    then_target,
                    else_target,
                    join.or(stop),
                    None,
                    SHARED_ARM_BUDGET,
                );
            if !skip_plain
                && let Some(res) =
                    self.build_plain_conditional(source, statement, then_target, else_target, join, false)
            {
                return Some(res);
            }
            if self.last_resort && self.allow_shared_tail {
                self.rewrite = plain_base_rw;
                self.visited.restore(&plain_base_vis);
                let sentinel = NodeIndex::end();
                let fallback_join = join.or(stop).unwrap_or(sentinel);
                let root_info = LoopInfo {
                    header: sentinel,
                    init: sentinel,
                    body_entry: source,
                    normal_exit: sentinel,
                    join: fallback_join,
                    nodes: self
                        .function
                        .graph()
                        .node_indices()
                        .filter(|n| self.analysis.reachable.contains(n))
                        .collect(),
                    res_locals: Vec::new(),
                    right: Vec::new(),
                    origin: None,
                    while_condition: None,
                    whole_header: false,
                    numeric: None,
                };
                let root_ctx = LoopContext {
                    info: &root_info,
                    exports: &[],
                    exhaustion_flag: None,
                    shared_adapters: &[],
                    results: &[],
                    adapter_entry: None,
                    exit_dispatch: None,
                };
                return self.build_topological_dag_diamond(
                    source,
                    statement,
                    then_target,
                    else_target,
                    fallback_join,
                    &root_ctx,
                );
            }
            None
        }
    }

    /// One arm of a conditional whose arms meet at `join` inside the loop.
    /// An arm leaving the loop (to its exit port, or through an adapter to
    /// it) is a `break`: walked as a path it would put the code after the
    /// loop into the body, where the walk after the loop meets it again.
    /// When no break path is proven, the arm is walked as before (a terminal
    /// block only this arm enters).
    fn build_inside_arm(
        &mut self,
        source: NodeIndex,
        target: NodeIndex,
        join: NodeIndex,
        ctx: &LoopContext<'_>,
    ) -> Option<PathResult> {
        if target != ctx.info.header && !ctx.info.nodes.contains(&target) {
            let base_rewrite = self.rewrite.clone();
            let base_visited = self.visited.checkpoint();
            if let Some(result) = self.build_transfer_arm(source, target, ctx) {
                return Some(result);
            }
            self.rewrite = base_rewrite;
            self.visited.restore(&base_visited);
        }
        self.build_path(target, Some(join), Some(ctx))
    }

    /// Conditional inside a loop whose arms meet at `join` (a node owned by the
    /// loop).  With `shared_tail`, `join` was inferred from reachability rather
    /// than post-dominance, so an arm may terminate instead of reaching it.
    fn build_inside_join_conditional(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        join: NodeIndex,
        shared_tail: bool,
        ctx: &LoopContext<'_>,
    ) -> Option<PathResult> {
        // Rewrites created by a nested loop are path-sensitive.  Do
        // not let a loop that is only present in one arm leak its
        // export mapping into the other arm (or into the join).
        let base_rewrite = self.rewrite.clone();
        let base_visited = self.visited.checkpoint();
        let then_transfer = self.edge_transfer(
            self.function
                .edges(source)
                .find(|edge| {
                    edge.target() == then_target
                        && edge.weight().branch_type == BranchType::Then
                })?
                .weight(),
            &base_rewrite,
        )?;
        let then_result = self.build_inside_arm(source, then_target, join, ctx)?;
        let mut then_rewrite = self.rewrite.clone();
        self.rewrite = base_rewrite.clone();
        let then_visited = self.visited.take_branch(&base_visited);
        let else_transfer = self.edge_transfer(
            self.function
                .edges(source)
                .find(|edge| {
                    edge.target() == else_target
                        && edge.weight().branch_type == BranchType::Else
                })?
                .weight(),
            &base_rewrite,
        )?;
        let else_result = self.build_inside_arm(source, else_target, join, ctx)?;
        // A terminal arm has no path to the inside join.  Do not let
        // optional-export materialization mutate that arm before we
        // reject the mixed-port conditional: doing so would either
        // append a copy after `break`/`return` or make an unreachable
        // arm look as if it contributed to the join environment.
        let mut then_result = then_result;
        let mut else_result = else_result;
        if shared_tail {
            Self::seal_shared_tail_arm(&mut then_result, join, ctx.info.header);
            Self::seal_shared_tail_arm(&mut else_result, join, ctx.info.header);
        }
        if !Self::conditional_arms_join(Some(join), shared_tail, &then_result, &else_result) {
            return None;
        }
        let both_reach = then_result.next == Some(join) && else_result.next == Some(join);
        let mut else_rewrite = self.rewrite.clone();
        if !both_reach && then_rewrite != else_rewrite {
            // A terminal arm has no join environment to publish a rewrite
            // into; leave this shape to the ordinary arm builder.
            return None;
        }
        if !self.allow_arm_copy(&then_visited, &base_visited) {
            return None;
        }
        let copied_cells = self.copied_cell_renames(&then_visited);
        self.visited.merge(then_visited);
        let mut then_block = then_transfer;
        then_block.extend_block(then_result.block);
        let mut else_block = else_transfer;
        else_block.extend_block(else_result.block);
        rename_copied_cells(&mut else_block, &copied_cells);
        self.materialize_optional_export_gaps(
            &base_rewrite,
            &mut then_rewrite,
            &mut else_rewrite,
            Some(join),
            both_reach,
            &mut then_block,
            &mut else_block,
        )?;
        self.rewrite = self.reconcile_rewrite(
            &base_rewrite,
            &then_rewrite,
            &else_rewrite,
            Some(join),
        )?;
        let mut condition = self.rewrite_rvalue_with(statement.condition.clone(), &base_rewrite);
        simplify_conditional(&mut condition, &mut then_block, &mut else_block);
        return Some(PathResult {
            block: Block::from(vec![If::new(condition, then_block, else_block).from_branch(statement.node_origin.clone()).into()]),
            next: Some(join),
        });
    }

    /// Conditional outside any loop.  `join` is the structured join (or `None`
    /// when every arm terminates); with `shared_tail` an arm may terminate
    /// while the other reaches `join`.
    fn build_plain_conditional(
        &mut self,
        source: NodeIndex,
        statement: &If,
        then_target: NodeIndex,
        else_target: NodeIndex,
        join: Option<NodeIndex>,
        shared_tail: bool,
    ) -> Option<PathResult> {
        let base_rewrite = self.rewrite.clone();
        let base_visited = self.visited.checkpoint();
        let then_transfer = self.edge_transfer(
            self.function
                .edges(source)
                .find(|edge| {
                    edge.target() == then_target
                        && edge.weight().branch_type == BranchType::Then
                })?
                .weight(),
            &base_rewrite,
        )?;
        let then_result = self.build_path(then_target, join, None)?;
        let mut then_rewrite = self.rewrite.clone();
        self.rewrite = base_rewrite.clone();
        let then_visited = self.visited.take_branch(&base_visited);
        let else_transfer = self.edge_transfer(
            self.function
                .edges(source)
                .find(|edge| {
                    edge.target() == else_target
                        && edge.weight().branch_type == BranchType::Else
                })?
                .weight(),
            &base_rewrite,
        )?;
        let else_result = self.build_path(else_target, join, None)?;
        let mut else_rewrite = self.rewrite.clone();
        if !Self::conditional_arms_join(join, shared_tail, &then_result, &else_result) {
            return None;
        }
        let both_reach =
            join.is_some_and(|join| then_result.next == Some(join) && else_result.next == Some(join));
        if shared_tail && !both_reach && then_rewrite != else_rewrite {
            return None;
        }
        if !self.allow_arm_copy(&then_visited, &base_visited) {
            return None;
        }
        let copied_cells = self.copied_cell_renames(&then_visited);
        self.visited.merge(then_visited);
        let mut then_block = then_transfer;
        then_block.extend_block(then_result.block);
        let mut else_block = else_transfer;
        else_block.extend_block(else_result.block);
        if !copied_cells.is_empty() {
            fill_deferred(&mut else_block, &mut |node| self.function.block(node).unwrap().clone());
            rename_copied_cells(&mut else_block, &copied_cells);
        }
        self.materialize_optional_export_gaps(
            &base_rewrite,
            &mut then_rewrite,
            &mut else_rewrite,
            join,
            both_reach,
            &mut then_block,
            &mut else_block,
        )?;
        self.rewrite =
            self.reconcile_rewrite(&base_rewrite, &then_rewrite, &else_rewrite, join)?;
        let mut condition = self.rewrite_rvalue_with(statement.condition.clone(), &base_rewrite);
        simplify_conditional(&mut condition, &mut then_block, &mut else_block);
        Some(PathResult {
            block: Block::from(vec![If::new(condition, then_block, else_block).from_branch(statement.node_origin.clone()).into()]),
            next: join,
        })
    }

    /// Earliest node reachable from both arms of a conditional such that the
    /// arms consume disjoint node sets before it.  Nodes already consumed are
    /// ignored; inside a loop the search stays within the loop's own nodes and
    /// never crosses the header.  Returns `None` when the arms share nothing
    /// (or when the shared region has no single entry).
    /// Check in O(V+E) using `tail_scratch` whether the unvisited subgraphs
    /// reachable from `then_target` and `else_target` (stopping at `stop` and
    /// staying inside `ctx` when in a loop) share strictly more than `budget`
    /// nodes. Used in `ArmCopies::Bounded` mode to skip speculative plain
    /// conditional walks that would exhaust `self.growth` before reaching
    /// `allow_arm_copy`, preserving budget for `build_topological_dag_diamond`.
    fn arms_overlap_exceeds_budget(
        &self,
        then_target: NodeIndex,
        else_target: NodeIndex,
        stop: Option<NodeIndex>,
        ctx: Option<&LoopContext<'_>>,
        budget: usize,
    ) -> bool {
        let allowed = |node: NodeIndex| {
            self.analysis.reachable.contains(&node)
                && !self.visited.contains(&node)
                && Some(node) != stop
                && ctx.is_none_or(|ctx| node != ctx.info.header && ctx.info.nodes.contains(&node))
        };
        let mut sc = self.tail_scratch.borrow_mut();
        sc.ensure_len(self.function.graph().node_bound());
        let g = sc.next_all();
        let SharedTailScratch {
            then_all,
            else_all,
            work,
            ..
        } = &mut *sc;
        work.clear();
        work.push(then_target);
        let mut then_count = 0usize;
        while let Some(node) = work.pop() {
            let idx = node.index();
            if !allowed(node) || then_all[idx] == g {
                continue;
            }
            then_all[idx] = g;
            then_count += 1;
            work.extend(self.function.successor_blocks(node));
        }
        if then_count <= budget {
            return false;
        }
        work.clear();
        work.push(else_target);
        let mut overlap = 0usize;
        while let Some(node) = work.pop() {
            let idx = node.index();
            if !allowed(node) || else_all[idx] == g {
                continue;
            }
            else_all[idx] = g;
            if then_all[idx] == g {
                overlap += 1;
                if overlap > budget {
                    return true;
                }
            }
            work.extend(self.function.successor_blocks(node));
        }
        false
    }

    fn shared_tail_join(
        &self,
        then_target: NodeIndex,
        else_target: NodeIndex,
        ctx: Option<&LoopContext<'_>>,
        stop: Option<NodeIndex>,
    ) -> Option<NodeIndex> {
        if !self.allow_shared_tail {
            return None;
        }
        let allowed = |node: NodeIndex| {
            self.analysis.reachable.contains(&node)
                && !self.visited.contains(&node)
                && ctx.is_none_or(|ctx| node != ctx.info.header && ctx.info.nodes.contains(&node))
        };
        let mut sc = self.tail_scratch.borrow_mut();
        sc.ensure_len(self.function.graph().node_bound());
        let g_all = sc.next_all();

        // Forward reachability into a generation-stamped array, recording
        // visited nodes (excluding `candidate`) into `out` when provided.
        let reach_into = |start: NodeIndex,
                          candidate: Option<NodeIndex>,
                          stamp: &mut [u32],
                          gen_mark: u32,
                          work: &mut Vec<NodeIndex>,
                          mut out: Option<&mut Vec<NodeIndex>>| {
            #[cfg(test)]
            SHARED_TAIL_REACH_CALLS.with(|count| count.set(count.get() + 1));
            if let Some(ref mut v) = out {
                v.clear();
            }
            work.clear();
            work.push(start);
            while let Some(node) = work.pop() {
                #[cfg(test)]
                SHARED_TAIL_NODE_POPS.with(|count| count.set(count.get() + 1));
                let idx = node.index();
                if !allowed(node) || stamp[idx] == gen_mark {
                    continue;
                }
                stamp[idx] = gen_mark;
                if Some(node) != candidate
                    && let Some(ref mut v) = out
                {
                    v.push(node);
                }
                if Some(node) == candidate || Some(node) == stop {
                    continue;
                }
                work.extend(self.function.successor_blocks(node));
            }
            if let Some(cand) = candidate {
                stamp[cand.index()] = 0;
            }
        };

        {
            let SharedTailScratch {
                then_all,
                else_all,
                work,
                common,
                ..
            } = &mut *sc;
            reach_into(then_target, None, then_all, g_all, work, None);
            // Collect `else_all` and `common = then_all ∩ else_all` in one pass.
            #[cfg(test)]
            SHARED_TAIL_REACH_CALLS.with(|count| count.set(count.get() + 1));
            common.clear();
            work.clear();
            work.push(else_target);
            while let Some(node) = work.pop() {
                #[cfg(test)]
                SHARED_TAIL_NODE_POPS.with(|count| count.set(count.get() + 1));
                let idx = node.index();
                if !allowed(node) || else_all[idx] == g_all {
                    continue;
                }
                else_all[idx] = g_all;
                if then_all[idx] == g_all {
                    common.push(node);
                }
                if Some(node) == stop {
                    continue;
                }
                work.extend(self.function.successor_blocks(node));
            }
        }

        if sc.common.is_empty() {
            return None;
        }
        sc.common.sort_by_key(|node| node.index());
        if sc.common.len() > 256 {
            // Too many to try each: the join leads into the rest of the shared
            // code, so it is entered from outside of it.
            // shortcut: the first 256 entries, until a search linear in the tail replaces it.
            let SharedTailScratch {
                then_all,
                else_all,
                common,
                ..
            } = &mut *sc;
            common.retain(|&node| {
                self.function.predecessor_blocks(node).any(|predecessor| {
                    let pi = predecessor.index();
                    !(then_all[pi] == g_all && else_all[pi] == g_all)
                })
            });
            common.truncate(256);
        }
        let mut best: Option<(usize, NodeIndex)> = None;
        let mut g_viable: Option<u32> = None;
        let n_common = sc.common.len();
        for ci in 0..n_common {
            let candidate = sc.common[ci];
            #[cfg(test)]
            let prune = !REFERENCE_SHARED_TAIL.with(std::cell::Cell::get);
            #[cfg(not(test))]
            let prune = true;
            if prune && g_viable.is_some_and(|gv| sc.viable[candidate.index()] != gv) {
                continue;
            }
            // The continuation walk must be able to start at the join: a
            // loop header (generic/numeric/while) is only enterable through
            // its own init/region machinery.
            if self.analysis.loops_by_header.contains_key(&candidate)
                || self.analysis.numeric_loops_by_header.contains_key(&candidate)
                || self.analysis.while_loops_by_header.contains_key(&candidate)
            {
                continue;
            }
            let g_pre = sc.next_pre();
            {
                let SharedTailScratch {
                    pre_then,
                    pre_else,
                    work,
                    pre_then_nodes,
                    pre_else_nodes,
                    ..
                } = &mut *sc;
                reach_into(then_target, Some(candidate), pre_then, g_pre, work, Some(pre_then_nodes));
                reach_into(else_target, Some(candidate), pre_else, g_pre, work, Some(pre_else_nodes));
            }
            let overlaps = sc.pre_else_nodes.iter().any(|&node| {
                sc.pre_then[node.index()] == g_pre
                    && (self.analysis.while_loops_by_header.contains_key(&node)
                        || (!is_return_block(self.function, node)
                            && !is_copyable_block(self.function, node)))
            });
            if overlaps {
                continue;
            }
            let may_rehit_pre = |node: NodeIndex, then_all: &[u32], else_all: &[u32]| {
                let ni = node.index();
                node != candidate
                    && then_all[ni] == g_all
                    && else_all[ni] == g_all
                    && (self.analysis.while_loops_by_header.contains_key(&node)
                        || (!is_return_block(self.function, node)
                            && !is_copyable_block(self.function, node)))
            };
            let needs_post = sc
                .pre_then_nodes
                .iter()
                .chain(&sc.pre_else_nodes)
                .any(|&node| may_rehit_pre(node, &sc.then_all, &sc.else_all));
            if needs_post {
                let g_post = sc.next_post();
                {
                    let SharedTailScratch { post, work, .. } = &mut *sc;
                    reach_into(candidate, None, post, g_post, work, None);
                }
                let rehits = sc
                    .pre_then_nodes
                    .iter()
                    .chain(&sc.pre_else_nodes)
                    .any(|&node| {
                        sc.post[node.index()] == g_post
                            && may_rehit_pre(node, &sc.then_all, &sc.else_all)
                    });
                if rehits {
                    continue;
                }
            }
            let size = sc.pre_then_nodes.len() + sc.pre_else_nodes.len();
            if best.is_none_or(|(best_size, _)| size < best_size) {
                best = Some((size, candidate));
            }
            // Once c passes the proof, any other valid join must occur in at
            // least one arm's pre-c set. Otherwise both arms have a path to c
            // avoiding that other join, so their prefixes still overlap at c.
            // Keep the original node order and proof for every viable join;
            // cycles may expose several valid candidates with different sizes.
            let gv = sc.next_viable();
            {
                let SharedTailScratch {
                    viable,
                    pre_then_nodes,
                    pre_else_nodes,
                    ..
                } = &mut *sc;
                for &node in pre_then_nodes.iter().chain(pre_else_nodes.iter()) {
                    viable[node.index()] = gv;
                }
            }
            g_viable = Some(gv);
        }
        best.map(|(_, join)| join)
    }

    fn continuation_hits_branch(
        &self,
        join: NodeIndex,
        ctx: Option<&LoopContext<'_>>,
        stop: Option<NodeIndex>,
        base_visited: &VisitCheckpoint,
    ) -> bool {
        let mut seen = FxHashSet::default();
        let mut work = vec![join];
        while let Some(node) = work.pop() {
            if !self.analysis.reachable.contains(&node)
                || ctx.is_some_and(|ctx| node == ctx.info.header || !ctx.info.nodes.contains(&node))
                || Some(node) == stop
                || !seen.insert(node)
            {
                continue;
            }
            if self.visited.contains_since(&node, base_visited)
                && (self.analysis.while_loops_by_header.contains_key(&node)
                    || (!is_return_block(self.function, node)
                        && !is_copyable_block(self.function, node)))
            {
                return true;
            }
            work.extend(self.function.successor_blocks(node));
        }
        false
    }

    /// Whether a conditional may use the enclosing walk's stop `join` as its
    /// guard target.  A one-statement terminal stop (`return x`) is not:
    /// duplicating it keeps every inlined copy of a body in the same shape for
    /// the de-inline pass.  The exception is the join of an enclosing
    /// shared-tail conditional, which is emitted once whatever its size -
    /// unless it returns a value its predecessors assign (`v = true` ...
    /// `return v`, an out-of-SSA phi): each arm would then assign `v` only for
    /// the return to be pushed back into the arm.
    fn may_guard_to(&self, join: NodeIndex) -> bool {
        !self.block_is_small_terminal(join)
            || (self.shared_joins.contains(&join) && !self.returns_path_value(join))
    }

    fn returns_path_value(&self, join: NodeIndex) -> bool {
        let Some(block) = self.function.block(join) else {
            return false;
        };
        let read = block
            .iter()
            .flat_map(|statement| statement.values_read())
            .collect::<FxHashSet<_>>();
        !read.is_empty()
            && self.function.predecessor_blocks(join).any(|predecessor| {
                self.function.block(predecessor).is_some_and(|block| {
                    block.iter().any(|statement| {
                        statement.any_local_write(&mut |local| read.contains(local))
                    })
                })
            })
    }

    /// A block with no successor whose only real statement is a `return` or
    /// `break`.
    fn block_is_small_terminal(&self, node: NodeIndex) -> bool {
        if self.function.successor_blocks(node).next().is_some() {
            return false;
        }
        let Some(block) = self.function.block(node) else {
            return false;
        };
        let mut statements = block.iter().filter(|statement| !is_ignorable(statement));
        matches!(
            (statements.next(), statements.next()),
            (Some(Statement::Return(_) | Statement::Break(_)), None)
        )
    }

    /// An arm that flows straight back to the loop header (no `stop` hit) is
    /// an explicit `continue` once a tail is emitted after the `if`.
    fn seal_shared_tail_arm(result: &mut PathResult, join: NodeIndex, header: NodeIndex) {
        if result.next == Some(header) && join != header && !block_ends_terminal(&result.block) {
            result.block.push(Statement::Continue(ast::Continue {}));
            result.next = None;
        }
    }

    /// Whether two conditional arms meet the structured join.  Without a
    /// shared tail both arms must reach `join`.  With a shared tail an arm may
    /// instead terminate (its block ends in `return`/`break`/`continue`) while
    /// the other reaches the join, so the tail is emitted exactly once.
    fn conditional_arms_join(
        join: Option<NodeIndex>,
        shared_tail: bool,
        then_result: &PathResult,
        else_result: &PathResult,
    ) -> bool {
        if !shared_tail {
            return then_result.next == join && else_result.next == join;
        }
        let arm_ok =
            |result: &PathResult| result.next == join || block_ends_terminal(&result.block);
        arm_ok(then_result)
            && arm_ok(else_result)
            && (then_result.next == join || else_result.next == join)
    }
    fn build_transfer_arm(
        &mut self,
        source: NodeIndex,
        target: NodeIndex,
        context: &LoopContext<'_>,
    ) -> Option<PathResult> {
        let result = self.build_transfer_arm_inner(source, target, context);
        result
    }

    fn build_transfer_arm_inner(
        &mut self,
        source: NodeIndex,
        target: NodeIndex,
        context: &LoopContext<'_>,
    ) -> Option<PathResult> {
        if target == context.info.header {
            return Some(PathResult {
                block: Block::from(vec![Statement::Continue(ast::Continue {}).into()]),
                next: Some(target),
            });
        }
        if context.info.nodes.contains(&target) {
            return self.build_path(target, Some(context.info.header), Some(context));
        }
        if target != context.info.join && is_return_block(self.function, target) {
            return self.build_path(target, None, Some(context));
        }
        if self.external_region_reaches_header(target, context) {
            return self.build_path(target, Some(context.info.header), Some(context));
        }
        // Do not reject an ancestor-owned adapter solely by set membership:
        // `build_exit_adapter` proves that it is the unique path from this
        // arm to the current loop join.  A direct ancestor escape cannot pass
        // that proof because its header has already been visited (and any
        // cycle/ambiguous path is rejected there).
        if let Some((selector, targets)) = &context.exit_dispatch
            && let Some(&(_, code)) = targets.iter().find(|&&(t, _)| t == target)
        {
            return Some(PathResult {
                block: Block::from(vec![
                    Assign::new(
                        vec![LValue::Local(selector.clone())],
                        vec![Literal::Number(code as f64).into()],
                    ).into(),
                    Statement::Break(ast::Break {}),
                ]),
                next: Some(context.info.join),
            });
        }
        if context.adapter_entry == Some(target) {
            return Some(PathResult {
                block: Block::from(vec![Statement::Break(ast::Break {})]),
                next: Some(context.info.join),
            });
        }
        let mut block = Block::default();
        // This is a transfer from inside the loop body. A target equal to
        // `normal_exit` is still a body-side break and must run that adapter;
        // only the header's Else edge represents implicit exhaustion.
        let adapter = self.build_exit_adapter(target, context.info.join, context, Some(source))?;
        block.extend_block(adapter.block);
        self.push_body_break(&mut block, context);
        Some(PathResult {
            block,
            next: Some(context.info.join),
        })
    }

    /// Return the nested conditional shape described in
    /// [`build_conditional`].  The returned boolean records whether the
    /// nested Then edge reaches the shared outer-Else target; in that case
    /// the alternate branch is selected by `outer and not inner`.
    fn shared_tail_shape(
        &self,
        source: NodeIndex,
        inner_target: NodeIndex,
        common_target: NodeIndex,
        context: &LoopContext<'_>,
    ) -> Option<(std::borrow::Cow<'a, If>, NodeIndex, NodeIndex, bool)> {
        if inner_target == common_target || !context.info.nodes.contains(&inner_target) {
            return None;
        }
        // The rewrite consumes the nested conditional node, so `source` must be
        // its only entry. A nested loop header is also entered by its back
        // edge; folding its test into `outer and inner` would drop the loop.
        if self
            .function
            .predecessor_blocks(inner_target)
            .any(|predecessor| predecessor != source && self.analysis.reachable.contains(&predecessor))
        {
            return None;
        }
        let block = self.function.block(inner_target)?;
        let statement = block.last()?;
        if block
            .iter()
            .take(block.len().saturating_sub(1))
            .any(|statement| !is_ignorable(statement))
        {
            return None;
        }
        let inner = if_terminator(statement)?;
        if !inner.then_block.lock().is_empty() || !inner.else_block.lock().is_empty() {
            return None;
        }
        let (then_edge, else_edge) = self.function.conditional_edges(inner_target)?;
        if !then_edge.weight().arguments.is_empty() || !else_edge.weight().arguments.is_empty() {
            return None;
        }
        let inner_then = then_edge.target();
        let inner_else = else_edge.target();
        let inner_then_is_common = inner_then == common_target;
        if !inner_then_is_common && inner_else != common_target {
            return None;
        }
        let alternate = if inner_then_is_common {
            inner_else
        } else {
            inner_then
        };
        if alternate == common_target || !context.info.nodes.contains(&alternate) {
            return None;
        }
        Some((inner, common_target, alternate, inner_then_is_common))
    }

    fn build_shared_tail_conditional(
        &mut self,
        source: NodeIndex,
        statement: &If,
        inner_target: NodeIndex,
        common_target: NodeIndex,
        inner: &If,
        alternate_target: NodeIndex,
        inner_then_is_common: bool,
        context: &LoopContext<'_>,
    ) -> Option<PathResult> {
        let base_rewrite = self.rewrite.clone();
        let outer_then = self
            .function
            .edges(source)
            .find(|edge| {
                edge.target() == inner_target && edge.weight().branch_type == BranchType::Then
            })?
            .weight()
            .clone();
        let outer_else = self
            .function
            .edges(source)
            .find(|edge| {
                edge.target() == common_target && edge.weight().branch_type == BranchType::Else
            })?
            .weight()
            .clone();
        if !outer_then.arguments.is_empty() || !outer_else.arguments.is_empty() {
            return None;
        }
        let (inner_then_edge, inner_else_edge) = self.function.conditional_edges(inner_target)?;
        let alternate_edge = if inner_then_is_common {
            inner_else_edge
        } else {
            inner_then_edge
        };
        if !alternate_edge.weight().arguments.is_empty() {
            return None;
        }

        // Build the alternate arm first, then the shared arm from the common
        // outer-Else target.  Both paths are required to reach this loop's
        // header; otherwise the one-successor PathResult cannot encode their
        // distinct terminal ports.
        let alternate_result = self.build_transfer_arm(source, alternate_target, context)?;
        let alternate_rewrite = self.rewrite.clone();
        self.rewrite = base_rewrite.clone();
        let common_result = self.build_transfer_arm(source, common_target, context)?;
        let common_rewrite = self.rewrite.clone();
        if alternate_result.next != common_result.next {
            return None;
        }
        let continuation = alternate_result.next;
        let mut alternate_block = alternate_result.block;
        let mut common_block = common_result.block;
        let mut alternate_map = alternate_rewrite;
        let mut common_map = common_rewrite;
        self.materialize_optional_export_gaps(
            &base_rewrite,
            &mut alternate_map,
            &mut common_map,
            continuation,
            continuation.is_some_and(|join| {
                alternate_result.next == Some(join) && common_result.next == Some(join)
            }),
            &mut alternate_block,
            &mut common_block,
        )?;
        self.rewrite =
            self.reconcile_rewrite(&base_rewrite, &alternate_map, &common_map, continuation)?;

        // The nested conditional node is consumed by this factoring rewrite,
        // not emitted as a statement.  Its block has no executable prefix by
        // construction; marking it visited prevents a later shared-tail walk
        // from trying to consume it again.
        self.visited.insert(inner_target);
        let outer_condition = self.rewrite_rvalue_with(statement.condition.clone(), &base_rewrite);
        let mut inner_condition = self.rewrite_rvalue_with(inner.condition.clone(), &base_rewrite);
        if inner_then_is_common {
            inner_condition = Unary::new(inner_condition, UnaryOperation::Not).reduce_condition();
        }
        let mut condition =
            Binary::new(outer_condition, inner_condition, ast::BinaryOperation::And)
                .reduce_condition();
        strip_terminal_continue(&mut alternate_block);
        strip_terminal_continue(&mut common_block);
        simplify_conditional(&mut condition, &mut alternate_block, &mut common_block);
        let output = Block::from(vec![
            If::new(condition, alternate_block, common_block).into(),
        ]);
        Some(PathResult {
            block: output,
            next: continuation,
        })
    }
}

fn is_ignorable(statement: &Statement) -> bool {
    matches!(statement, Statement::Comment(_) | Statement::Empty(_))
}

fn is_linear_statement(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::Call(_)
            | Statement::MethodCall(_)
            | Statement::Assign(_)
            | Statement::Close(_)
            | Statement::SetList(_)
            | Statement::Comment(_)
            | Statement::Empty(_)
    )
}

/// Detect a break owned by the current loop body.  Breaks nested inside an
/// already-structured loop target that inner loop, so recurse only through
/// conditionals here; descending into another loop would over-reject safe
/// adapter paths while still missing the path-sensitive direct break case.
fn block_has_owned_break(block: &Block) -> bool {
    block.iter().any(|statement| match statement {
        Statement::Break(_) => true,
        Statement::If(if_statement) => {
            block_has_owned_break(&if_statement.then_block.lock())
                || block_has_owned_break(&if_statement.else_block.lock())
        }
        _ => false,
    })
}

/// Rewrite the outer references of a while body whose condition register is
/// reused as a nested generic-for result.  Generic-for bodies have their own
/// result bindings and must not be rewritten; only the iterator RHS (which is
/// evaluated in the enclosing scope) observes the carried `current` value.
fn rewrite_while_carried_alias(
    block: &mut Block,
    condition_local: &RcLocal,
    carry_local: &RcLocal,
    current_local: &RcLocal,
) {
    let mut generic_seen = false;
    for statement in &mut block.0 {
        match statement {
            Statement::GenericFor(for_loop) => {
                for value in &mut for_loop.right {
                    for local in value.values_read_mut() {
                        if local == condition_local {
                            *local = current_local.clone();
                        }
                    }
                }
                generic_seen = true;
            }
            Statement::If(if_statement) => {
                for local in if_statement.condition.values_read_mut() {
                    if local == condition_local {
                        *local = current_local.clone();
                    }
                }
                rewrite_while_carried_alias(
                    &mut if_statement.then_block.lock(),
                    condition_local,
                    carry_local,
                    current_local,
                );
                rewrite_while_carried_alias(
                    &mut if_statement.else_block.lock(),
                    condition_local,
                    carry_local,
                    current_local,
                );
            }
            Statement::While(while_statement) => {
                for local in while_statement.condition.values_read_mut() {
                    if local == condition_local {
                        *local = current_local.clone();
                    }
                }
                rewrite_while_carried_alias(
                    &mut while_statement.block.lock(),
                    condition_local,
                    carry_local,
                    current_local,
                );
            }
            Statement::Repeat(repeat_statement) => {
                for local in repeat_statement.condition.values_read_mut() {
                    if local == condition_local {
                        *local = current_local.clone();
                    }
                }
                rewrite_while_carried_alias(
                    &mut repeat_statement.block.lock(),
                    condition_local,
                    carry_local,
                    current_local,
                );
            }
            Statement::Assign(assign)
                if generic_seen
                    && assign.left.len() == 1
                    && (assign.left[0].as_local() == Some(condition_local)
                        || assign.left[0].as_local() == Some(carry_local)) =>
            {
                // Keep ordinary post-loop assignments intact.  Their source
                // AST shape is indistinguishable from a compiler-generated
                // exhaustion adapter, and a historical `= nil` seed is not
                // provenance (nor is it killed reliably by the old helper).
                // Exact exhaustion-only copies are handled by the CFG-backed
                // builder before this rewrite runs.
                for local in assign.values_read_mut() {
                    if local == condition_local {
                        *local = current_local.clone();
                    }
                }
                for local in assign.values_written_mut() {
                    if local == condition_local {
                        *local = current_local.clone();
                    }
                }
            }
            _ => {
                for local in statement.values_read_mut() {
                    if local == condition_local {
                        *local = current_local.clone();
                    }
                }
                for local in statement.values_written_mut() {
                    if local == condition_local {
                        *local = current_local.clone();
                    }
                }
            }
        }
    }
}

/// Positive allow-list for statements that may be commuted across a generic
/// iterator preparation marker.  In particular, `Close` is intentionally not
/// included: it changes upvalue lifetime even though its `LocalRw` summary is
/// empty.  Calls, metamethod-sensitive writes, and indexed/global stores are
/// likewise rejected until iterator provenance/effects are available.
fn is_reorderable_for_init_suffix(statement: &Statement) -> bool {
    let Statement::Assign(assign) = statement else {
        return false;
    };
    !assign.left.is_empty()
        && assign
            .left
            .iter()
            .all(|left| matches!(left, LValue::Local(_)))
        && !assign.right.is_empty()
        && assign.right.iter().all(ast::is_total_pure)
}

/// Whether control cannot fall out of the end of `block`: its last real
/// statement is `return`/`break`/`continue`, or an `if` whose two arms both
/// end that way.
fn contains_loop_exit_or_goto(block: &Block, in_nested_loop: bool) -> bool {
    block.0.iter().any(|statement| match statement {
        Statement::Break(_) => !in_nested_loop,
        Statement::Goto(_) => true,
        Statement::If(branch) => {
            contains_loop_exit_or_goto(&branch.then_block.lock(), in_nested_loop)
                || contains_loop_exit_or_goto(&branch.else_block.lock(), in_nested_loop)
        }
        Statement::While(node) => contains_loop_exit_or_goto(&node.block.lock(), true),
        Statement::Repeat(node) => contains_loop_exit_or_goto(&node.block.lock(), true),
        Statement::NumericFor(node) => contains_loop_exit_or_goto(&node.block.lock(), true),
        Statement::GenericFor(node) => contains_loop_exit_or_goto(&node.block.lock(), true),
        _ => false,
    })
}

fn block_ends_terminal(block: &Block) -> bool {
    let Some(last) = block.iter().rev().find(|statement| !is_ignorable(statement)) else {
        return false;
    };
    match last {
        // A `goto` defers a block ending in a return.
        Statement::Return(_) | Statement::Break(_) | Statement::Continue(_) | Statement::Goto(_) => true,
        // An unconditional loop with no `break` targeting it (or deferred `goto`) never falls through.
        Statement::While(while_statement) => {
            matches!(while_statement.condition, RValue::Literal(Literal::Boolean(true)))
                && !contains_loop_exit_or_goto(&while_statement.block.lock(), false)
        }
        Statement::Repeat(repeat_statement) => {
            matches!(repeat_statement.condition, RValue::Literal(Literal::Boolean(false)))
                && !contains_loop_exit_or_goto(&repeat_statement.block.lock(), false)
        }
        Statement::If(if_statement) => {
            let then_block = if_statement.then_block.lock();
            let else_block = if_statement.else_block.lock();
            !then_block.is_empty()
                && !else_block.is_empty()
                && block_ends_terminal(&then_block)
                && block_ends_terminal(&else_block)
        }
        _ => false,
    }
}

/// A body ending `if c then break end`: the test of a `repeat ... until c`,
/// which reads better than returning from inside the loop.
fn ends_with_break_test(block: &Block) -> bool {
    matches!(block.0.iter().rev().find(|statement| !is_ignorable(statement)), Some(Statement::If(branch))
        if branch.else_block.lock().is_empty()
            && matches!(branch.then_block.lock().0.as_slice(), [Statement::Break(_)]))
}

/// Replace the `break`s of the loop `block` is the body of, outside loops
/// nested in it, with `ret`.
fn breaks_as(block: &mut Block, ret: &Statement) {
    for statement in &mut block.0 {
        match statement {
            Statement::Break(_) => *statement = ret.clone(),
            Statement::If(branch) => {
                breaks_as(&mut branch.then_block.lock(), ret);
                breaks_as(&mut branch.else_block.lock(), ret);
            }
            _ => {}
        }
    }
}

/// Remove `continue` statements that end a loop body, including those that
/// end the arms of a trailing `if`: control would reach the next iteration
/// anyway, so they carry no information.
fn strip_trailing_continues(block: &mut Block) {
    let Some(index) = block
        .0
        .iter()
        .rposition(|statement| !is_ignorable(statement))
    else {
        return;
    };
    match &mut block.0[index] {
        Statement::Continue(_) => {
            block.0.remove(index);
        }
        Statement::If(if_statement) => {
            strip_trailing_continues(&mut if_statement.then_block.lock());
            strip_trailing_continues(&mut if_statement.else_block.lock());
        }
        _ => {}
    }
}

fn strip_terminal_continue(block: &mut Block) {
    let Some(index) = block
        .0
        .iter()
        .rposition(|statement| !is_ignorable(statement))
    else {
        return;
    };
    if matches!(block.0[index], Statement::Continue(_)) {
        block.0.remove(index);
    }
}

/// Place an edge-value copy before an explicit transfer.  `break`, `continue`
/// and `return` terminate a Luau block, so appending a copy after one would
/// either produce invalid source or rely on cleanup to delete a write that the
/// value-flow analysis already considered observable.
fn insert_before_terminal(block: &mut Block, statement: Statement) {
    let index = block
        .0
        .iter()
        .rposition(|candidate| !is_ignorable(candidate))
        .filter(|&index| {
            matches!(
                block.0[index],
                Statement::Break(_) | Statement::Continue(_) | Statement::Return(_)
            )
        })
        .unwrap_or(block.len());
    block.insert(index, statement);
}

fn simplify_conditional(condition: &mut RValue, then_block: &mut Block, else_block: &mut Block) {
    if then_block.is_empty() && !else_block.is_empty() {
        let value = std::mem::replace(condition, Literal::Nil.into());
        *condition = Unary::new(value, UnaryOperation::Not).reduce_condition();
        std::mem::swap(then_block, else_block);
    }
}

fn global_is_named(global: &ast::Global, name: &str) -> bool {
    global.0 == name.as_bytes()
}

fn call_is_named(value: &RValue, name: &str) -> bool {
    let call = match value {
        RValue::Call(call) => call,
        RValue::Select(ast::Select::Call(call)) => call,
        _ => return false,
    };
    matches!(call.value.as_ref(), RValue::Global(global) if global_is_named(global, name))
}

/// Prove that a specialized prep opcode has the source expression whose VM
/// fast path it assumes.  `FORGPREP_NEXT` is emitted for `pairs(...)` (or the
/// explicit `next, table` tuple), while `FORGPREP_INEXT` assumes `ipairs(...)`.
/// Arbitrary RHS values with those opcodes are malformed/custom bytecode and
/// must remain on the certified fallback path.
fn source_proves_for_prep_kind(init: &ast::GenericForInit, origin: ast::ForOrigin) -> bool {
    source_proves_for_prep_kind_with_alias(init, origin, None)
}

/// Resolve the small same-block value-flow pattern emitted by Luau's optimizer
/// for specialized iterator loops.  The compiler may first copy the builtin
/// `ipairs`/`pairs` function into a local and then call that local in the
/// `GenericForInit` marker (`local iter = ipairs; ... in iter(t)`).  The
/// source-like printer preserves the local call expression, so it is safe to
/// accept this only when the latest write to that local in the same pre-marker
/// block is the direct builtin global assignment.  An incoming upvalue or an
/// otherwise unwritten local proves stability, not builtin identity, and stays
/// on the certified fallback path.
fn source_proves_for_prep_kind_with_alias(
    init: &ast::GenericForInit,
    origin: ast::ForOrigin,
    alias_context: Option<(&ast::Block, usize)>,
) -> bool {
    source_proves_for_prep_kind_with_alias_and_upvalues(
        init,
        origin,
        alias_context,
        &|_| false,
        &|_, _| false,
    )
}

/// Like [`source_proves_for_prep_kind_with_alias`], additionally accepting a
/// callee that `is_stable_upvalue`: an incoming upvalue of this function that
/// no statement or edge transfer in the function ever writes.
///
/// Luau's compiler emits `FORGPREP_NEXT`/`FORGPREP_INEXT` only after proving,
/// on the source side, that the callee is a never-written alias chain ending
/// in the builtin (`local ipairs = ipairs` at module scope is the canonical
/// example).  The specialized opcode is therefore itself the compiler's proof
/// that such an alias is the builtin, and printing the alias call preserves the
/// exact source form; recompiling the emitted source selects the same prep.
///
/// `is_dominating_global` holds for a local of this function whose only write
/// is `local = <the named global>` in a block that strictly dominates the
/// marker's block (`local pairs = pairs` before an earlier loop): the same
/// never-written alias, defined outside the marker's own block.
fn source_proves_for_prep_kind_with_alias_and_upvalues(
    init: &ast::GenericForInit,
    origin: ast::ForOrigin,
    alias_context: Option<(&ast::Block, usize)>,
    is_stable_upvalue: &dyn Fn(&RcLocal) -> bool,
    is_dominating_global: &dyn Fn(&RcLocal, &str) -> bool,
) -> bool {
    let ipairs_aux = origin.aux & 0x8000_0000 != 0;
    let canonical_aux = (if ipairs_aux { 0x8000_0000 } else { 0 }) | origin.result_count as u32;
    if origin.result_count == 0 || origin.aux != canonical_aux {
        return false;
    }

    // A local is a proven alias of the builtin `name` when it is a stable
    // incoming upvalue (see above) or when the latest write to it in the same
    // pre-marker block is the direct builtin global assignment.
    let local_is_builtin_alias = |callee: &RcLocal, name: &str| {
        if is_stable_upvalue(callee) {
            return true;
        }
        let Some((block, marker)) = alias_context else {
            return false;
        };
        // Find the latest local write before the marker, not merely a direct
        // assignment.  A later non-global write must invalidate the alias.
        let definition = block.iter().take(marker).rev().find(|statement| {
            statement
                .any_local_write(&mut |written| written == callee)
        });
        let Some(definition) = definition else {
            return is_dominating_global(callee, name);
        };
        let Statement::Assign(assign) = definition else {
            return false;
        };
        assign.left.len() == 1
            && assign.right.len() == 1
            && assign.left[0].as_local() == Some(callee)
            && matches!(&assign.right[0], RValue::Global(global) if global_is_named(global, name))
    };
    let value_is_builtin_or_alias = |value: &RValue, name: &str| match value {
        RValue::Global(global) => global_is_named(global, name),
        RValue::Local(local) => local_is_builtin_alias(local, name),
        _ => false,
    };
    let call_is_builtin_or_alias = |value: &RValue, name: &str| {
        if call_is_named(value, name) {
            return true;
        }
        let call = match value {
            RValue::Call(call) => call,
            RValue::Select(ast::Select::Call(call)) => call,
            _ => return false,
        };
        let RValue::Local(callee) = call.value.as_ref() else {
            return false;
        };
        local_is_builtin_alias(callee, name)
    };

    match origin.prep_kind {
        // The high AUX bit selects the ipairs-style FORGLOOP write/exit
        // behavior.  A generic prep with that bit set is not equivalent to an
        // ordinary source iterator, so keep malformed/custom metadata out of
        // the source-shaped path.
        ast::ForPrepKind::Generic => !ipairs_aux,
        ast::ForPrepKind::Next => {
            !ipairs_aux
                && origin.result_count <= 2
                && match init.0.right.as_slice() {
                    [value] => call_is_builtin_or_alias(value, "pairs"),
                    [generator, _state] => value_is_builtin_or_alias(generator, "next"),
                    [generator, _state, RValue::Literal(Literal::Nil)] => {
                        value_is_builtin_or_alias(generator, "next")
                    }
                    _ => false,
                }
        }
        ast::ForPrepKind::Inext => {
            ipairs_aux
                && origin.result_count <= 2
                && init.0.right.len() == 1
                && call_is_builtin_or_alias(&init.0.right[0], "ipairs")
        }
    }
}

/// Validate the identity-bearing half of the generic-for protocol before any
/// region discovery mutates or consumes the CFG.  Production output always
/// carries provenance; a reachable marker without it is an explicit unsafe
/// metadata-loss condition rather than a request to guess the VM protocol.
fn validate_for_origins(
    function: &Function,
    protected_locals: &FxHashSet<RcLocal>,
) -> Result<(), UnsafeStructureReason> {
    let Some(entry) = function.entry().as_ref().copied() else {
        return Ok(());
    };
    if !function.blocks().any(|(_, block)| block.iter().any(|statement|
        matches!(statement, Statement::GenericForInit(_) | Statement::GenericForNext(_))))
    {
        return Ok(());
    }
    // Incoming upvalues that this function never writes (through a statement
    // or an edge transfer) and that are not parameters.  See
    // `source_proves_for_prep_kind_with_alias_and_upvalues`.
    let is_stable_upvalue = |local: &RcLocal| {
        protected_locals.contains(local)
            && !function.parameters.contains(local)
            && !function.blocks().any(|(_, block)| block.iter().any(|statement| statement.any_local_write(&mut |written| written == local)))
            && !function.graph().edge_weights().any(|edge| edge.arguments.iter().any(|(param, _)| param == local))
    };
    // Whether a local's only write in this function is `local = <global>` in
    // another block dominating the marker's: no parameter, capture group or
    // edge transfer, which could hold another value.
    let dominators = OnceCell::new();
    let is_dominating_global = |marker_block: NodeIndex, local: &RcLocal, name: &str| {
        if protected_locals.contains(local)
            || function.parameters.contains(local)
            || function.graph().edge_weights().any(|edge| edge.arguments.iter().any(|(param, _)| param == local))
        {
            return false;
        }
        let mut writes = 0;
        let mut definition = None;
        for (node, block) in function.blocks() {
            for statement in block.iter() {
                statement.visit_local_writes(&mut |written| {
                    writes += usize::from(written == local);
                    true
                });
                if let Statement::Assign(assign) = statement
                    && let ([LValue::Local(written)], [RValue::Global(global)]) = (assign.left.as_slice(), assign.right.as_slice())
                    && written == local
                    && global_is_named(global, name)
                {
                    definition = Some(node);
                }
            }
        }
        writes == 1 && definition.is_some_and(|definition| definition != marker_block
            && dominators.get_or_init(|| cfg::dominators::Dominators::new(function.graph(), entry))
                .dominators(marker_block)
                .is_some_and(|mut chain| chain.any(|node| node == definition)))
    };
    let mut reachable = FxHashSet::default();
    let mut work = vec![entry];
    while let Some(node) = work.pop() {
        if !reachable.insert(node) {
            continue;
        }
        work.extend(function.successor_blocks(node));
    }

    let mut init_origins = FxHashMap::default();
    let mut init_source_proven = FxHashMap::default();
    let mut next_origins = FxHashMap::default();
    let mut saw_marker = false;
    let mut saw_missing = false;
    for node in reachable {
        let Some(block) = function.block(node) else {
            continue;
        };
        for (statement_index, statement) in block.iter().enumerate() {
            match statement {
                Statement::GenericForInit(init) => {
                    saw_marker = true;
                    let Some(origin) = init.origin() else {
                        saw_missing = true;
                        continue;
                    };
                    if init_origins.insert(origin.id(), origin).is_some() {
                        return Err(UnsafeStructureReason::ForOriginDuplicate);
                    }
                    let proven = source_proves_for_prep_kind_with_alias_and_upvalues(
                        init,
                        origin,
                        Some((block, statement_index)),
                        &is_stable_upvalue,
                        &|local, name| is_dominating_global(node, local, name),
                    );
                    init_source_proven.insert(origin.id(), proven);
                }
                Statement::GenericForNext(next) => {
                    saw_marker = true;
                    let Some(origin) = next.origin() else {
                        saw_missing = true;
                        continue;
                    };
                    let result_count = next
                        .res_locals
                        .iter()
                        .filter(|lvalue| lvalue.as_local().is_some())
                        .count();
                    if result_count != origin.result_count as usize {
                        return Err(UnsafeStructureReason::ForOriginMismatch);
                    }
                    if next_origins.insert(origin.id(), origin).is_some() {
                        return Err(UnsafeStructureReason::ForOriginDuplicate);
                    }
                }
                _ => {}
            }
        }
    }
    if !saw_marker {
        return Ok(());
    }
    if saw_missing {
        return Err(UnsafeStructureReason::ForOriginMissing);
    }
    if init_origins.len() != next_origins.len()
        || init_origins.keys().any(|id| !next_origins.contains_key(id))
    {
        return Err(UnsafeStructureReason::ForOriginMismatch);
    }
    for (id, init_origin) in init_origins {
        let Some(next_origin) = next_origins.get(&id) else {
            return Err(UnsafeStructureReason::ForOriginMismatch);
        };
        if init_origin != *next_origin {
            return Err(UnsafeStructureReason::ForOriginMismatch);
        }
        if !init_source_proven.get(&id).copied().unwrap_or(false) {
            return Err(UnsafeStructureReason::ForOriginPrepKindUnsupported);
        }
    }
    Ok(())
}

/// Return a complete source-shaped AST only when all reachable nodes can be
/// consumed exactly once.  The caller owns the fallback policy.
pub fn lift(function: Function) -> Option<Block> {
    let protected_locals = function.parameters.iter().cloned().collect();
    lift_with_ignored_locals(function, &protected_locals)
}

/// Run the source-like pass while retaining whether a rejection is a concrete
/// semantic safety finding. Production selection may use only a certified
/// fallback allowed by its output policy after a rejection.
pub fn lift_attempt_with_ignored_locals(
    function: Function,
    protected_locals: &FxHashSet<RcLocal>,
) -> StructureAttempt {
    lift_attempt_borrowed_with_ignored_locals(&function, protected_locals)
}

/// A terminal, linear CFG needs no region discovery. Only accept complete
/// proofs here: every refusal returns to the unchanged typed validation path,
/// retaining its Unsafe/Unsupported precedence and retry behavior.
fn clone_terminal_single_block(function: &Function) -> Option<Block> {
    terminal_single_block(function).map(|entry| function.block(entry).unwrap().clone())
}

/// Move the statements of a terminal single-block function out of its CFG.
/// The CFG keeps an empty block, so the caller must not use it as a fallback.
/// Node origins record clones, so traced functions keep the cloning path.
pub fn take_terminal_single_block(function: &mut Function) -> Option<Block> {
    let entry = terminal_single_block(function)?;
    Some(std::mem::take(function.block_mut(entry).unwrap()))
}

fn terminal_single_block(function: &Function) -> Option<petgraph::stable_graph::NodeIndex> {
    #[cfg(test)]
    if REFERENCE_TERMINAL_BLOCK.with(std::cell::Cell::get)
        || REFERENCE_VISITED.with(std::cell::Cell::get)
    {
        return None;
    }
    if function.graph().node_count() != 1 || function.graph().edge_count() != 0 {
        return None;
    }
    let entry = function.entry().as_ref().copied()?;
    let block = function.block(entry)?;
    ast::telemetry::count("restructure_terminal_single_block_eligible", 1);
    if block.iter().enumerate().any(|(index, statement)| {
        matches!(statement, Statement::Close(_))
            || (!is_linear_statement(statement)
                && !(index + 1 == block.len() && matches!(statement, Statement::Return(_))))
    }) {
        return None;
    }
    // This shape has no reachable generic-for marker, so validate_for_origins
    // can only return Ok. Capture obligations are independent of marker
    // presence and must still be satisfied before bypassing region discovery.
    if function.iteration_capture_obligations.iter().any(|(local, required)| {
        required.iter().any(|id| !function.iteration_capture_proofs.get(local)
            .is_some_and(|proven| proven.contains(id)))
    }) || block_hides_statements(block, function.may_hold_closures)
        && (block_contains_hidden_unlowered_control(block) || block_contains_close(block))
    {
        return None;
    }
    // The legacy zero-successor path clones these statements once, then runs
    // rewrite_statement with an empty map. It neither normalizes expressions
    // nor enters closure bodies. Keep that ordinary clone policy (including
    // origin.cloned), source owners and closure-function identities intact.
    ast::telemetry::count("restructure_terminal_single_block_admitted", 1);
    ast::telemetry::count("restructure_terminal_single_block_statements", block.len() as u64);
    #[cfg(test)]
    TERMINAL_BLOCK_ADMISSIONS.with(|count| count.set(count.get() + 1));
    Some(entry)
}

#[cfg(test)]
thread_local! {
    static REFERENCE_TERMINAL_BLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TERMINAL_BLOCK_ADMISSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod terminal_block_regressions;

/// Read-only proof and emission. The caller retains the original CFG for a
/// possible certified fallback without cloning it for the speculative pass.
pub fn lift_attempt_borrowed_with_ignored_locals(
    function: &Function,
    protected_locals: &FxHashSet<RcLocal>,
) -> StructureAttempt {
    lift_attempt(function, protected_locals, false)
}

/// As [`lift_attempt_borrowed_with_ignored_locals`], but a structured
/// function's statements move out of its CFG where that copies them once.
pub fn lift_attempt_moving_with_ignored_locals(
    function: &mut Function,
    protected_locals: &FxHashSet<RcLocal>,
) -> StructureAttempt {
    let base = ast::current_local_id();
    let mut attempt = lift_attempt(function, protected_locals, true);
    if let StructureAttempt::Structured(block) = &mut attempt {
        let mut uses = vec![0usize; function.graph().node_bound()];
        each_arm(block, &mut |block| for node in block.iter().filter_map(deferred_node) { uses[node.index()] += 1; });
        if !growth::Growth::new(function.graph().node_count())
            .permits_deferred(&uses, |node| function.block(NodeIndex::new(node))) {
            ast::set_local_id_base(base);
            ast::telemetry::count("region_deferred_budget", 1);
            return StructureAttempt::Unsupported;
        }
        fill_deferred(block, &mut |node| {
            uses[node.index()] -= 1;
            let block = function.block_mut(node).unwrap();
            if uses[node.index()] == 0 { std::mem::take(block) } else { block.clone() }
        });
    }
    attempt
}

fn lift_attempt(
    function: &Function,
    protected_locals: &FxHashSet<RcLocal>,
    defer: bool,
) -> StructureAttempt {
    struct LocalIdTransaction {
        base: u64,
        committed: bool,
    }

    impl Drop for LocalIdTransaction {
        fn drop(&mut self) {
            if !self.committed {
                ast::set_local_id_base(self.base);
            }
        }
    }

    // Loop live-out proofs may temporarily mint export locals.  Roll the
    // thread-local allocator back on every rejected path (including unwinding)
    // so a speculative pretty-print attempt cannot perturb later fallback
    // identities or direct callers of this API.
    let mut local_ids = LocalIdTransaction {
        base: ast::current_local_id(),
        committed: false,
    };
    if let Some(block) = clone_terminal_single_block(function) {
        if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
            eprintln!("source-like first attempt id={} -> Structured({} stmts)", function.id, block.len());
        }
        local_ids.committed = true;
        return StructureAttempt::Structured(block);
    }
    if let Err(reason) = validate_for_origins(function, protected_locals) {
        return StructureAttempt::Unsafe(reason);
    }
    // A body write can split the marker result and its captured SSA version.
    // Check original-register obligations before region discovery, so that
    // split cannot hide an unclosed cell from the source-region proof.
    if function
        .iteration_capture_obligations
        .iter()
        .any(|(local, required)| {
            required.iter().any(|id| {
                !function
                    .iteration_capture_proofs
                    .get(local)
                    .is_some_and(|proven| proven.contains(id))
            })
        })
    {
        return StructureAttempt::Unsafe(UnsafeStructureReason::CapturedLoopResultRef);
    }
    let Some(analysis) = Analysis::new(function) else {
        return StructureAttempt::Unsupported;
    };
    let allow_shared_tail = !ast::env_flag!("MEDAL_NO_SHARED_TAIL");
    let mut attempt = structure_once(function, &analysis, protected_locals, allow_shared_tail, false, false, defer);
    if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
        eprintln!(
            "source-like first attempt id={} -> {}",
            function.id,
            match &attempt {
                StructureAttempt::Structured(block) => format!("Structured({} stmts)", block.len()),
                StructureAttempt::Unsupported => "Unsupported".to_string(),
                StructureAttempt::Unsafe(reason) => format!("Unsafe({reason:?})"),
            }
        );
    }
    if allow_shared_tail && matches!(attempt, StructureAttempt::Unsupported) {
        // The shared-tail optimization is speculative: it commits to a join
        // before the rest of the enclosing region is proven.  Never let it
        // cost a function its structured output.
        ast::set_local_id_base(local_ids.base);
        attempt = structure_once(function, &analysis, protected_locals, false, false, false, defer);
        if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
            eprintln!(
                "source-like retry id={} -> {}",
                function.id,
                match &attempt {
                    StructureAttempt::Structured(block) => format!("Structured({} stmts)", block.len()),
                    StructureAttempt::Unsupported => "Unsupported".to_string(),
                    StructureAttempt::Unsafe(reason) => format!("Unsafe({reason:?})"),
                }
            );
        }
    }
    let fallback = matches!(attempt, StructureAttempt::Unsupported)
        .then(|| Analysis::build(function, true)).flatten()
        .filter(|fallback| fallback.while_loops_by_header.len() > analysis.while_loops_by_header.len());
    if let Some(fallback) = &fallback {
        for shared_tail in [allow_shared_tail, false].into_iter().dedup() {
            ast::set_local_id_base(local_ids.base);
            attempt = structure_once(function, fallback, protected_locals, shared_tail, false, false, defer);
            if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
                eprintln!("source-like preparation-headed while id={} -> {}", function.id,
                    if matches!(attempt, StructureAttempt::Structured(_)) { "Structured" } else { "rejected" });
            }
            if !matches!(attempt, StructureAttempt::Unsupported) {
                break;
            }
        }
    }
    // Try acyclic arms sharing a continuation before the more permissive
    // loop/DAG machinery. The enclosing function may itself contain loops.
    if matches!(attempt, StructureAttempt::Unsupported) && allow_shared_tail {
        ast::set_local_id_base(local_ids.base);
        attempt = structure_once(function, &analysis, protected_locals, true, false, true, defer);
        if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
            eprintln!("single-pass before fallback id={} structured={}", function.id,
                matches!(attempt, StructureAttempt::Structured(_)));
        }
    }
    if matches!(attempt, StructureAttempt::Unsupported) {
        for ((one_pass, analysis), shared_tail) in [false, true].into_iter()
            .cartesian_product(std::iter::once(&analysis).chain(&fallback))
            .cartesian_product([allow_shared_tail, false].into_iter().dedup())
        {
            ast::set_local_id_base(local_ids.base);
            attempt = structure_once(function, analysis, protected_locals, shared_tail, true, one_pass, defer);
            if !matches!(attempt, StructureAttempt::Unsupported) {
                break;
            }
        }
    }
    // Even without a large overlap in a single branch, nested loops can
    // visit the same continuation many times. Try a single-pass traversal
    // with bounded copies only for oversized output.
    if allow_shared_tail && analysis.nodes.len() > 4 * SHARED_ARM_BUDGET {
        let strategies = std::iter::once(&analysis)
            .chain(&fallback)
            .cartesian_product([true, false])
            .map(|(analysis, shared_tail)| (analysis, shared_tail, true));
        attempt = try_compact_region(
            function, protected_locals, defer, local_ids.base, attempt, strategies,
        );
    }
    if matches!(attempt, StructureAttempt::Structured(_)) {
        local_ids.committed = true;
    }
    attempt
}

/// Accept a traversal only if it accounts for the whole reachable graph
/// and has not lost a required close or capture.
fn build_complete_region(builder: &mut Builder<'_>) -> StructureAttempt {
    let Some(entry) = builder.function.entry().as_ref().copied() else {
        return StructureAttempt::Unsupported;
    };
    let path = builder.build_path(entry, None, None);
    if let Some(reason) = builder.unsafe_reason {
        return StructureAttempt::Unsafe(reason);
    }
    if builder.growth.exhausted() {
        ast::telemetry::count("region_growth_budget", 1);
        return StructureAttempt::Unsupported;
    }
    match path {
        Some(result)
            if result.next.is_none()
                && builder.visited.matches(&builder.analysis.reachable) =>
        {
            StructureAttempt::Structured(result.block)
        }
        _ => StructureAttempt::Unsupported,
    }
}

fn structure_once(
    function: &Function,
    analysis: &Analysis,
    protected_locals: &FxHashSet<RcLocal>,
    allow_shared_tail: bool,
    last_resort: bool,
    one_pass: bool,
    defer: bool,
) -> StructureAttempt {
    let mut builder = Builder::new(function, analysis, protected_locals);
    builder.allow_shared_tail = allow_shared_tail;
    builder.last_resort = last_resort;
    builder.one_pass = one_pass;
    builder.defer = defer;
    let base = ast::current_local_id();
    let original = build_complete_region(&mut builder);
    if allow_shared_tail && builder.growth.exhausted() && matches!(original, StructureAttempt::Unsupported) {
        // No oversized tree has been constructed. Try the same bounded
        // single-pass strategy used for an oversized completed traversal.
        drop(builder);
        ast::set_local_id_base(base);
        let mut compact = Builder::new(function, analysis, protected_locals);
        compact.arm_copies = ArmCopies::Bounded;
        compact.last_resort = true;
        compact.one_pass = true;
        compact.defer = defer;
        return build_complete_region(&mut compact);
    }
    if !allow_shared_tail || builder.arm_copies != ArmCopies::LargeOverlap {
        return original;
    }
    try_compact_region(
        function, protected_locals, defer, base, original, [(analysis, true, one_pass)],
    )
}

/// Count the statements a moving traversal will put back at each marker.
/// The condition of a final if is already present in the structured tree.
fn region_size(function: &Function, block: &Block, defer: bool) -> Option<u64> {
    let size = if defer {
        ast::telemetry::count_nodes_expanded(block, false, |statement| {
            let source = function.block(deferred_node(statement)?)?;
            Some(&source[..deferred_prefix_len(source)])
        })
    } else {
        ast::telemetry::count_nodes(block, false)
    };
    (!size.incomplete).then_some(size.statements + size.values)
}

fn try_compact_region<'a>(
    function: &Function,
    protected_locals: &FxHashSet<RcLocal>,
    defer: bool,
    base: u64,
    original: StructureAttempt,
    strategies: impl IntoIterator<Item = (&'a Analysis, bool, bool)>,
) -> StructureAttempt {
    // A failed safety check must never grant permission for another shape.
    let StructureAttempt::Structured(ref block) = original else {
        return original;
    };
    let Some(size) = region_size(function, block, defer).filter(|&n| n >= 2_048) else {
        return original;
    };
    // A long function made of disjoint arms can be large without having
    // grown. Do not pay for extra walks unless the output has expanded
    // enough to justify a selector. Ignore unreachable input blocks.
    let mut strategies = strategies.into_iter().peekable();
    let Some((analysis, _, _)) = strategies.peek() else {
        return original;
    };
    let mut input = 0;
    for &node in &analysis.nodes {
        let Some(block) = function.block(node) else {
            return original;
        };
        let Some(cost) = region_size(function, block, false) else {
            return original;
        };
        input += cost;
        if input * 5 >= size * 3 {
            return original;
        }
    }
    let saved = ast::current_local_id();
    for (analysis, shared_tail, one_pass) in strategies {
        ast::set_local_id_base(base);
        let mut builder = Builder::new(function, analysis, protected_locals);
        builder.arm_copies = ArmCopies::Bounded;
        builder.allow_shared_tail = shared_tail;
        builder.last_resort = true;
        builder.one_pass = one_pass;
        builder.defer = defer;
        if let StructureAttempt::Structured(candidate) = build_complete_region(&mut builder)
            && let Some(other) = region_size(function, &candidate, defer)
        {
            if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
                eprintln!("source-like bounded retry id={} nodes={size} -> {other}", function.id);
            }
            // A selector has a cost. Keep the usual shape on modest wins.
            if other * 5 < size * 3 {
                return StructureAttempt::Structured(candidate);
            }
        }
    }
    ast::set_local_id_base(saved);
    original
}

/// Source-shaped structuring with an explicit set of function/closure-scope
/// locals that must not be reused as hidden iterator or loop-result registers.
/// The set is copied into the immutable builder so callers can reuse their
/// liveness set without coupling its lifetime to the CFG traversal.
pub fn lift_with_ignored_locals(
    function: Function,
    protected_locals: &FxHashSet<RcLocal>,
) -> Option<Block> {
    match lift_attempt_with_ignored_locals(function, protected_locals) {
        StructureAttempt::Structured(block) => Some(block),
        StructureAttempt::Unsupported | StructureAttempt::Unsafe(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Analysis, Builder, StructureAttempt, UnsafeStructureReason,
    };
    use ast::{
        Assign, Block, Call, Close, Closure, ForOrigin, ForPrepKind, GenericFor, GenericForInit,
        GenericForNext, Global, If, LValue, Literal, Local, LocalRw, NumForInit, NumForNext,
        RValue, RcLocal, Statement, Table, Upvalue, VmProfileId,
    };
    use by_address::ByAddress;
    use cfg::{
        block::{BlockEdge, BranchType},
        function::Function,
    };
    use parking_lot::Mutex;
    use rustc_hash::{FxHashMap, FxHashSet};
    use triomphe::Arc;

    #[test]
    fn optional_export_copy_precedes_terminal_through_trailing_trivia() {
        let value = RcLocal::new(Local::new(Some("value".into())));
        let export = RcLocal::new(Local::new(Some("export".into())));
        let mut block = Block::from(vec![
            Statement::Break(ast::Break {}).into(),
            Statement::Comment(ast::Comment::new("trivia".into())).into(),
        ]);
        let copy = Assign::new(vec![LValue::Local(export)], vec![RValue::Local(value)]).into();

        super::insert_before_terminal(&mut block, copy);

        assert!(matches!(block.0[0], Statement::Assign(_)));
        assert!(matches!(block.0[1], Statement::Break(_)));
        assert!(matches!(block.0[2], Statement::Comment(_)));

        let mut continue_block = Block::from(vec![
            Statement::Continue(ast::Continue {}).into(),
            Statement::Comment(ast::Comment::new("trivia".into())).into(),
        ]);
        super::strip_terminal_continue(&mut continue_block);
        assert!(
            continue_block
                .0
                .iter()
                .all(|statement| !matches!(statement, Statement::Continue(_)))
        );
    }

    #[test]
    fn moves_reentry_exhaustion_flag_before_generic_for() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);

        let flag = RcLocal::new(Local::new(Some("exhausted".into())));
        let generic = GenericFor::new(
            Vec::new(),
            vec![RValue::Global(Global::from("items"))],
            Block::default(),
        );
        let mut generic_block = Block::from(vec![
            generic.into(),
            Assign::new(
                vec![LValue::Local(flag.clone())],
                vec![RValue::Literal(Literal::Boolean(true))],
            )
            .into(),
        ]);
        let tail = Block::from(vec![
            If::new(
                RValue::Local(flag.clone()),
                Block::default(),
                Block::default(),
            )
            .into(),
        ]);

        let analysis = Analysis::new(&function).expect("linear fixture is analyzable");
        let protected = FxHashSet::default();
        let builder = Builder::new(&function, &analysis, &protected);
        builder
            .move_reentry_reset_before_for(&mut generic_block, &tail)
            .expect("narrow exhaustion sentinel is source-safe");
        assert!(matches!(
            generic_block.0.first(),
            Some(Statement::Assign(_))
        ));
        assert!(matches!(
            generic_block.0.get(1),
            Some(Statement::GenericFor(_))
        ));
    }

    #[test]
    fn moves_guarded_reentry_result_with_private_break_sentinel() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);

        let result = RcLocal::new(Local::new(Some("all_loaded".into())));
        let guard = RcLocal::new(Local::new(Some("exhausted".into())));
        let condition = RcLocal::new(Local::new(Some("track_ready".into())));
        let body = If::new(
            RValue::Local(condition),
            Block::from(vec![
                Assign::new(
                    vec![LValue::Local(result.clone())],
                    vec![RValue::Literal(Literal::Boolean(false))],
                )
                .into(),
                Assign::new(
                    vec![LValue::Local(guard.clone())],
                    vec![RValue::Literal(Literal::Boolean(false))],
                )
                .into(),
                Statement::Break(ast::Break {}).into(),
            ]),
            Block::default(),
        );
        let generic = GenericFor::new(
            Vec::new(),
            vec![RValue::Global(Global::from("tracks"))],
            Block::from(vec![body.into()]),
        );
        let mut generic_block = Block::from(vec![
            Assign::new(
                vec![LValue::Local(guard.clone())],
                vec![RValue::Literal(Literal::Boolean(true))],
            )
            .into(),
            generic.into(),
            If::new(
                RValue::Local(guard.clone()),
                Block::from(vec![
                    Assign::new(
                        vec![LValue::Local(result.clone())],
                        vec![RValue::Literal(Literal::Boolean(true))],
                    )
                    .into(),
                ]),
                Block::default(),
            )
            .into(),
        ]);
        let tail = Block::from(vec![
            If::new(RValue::Local(result.clone()), Block::default(), Block::default()).into(),
        ]);

        let analysis = Analysis::new(&function).expect("linear fixture is analyzable");
        let protected = FxHashSet::default();
        let builder = Builder::new(&function, &analysis, &protected);
        builder
            .move_reentry_reset_before_for(&mut generic_block, &tail)
            .expect("private break sentinel is proven source-safe");
        assert_eq!(generic_block.0.len(), 2);
        assert!(matches!(generic_block.0[0], Statement::Assign(_)));
        assert!(matches!(generic_block.0[1], Statement::GenericFor(_)));
        let Statement::Assign(reset) = &generic_block.0[0] else {
            panic!("expected result reset before generic for")
        };
        assert_eq!(reset.left[0].as_local(), Some(&result));
        assert!(matches!(
            generic_block.0[1],
            Statement::GenericFor(ref loop_node)
                if !loop_node
                    .block
                    .lock()
                    .iter()
                    .any(|statement| statement.any_local_write(&mut |local| local == &guard))
        ));
    }

    #[test]
    fn refuses_reentry_flag_write_captured_by_nested_loop_break() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);

        let flag = RcLocal::new(Local::new(Some("exhausted".into())));
        let nested = GenericFor::new(
            Vec::new(),
            vec![RValue::Global(Global::from("inner_items"))],
            Block::from(vec![
                Assign::new(
                    vec![LValue::Local(flag.clone())],
                    vec![RValue::Literal(Literal::Boolean(false))],
                )
                .into(),
                Statement::Break(ast::Break {}).into(),
            ]),
        );
        let generic = GenericFor::new(
            Vec::new(),
            vec![RValue::Global(Global::from("items"))],
            Block::from(vec![nested.into()]),
        );
        let mut generic_block = Block::from(vec![
            generic.into(),
            Assign::new(
                vec![LValue::Local(flag.clone())],
                vec![RValue::Literal(Literal::Boolean(true))],
            )
            .into(),
        ]);
        let tail = Block::from(vec![
            If::new(RValue::Local(flag), Block::default(), Block::default()).into(),
        ]);

        let analysis = Analysis::new(&function).expect("linear fixture is analyzable");
        let protected = FxHashSet::default();
        let builder = Builder::new(&function, &analysis, &protected);
        assert!(
            builder
                .move_reentry_reset_before_for(&mut generic_block, &tail)
                .is_none()
        );
    }

    // Hand-built CFG fixtures predate provenance-bearing marker constructors.
    // Attach deterministic, source-proven test origins at the test boundary so
    // those fixtures exercise the same proof path as real lifter output. Tests
    // that specifically validate metadata loss call the production entry point
    // through `super::` and therefore bypass this compatibility helper.
    fn attach_test_origins(function: &mut Function) {
        let nodes = function.blocks().map(|(node, _)| node).collect::<Vec<_>>();
        let init_nodes = nodes
            .iter()
            .copied()
            .filter(|node| {
                function
                    .block(*node)
                    .is_some_and(|block| block.iter().any(|s| s.as_generic_for_init().is_some()))
            })
            .collect::<Vec<_>>();
        let next_nodes = nodes
            .iter()
            .copied()
            .filter(|node| {
                function
                    .block(*node)
                    .is_some_and(|block| block.iter().any(|s| s.as_generic_for_next().is_some()))
            })
            .collect::<Vec<_>>();
        for (index, (init_node, next_node)) in init_nodes
            .into_iter()
            .zip(next_nodes.into_iter())
            .enumerate()
        {
            let Some(init) = function
                .block(init_node)
                .and_then(|block| block.iter().find_map(|s| s.as_generic_for_init()))
                .cloned()
            else {
                continue;
            };
            let Some(next) = function
                .block(next_node)
                .and_then(|block| block.iter().find_map(|s| s.as_generic_for_next()))
                .cloned()
            else {
                continue;
            };
            if init.origin().is_some() || next.origin().is_some() {
                continue;
            }
            let result_count = next.res_locals.len() as u8;
            let prep_kind = match init.0.right.as_slice() {
                [RValue::Call(call)] if matches!(call.value.as_ref(), RValue::Global(global) if global.0 == b"pairs") => {
                    ForPrepKind::Next
                }
                [RValue::Call(call)] if matches!(call.value.as_ref(), RValue::Global(global) if global.0 == b"ipairs") => {
                    ForPrepKind::Inext
                }
                [RValue::Global(global), ..] if global.0 == b"next" => ForPrepKind::Next,
                _ => ForPrepKind::Generic,
            };
            let aux = if prep_kind == ForPrepKind::Inext {
                0x8000_0000 | result_count as u32
            } else {
                result_count as u32
            };
            let origin = ForOrigin {
                prep_pc: index * 3 + 1,
                step_pc: index * 3 + 2,
                body_pc: index * 3 + 3,
                follow_pc: index * 3 + 4,
                prep_kind,
                base_register: 0,
                result_count,
                aux,
                bytecode_version: 6,
                vm_profile: VmProfileId::Luau,
                explicit_nil_args: false,
            };
            if let Some(block) = function.block_mut(init_node) {
                if let Some(marker) = block.iter_mut().find_map(|s| s.as_generic_for_init_mut()) {
                    marker.1 = Some(origin);
                }
            }
            if let Some(block) = function.block_mut(next_node) {
                if let Some(marker) = block.iter_mut().find_map(|s| s.as_generic_for_next_mut()) {
                    marker.origin = Some(origin);
                }
            }
        }
    }

    // Every production-entry fixture compares the full-snapshot backend too,
    // including tests that intentionally bypass test-origin attachment.
    fn production_lift(function: Function) -> Option<Block> {
        let protected = function.parameters.iter().cloned().collect();
        match super::visited_regressions::compare(&function, &protected) {
            StructureAttempt::Structured(block) => Some(block),
            StructureAttempt::Unsupported | StructureAttempt::Unsafe(_) => None,
        }
    }

    fn production_lift_attempt(
        function: Function,
        protected_locals: &FxHashSet<RcLocal>,
    ) -> StructureAttempt {
        super::visited_regressions::compare(&function, protected_locals)
    }

    fn lift(mut function: Function) -> Option<Block> {
        attach_test_origins(&mut function);
        production_lift(function)
    }

    fn lift_attempt_with_ignored_locals(
        mut function: Function,
        protected_locals: &FxHashSet<RcLocal>,
    ) -> StructureAttempt {
        attach_test_origins(&mut function);
        production_lift_attempt(function, protected_locals)
    }

    #[test]
    fn refuses_edge_arguments_after_terminal_statement() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        *function.block_mut(entry).unwrap() =
            Block::from(vec![Statement::Return(Default::default()).into()]);
        function.set_edges(
            entry,
            vec![(
                exit,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(
                        RcLocal::new(Local::new(Some("x".into()))),
                        RValue::Literal(Literal::Nil),
                    )],
                },
            )],
        );
        *function.block_mut(exit).unwrap() = Block::default();
        assert!(lift(function).is_none());
    }

    #[test]
    fn materializes_parallel_edge_arguments_in_branch_arms() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let then_node = function.new_block();
        let else_node = function.new_block();
        let join = function.new_block();
        function.set_entry(entry);

        let incoming = RcLocal::new(Local::new(Some("incoming".into())));
        function.block_mut(entry).unwrap().push(
            If::new(
                RValue::Global(Global::from("condition")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(join)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            entry,
            vec![
                (
                    then_node,
                    BlockEdge {
                        branch_type: BranchType::Then,
                        arguments: vec![(incoming.clone(), Literal::Number(1.0).into())],
                    },
                ),
                (
                    else_node,
                    BlockEdge {
                        branch_type: BranchType::Else,
                        arguments: vec![(incoming.clone(), Literal::Number(2.0).into())],
                    },
                ),
            ],
        );
        function.set_edges(
            then_node,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            else_node,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );

        let output = lift(function)
            .expect("branch-local phi transfers should be sourceable")
            .to_string();
        assert!(output.contains("incoming = 1"), "{output}");
        assert!(output.contains("incoming = 2"), "{output}");
    }

    #[test]
    fn refuses_malformed_branch_tags_without_panicking() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let left = function.new_block();
        let right = function.new_block();
        function.set_entry(entry);
        function.block_mut(entry).unwrap().push(
            ast::If::new(
                RValue::Global(Global::from("condition")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(left)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function
            .block_mut(right)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            entry,
            vec![
                (left, BlockEdge::new(BranchType::Unconditional)),
                (right, BlockEdge::new(BranchType::Unconditional)),
            ],
        );
        assert!(lift(function).is_none());
    }

    #[test]
    fn refuses_prestructured_body_on_single_successor_path() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        let value = RcLocal::new(Local::new(Some("value".into())));
        function.block_mut(entry).unwrap().push(
            If::new(
                RValue::Global(Global::from("condition")),
                Block::from(vec![
                    Assign::new(
                        vec![LValue::Local(value.clone())],
                        vec![Literal::Number(1.0).into()],
                    )
                    .into(),
                ]),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            entry,
            vec![(exit, BlockEdge::new(BranchType::Unconditional))],
        );

        // The one-edge CFG does not describe the nested If body.  Treating it
        // as a flat statement would lose the branch and make rewrites of its
        // locals incomplete, so the source-like pass must fail closed.
        assert!(lift(function).is_none());
    }

    #[test]
    fn continues_after_top_level_diamond_join() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let then_node = function.new_block();
        let else_node = function.new_block();
        let join = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);

        let result = RcLocal::new(Local::new(Some("result".into())));
        function.block_mut(entry).unwrap().push(
            If::new(
                RValue::Global(Global::from("condition")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function.block_mut(then_node).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![Literal::Number(1.0).into()],
            )
            .into(),
        );
        function.block_mut(else_node).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![Literal::Number(2.0).into()],
            )
            .into(),
        );
        function.block_mut(join).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![RValue::Local(result.clone())],
            )
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            entry,
            vec![
                (else_node, BlockEdge::new(BranchType::Else)),
                (then_node, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            then_node,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            else_node,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            join,
            vec![(exit, BlockEdge::new(BranchType::Unconditional))],
        );

        let output = lift(function)
            .expect("a plain diamond followed by a tail should be source-shaped")
            .to_string();
        assert!(output.contains("if condition then"), "{output}");
        assert!(output.contains("result = result"), "{output}");
    }

    #[test]
    fn structures_generic_for_with_explicit_then_else_edges() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let origin = ForOrigin {
            prep_pc: 10,
            step_pc: 20,
            body_pc: 21,
            follow_pc: 22,
            prep_kind: ForPrepKind::Generic,
            base_register: 0,
            result_count: 1,
            aux: 1,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        // The lifter normally replaces these internal iterator registers with
        // the original iterator expression during SSA cleanup.
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        for_init.1 = Some(origin);
        function.block_mut(init).unwrap().push(for_init.into());
        let mut for_next = GenericForNext::new(
            vec![value.clone()],
            generator.clone().into(),
            state.clone(),
            control.clone(),
        );
        for_next.origin = Some(origin);
        function.block_mut(header).unwrap().push(for_next.into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        // Deliberately insert Else first: graph insertion order is not branch
        // semantics, so the structurer must honor the edge tags.
        function.set_edges(header, vec![
            (exit, BlockEdge::new(BranchType::Else)),
            (body, BlockEdge::new(BranchType::Then)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        let output = lift(function.clone()).expect("simple generic-for should be source-shaped");
        let generic_for = output
            .iter()
            .find_map(|statement| statement.as_generic_for())
            .expect("source-shaped output should retain loop provenance");
        assert_eq!(generic_for.origin, Some(origin));
        let output = output.to_string();
        assert!(output.contains("for value in items do"), "{output}");
        assert!(!output.contains("continue"), "{output}");
        assert!(!output.contains("GenericFor"), "{output}");
        assert!(!output.contains("goto "), "{output}");

        function.block_mut(exit).unwrap().0 =
            vec![Call::new(Global::from("tail").into(), vec![]).into()];
        function.set_edges(exit, vec![(
            init,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        let output = production_lift(function)
            .expect("iterator in an infinite outer cycle")
            .to_string();
        assert!(output.contains("while true do"), "{output}");
        assert!(output.contains("for value in items do"), "{output}");
        assert_eq!(output.matches("tail()").count(), 1, "{output}");
    }

    #[test]
    fn rejects_non_generic_for_prep_kind_without_source_proof() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let value2 = RcLocal::new(Local::new(Some("value2".into())));
        let origin = ForOrigin {
            prep_pc: 10,
            step_pc: 20,
            body_pc: 21,
            follow_pc: 22,
            prep_kind: ForPrepKind::Next,
            base_register: 0,
            result_count: 2,
            aux: 2,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![
            RValue::Global(Global::from("next")),
            RValue::Global(Global::from("items")),
            RValue::Global(Global::from("extra")),
        ];
        for_init.1 = Some(origin);
        function.block_mut(init).unwrap().push(for_init.into());
        let mut for_next =
            GenericForNext::new(vec![value, value2], generator.into(), state, control);
        for_next.origin = Some(origin);
        function.block_mut(header).unwrap().push(for_next.into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForOriginPrepKindUnsupported)
        ));
    }

    #[test]
    fn accepts_specialized_prep_kinds_with_one_result() {
        let attempt_for = |prep_kind, right, aux| {
            let mut function = Function::new(0);
            let init = function.new_block();
            let header = function.new_block();
            let body = function.new_block();
            let exit = function.new_block();
            function.set_entry(init);

            let generator = RcLocal::new(Local::new(Some("generator".into())));
            let state = RcLocal::new(Local::new(Some("state".into())));
            let control = RcLocal::new(Local::new(Some("control".into())));
            let value = RcLocal::new(Local::new(Some("value".into())));
            let origin = ForOrigin {
                prep_pc: 10,
                step_pc: 20,
                body_pc: 21,
                follow_pc: 22,
                prep_kind,
                base_register: 0,
                result_count: 1,
                aux,
                bytecode_version: 6,
                vm_profile: VmProfileId::Luau,
                explicit_nil_args: false,
            };
            let mut for_init =
                GenericForInit::new(generator.clone(), state.clone(), control.clone());
            for_init.0.right = vec![right];
            for_init.1 = Some(origin);
            function.block_mut(init).unwrap().push(for_init.into());
            let mut for_next = GenericForNext::new(vec![value], generator.into(), state, control);
            for_next.origin = Some(origin);
            function.block_mut(header).unwrap().push(for_next.into());
            function
                .block_mut(exit)
                .unwrap()
                .push(Statement::Return(Default::default()).into());
            function.set_edges(
                init,
                vec![(header, BlockEdge::new(BranchType::Unconditional))],
            );
            function.set_edges(
                header,
                vec![
                    (body, BlockEdge::new(BranchType::Then)),
                    (exit, BlockEdge::new(BranchType::Else)),
                ],
            );
            function.set_edges(
                body,
                vec![(header, BlockEdge::new(BranchType::Unconditional))],
            );
            lift_attempt_with_ignored_locals(function, &FxHashSet::default())
        };

        assert!(matches!(
            attempt_for(
                ForPrepKind::Next,
                RValue::Call(Call::new(
                    RValue::Global(Global::from("pairs")),
                    vec![RValue::Global(Global::from("items"))],
                )),
                1,
            ),
            StructureAttempt::Structured(_)
        ));
        assert!(matches!(
            attempt_for(
                ForPrepKind::Inext,
                RValue::Call(Call::new(
                    RValue::Global(Global::from("ipairs")),
                    vec![RValue::Global(Global::from("items"))],
                )),
                0x8000_0001,
            ),
            StructureAttempt::Structured(_)
        ));
    }

    #[test]
    fn rejects_stable_local_inext_alias_without_builtin_provenance() {
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let callee = RcLocal::new(Local::new(Some("iter".into())));
        let mut init = GenericForInit::new(generator, state, control);
        init.0.right = vec![RValue::Call(Call::new(
            RValue::Local(callee),
            vec![RValue::Global(Global::from("items"))],
        ))];
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            body_pc: 3,
            follow_pc: 4,
            prep_kind: ForPrepKind::Inext,
            base_register: 0,
            result_count: 1,
            aux: 0x8000_0001,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        assert!(!super::source_proves_for_prep_kind(&init, origin));
    }

    #[test]
    fn accepts_same_block_ipairs_alias_with_latest_builtin_definition() {
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let callee = RcLocal::new(Local::new(Some("iter".into())));
        let mut init = GenericForInit::new(generator, state, control);
        init.0.right = vec![RValue::Call(Call::new(
            RValue::Local(callee.clone()),
            vec![RValue::Global(Global::from("items"))],
        ))];
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            body_pc: 3,
            follow_pc: 4,
            prep_kind: ForPrepKind::Inext,
            base_register: 0,
            result_count: 1,
            aux: 0x8000_0001,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let block = Block::from(vec![
            Assign::new(
                vec![LValue::Local(callee)],
                vec![RValue::Global(Global::from("ipairs"))],
            )
            .into(),
            init.clone().into(),
        ]);
        assert!(super::source_proves_for_prep_kind_with_alias(
            &init,
            origin,
            Some((&block, 1)),
        ));
    }

    #[test]
    fn accepts_stable_upvalue_ipairs_alias_for_inext() {
        // `local ipairs = ipairs` at module scope, called through an incoming
        // upvalue that the function never writes (the BoatTween/Lerps shape).
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let callee = RcLocal::new(Local::new(Some("ipairs2".into())));
        let mut init = GenericForInit::new(generator, state, control);
        init.0.right = vec![RValue::Call(Call::new(
            RValue::Local(callee.clone()),
            vec![RValue::Global(Global::from("items"))],
        ))];
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            body_pc: 3,
            follow_pc: 4,
            prep_kind: ForPrepKind::Inext,
            base_register: 0,
            result_count: 2,
            aux: 0x8000_0002,
            bytecode_version: 9,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let stable = FxHashSet::from_iter([callee.clone()]);
        assert!(super::source_proves_for_prep_kind_with_alias_and_upvalues(
            &init,
            origin,
            None,
            &|local| stable.contains(local),
            &|_, _| false,
        ));
        // The same callee without the upvalue proof stays rejected.
        assert!(!super::source_proves_for_prep_kind_with_alias(&init, origin, None));
        assert!(!super::source_proves_for_prep_kind_with_alias_and_upvalues(
            &init,
            origin,
            None,
            &|_| false,
            &|_, _| false,
        ));
    }

    #[test]
    fn accepts_single_write_alias_from_a_dominating_block() {
        // `local pairs = pairs` in the function's first block, called by a
        // later loop's prep in another block (the RbxCharacterSounds shape).
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let callee = RcLocal::new(Local::new(Some("pairs2".into())));
        let mut init = GenericForInit::new(generator, state, control);
        init.0.right = vec![RValue::Call(Call::new(
            RValue::Local(callee.clone()),
            vec![RValue::Global(Global::from("items"))],
        ))];
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            body_pc: 3,
            follow_pc: 4,
            prep_kind: ForPrepKind::Next,
            base_register: 0,
            result_count: 1,
            aux: 1,
            bytecode_version: 9,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let marker_block = Block::from(vec![init.clone().into()]);
        let prove = |alias: &str| {
            super::source_proves_for_prep_kind_with_alias_and_upvalues(
                &init,
                origin,
                Some((&marker_block, 0)),
                &|_| false,
                &|local, name| local == &callee && name == alias,
            )
        };
        assert!(prove("pairs"));
        assert!(!prove("next"));
        // Without the dominating single write the alias is not proven.
        assert!(!super::source_proves_for_prep_kind_with_alias(
            &init,
            origin,
            Some((&marker_block, 0)),
        ));
    }

    #[test]
    fn accepts_next_alias_tuple_forms_for_next_prep() {
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let next_alias = RcLocal::new(Local::new(Some("next2".into())));
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            body_pc: 3,
            follow_pc: 4,
            prep_kind: ForPrepKind::Next,
            base_register: 0,
            result_count: 1,
            aux: 1,
            bytecode_version: 9,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let stable = FxHashSet::from_iter([next_alias.clone()]);
        for right in [
            vec![
                RValue::Local(next_alias.clone()),
                RValue::Global(Global::from("items")),
            ],
            vec![
                RValue::Local(next_alias.clone()),
                RValue::Global(Global::from("items")),
                RValue::Literal(Literal::Nil),
            ],
        ] {
            let mut init =
                GenericForInit::new(generator.clone(), state.clone(), control.clone());
            init.0.right = right;
            assert!(super::source_proves_for_prep_kind_with_alias_and_upvalues(
                &init,
                origin,
                None,
                &|local| stable.contains(local),
                &|_, _| false,
            ));
            assert!(!super::source_proves_for_prep_kind_with_alias(&init, origin, None));
        }
        // Same-block latest-write alias of `next` is also accepted in tuple form.
        let mut init = GenericForInit::new(generator, state, control);
        init.0.right = vec![
            RValue::Local(next_alias.clone()),
            RValue::Global(Global::from("items")),
        ];
        let block = Block::from(vec![
            Assign::new(
                vec![LValue::Local(next_alias)],
                vec![RValue::Global(Global::from("next"))],
            )
            .into(),
            init.clone().into(),
        ]);
        assert!(super::source_proves_for_prep_kind_with_alias(
            &init,
            origin,
            Some((&block, 1)),
        ));
    }

    #[test]
    fn accepts_loop_owned_ref_captured_result() {
        // `for _, v in items do v = v * 2; fns[1] = function() return v end end`
        // The closure keeps the iteration cell; nothing outside the loop
        // touches the result, so the plain source `for` is exact.
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let fns = RcLocal::new(Local::new(Some("fns".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(
            Assign::new(vec![LValue::Local(fns.clone())], vec![RValue::Table(Table::new(vec![]))])
                .into(),
        );
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![RValue::Binary(ast::Binary::new(
                    RValue::Local(result.clone()),
                    Literal::Number(2.0).into(),
                    ast::BinaryOperation::Mul,
                ))],
            )
            .into(),
        );
        function.block_mut(body).unwrap().push(
            Assign::new(
                vec![LValue::Index(ast::Index::new(
                    RValue::Local(fns.clone()),
                    Literal::Number(1.0).into(),
                ))],
                vec![RValue::Closure(closure)],
            )
            .into(),
        );
        function
            .block_mut(join)
            .unwrap()
            .push(ast::Return::new(vec![RValue::Local(fns)]).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (join, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        attach_test_origins(&mut function);
        let protected = [result.clone()].into_iter().collect();
        assert!(matches!(
            production_lift_attempt(function.clone(), &protected),
            StructureAttempt::Unsafe(UnsafeStructureReason::CapturedLoopResultRef)
        ));
        // Model the certificate produced by cfg::ssa::close_provenance. Its
        // original-close and SSA-renaming behavior is tested in the cfg crate.
        let origin = function
            .block(header)
            .unwrap()
            .last()
            .unwrap()
            .as_generic_for_next()
            .unwrap()
            .origin()
            .unwrap();
        function
            .iteration_capture_proofs
            .insert(result.clone(), [origin.id()].into_iter().collect());
        let attempt = production_lift_attempt(function, &protected);
        let StructureAttempt::Structured(block) = attempt else {
            panic!("certified loop-owned ref capture must structure, got {attempt:?}");
        };
        let generic_for = block
            .iter()
            .find_map(|statement| statement.as_generic_for())
            .expect("source-level generic for");
        assert_eq!(generic_for.res_locals, vec![result.clone()]);
        let body = generic_for.block.lock();
        assert!(body.iter().any(|statement| {
            let mut captures = FxHashSet::default();
            super::collect_statement_captures(statement, &mut captures);
            captures.contains(&result)
        }));
    }

    #[test]
    fn rejects_generic_for_with_ipairs_aux_flag() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let value2 = RcLocal::new(Local::new(Some("value2".into())));
        let origin = ForOrigin {
            prep_pc: 10,
            step_pc: 20,
            body_pc: 21,
            follow_pc: 22,
            prep_kind: ForPrepKind::Generic,
            base_register: 0,
            result_count: 2,
            aux: 0x8000_0002,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        for_init.1 = Some(origin);
        function.block_mut(init).unwrap().push(for_init.into());
        let mut for_next =
            GenericForNext::new(vec![value, value2], generator.into(), state, control);
        for_next.origin = Some(origin);
        function.block_mut(header).unwrap().push(for_next.into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForOriginPrepKindUnsupported)
        ));
    }

    #[test]
    fn refuses_pre_init_edge_closure_capture_of_result() {
        let mut function = Function::new(0);
        let pre = function.new_block();
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        function.set_entry(pre);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function::default()))),
            upvalues: vec![Upvalue::Ref(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![result], generator.into(), state, control).into());
        function.block_mut(join).unwrap().push(
            ast::Return::new(vec![RValue::Call(Call::new(
                RValue::Local(callback.clone()),
                Vec::new(),
            ))])
            .into(),
        );
        function.set_edges(
            pre,
            vec![(
                init,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(callback, RValue::Closure(closure))],
                },
            )],
        );
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(
            lift(function).is_none(),
            "an edge-created closure must not retain the shadowed pre-loop result cell"
        );
    }

    #[test]
    fn refuses_protocol_capture_on_pre_init_edge() {
        let mut function = Function::new(0);
        let pre = function.new_block();
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        function.set_entry(pre);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function::default()))),
            upvalues: vec![Upvalue::Ref(generator.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![result], generator.into(), state, control).into());
        function.block_mut(join).unwrap().push(
            ast::Return::new(vec![RValue::Call(Call::new(
                RValue::Local(callback.clone()),
                Vec::new(),
            ))])
            .into(),
        );
        function.set_edges(
            pre,
            vec![(
                init,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(callback, RValue::Closure(closure))],
                },
            )],
        );
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(
            lift(function).is_none(),
            "edge closures must not capture a hidden iterator protocol local"
        );
    }

    #[test]
    fn refuses_post_loop_result_read_on_edge_without_exhaustion_proof() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function
            .block_mut(tail)
            .unwrap()
            .push(ast::Return::new(vec![RValue::Local(sink.clone())]).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            join,
            vec![(
                tail,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(sink, RValue::Local(result))],
                },
            )],
        );

        // The edge is a post-loop read just like a statement read.  Without
        // an exhaustion-value proof the result cannot be exported safely.
        assert!(lift(function).is_none());
    }

    #[test]
    fn refuses_captured_result_written_by_post_loop_edge() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body).unwrap().push(
            Assign::new(
                vec![LValue::Local(callback.clone())],
                vec![RValue::Closure(closure)],
            )
            .into(),
        );
        function.block_mut(tail).unwrap().push(
            ast::Return::new(vec![RValue::Call(Call::new(
                RValue::Local(callback),
                Vec::new(),
            ))])
            .into(),
        );
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            join,
            vec![(
                tail,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(result, Literal::Number(42.0).into())],
                },
            )],
        );

        // The closure retains the loop result cell.  A post-loop edge write
        // to that SSA identity cannot be represented by a source-level loop
        // binding without changing which cell the closure observes.
        assert!(lift(function).is_none());
    }

    #[test]
    fn refuses_captured_result_written_by_direct_exhaustion() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body).unwrap().push(
            Assign::new(
                vec![LValue::Local(callback.clone())],
                vec![RValue::Closure(closure)],
            )
            .into(),
        );
        function.block_mut(join).unwrap().extend([
            Assign::new(
                vec![LValue::Local(result)],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
            ast::Return::new(vec![RValue::Call(Call::new(
                RValue::Local(callback),
                Vec::new(),
            ))])
            .into(),
        ]);
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        // Even an explicit nil write on direct exhaustion targets the shared
        // VM result cell. A source-level `for` binding would instead leave the
        // closure observing its last loop-local value.
        assert!(lift(function).is_none());
    }

    #[test]
    /// A loop result captured by reference inside the loop body, with no use
    /// of that result outside the loop, is exactly a source `for` whose body
    /// creates the closure: each iteration binds a fresh cell.  This is the
    /// GameUpgrade.lua:p2 corpus shape.
    fn structures_loop_owned_ref_capture_of_loop_result() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(
                GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
            );
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Call(Call::new(
                RValue::Global(Global::from("collect")),
                vec![RValue::Closure(closure)],
            )));
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (exit, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        attach_test_origins(&mut function);
        let protected = [result.clone()].into_iter().collect();
        assert!(matches!(
            production_lift_attempt(function.clone(), &protected),
            StructureAttempt::Unsafe(UnsafeStructureReason::CapturedLoopResultRef)
        ));
        // Model the certificate produced by cfg::ssa::close_provenance. Its
        // original-close and SSA-renaming behavior is tested in the cfg crate.
        let origin = function
            .block(header)
            .unwrap()
            .last()
            .unwrap()
            .as_generic_for_next()
            .unwrap()
            .origin()
            .unwrap();
        function
            .iteration_capture_proofs
            .insert(result.clone(), [origin.id()].into_iter().collect());
        let attempt = production_lift_attempt(function, &protected);
        let StructureAttempt::Structured(block) = attempt else {
            panic!("certified loop-owned ref capture must structure, got {attempt:?}");
        };
        let generic_for = block
            .iter()
            .find_map(|statement| statement.as_generic_for())
            .expect("source-level generic for");
        assert!(generic_for.block.lock().iter().any(|statement| {
            let mut captures = FxHashSet::default();
            super::collect_statement_captures(statement, &mut captures);
            captures.contains(&result)
        }));
    }

    #[test]
    /// A body write to the captured result before the closure is created is
    /// ordinary source (`v = v; collect(function() return v end)`); the
    /// closure still observes its own iteration's final value.
    fn structures_loop_owned_ref_capture_with_body_write() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![RValue::Local(result.clone())],
            )
            .into(),
        );
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Call(Call::new(
                RValue::Global(Global::from("collect")),
                vec![RValue::Closure(closure)],
            )));
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (exit, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        attach_test_origins(&mut function);
        let protected = [result.clone()].into_iter().collect();
        assert!(matches!(
            production_lift_attempt(function.clone(), &protected),
            StructureAttempt::Unsafe(UnsafeStructureReason::CapturedLoopResultRef)
        ));
        // Model the certificate produced by cfg::ssa::close_provenance. Its
        // original-close and SSA-renaming behavior is tested in the cfg crate.
        let origin = function
            .block(header)
            .unwrap()
            .last()
            .unwrap()
            .as_generic_for_next()
            .unwrap()
            .origin()
            .unwrap();
        function
            .iteration_capture_proofs
            .insert(result.clone(), [origin.id()].into_iter().collect());
        let attempt = production_lift_attempt(function, &protected);
        let StructureAttempt::Structured(block) = attempt else {
            panic!("certified loop-owned ref capture must structure, got {attempt:?}");
        };
        let generic_for = block
            .iter()
            .find_map(|statement| statement.as_generic_for())
            .expect("source-level generic for");
        assert!(generic_for.block.lock().iter().any(|statement| {
            let mut captures = FxHashSet::default();
            super::collect_statement_captures(statement, &mut captures);
            captures.contains(&result)
        }));
    }

    fn assert_outer_capture_preserved(mut function: Function, result: &RcLocal) {
        attach_test_origins(&mut function);
        let protected = [result.clone()].into_iter().collect();
        assert!(
            matches!(
                production_lift_attempt(function.clone(), &protected),
                StructureAttempt::Unsupported
            ),
            "an unknown external cell must stay protected"
        );
        function.local_capture_bindings.insert(result.clone());
        let StructureAttempt::Structured(output) = production_lift_attempt(function, &protected)
        else {
            panic!("a proven local late capture must retain its outer cell");
        };
        let generic = output.iter().find_map(|s| s.as_generic_for()).unwrap();
        assert!(
            !generic.res_locals.contains(result),
            "the iteration binding must be private"
        );
        let mut captures = FxHashSet::default();
        for statement in output.iter() {
            super::collect_statement_captures(statement, &mut captures);
        }
        assert!(captures.contains(result));
        assert!(
            generic
                .res_locals
                .iter()
                .all(|local| !captures.contains(local))
        );
        assert!(output.iter().any(|s| s.values_written().contains(&result)));
        assert!(
            output.to_string().contains("return result"),
            "closure body identity is retained"
        );
    }

    #[test]
    fn preserves_edge_closure_result_cell() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Copy(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(join).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function
            .block_mut(tail)
            .unwrap()
            .push(ast::Return::new(vec![RValue::Local(callback.clone())]).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (join, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(join, vec![(tail, BlockEdge {
            branch_type: BranchType::Unconditional,
            arguments: vec![(callback, RValue::Closure(closure))],
        })]);

        assert_outer_capture_preserved(function, &result);
    }

    #[test]
    fn preserves_statement_closure_result_cell() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Copy(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(join).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function.block_mut(tail).unwrap().extend([
            Assign::new(
                vec![LValue::Local(callback.clone())],
                vec![RValue::Closure(closure)],
            )
            .into(),
            ast::Return::new(vec![RValue::Call(Call::new(
                RValue::Local(callback),
                Vec::new(),
            ))])
            .into(),
        ]);
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (join, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(join, vec![(
            tail,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        assert_outer_capture_preserved(function, &result);
    }

    #[test]
    fn preserves_nested_closure_result_cell() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        let outer = RcLocal::new(Local::new(Some("outer".into())));
        let inner = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Copy(result.clone())],
        });
        let outer_value = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![ast::Return::new(vec![inner]).into()]),
                ..Default::default()
            }))),
            upvalues: Vec::new(),
        });
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(join).unwrap().push(
            Assign::new(vec![LValue::Local(result.clone())], vec![RValue::Literal(
                Literal::Nil,
            )])
            .into(),
        );
        let call_outer = RValue::Call(Call::new(RValue::Local(outer.clone()), Vec::new()));
        function.block_mut(tail).unwrap().extend([
            Assign::new(vec![LValue::Local(sink)], vec![RValue::Local(
                result.clone(),
            )])
            .into(),
            Assign::new(vec![LValue::Local(outer)], vec![outer_value]).into(),
            ast::Return::new(vec![RValue::Call(Call::new(call_outer, Vec::new()))]).into(),
        ]);
        function.set_edges(init, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (join, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(join, vec![(
            tail,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        assert_outer_capture_preserved(function, &result);
    }

    #[test]
    fn discovers_result_export_used_only_by_nested_closure() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let outer = RcLocal::new(Local::new(Some("outer".into())));
        let inner = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Copy(result.clone())],
        });
        let outer_value = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![ast::Return::new(vec![inner]).into()]),
                ..Default::default()
            }))),
            upvalues: Vec::new(),
        });
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(join).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        let call_outer = RValue::Call(Call::new(RValue::Local(outer.clone()), Vec::new()));
        function.block_mut(tail).unwrap().extend([
            Assign::new(vec![LValue::Local(outer)], vec![outer_value]).into(),
            ast::Return::new(vec![RValue::Call(Call::new(call_outer, Vec::new()))]).into(),
        ]);
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (join, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(join, vec![(
            tail,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        assert_outer_capture_preserved(function, &result);
    }

    #[test]
    fn refuses_nested_closure_capture_of_loop_protocol_local() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let outer = RcLocal::new(Local::new(Some("outer".into())));
        let inner = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(control.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Copy(control.clone())],
        });
        let outer_value = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![ast::Return::new(vec![inner]).into()]),
                ..Default::default()
            }))),
            upvalues: Vec::new(),
        });
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![result], generator.into(), state, control).into());
        function
            .block_mut(body)
            .unwrap()
            .push(Assign::new(vec![LValue::Local(outer.clone())], vec![outer_value]).into());
        let call_outer = RValue::Call(Call::new(RValue::Local(outer), Vec::new()));
        function
            .block_mut(tail)
            .unwrap()
            .push(ast::Return::new(vec![RValue::Call(Call::new(call_outer, Vec::new()))]).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            join,
            vec![(tail, BlockEdge::new(BranchType::Unconditional))],
        );

        // The inner closure captures the hidden control register through an
        // outer closure, so a source-level loop would expose a stale cell.
        assert!(lift(function).is_none());
    }

    #[test]
    fn preserves_closure_result_cell_nested_under_if() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        let outer = RcLocal::new(Local::new(Some("outer".into())));
        let inner = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Copy(result.clone())],
        });
        let conditional = If::new(
            Global::from("condition").into(),
            Block::from(vec![ast::Return::new(vec![inner]).into()]),
            Block::default(),
        );
        let outer_value = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![conditional.into()]),
                ..Default::default()
            }))),
            upvalues: Vec::new(),
        });
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(join).unwrap().push(
            Assign::new(vec![LValue::Local(result.clone())], vec![RValue::Literal(
                Literal::Nil,
            )])
            .into(),
        );
        function.block_mut(tail).unwrap().extend([
            Assign::new(vec![LValue::Local(sink)], vec![RValue::Local(
                result.clone(),
            )])
            .into(),
            Assign::new(vec![LValue::Local(outer.clone())], vec![outer_value]).into(),
            ast::Return::new(vec![RValue::Call(Call::new(
                RValue::Local(outer),
                Vec::new(),
            ))])
            .into(),
        ]);
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (join, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(join, vec![(
            tail,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        assert_outer_capture_preserved(function, &result);
    }

    #[test]
    fn rejects_protocol_edge_arguments_on_loop_backedge() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(
                vec![value],
                generator.clone().into(),
                state,
                control.clone(),
            )
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        // This is a phi copy on the backedge into the hidden FORGLOOP control
        // register.  Emitting it as a visible assignment in a source `for`
        // body would not affect the VM's hidden iterator state.
        function.set_edges(
            body,
            vec![(
                header,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(control, Literal::Number(42.0).into())],
                },
            )],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForProtocolEdgeTransfer)
        ));
    }

    #[test]
    fn rejects_init_edge_arguments_that_cross_iterator_evaluation() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let incoming = RcLocal::new(Local::new(Some("incoming".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(
                header,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(incoming, Literal::Number(1.0).into())],
                },
            )],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForInitEdgeTransferOrder)
        ));
    }

    #[test]
    fn rejects_partially_annotated_generic_for_with_typed_reason() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            body_pc: 3,
            follow_pc: 4,
            prep_kind: ForPrepKind::Generic,
            base_register: 0,
            result_count: 1,
            aux: 1,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let mut init_marker =
            GenericForInit::new(generator.clone(), state.clone(), control.clone());
        init_marker.1 = Some(origin);
        init_marker.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(init_marker.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![result], generator.into(), state, control).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForOriginMissing)
        ));
    }

    #[test]
    fn rejects_effectful_for_init_suffix_without_tuple_staging_proof() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        // An effectful suffix cannot be moved across iterator evaluation.  A
        // pure, read-free local assignment is accepted only after the explicit
        // tuple-staging proof in `build_loop`; this call remains fail-closed.
        function
            .block_mut(init)
            .unwrap()
            .push(Call::new(RValue::Global(Global::from("prepare")), Vec::new()).into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForInitSuffixOrder)
        ));
    }

    #[test]
    fn refuses_for_init_suffix_write_to_captured_local() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let captured = RcLocal::new(Local::new(Some("captured".into())));
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function::default()))),
            upvalues: vec![Upvalue::Ref(captured.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        // The iterator call can observe `captured` through the closure.  The
        // suffix write must therefore stay after this call, not move before
        // the emitted source-level `for`.
        for_init.0.right = vec![RValue::Call(Call::new(
            RValue::Closure(closure),
            Vec::new(),
        ))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(init).unwrap().push(
            Assign::new(
                vec![LValue::Local(captured)],
                vec![RValue::Table(Table::default())],
            )
            .into(),
        );
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        let attempt = lift_attempt_with_ignored_locals(function.clone(), &FxHashSet::default());
        assert!(matches!(
            attempt,
            StructureAttempt::Unsafe(UnsafeStructureReason::CapturedCellReorder)
        ));
        assert!(lift(function).is_none());
    }

    #[test]
    fn does_not_classify_for_init_suffix_write_to_copy_capture_as_cell_reorder() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let captured = RcLocal::new(Local::new(Some("captured".into())));
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function::default()))),
            // A value capture is a snapshot at closure construction. Rebinding
            // the local after iterator preparation cannot affect that snapshot.
            upvalues: vec![Upvalue::Copy(captured.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Call(Call::new(
            RValue::Closure(closure),
            Vec::new(),
        ))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(init).unwrap().push(
            Assign::new(
                vec![LValue::Local(captured)],
                vec![RValue::Table(Table::default())],
            )
            .into(),
        );
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        let attempt = lift_attempt_with_ignored_locals(function, &FxHashSet::default());
        // This minimal fixture may remain unsupported for another structural
        // reason, but a value capture must never be reported as a mutable-cell
        // reorder.
        assert!(!matches!(
            attempt,
            StructureAttempt::Unsafe(UnsafeStructureReason::CapturedCellReorder)
        ));
    }

    #[test]
    fn refuses_indirect_callable_for_init_suffix_write_to_captured_local() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let captured = RcLocal::new(Local::new(Some("captured".into())));
        let iterator_factory = RcLocal::new(Local::new(Some("iterator_factory".into())));
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    ast::Return::new(vec![RValue::Local(captured.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(captured.clone())],
        };
        // The RHS invokes a pre-existing local closure.  Its capture is not
        // represented inline in the call expression, so direct RHS capture
        // collection alone would miss this reorder hazard.
        function.block_mut(init).unwrap().push(
            Assign::new(
                vec![LValue::Local(iterator_factory.clone())],
                vec![RValue::Closure(closure)],
            )
            .into(),
        );
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Call(Call::new(
            RValue::Local(iterator_factory),
            Vec::new(),
        ))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(init).unwrap().push(
            Assign::new(
                vec![LValue::Local(captured)],
                vec![RValue::Table(Table::default())],
            )
            .into(),
        );
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::CapturedCellReorder)
        ));
    }

    #[test]
    fn classifies_close_in_for_init_suffix_as_unsafe() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let captured = RcLocal::new(Local::new(Some("captured".into())));
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        // `Close` has an intentionally empty LocalRw summary, so a generic
        // `is_linear_statement` gate would incorrectly commute it before the
        // iterator preparation.  The suffix allow-list must reject it.
        function.block_mut(init).unwrap().push(
            Close {
                locals: vec![captured],
            }
            .into(),
        );
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function.clone(), &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForInitSuffixOrder)
        ));
        assert!(lift(function).is_none());
    }

    #[test]
    fn classifies_close_in_for_body_as_unmodeled() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![value.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body).unwrap().push(
            Close {
                locals: vec![value],
            }
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::UnmodeledClose)
        ));
    }

    #[test]
    fn classifies_close_in_closure_body_as_unmodeled() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    Close {
                        locals: vec![result.clone()],
                    }
                    .into(),
                    ast::Return::new(vec![RValue::Local(result.clone())]).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(result.clone())],
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body).unwrap().push(
            Assign::new(
                vec![LValue::Local(callback)],
                vec![RValue::Closure(closure)],
            )
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::UnmodeledClose)
        ));
    }

    #[test]
    fn classifies_close_in_edge_closure_as_unmodeled() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exhausted = function.new_block();
        let tail = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let child_local = RcLocal::new(Local::new(Some("child_local".into())));
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    Close {
                        locals: vec![child_local],
                    }
                    .into(),
                    ast::Return::new(Vec::new()).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: Vec::new(),
        });
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![result], generator.into(), state, control).into());
        function.block_mut(exhausted).unwrap().push(
            Assign::new(
                vec![LValue::Local(callback.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function
            .block_mut(tail)
            .unwrap()
            .push(ast::Return::new(vec![RValue::Local(callback.clone())]).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exhausted, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            exhausted,
            vec![(
                tail,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(callback, closure)],
                },
            )],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::UnmodeledClose)
        ));
    }

    #[test]
    fn classifies_markers_in_closure_body_as_unmodeled() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let callback = RcLocal::new(Local::new(Some("callback".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: Block::from(vec![
                    for_init.into(),
                    GenericForNext::new(vec![value], generator.into(), state, control).into(),
                ]),
                ..Default::default()
            }))),
            upvalues: Vec::new(),
        });
        function.block_mut(entry).unwrap().extend([
            Assign::new(vec![LValue::Local(callback.clone())], vec![closure]).into(),
            ast::Return::new(vec![RValue::Local(callback)]).into(),
        ]);

        // The outer CFG has no protocol marker of its own, but formatting the
        // returned closure would still expose its hidden child markers.
        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::UnmodeledControl)
        ));
    }

    #[test]
    fn classifies_markers_hidden_in_root_protocol_rhs_closure_as_unmodeled() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let child_generator = RcLocal::new(Local::new(Some("child_generator".into())));
        let child_state = RcLocal::new(Local::new(Some("child_state".into())));
        let child_control = RcLocal::new(Local::new(Some("child_control".into())));
        let child_value = RcLocal::new(Local::new(Some("child_value".into())));

        let mut child_init = GenericForInit::new(
            child_generator.clone(),
            child_state.clone(),
            child_control.clone(),
        );
        child_init.0.right = vec![RValue::Global(Global::from("child_items"))];
        let child_body = Block::from(vec![
            child_init.into(),
            GenericForNext::new(
                vec![child_value],
                child_generator.into(),
                child_state,
                child_control,
            )
            .into(),
        ]);
        let hidden_protocol = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(ast::Function {
                body: child_body,
                ..Default::default()
            }))),
            upvalues: Vec::new(),
        });

        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        // The outer protocol marker is consumed by this pass, but its RHS
        // closure must still be scanned for hidden child markers.
        for_init.0.right = vec![hidden_protocol];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::UnmodeledControl)
        ));
    }

    #[test]
    fn branch_rewrite_liveness_includes_loop_backedges() {
        let mut function = Function::new(0);
        let join = function.new_block();
        let read = function.new_block();
        function.set_entry(join);
        let last = RcLocal::new(Local::new(Some("last".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        function
            .block_mut(read)
            .unwrap()
            .push(Assign::new(vec![LValue::Local(sink)], vec![RValue::Local(last.clone())]).into());
        function.set_edges(
            join,
            vec![(read, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            read,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );

        let analysis = Analysis::new(&function).expect("cyclic CFG is analyzable");
        assert!(analysis.liveness(&function).live_in(join, &last));
        assert!(analysis.liveness(&function).live_out(read, &last));
        let protected = FxHashSet::default();
        let mut builder = Builder::new(&function, &analysis, &protected);
        builder.visited.insert(read);
        let exported = RcLocal::new(Local::new(Some("exported".into())));
        let then_map = [(last.clone(), exported)].into_iter().collect();
        let else_map = FxHashMap::default();
        assert!(
            builder
                .reconcile_rewrite(&FxHashMap::default(), &then_map, &else_map, Some(join))
                .is_none()
        );
    }

    #[test]
    fn optional_export_copy_is_inserted_before_terminal_transfer() {
        let mut function = Function::new(0);
        let join = function.new_block();
        let exit = function.new_block();
        function.set_entry(join);

        let raw = RcLocal::new(Local::new(Some("raw_result".into())));
        let export = RcLocal::new(Local::new(Some("exported_result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        function
            .block_mut(join)
            .unwrap()
            .push(Assign::new(vec![LValue::Local(sink)], vec![RValue::Local(raw.clone())]).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            join,
            vec![(exit, BlockEdge::new(BranchType::Unconditional))],
        );

        let analysis = Analysis::new(&function).expect("linear CFG is analyzable");
        assert!(analysis.liveness(&function).live_in(join, &raw));
        let protected = FxHashSet::default();
        let builder = Builder::new(&function, &analysis, &protected);
        let base = FxHashMap::default();
        let mut then_map = [(raw.clone(), export.clone())].into_iter().collect();
        let mut else_map = FxHashMap::default();
        let mut then_block = Block::from(vec![
            Assign::new(
                vec![LValue::Local(export.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        ]);
        let mut else_block = Block::from(vec![Statement::Continue(ast::Continue {}).into()]);

        builder
            .materialize_optional_export_gaps(
                &base,
                &mut then_map,
                &mut else_map,
                Some(join),
                true,
                &mut then_block,
                &mut else_block,
            )
            .expect("both arms reach the continuation");

        assert!(matches!(else_block.last(), Some(Statement::Continue(_))));
        assert!(matches!(
            else_block.get(else_block.len() - 2),
            Some(Statement::Assign(_))
        ));
        assert_eq!(else_map.get(&raw), Some(&export));
    }

    #[test]
    fn mixed_exit_optional_export_fails_closed_without_mutating_terminal_arm() {
        let mut function = Function::new(0);
        let join = function.new_block();
        let exit = function.new_block();
        function.set_entry(join);

        let raw = RcLocal::new(Local::new(Some("raw_result".into())));
        let export = RcLocal::new(Local::new(Some("exported_result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        function
            .block_mut(join)
            .unwrap()
            .push(Assign::new(vec![LValue::Local(sink)], vec![RValue::Local(raw.clone())]).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            join,
            vec![(exit, BlockEdge::new(BranchType::Unconditional))],
        );

        let analysis = Analysis::new(&function).expect("linear CFG is analyzable");
        let protected = FxHashSet::default();
        let builder = Builder::new(&function, &analysis, &protected);
        let base = FxHashMap::default();
        let mut then_map = [(raw.clone(), export.clone())].into_iter().collect();
        let mut else_map = FxHashMap::default();
        let mut then_block = Block::from(vec![
            Assign::new(
                vec![LValue::Local(export)],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        ]);
        let mut else_block = Block::from(vec![Statement::Break(ast::Break {}).into()]);

        assert!(
            builder
                .materialize_optional_export_gaps(
                    &base,
                    &mut then_map,
                    &mut else_map,
                    Some(join),
                    false,
                    &mut then_block,
                    &mut else_block,
                )
                .is_none()
        );
        assert_eq!(else_block.len(), 1);
        assert!(matches!(else_block.last(), Some(Statement::Break(_))));
        assert!(else_map.is_empty());
    }

    #[test]
    fn liveness_accounts_for_edge_argument_sources_and_destinations() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        let source = RcLocal::new(Local::new(Some("source".into())));
        let destination = RcLocal::new(Local::new(Some("destination".into())));
        function.block_mut(exit).unwrap().push(
            Assign::new(
                vec![LValue::Local(RcLocal::new(Local::new(Some("sink".into()))))],
                vec![RValue::Local(destination.clone())],
            )
            .into(),
        );
        function.set_edges(
            entry,
            vec![(
                exit,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(destination, RValue::Local(source.clone()))],
                },
            )],
        );
        let nodes = vec![entry, exit];
        let reachable = nodes.iter().copied().collect();
        let liveness = Analysis::compute_liveness(&function, &nodes, &reachable);
        assert!(liveness.live_in(entry, &source));
        assert!(liveness.live_out(entry, &source));
    }

    #[test]
    fn repro_parallel_edge_swap_liveness() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        let a = RcLocal::new(Local::new(Some("a".into())));
        let b = RcLocal::new(Local::new(Some("b".into())));
        let sink_a = RcLocal::new(Local::new(Some("sink_a".into())));
        let sink_b = RcLocal::new(Local::new(Some("sink_b".into())));
        function.block_mut(exit).unwrap().extend([
            Assign::new(vec![LValue::Local(sink_a)], vec![RValue::Local(a.clone())]).into(),
            Assign::new(vec![LValue::Local(sink_b)], vec![RValue::Local(b.clone())]).into(),
        ]);
        function.set_edges(
            entry,
            vec![(
                exit,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![
                        (a.clone(), RValue::Local(b.clone())),
                        (b.clone(), RValue::Local(a.clone())),
                    ],
                },
            )],
        );
        let nodes = vec![entry, exit];
        let reachable = nodes.iter().copied().collect();
        let liveness = Analysis::compute_liveness(&function, &nodes, &reachable);
        assert!(liveness.live_out(entry, &a));
        assert!(liveness.live_out(entry, &b), "parallel swap loses b");
    }

    #[test]
    fn refuses_generic_for_result_aliasing_parameter() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        function.parameters.push(value.clone());

        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        // Reusing a function parameter as a source `for` result would create
        // a fresh loop-local binding and lose the parameter cell's identity.
        assert!(lift(function).is_none());
    }

    #[test]
    fn refuses_sequential_loop_result_reuse_after_export_rewrite() {
        let mut function = Function::new(0);
        let first_init = function.new_block();
        let first_header = function.new_block();
        let first_body = function.new_block();
        let between = function.new_block();
        let second_init = function.new_block();
        let second_header = function.new_block();
        let second_body = function.new_block();
        let exit = function.new_block();
        function.set_entry(first_init);

        let first_generator = RcLocal::new(Local::new(Some("first_generator".into())));
        let first_state = RcLocal::new(Local::new(Some("first_state".into())));
        let first_control = RcLocal::new(Local::new(Some("first_control".into())));
        let second_generator = RcLocal::new(Local::new(Some("second_generator".into())));
        let second_state = RcLocal::new(Local::new(Some("second_state".into())));
        let second_control = RcLocal::new(Local::new(Some("second_control".into())));
        // Deliberately reuse the same SSA identity for both loop results.  The
        // first loop exports it because the second loop body reads it; the
        // second loop must then be rejected rather than rewritten to that
        // earlier export cell.
        let reused_result = RcLocal::new(Local::new(Some("reused_result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));

        let mut first_for_init = GenericForInit::new(
            first_generator.clone(),
            first_state.clone(),
            first_control.clone(),
        );
        first_for_init.0.right = vec![RValue::Global(Global::from("first_items"))];
        function
            .block_mut(first_init)
            .unwrap()
            .push(first_for_init.into());
        function.block_mut(first_header).unwrap().push(
            GenericForNext::new(
                vec![reused_result.clone()],
                first_generator.into(),
                first_state,
                first_control,
            )
            .into(),
        );
        let mut second_for_init = GenericForInit::new(
            second_generator.clone(),
            second_state.clone(),
            second_control.clone(),
        );
        second_for_init.0.right = vec![RValue::Global(Global::from("second_items"))];
        function
            .block_mut(second_init)
            .unwrap()
            .push(second_for_init.into());
        function.block_mut(second_header).unwrap().push(
            GenericForNext::new(
                vec![reused_result.clone()],
                second_generator.into(),
                second_state,
                second_control,
            )
            .into(),
        );
        function.block_mut(second_body).unwrap().push(
            Assign::new(
                vec![LValue::Local(sink)],
                vec![RValue::Local(reused_result)],
            )
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            first_init,
            vec![(first_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            first_header,
            vec![
                (between, BlockEdge::new(BranchType::Else)),
                (first_body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            first_body,
            vec![(first_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            between,
            vec![(second_init, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            second_init,
            vec![(second_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            second_header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (second_body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            second_body,
            vec![(second_header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(lift(function).is_none());
    }

    #[test]
    fn structures_empty_generic_for_self_loop() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![value.clone()], generator.into(), state, control).into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        // An empty loop body is a legal compiler shape: FORGLOOP's Then edge
        // points back to its own header and Else leaves the loop.
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (header, BlockEdge::new(BranchType::Then)),
            ],
        );

        let output = lift(function)
            .expect("an empty generic-for self-loop should be source-shaped")
            .to_string();
        assert!(output.contains("for value in items do"), "{output}");
        assert!(!output.contains("GenericFor"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn structures_compiler_empty_generic_for_with_pc_alias_body() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let empty_body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let origin = ForOrigin {
            prep_pc: 10,
            step_pc: 11,
            // Luau emits an empty body target that aliases the FORGLOOP PC;
            // the CFG still keeps a distinct empty block for the body edge.
            body_pc: 11,
            follow_pc: 12,
            prep_kind: ForPrepKind::Generic,
            base_register: 0,
            result_count: 1,
            aux: 1,
            bytecode_version: 13,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        for_init.1 = Some(origin);
        function.block_mut(init).unwrap().push(for_init.into());
        let mut for_next = GenericForNext::new(vec![value], generator.into(), state, control);
        for_next.origin = Some(origin);
        function.block_mut(header).unwrap().push(for_next.into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (empty_body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            empty_body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_block_pc_range(header, 11, 11);
        function.set_block_pc_range(exit, 12, 13);

        let output = lift(function)
            .expect("the compiler's empty-body PC alias should remain source-shaped")
            .to_string();
        assert!(output.contains("for value in items do"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn structures_generic_for_whose_body_always_breaks_without_backedge() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        // Source `break` is patched directly to the follow block; there is no
        // body-to-header dominance backedge to seed a natural loop.
        function.set_edges(
            body,
            vec![(exit, BlockEdge::new(BranchType::Unconditional))],
        );

        let output = lift(function)
            .expect("an always-break generic-for should be source-shaped")
            .to_string();
        assert!(output.contains("for value in items do"), "{output}");
        assert!(output.contains("break"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn structures_compiler_direct_break_with_body_follow_alias() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let follow = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            // An unconditional compiler `break` can make FORGLOOP's body
            // target equal the follow target (no separate body block).
            body_pc: 3,
            follow_pc: 3,
            prep_kind: ForPrepKind::Generic,
            base_register: 0,
            result_count: 1,
            aux: 1,
            bytecode_version: 13,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        for_init.1 = Some(origin);
        function.block_mut(init).unwrap().push(for_init.into());
        let mut for_next = GenericForNext::new(vec![value], generator.into(), state, control);
        for_next.origin = Some(origin);
        function.block_mut(header).unwrap().push(for_next.into());
        function
            .block_mut(follow)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        // Both FORGLOOP arms target the follow block.  The Then arm is the
        // source-level unconditional break; the Else arm is exhaustion.
        function.set_edges(
            header,
            vec![
                (follow, BlockEdge::new(BranchType::Else)),
                (follow, BlockEdge::new(BranchType::Then)),
            ],
        );

        let output = production_lift(function)
            .expect("a compiler direct-break alias should be source-shaped")
            .to_string();
        assert!(output.contains("for value in items do"), "{output}");
        assert!(output.contains("break"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn structures_generic_for_whose_body_always_returns_without_backedge() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![value.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body).unwrap().push(
            Statement::Return(ast::Return::new(vec![value.into()]))
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        // A return terminates the body and likewise leaves no natural latch.
        function.set_edges(body, Vec::new());

        let output = lift(function)
            .expect("an always-return generic-for should be source-shaped")
            .to_string();
        assert!(output.contains("for value in items do"), "{output}");
        assert!(output.contains("return value"), "{output}");
    }

    #[test]
    fn structures_generic_for_with_conditional_terminal_return() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body_if = function.new_block();
        let return_block = function.new_block();
        let continue_block = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![value.clone()], generator.into(), state, control).into(),
        );
        function.block_mut(body_if).unwrap().push(
            If::new(
                RValue::Global(Global::from("should_return")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function.block_mut(return_block).unwrap().push(
            Statement::Return(ast::Return::new(vec![value.into()]))
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body_if, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body_if,
            vec![
                (return_block, BlockEdge::new(BranchType::Then)),
                (continue_block, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            continue_block,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(return_block, Vec::new());

        let output = lift(function)
            .expect("a conditional terminal return inside a generic-for should be source-shaped")
            .to_string();
        assert!(output.contains("for value in items do"), "{output}");
        assert!(output.contains("if should_return then"), "{output}");
        assert!(output.contains("return value"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn structures_loop_return_shared_with_an_outer_branch() {
        for kind in ["generic", "numeric", "while"] {
            for linear_arm in [false, true] {
                let mut function = Function::new(0);
                let entry = function.new_block();
                let init = function.new_block();
                let header = function.new_block();
                let body = function.new_block();
                let early = function.new_block();
                let shared = function.new_block();
                let exit = function.new_block();
                function.set_entry(entry);
                let condition = || If::new(Global::from("condition").into(), Block::default(), Block::default());
                function.block_mut(entry).unwrap().push(condition().into());
                function.set_edges(entry, vec![
                    (init, BlockEdge::new(BranchType::Then)),
                    (shared, BlockEdge::new(BranchType::Else)),
                ]);
                let value = RcLocal::new(Local::new(Some("value".into())));
                let state = RcLocal::default();
                let control = RcLocal::default();
                match kind {
                    "generic" => {
                        let generator = RcLocal::default();
                        let mut marker = GenericForInit::new(generator.clone(), state.clone(), control.clone());
                        marker.0.right = vec![Global::from("items").into()];
                        function.block_mut(init).unwrap().push(marker.into());
                        function.block_mut(header).unwrap().push(
                            GenericForNext::new(vec![value], generator.into(), state, control).into());
                    }
                    "numeric" => {
                        let mut marker = NumForInit::new(value.clone(), state.clone(), control.clone());
                        marker.counter.1 = Literal::Number(1.0).into();
                        marker.limit.1 = Literal::Number(3.0).into();
                        marker.step.1 = Literal::Number(1.0).into();
                        function.block_mut(init).unwrap().push(marker.into());
                        function.block_mut(header).unwrap().push(NumForNext::new(value, state.into(), control.into()).into());
                    }
                    _ => function.block_mut(header).unwrap().push(condition().into()),
                }
                function.set_edges(init, vec![(header, BlockEdge::default())]);
                function.set_edges(header, vec![
                    (body, BlockEdge::new(BranchType::Then)),
                    (exit, BlockEdge::new(BranchType::Else)),
                ]);
                function.block_mut(body).unwrap().push(condition().into());
                function.set_edges(body, vec![
                    (if linear_arm { early } else { shared }, BlockEdge::new(BranchType::Then)),
                    (header, BlockEdge::new(BranchType::Else)),
                ]);
                if linear_arm {
                    function.block_mut(early).unwrap().push(
                        Call::new(Global::from("effect").into(), vec![]).into());
                    function.set_edges(early, vec![(shared, BlockEdge::default())]);
                }
                function.block_mut(shared).unwrap().push(
                    ast::Return::new(vec![Call::new(Global::from("finish").into(), vec![]).into()]).into());
                function.block_mut(exit).unwrap().push(ast::Return::new(vec![Literal::Number(0.0).into()]).into());
                let output = lift(function).unwrap_or_else(|| panic!("{kind}, linear_arm={linear_arm}")).to_string();
                assert!((1..=2).contains(&output.matches("return finish()").count()), "{output}");
                assert!(output.contains("return 0"), "{output}");
                assert_eq!(output.matches("effect()").count(), usize::from(linear_arm), "{output}");
                assert!(!output.contains("goto ") && !output.contains("controlFlowState"), "{output}");
            }
        }
    }

    #[test]
    fn sequential_loops_can_revisit_one_shared_return_node() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let first_init = function.new_block();
        let second_init = function.new_block();
        let shared = function.new_block();
        let exhausted = function.new_block();
        function.set_entry(entry);
        function.block_mut(entry).unwrap().push(
            If::new(Global::from("run").into(), Block::default(), Block::default()).into());
        function.set_edges(entry, vec![
            (first_init, BlockEdge::new(BranchType::Then)),
            (shared, BlockEdge::new(BranchType::Else)),
        ]);
        for (init, follow) in [(first_init, second_init), (second_init, exhausted)] {
            let header = function.new_block();
            let body = function.new_block();
            let generator = RcLocal::default();
            let state = RcLocal::default();
            let control = RcLocal::default();
            let value = RcLocal::default();
            let mut marker = GenericForInit::new(generator.clone(), state.clone(), control.clone());
            marker.0.right = vec![Global::from("items").into()];
            function.block_mut(init).unwrap().push(marker.into());
            function.block_mut(header).unwrap().push(
                GenericForNext::new(vec![value], generator.into(), state, control).into());
            function.block_mut(body).unwrap().push(
                If::new(Global::from("stop").into(), Block::default(), Block::default()).into());
            function.set_edges(init, vec![(header, BlockEdge::default())]);
            function.set_edges(header, vec![
                (body, BlockEdge::new(BranchType::Then)),
                (follow, BlockEdge::new(BranchType::Else)),
            ]);
            function.set_edges(body, vec![
                (shared, BlockEdge::new(BranchType::Then)),
                (header, BlockEdge::new(BranchType::Else)),
            ]);
        }
        function.block_mut(shared).unwrap().push(ast::Return::new(vec![Literal::Number(7.0).into()]).into());
        function.block_mut(exhausted).unwrap().push(ast::Return::new(vec![Literal::Number(0.0).into()]).into());
        let output = lift(function).expect("both loops may emit the same terminal node").to_string();
        assert_eq!(output.matches(" in items do").count(), 2, "{output}");
        assert_eq!(output.matches("return 7").count(), 3, "{output}");
        assert_eq!(output.matches("return 0").count(), 1, "{output}");
    }

    #[test]
    fn complete_generic_for_origin_loss_is_unsafe() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![value], generator.into(), state, control).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            production_lift_attempt(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForOriginMissing)
        ));
    }

    #[test]
    fn accepts_explicit_next_tuple_with_compiler_nil_control() {
        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let mut init = GenericForInit::new(generator, state, control);
        init.0.right = vec![
            RValue::Global(Global::from("next")),
            RValue::Global(Global::from("items")),
            RValue::Literal(Literal::Nil),
        ];
        let origin = ForOrigin {
            prep_pc: 1,
            step_pc: 2,
            body_pc: 3,
            follow_pc: 4,
            prep_kind: ForPrepKind::Next,
            base_register: 0,
            result_count: 2,
            aux: 2,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        assert!(super::source_proves_for_prep_kind(&init, origin));
        init.0.right[2] = RValue::Global(Global::from("extra"));
        assert!(!super::source_proves_for_prep_kind(&init, origin));
    }

    #[test]
    fn refuses_tagged_edge_on_straight_line_path() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        function
            .block_mut(entry)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("entry".into())).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        // A single Then edge is malformed CFG metadata, not a straight-line
        // transfer.  The region pass must reject it instead of discarding the
        // tag and silently changing control flow.
        function.set_edges(entry, vec![(exit, BlockEdge::new(BranchType::Then))]);
        assert!(lift(function).is_none());
    }

    #[test]
    fn non_terminating_scc_has_no_usable_postdominator() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let terminal = function.new_block();
        let infinite = function.new_block();
        function.set_entry(entry);
        function.block_mut(entry).unwrap().push(
            If::new(
                RValue::Global(Global::from("condition")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(terminal)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            entry,
            vec![
                (terminal, BlockEdge::new(BranchType::Then)),
                (infinite, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(infinite, vec![(
            infinite,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        let analysis = Analysis::new(&function).expect("analysis itself should be total");
        assert_eq!(analysis.post_dominators.0[infinite.index()].depth, 0);
        assert_eq!(analysis.post_dominators.0[entry.index()].depth, 0);
        // A terminal natural cycle has a direct source representation even
        // though it cannot supply a post-dominator for the returning arm.
        let output = lift(function)
            .expect("terminal cycle in an if arm")
            .to_string();
        assert!(output.contains("while true do"), "{output}");
        assert!(output.contains("if condition then"), "{output}");
    }

    #[test]
    fn shared_tail_merges_past_infinite_loop_guard() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let inner = function.new_block();
        let trap = function.new_block();
        let cont = function.new_block();
        let join = function.new_block();
        function.set_entry(entry);
        let call_stmt = |name: &str| {
            Statement::Call(Call::new(RValue::Global(Global::from(name)), Vec::new()))
        };
        function.block_mut(entry).unwrap().push(
            If::new(RValue::Global(Global::from("outer")), Block::default(), Block::default()).into(),
        );
        function.block_mut(inner).unwrap().push(call_stmt("setup"));
        function.block_mut(inner).unwrap().push(
            If::new(RValue::Global(Global::from("guard")), Block::default(), Block::default()).into(),
        );
        function.block_mut(cont).unwrap().push(call_stmt("after_guard"));
        function.block_mut(join).unwrap().push(call_stmt("tail_work"));
        function.block_mut(join).unwrap().push(Statement::Return(Default::default()).into());
        function.set_edges(entry, vec![
            (join, BlockEdge::new(BranchType::Then)),
            (inner, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(inner, vec![
            (trap, BlockEdge::new(BranchType::Then)),
            (cont, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(trap, vec![(trap, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(cont, vec![(join, BlockEdge::new(BranchType::Unconditional))]);

        let output = lift(function)
            .expect("infinite-loop guard should not block shared-tail join")
            .to_string();
        assert!(output.contains("while true do"), "{output}");
        assert_eq!(output.matches("tail_work").count(), 1, "tail duplicated:\n{output}");

        let loop_with_break = Block(vec![
            ast::While::new(Literal::Boolean(true).into(), Block(vec![Statement::Break(ast::Break {})])).into(),
        ]);
        assert!(!super::block_ends_terminal(&loop_with_break));
        let loop_with_inner_break = Block(vec![
            ast::While::new(
                Literal::Boolean(true).into(),
                Block(vec![ast::While::new(
                    RValue::Global(Global::from("c")),
                    Block(vec![Statement::Break(ast::Break {})]),
                ).into()]),
            ).into(),
        ]);
        assert!(super::block_ends_terminal(&loop_with_inner_break));
    }

    #[test]
    fn refuses_tagged_normal_exhaustion_adapter_edge() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let normal_exit = function.new_block();
        let join = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function.block_mut(normal_exit).unwrap().push(
            Assign::new(
                vec![LValue::Local(result)],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function
            .block_mut(join)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (normal_exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        // The adapter has one outgoing edge, but it is malformed metadata.
        function.set_edges(normal_exit, vec![(join, BlockEdge::new(BranchType::Then))]);

        assert!(lift(function).is_none());
    }

    #[test]
    fn normal_exhaustion_edge_transfer_runs_only_on_exhaustion() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let normal_exit = function.new_block();
        let break_adapter = function.new_block();
        let join = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        let keep = RcLocal::new(Local::new(Some("keep".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function
            .block_mut(header)
            .unwrap()
            .push(GenericForNext::new(vec![result], generator.into(), state, control).into());
        function
            .block_mut(body)
            .unwrap()
            .push(If::new(RValue::Local(keep), Block::default(), Block::default()).into());
        function.block_mut(normal_exit).unwrap().push(
            Assign::new(
                vec![LValue::Local(sink.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function
            .block_mut(join)
            .unwrap()
            .push(ast::Return::new(vec![RValue::Local(sink.clone())]).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (normal_exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![
                (break_adapter, BlockEdge::new(BranchType::Else)),
                (header, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            break_adapter,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            normal_exit,
            vec![(
                join,
                BlockEdge {
                    branch_type: BranchType::Unconditional,
                    arguments: vec![(sink, Literal::Number(42.0).into())],
                },
            )],
        );

        let output = lift(function).expect("structured").to_string();
        let (looped, guarded) = output.split_once("\nif ").expect("the transfer is guarded");
        assert!(looped.contains(" = false\n") && looped.contains("break"), "{output}");
        assert!(!looped.contains("sink = 42") && guarded.contains("\tsink = 42"), "{output}");
    }

    #[test]
    fn refuses_live_result_export_without_exhaustion_value() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function
            .block_mut(join)
            .unwrap()
            .push(ast::Return::new(vec![RValue::Local(result)]).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (join, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        // FORGLOOP does not necessarily clear its first result on exhaustion;
        // exporting that live register as an outer source variable would
        // incorrectly force it to the pre-loop nil initialization.
        assert!(lift(function).is_none());
    }

    #[test]
    fn refuses_direct_exhaustion_nil_written_after_result_read() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        // The result is observed before the later nil write.  On exhaustion,
        // FORGLOOP may retain its last value, so that later write cannot prove
        // that the earlier read saw nil.
        function.block_mut(join).unwrap().extend([
            Assign::new(
                vec![LValue::Local(sink)],
                vec![RValue::Local(result.clone())],
            )
            .into(),
            Assign::new(
                vec![LValue::Local(result)],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
            Statement::Return(Default::default()).into(),
        ]);

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (join, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(lift(function).is_none());
    }

    #[test]
    fn preserves_post_loop_write_to_exported_result() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let normal_exit = function.new_block();
        let join = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function.block_mut(normal_exit).unwrap().push(
            Assign::new(vec![LValue::Local(result.clone())], vec![RValue::Literal(
                Literal::Nil,
            )])
            .into(),
        );
        // A later write targets the original outer binding, while only the
        // generic-for body uses a new iteration binding.
        function.block_mut(join).unwrap().extend(
            vec![
                Assign::new(vec![LValue::Local(result.clone())], vec![RValue::Literal(
                    Literal::Nil,
                )])
                .into(),
                Assign::new(vec![LValue::Local(sink)], vec![RValue::Local(
                    result.clone(),
                )])
                .into(),
                Statement::Return(Default::default()).into(),
            ]
            .into_iter(),
        );
        function.set_edges(init, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(header, vec![
            (normal_exit, BlockEdge::new(BranchType::Else)),
            (body, BlockEdge::new(BranchType::Then)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        function.set_edges(normal_exit, vec![(
            join,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        let output = lift(function).expect("ordinary continuation write");
        let generic = output.iter().find_map(|s| s.as_generic_for()).unwrap();
        assert!(!generic.res_locals.contains(&result));
        assert!(output.iter().any(|s| s.values_written().contains(&&result)));
        assert!(output.iter().any(|s| s.values_read().contains(&&result)));
    }

    #[test]
    fn rejected_candidate_restores_local_id_allocator() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        // This malformed edge forces a fail-closed result.  The public region
        // API must be transactional even when called outside luau-lifter.
        function.set_edges(entry, vec![(exit, BlockEdge::new(BranchType::Then))]);
        let before = ast::current_local_id();
        assert!(lift(function).is_none());
        assert_eq!(ast::current_local_id(), before);
    }

    #[test]
    fn refuses_generic_for_protocol_reads_outside_markers() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        let after = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let value = RcLocal::new(Local::new(Some("value".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(
                vec![value],
                generator.clone().into(),
                state.clone(),
                control.clone(),
            )
            .into(),
        );
        // The hidden control register is read in the loop body and after the
        // loop.  A source `for` cannot expose the updated VM value, so this
        // must use the semantics-preserving fallback.
        function.block_mut(body).unwrap().push(
            Assign::new(
                vec![LValue::Local(sink.clone())],
                vec![RValue::Local(control.clone())],
            )
            .into(),
        );
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function
            .block_mut(after)
            .unwrap()
            .push(Assign::new(vec![LValue::Local(sink)], vec![RValue::Local(control)]).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            exit,
            vec![(after, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(lift(function).is_none());
    }

    #[test]
    fn exports_nested_loop_result_before_outer_body_use() {
        let mut function = Function::new(0);
        let outer_init = function.new_block();
        let outer_header = function.new_block();
        let outer_body = function.new_block();
        let inner_init = function.new_block();
        let inner_header = function.new_block();
        let inner_body = function.new_block();
        let inner_exit = function.new_block();
        let after_inner = function.new_block();
        let outer_exit = function.new_block();
        function.set_entry(outer_init);

        let outer_generator = RcLocal::new(Local::new(Some("outer_generator".into())));
        let outer_state = RcLocal::new(Local::new(Some("outer_state".into())));
        let outer_control = RcLocal::new(Local::new(Some("outer_control".into())));
        let outer_value = RcLocal::new(Local::new(Some("outer_value".into())));
        let inner_generator = RcLocal::new(Local::new(Some("inner_generator".into())));
        let inner_state = RcLocal::new(Local::new(Some("inner_state".into())));
        let inner_control = RcLocal::new(Local::new(Some("inner_control".into())));
        let inner_value = RcLocal::new(Local::new(Some("inner_value".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));

        let mut outer_for_init = GenericForInit::new(
            outer_generator.clone(),
            outer_state.clone(),
            outer_control.clone(),
        );
        // Deliberately alias the outer iterator RHS with the inner result.  A
        // body-created export must not rewrite this pre-body expression.
        outer_for_init.0.right = vec![RValue::Local(inner_value.clone())];
        function
            .block_mut(outer_init)
            .unwrap()
            .push(outer_for_init.into());
        function.block_mut(outer_header).unwrap().push(
            GenericForNext::new(
                vec![outer_value],
                outer_generator.clone().into(),
                outer_state.clone(),
                outer_control.clone(),
            )
            .into(),
        );
        function.block_mut(inner_init).unwrap().push({
            let mut init = GenericForInit::new(
                inner_generator.clone(),
                inner_state.clone(),
                inner_control.clone(),
            );
            init.0.right = vec![RValue::Global(Global::from("inner_items"))];
            init.into()
        });
        function.block_mut(inner_header).unwrap().push(
            GenericForNext::new(
                vec![inner_value.clone()],
                inner_generator.clone().into(),
                inner_state.clone(),
                inner_control.clone(),
            )
            .into(),
        );
        function
            .block_mut(outer_body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("outer body".into())).into());
        function
            .block_mut(inner_body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("inner body".into())).into());
        function.block_mut(inner_exit).unwrap().push(
            Assign::new(
                vec![LValue::Local(inner_value.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function.block_mut(after_inner).unwrap().push(
            Assign::new(
                vec![LValue::Local(sink)],
                vec![RValue::Local(inner_value.clone())],
            )
            .into(),
        );
        function
            .block_mut(outer_exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            outer_init,
            vec![(outer_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            outer_header,
            vec![
                (outer_exit, BlockEdge::new(BranchType::Else)),
                (outer_body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            outer_body,
            vec![(inner_init, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            inner_init,
            vec![(inner_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            inner_header,
            vec![
                (inner_exit, BlockEdge::new(BranchType::Else)),
                (inner_body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            inner_body,
            vec![(inner_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            inner_exit,
            vec![(after_inner, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            after_inner,
            vec![(outer_header, BlockEdge::new(BranchType::Unconditional))],
        );
        // The assignment is after the nested loop and must be rewritten to its
        // explicit live-out export rather than referencing a loop-local value.
        let output = lift(function).expect("nested generic-for should be source-shaped");
        let output = output.to_string();
        assert!(output.matches("for ").count() >= 2, "{output}");
        assert!(
            output.contains("for outer_value in inner_value do"),
            "{output}"
        );
        assert!(!output.contains("sink = inner_value"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn structures_pet_shaped_nested_loop_break_through_outer_region() {
        let mut function = Function::new(0);
        let outer_init = function.new_block();
        let outer_header = function.new_block();
        let inner_init = function.new_block();
        let inner_header = function.new_block();
        let inner_if = function.new_block();
        let inner_continue = function.new_block();
        let inner_break_adapter = function.new_block();
        let inner_exhaustion = function.new_block();
        let after_inner = function.new_block();
        let keep = function.new_block();
        let remove = function.new_block();
        let outer_exit = function.new_block();
        function.set_entry(outer_init);

        let outer_generator = RcLocal::new(Local::new(Some("outer_generator".into())));
        let outer_state = RcLocal::new(Local::new(Some("outer_state".into())));
        let outer_control = RcLocal::new(Local::new(Some("outer_control".into())));
        let key = RcLocal::new(Local::new(Some("key".into())));
        let inner_generator = RcLocal::new(Local::new(Some("inner_generator".into())));
        let inner_state = RcLocal::new(Local::new(Some("inner_state".into())));
        let inner_control = RcLocal::new(Local::new(Some("inner_control".into())));
        let pet = RcLocal::new(Local::new(Some("pet".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));

        let mut outer_for_init = GenericForInit::new(
            outer_generator.clone(),
            outer_state.clone(),
            outer_control.clone(),
        );
        outer_for_init.0.right = vec![RValue::Global(Global::from("pets"))];
        function
            .block_mut(outer_init)
            .unwrap()
            .push(outer_for_init.into());
        function.block_mut(outer_header).unwrap().push(
            GenericForNext::new(
                vec![key],
                outer_generator.clone().into(),
                outer_state,
                outer_control,
            )
            .into(),
        );

        let mut inner_for_init = GenericForInit::new(
            inner_generator.clone(),
            inner_state.clone(),
            inner_control.clone(),
        );
        inner_for_init.0.right = vec![RValue::Global(Global::from("all_pets"))];
        function
            .block_mut(inner_init)
            .unwrap()
            .push(inner_for_init.into());
        function.block_mut(inner_header).unwrap().push(
            GenericForNext::new(
                vec![pet.clone()],
                inner_generator.clone().into(),
                inner_state,
                inner_control,
            )
            .into(),
        );
        function.block_mut(inner_if).unwrap().push(
            If::new(
                RValue::Global(Global::from("matches")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function.block_mut(inner_exhaustion).unwrap().push({
            let mut exhaustion_nil = Assign::new(
                vec![LValue::Local(pet.clone())],
                vec![RValue::Literal(Literal::Nil)],
            );
            // SSA destruction may leave a one-value parallel copy here.  It
            // is semantically the same nil write and must not prevent the
            // source-shaped loop from recognizing the exhaustion adapter.
            exhaustion_nil.parallel = true;
            exhaustion_nil.into()
        });
        function
            .block_mut(after_inner)
            .unwrap()
            .push(If::new(RValue::Local(pet), Block::default(), Block::default()).into());
        function.block_mut(remove).unwrap().push(
            Assign::new(
                vec![LValue::Local(sink)],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function
            .block_mut(outer_exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            outer_init,
            vec![(outer_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            outer_header,
            vec![
                (outer_exit, BlockEdge::new(BranchType::Else)),
                (inner_init, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            inner_init,
            vec![(inner_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            inner_header,
            vec![
                (inner_exhaustion, BlockEdge::new(BranchType::Else)),
                (inner_if, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            inner_if,
            vec![
                (inner_continue, BlockEdge::new(BranchType::Else)),
                (inner_break_adapter, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            inner_continue,
            vec![(inner_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            inner_break_adapter,
            vec![(after_inner, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            inner_exhaustion,
            vec![(after_inner, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            after_inner,
            vec![
                (keep, BlockEdge::new(BranchType::Then)),
                (remove, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            keep,
            vec![(outer_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            remove,
            vec![(outer_header, BlockEdge::new(BranchType::Unconditional))],
        );

        let output = lift(function)
            .expect("a Pet-shaped nested generic-for with an inner break should be source-shaped")
            .to_string();
        assert_eq!(output.matches("for ").count(), 2, "{output}");
        assert!(output.contains("break"), "{output}");
        assert!(output.contains("if matches then"), "{output}");
        assert!(!output.contains("GenericFor"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn nested_loop_escape_to_enclosing_join_continues_on_exhaustion() {
        let mut function = Function::new(0);
        let outer_init = function.new_block();
        let outer_header = function.new_block();
        let inner_init = function.new_block();
        let inner_header = function.new_block();
        let inner_if = function.new_block();
        let inner_continue = function.new_block();
        let after_inner = function.new_block();
        let outer_exit = function.new_block();
        function.set_entry(outer_init);

        let outer_generator = RcLocal::new(Local::new(Some("outer_generator".into())));
        let outer_state = RcLocal::new(Local::new(Some("outer_state".into())));
        let outer_control = RcLocal::new(Local::new(Some("outer_control".into())));
        let outer_value = RcLocal::new(Local::new(Some("outer_value".into())));
        let inner_generator = RcLocal::new(Local::new(Some("inner_generator".into())));
        let inner_state = RcLocal::new(Local::new(Some("inner_state".into())));
        let inner_control = RcLocal::new(Local::new(Some("inner_control".into())));
        let inner_value = RcLocal::new(Local::new(Some("inner_value".into())));

        let mut outer_for_init = GenericForInit::new(
            outer_generator.clone(),
            outer_state.clone(),
            outer_control.clone(),
        );
        outer_for_init.0.right = vec![RValue::Global(Global::from("outer_items"))];
        function
            .block_mut(outer_init)
            .unwrap()
            .push(outer_for_init.into());
        function.block_mut(outer_header).unwrap().push(
            GenericForNext::new(
                vec![outer_value],
                outer_generator.clone().into(),
                outer_state,
                outer_control,
            )
            .into(),
        );

        let mut inner_for_init = GenericForInit::new(
            inner_generator.clone(),
            inner_state.clone(),
            inner_control.clone(),
        );
        inner_for_init.0.right = vec![RValue::Global(Global::from("inner_items"))];
        function
            .block_mut(inner_init)
            .unwrap()
            .push(inner_for_init.into());
        function.block_mut(inner_header).unwrap().push(
            GenericForNext::new(
                vec![inner_value],
                inner_generator.clone().into(),
                inner_state,
                inner_control,
            )
            .into(),
        );
        function.block_mut(inner_if).unwrap().push(
            If::new(
                RValue::Global(Global::from("leave_outer")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(outer_exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            outer_init,
            vec![(outer_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            outer_header,
            vec![
                (outer_exit, BlockEdge::new(BranchType::Else)),
                (inner_init, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            inner_init,
            vec![(inner_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            inner_header,
            vec![
                (after_inner, BlockEdge::new(BranchType::Else)),
                (inner_if, BlockEdge::new(BranchType::Then)),
            ],
        );
        // This branch skips the enclosing loop's body tail and exits the
        // parent directly: a `break` of each loop, unless the inner one ran out.
        function.set_edges(
            inner_if,
            vec![
                (outer_exit, BlockEdge::new(BranchType::Then)),
                (inner_continue, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            inner_continue,
            vec![(inner_header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            after_inner,
            vec![(outer_header, BlockEdge::new(BranchType::Unconditional))],
        );

        let output = lift(function).expect("exhaustion runs under a flag").to_string();
        let (inner, rest) = output.split_once("in inner_items do").expect("inner loop");
        assert!(inner.contains("= true") && rest.contains("if leave_outer then"), "{output}");
        assert!(rest.contains("= false") && rest.contains("continue") && rest.matches("break").count() == 2, "{output}");
    }

    #[test]
    fn preserves_shared_normal_exit_adapter_on_body_break() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let first_if = function.new_block();
        let second_if = function.new_block();
        let continue_node = function.new_block();
        let normal_exit = function.new_block();
        let other_exit = function.new_block();
        let join = function.new_block();
        let function_exit = function.new_block();
        function.set_entry(init);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let sink = RcLocal::new(Local::new(Some("sink".into())));

        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        function.block_mut(init).unwrap().push(for_init.into());
        function.block_mut(header).unwrap().push(
            GenericForNext::new(vec![result.clone()], generator.into(), state, control).into(),
        );
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function.block_mut(first_if).unwrap().push(
            If::new(
                RValue::Global(Global::from("first")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function.block_mut(second_if).unwrap().push(
            If::new(
                RValue::Global(Global::from("second")),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(continue_node)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("continue".into())).into());
        function.block_mut(normal_exit).unwrap().push(
            Assign::new(
                vec![LValue::Local(result.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
        );
        function
            .block_mut(other_exit)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("other exit".into())).into());
        function.block_mut(join).unwrap().push(
            Assign::new(
                vec![LValue::Local(sink)],
                vec![RValue::Local(result.clone())],
            )
            .into(),
        );
        function
            .block_mut(function_exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (normal_exit, BlockEdge::new(BranchType::Else)),
                (body, BlockEdge::new(BranchType::Then)),
            ],
        );
        function.set_edges(
            body,
            vec![(first_if, BlockEdge::new(BranchType::Unconditional))],
        );
        // The first Then arm breaks through the same adapter used by normal
        // exhaustion.  Skipping this adapter would leak the previous result.
        function.set_edges(
            first_if,
            vec![
                (normal_exit, BlockEdge::new(BranchType::Then)),
                (second_if, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            second_if,
            vec![
                (other_exit, BlockEdge::new(BranchType::Then)),
                (continue_node, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            continue_node,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            normal_exit,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            other_exit,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            join,
            vec![(function_exit, BlockEdge::new(BranchType::Unconditional))],
        );

        let output = lift(function)
            .expect("a body break through normal exit must remain source-shaped")
            .to_string();
        assert!(output.contains("if first then"), "{output}");
        // The break stores the adapter's `nil` into the export directly.
        let stored = output.split("if first then").nth(1).and_then(|arm| arm.lines().nth(1));
        assert!(stored.is_some_and(|line| line.trim_end().ends_with("= nil")), "{output}");
        assert!(output.contains("break"), "{output}");
        assert!(!output.contains("goto "), "{output}");
    }

    #[test]
    fn structures_reducible_numeric_for_markers() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let counter = RcLocal::new(Local::new(Some("i".into())));
        let limit = RcLocal::new(Local::new(Some("limit".into())));
        let step = RcLocal::new(Local::new(Some("step".into())));
        let mut marker = NumForInit::new(counter.clone(), limit.clone(), step.clone());
        marker.counter.1 = Literal::Number(1.0).into();
        marker.limit.1 = Literal::Number(3.0).into();
        marker.step.1 = Literal::Number(1.0).into();
        function.block_mut(init).unwrap().push(marker.into());
        function.block_mut(header).unwrap().push(
            NumForNext::new(
                counter.clone(),
                RValue::Local(limit.clone()),
                RValue::Local(step.clone()),
            )
            .into(),
        );
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (exit, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);

        let output = lift(function.clone())
            .expect("a reducible numeric marker pair must become a source for")
            .to_string();
        assert!(output.contains("for i = 1, 3 do"), "{output}");
        assert!(!output.contains("NumForInit"), "{output}");
        assert!(!output.contains("goto "), "{output}");

        // The setup can move once outside a loop. Its source CFG must
        // remain intact until the complete structure has been accepted.
        let mut with_setup = function.clone();
        let mut call = Call::new(Global::from("prepare").into(), vec![]);
        call.node_origin = ast::node_origins::Origin::synthesized("test_setup");
        with_setup.block_mut(init).unwrap().insert(0, call.into());
        let borrowed = production_lift(with_setup.clone()).unwrap();
        let mut plain = with_setup.clone();
        plain.block_mut(init).unwrap()[0].as_call_mut().unwrap().node_origin =
            ast::node_origins::Origin::synthesized("test_setup");
        let StructureAttempt::Structured(moved) =
            super::lift_attempt_moving_with_ignored_locals(&mut plain, &FxHashSet::default()) else { panic!() };
        assert_eq!(moved.to_string(), borrowed.to_string());
        assert_eq!(moved.to_string().matches("prepare()").count(), 1);
        assert!(!moved[0].as_call().unwrap().node_origin.0.as_ref().unwrap().cloned);
        assert!(plain.block(init).unwrap().is_empty());

        // A backedge to preparation runs that call inside the wrapper.
        with_setup.block_mut(exit).unwrap().clear();
        with_setup.set_edges(exit, vec![(init, BlockEdge::new(BranchType::Unconditional))]);
        let repeated = production_lift(with_setup).unwrap().to_string();
        assert!(repeated.starts_with("while true do\n\tprepare()"), "{repeated}");
        assert_eq!(repeated.matches("prepare()").count(), 1);
        assert!(!repeated.contains("goto "));

        function.block_mut(exit).unwrap().0.clear();
        function.set_edges(exit, vec![(
            init,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        let output = production_lift(function)
            .expect("numeric iterator in an infinite outer cycle")
            .to_string();
        assert!(output.contains("while true do"), "{output}");
        assert!(output.contains("for i = 1, 3 do"), "{output}");
    }

    #[test]
    fn numeric_header_copy_runs_on_steps_and_exhaustion_but_not_break() {
        for protocol_read in 0..4 {
            let mut function = Function::new(0);
            let init = function.new_block();
            let header = function.new_block();
            let body = function.new_block();
            let exit = function.new_block();
            function.set_entry(init);
            let counter = RcLocal::new(Local::new(Some("i".into())));
            let limit = RcLocal::default();
            let step = RcLocal::default();
            let source = RcLocal::new(Local::new(Some("source".into())));
            let snapshot = RcLocal::new(Local::new(Some("snapshot".into())));
            let mut prep = NumForInit::new(counter.clone(), limit.clone(), step.clone());
            prep.counter.1 = Literal::Number(1.0).into();
            prep.limit.1 = Global::from("count").into();
            prep.step.1 = Literal::Number(1.0).into();
            function.block_mut(init).unwrap().push(prep.into());
            let copy = Assign::new(vec![snapshot.clone().into()], vec![
                [source.clone(), counter.clone(), limit.clone(), step.clone()][protocol_read]
                    .clone()
                    .into(),
            ]);
            function.block_mut(header).unwrap().extend([
                copy.clone().into(),
                NumForNext::new(counter, limit.into(), step.into()).into(),
            ]);
            function.block_mut(body).unwrap().extend([
                Assign::new(vec![source.into()], vec![
                    Call::new(Global::from("bump").into(), vec![]).into(),
                ])
                .into(),
                If::new(
                    Global::from("stop").into(),
                    Block::default(),
                    Block::default(),
                )
                .into(),
            ]);
            function
                .block_mut(exit)
                .unwrap()
                .push(ast::Return::new(vec![snapshot.into()]).into());
            function.set_edges(init, vec![(
                header,
                BlockEdge::new(BranchType::Unconditional),
            )]);
            function.set_edges(header, vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ]);
            function.set_edges(body, vec![
                (exit, BlockEdge::new(BranchType::Then)),
                (header, BlockEdge::new(BranchType::Else)),
            ]);
            let result = production_lift(function);
            if protocol_read != 0 {
                assert!(
                    result.is_none(),
                    "a protocol read cannot cross the numeric test"
                );
                continue;
            }
            let result = result.expect("local copy independent of numeric protocol");
            let init = result[0].as_assign().unwrap();
            assert_eq!(init.right, vec![Literal::Boolean(true).into()]);
            let flag = init.left[0].as_local().unwrap();
            let body = result[1].as_numeric_for().unwrap().block.lock();
            assert_eq!(body[0], Statement::Assign(copy.clone()));
            let branch = body[2].as_if().unwrap();
            let break_arm = branch.then_block.lock();
            let reset = break_arm[0].as_assign().unwrap();
            assert_eq!(reset.left[0].as_local(), Some(flag));
            assert_eq!(reset.right, vec![Literal::Boolean(false).into()]);
            assert!(matches!(break_arm[1], Statement::Break(_)));
            let exhausted = result[2].as_if().unwrap();
            assert_eq!(exhausted.condition, RValue::Local(flag.clone()));
            assert_eq!(exhausted.then_block.lock().0, vec![Statement::Assign(copy)]);
        }
    }

    /// A value returned from inside a numeric `for`, inlined: the result
    /// register coalesces with the counter, a body exit jumps to the join,
    /// and the exhaustion adapter stores the helper's tail value before it.
    /// The counter is exported (`nil`, then `export = i` on `break`) and the
    /// adapter runs under the exhaustion flag; a helper `break` landing in
    /// the adapter runs a copy of it, publishing the stored value directly.
    #[test]
    fn numeric_counter_read_after_the_loop_is_exported_past_its_adapter() {
        // mode 0: `i = nil`; 1: `miss(); i = -1`; 2: as 1, with a body break
        // into the adapter; 3: the adapter reads the counter first (refused).
        for mode in 0..4 {
            let mut function = Function::new(0);
            let init = function.new_block();
            let header = function.new_block();
            let body = function.new_block();
            let check = function.new_block();
            let adapter = function.new_block();
            let join = function.new_block();
            function.set_entry(init);
            let counter = RcLocal::new(Local::new(Some("i".into())));
            let limit = RcLocal::default();
            let step = RcLocal::default();
            let mut prep = NumForInit::new(counter.clone(), limit.clone(), step.clone());
            prep.counter.1 = Literal::Number(1.0).into();
            prep.limit.1 = Global::from("count").into();
            prep.step.1 = Literal::Number(1.0).into();
            function.block_mut(init).unwrap().push(prep.into());
            function
                .block_mut(header)
                .unwrap()
                .push(NumForNext::new(counter.clone(), limit.into(), step.into()).into());
            let test = |name: &str| -> Statement {
                If::new(Global::from(name).into(), Block::default(), Block::default()).into()
            };
            function.block_mut(body).unwrap().push(test("stop"));
            function.block_mut(check).unwrap().push(test("hit"));
            let store = |value: RValue| -> Statement { Assign::new(vec![counter.clone().into()], vec![value]).into() };
            let miss = || -> Statement { Call::new(Global::from("miss").into(), vec![]).into() };
            function.block_mut(adapter).unwrap().extend(match mode {
                0 => vec![store(Literal::Nil.into())],
                3 => vec![Call::new(Global::from("miss").into(), vec![counter.clone().into()]).into(), store(Literal::Nil.into())],
                _ => vec![miss(), store(Literal::Number(-1.0).into())],
            });
            function.block_mut(join).unwrap().push(ast::Return::new(vec![counter.clone().into()]).into());
            function.set_edges(init, vec![(header, BlockEdge::new(BranchType::Unconditional))]);
            function.set_edges(header, vec![
                (body, BlockEdge::new(BranchType::Then)),
                (adapter, BlockEdge::new(BranchType::Else)),
            ]);
            // `stop`: the helper's own `break` (mode 2), else on to `hit`.
            function.set_edges(body, vec![
                (if mode == 2 { adapter } else { check }, BlockEdge::new(BranchType::Then)),
                (check, BlockEdge::new(BranchType::Else)),
            ]);
            function.set_edges(check, vec![
                (join, BlockEdge::new(BranchType::Then)),
                (header, BlockEdge::new(BranchType::Else)),
            ]);
            function.set_edges(adapter, vec![(join, BlockEdge::new(BranchType::Unconditional))]);
            let result = production_lift(function);
            if mode == 3 {
                assert!(result.is_none(), "the exhaustion counter has no source name");
                continue;
            }
            let output = result.expect("numeric loop with an exhaustion adapter").to_string();
            assert!(!output.contains("goto"), "{output}");
            let export = output
                .lines()
                .next()
                .and_then(|line| line.split(" = nil").next())
                .map(|name| name.trim().to_string())
                .expect("export declared first");
            assert!(output.contains(&format!("{export} = i")), "{output}");
            assert!(output.contains(&format!("return {export}")), "{output}");
            match mode {
                // The flag guards nothing: `i = nil` is the export's own value.
                0 => assert!(!output.lines().any(|line| line.starts_with("if ")), "{output}"),
                _ => {
                    assert!(output.contains(&format!("miss()\n\t{export} = -1")), "{output}");
                    let copies = output.matches("miss()").count();
                    assert_eq!(copies, if mode == 2 { 2 } else { 1 }, "{output}");
                }
            }
        }
    }

    #[test]
    fn structures_inverted_while_condition() {
        let mut function = Function::new(0);
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(header);
        function.block_mut(header).unwrap().push(
            If::new(
                Global::from("done").into(),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(body)
            .unwrap()
            .push(Call::new(Global::from("tick").into(), vec![]).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(ast::Return::default().into());
        function.set_edges(header, vec![
            (exit, BlockEdge::new(BranchType::Then)),
            (body, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        let output = production_lift(function)
            .expect("else-edge while body")
            .to_string();
        assert!(output.contains("while not done do"), "{output}");
        assert_eq!(output.matches("tick()").count(), 1, "{output}");
    }

    #[test]
    fn whole_header_cycle_preserves_implicit_function_exit() {
        let mut function = Function::new(0);
        let header = function.new_block();
        let left = function.new_block();
        let right = function.new_block();
        let exit = function.new_block();
        function.set_entry(header);
        function.block_mut(header).unwrap().extend([
            Call::new(Global::from("tick").into(), vec![]).into(),
            If::new(
                Global::from("left").into(),
                Block::default(),
                Block::default(),
            )
            .into(),
        ]);
        function.block_mut(left).unwrap().push(
            If::new(
                Global::from("done").into(),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(right)
            .unwrap()
            .push(Call::new(Global::from("work").into(), vec![]).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Call::new(Global::from("finish").into(), vec![]).into());
        function.set_edges(header, vec![
            (left, BlockEdge::new(BranchType::Then)),
            (right, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(left, vec![
            (exit, BlockEdge::new(BranchType::Then)),
            (header, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(right, vec![(
            header,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        let output = production_lift(function)
            .expect("terminal fringe belongs to the cycle")
            .to_string();
        assert!(output.contains("while true do"), "{output}");
        assert_eq!(output.matches("finish()").count(), 1, "{output}");
        // The exit is the loop's own exit port: `break`, then `finish()` as
        // the function's last statement. Inside the body it would need a
        // `return` after it.
        let after_finish = output.split("finish()").nth(1).unwrap_or_default();
        assert!(
            output.contains("return") || after_finish.trim().is_empty(),
            "fallthrough must exit the function: {output}"
        );
    }

    #[test]
    fn preserves_while_header_effects_and_exhaustion_adapter() {
        let mut function = Function::new(0);
        let header = function.new_block();
        let body = function.new_block();
        let normal = function.new_block();
        let join = function.new_block();
        let condition = RcLocal::new(Local::new(Some("condition".into())));
        function.set_entry(header);
        function.block_mut(header).unwrap().extend([
            Assign::new(vec![condition.clone().into()], vec![
                Call::new(Global::from("test").into(), vec![]).into(),
            ])
            .into(),
            If::new(condition.into(), Block::default(), Block::default()).into(),
        ]);
        function.block_mut(body).unwrap().push(
            If::new(
                Global::from("stop").into(),
                Block::default(),
                Block::default(),
            )
            .into(),
        );
        function
            .block_mut(normal)
            .unwrap()
            .push(Call::new(Global::from("exhausted").into(), vec![]).into());
        function
            .block_mut(join)
            .unwrap()
            .push(ast::Return::default().into());
        function.set_edges(header, vec![
            (body, BlockEdge::new(BranchType::Then)),
            (normal, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(body, vec![
            (join, BlockEdge::new(BranchType::Then)),
            (header, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(normal, vec![(
            join,
            BlockEdge::new(BranchType::Unconditional),
        )]);
        let block = production_lift(function).expect("header effects and an exhaustion-only edge");
        let output = block.to_string();
        let loop_statement = block[0].as_while().expect("effects stay inside while true");
        assert_eq!(
            loop_statement.condition,
            RValue::Literal(Literal::Boolean(true))
        );
        let body = loop_statement.block.lock();
        assert!(body[0].to_string().contains("test()"));
        let guard = body[1].as_if().unwrap();
        let exit = guard.then_block.lock();
        assert!(exit[0].to_string().contains("exhausted()"));
        assert!(matches!(exit[1], Statement::Break(_)));
        assert_eq!(output.matches("exhausted()").count(), 1);
    }

    #[test]
    fn numeric_first_step_can_have_a_distinct_ssa_result() {
        for mode in 0..4 {
            let mut function = Function::new(0);
            let init = function.new_block();
            let header = function.new_block();
            let body = function.new_block();
            let exit = function.new_block();
            function.set_entry(init);
            let initial = RcLocal::default();
            let result = RcLocal::new(Local::new(Some("i".into())));
            let limit = RcLocal::default();
            let step = RcLocal::default();
            let mut prep = NumForInit::new(initial.clone(), limit.clone(), step.clone());
            prep.counter.1 = Literal::Number(1.0).into();
            prep.limit.1 = Literal::Number(3.0).into();
            prep.step.1 = Literal::Number(1.0).into();
            let mut next = NumForNext::new(initial.clone(), limit.into(), step.into());
            next.counter.0 = LValue::Local(result.clone());
            function.block_mut(init).unwrap().push(prep.into());
            function.block_mut(header).unwrap().push(next.into());
            if mode == 1 {
                function.block_mut(body).unwrap().push(
                    Call::new(Global::from("sink").into(), vec![result.clone().into()]).into(),
                );
                function.set_edges(body, vec![(
                    header,
                    BlockEdge::new(BranchType::Unconditional),
                )]);
            } else {
                function.block_mut(body).unwrap().push(
                    ast::Return::new(vec![if mode == 2 {
                        initial.into()
                    } else {
                        result.clone().into()
                    }])
                    .into(),
                );
            }
            function.block_mut(exit).unwrap().push(
                ast::Return::new(vec![if mode == 3 {
                    result.into()
                } else {
                    Literal::Number(-1.0).into()
                }])
                .into(),
            );
            function.set_edges(init, vec![(
                header,
                BlockEdge::new(BranchType::Unconditional),
            )]);
            function.set_edges(header, vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ]);
            let output = production_lift(function);
            if mode == 0 {
                let output = output.expect("one-step numeric SSA result").to_string();
                assert!(output.contains("for i = 1, 3 do"), "{output}");
                assert!(output.contains("return i"), "{output}");
            } else {
                assert!(
                    output.is_none(),
                    "fixed-input backedge or hidden/live-out counter: {mode}"
                );
            }
        }
    }

    #[test]
    fn structures_numeric_for_with_terminal_arms() {
        for unconditional in [false, true] {
            let mut function = Function::new(0);
            let init = function.new_block();
            let header = function.new_block();
            let body = function.new_block();
            let early = function.new_block();
            let exit = function.new_block();
            function.set_entry(init);
            let counter = RcLocal::new(Local::new(Some("i".into())));
            let limit = RcLocal::default();
            let step = RcLocal::default();
            let mut marker = NumForInit::new(counter.clone(), limit.clone(), step.clone());
            marker.counter.1 = Literal::Number(1.0).into();
            marker.limit.1 = Literal::Number(3.0).into();
            marker.step.1 = Literal::Number(1.0).into();
            function.block_mut(init).unwrap().push(marker.into());
            function
                .block_mut(header)
                .unwrap()
                .push(NumForNext::new(counter.clone(), limit.into(), step.into()).into());
            function
                .block_mut(early)
                .unwrap()
                .push(ast::Return::new(vec![counter.into()]).into());
            function
                .block_mut(exit)
                .unwrap()
                .push(ast::Return::new(vec![Literal::Number(0.0).into()]).into());
            function.set_edges(init, vec![(
                header,
                BlockEdge::new(BranchType::Unconditional),
            )]);
            function.set_edges(header, vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ]);
            if unconditional {
                function.set_edges(body, vec![(
                    early,
                    BlockEdge::new(BranchType::Unconditional),
                )]);
            } else {
                function.block_mut(body).unwrap().push(
                    If::new(
                        Global::from("stop").into(),
                        Block::default(),
                        Block::default(),
                    )
                    .into(),
                );
                function.set_edges(body, vec![
                    (early, BlockEdge::new(BranchType::Then)),
                    (header, BlockEdge::new(BranchType::Else)),
                ]);
            }
            let output = production_lift(function)
                .expect("numeric return arm")
                .to_string();
            assert!(output.contains("for i = 1, 3 do"), "{output}");
            assert!(output.contains("return i"), "{output}");
            assert!(output.contains("return 0"), "{output}");
        }
    }

    #[test]
    fn rejects_numeric_for_with_post_prep_suffix() {
        let mut function = Function::new(0);
        let init = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(init);

        let counter = RcLocal::new(Local::new(Some("i".into())));
        let limit = RcLocal::new(Local::new(Some("limit".into())));
        let step = RcLocal::new(Local::new(Some("step".into())));
        let observed = RcLocal::new(Local::new(Some("observed".into())));
        let mut marker = NumForInit::new(counter.clone(), limit.clone(), step.clone());
        marker.counter.1 = Literal::Number(1.0).into();
        marker.limit.1 = Literal::Number(3.0).into();
        marker.step.1 = Literal::Number(1.0).into();
        function.block_mut(init).unwrap().extend([
            marker.into(),
            // This read would observe a different value if moved before
            // FORNPREP's hidden bound conversion.
            Assign::new(
                vec![LValue::Local(observed)],
                vec![RValue::Local(limit.clone())],
            )
            .into(),
        ]);
        function.block_mut(header).unwrap().push(
            NumForNext::new(
                counter.clone(),
                RValue::Local(limit.clone()),
                RValue::Local(step.clone()),
            )
            .into(),
        );
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        assert!(matches!(
            lift_attempt_with_ignored_locals(function, &FxHashSet::default()),
            StructureAttempt::Unsafe(UnsafeStructureReason::ForInitSuffixOrder)
        ));
    }

    #[test]
    fn rewrite_while_alias_preserves_post_loop_copy_after_stale_nil_seed() {
        let condition = RcLocal::default();
        let carry = RcLocal::default();
        let current = RcLocal::default();
        let source = RcLocal::default();
        let mut block = Block::from(vec![
            Assign::new(
                vec![LValue::Local(source.clone())],
                vec![RValue::Literal(Literal::Nil)],
            )
            .into(),
            Assign::new(
                vec![LValue::Local(source.clone())],
                vec![RValue::Literal(Literal::Number(42.0))],
            )
            .into(),
            GenericFor::new(
                Vec::new(),
                vec![RValue::Local(condition.clone())],
                Block::default(),
            )
            .into(),
            Assign::new(
                vec![LValue::Local(carry.clone())],
                vec![RValue::Local(source.clone())],
            )
            .into(),
        ]);

        super::rewrite_while_carried_alias(&mut block, &condition, &carry, &current);

        assert_eq!(block.0.len(), 4, "ordinary post-loop copy must not be removed");
        assert!(matches!(block.0[3], Statement::Assign(_)));
        let Statement::Assign(copy) = &block.0[3] else {
            panic!("expected post-loop assignment");
        };
        assert_eq!(copy.left[0].as_local(), Some(&carry));
        assert_eq!(copy.right[0].as_local(), Some(&source));
    }

    #[test]
    fn generic_loop_with_external_body_entry_is_not_discovered() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let init = function.new_block();
        let side_entry = function.new_block();
        let header = function.new_block();
        let body = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);

        let generator = RcLocal::new(Local::new(Some("generator".into())));
        let state = RcLocal::new(Local::new(Some("state".into())));
        let control = RcLocal::new(Local::new(Some("control".into())));
        let result = RcLocal::new(Local::new(Some("result".into())));
        let origin = ForOrigin {
            prep_pc: 10,
            step_pc: 20,
            body_pc: 21,
            follow_pc: 30,
            prep_kind: ForPrepKind::Generic,
            base_register: 0,
            result_count: 1,
            aux: 1,
            bytecode_version: 6,
            vm_profile: VmProfileId::Luau,
            explicit_nil_args: false,
        };
        let mut for_init = GenericForInit::new(generator.clone(), state.clone(), control.clone());
        for_init.0.right = vec![RValue::Global(Global::from("items"))];
        for_init.1 = Some(origin);
        function.block_mut(init).unwrap().push(for_init.into());
        let mut for_next = GenericForNext::new(vec![result], generator.into(), state, control);
        for_next.origin = Some(origin);
        function.block_mut(header).unwrap().push(for_next.into());
        function
            .block_mut(body)
            .unwrap()
            .push(Statement::Comment(ast::Comment::new("body".into())).into());
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            entry,
            vec![
                (init, BlockEdge::new(BranchType::Then)),
                (side_entry, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            init,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            side_entry,
            vec![(body, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            header,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        let analysis = Analysis::new(&function).expect("multi-entry CFG remains analyzable");
        assert!(!analysis.loops_by_header.contains_key(&header));
    }

    #[test]
    fn irreducible_two_entry_cycle_restructures_cleanly() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let left = function.new_block();
        let right = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);

        let sink = Global::from("sink");
        let push_branch = |func: &mut Function, node: super::NodeIndex, tag: Option<f64>, cond_name: &str| {
            let blk = func.block_mut(node).unwrap();
            if let Some(v) = tag {
                blk.push(
                    Assign::new(
                        vec![LValue::Global(sink.clone())],
                        vec![RValue::Literal(Literal::Number(v))],
                    )
                    .into(),
                );
            }
            blk.push(
                If::new(
                    RValue::Global(Global::from(cond_name)),
                    Block::default(),
                    Block::default(),
                )
                .into(),
            );
        };
        push_branch(&mut function, entry, None, "enter_left");
        push_branch(&mut function, left, Some(1.0), "go_right");
        push_branch(&mut function, right, Some(2.0), "go_left");
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            entry,
            vec![
                (left, BlockEdge::new(BranchType::Then)),
                (right, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            left,
            vec![
                (right, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            right,
            vec![
                (left, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );

        let output = lift(function).expect("irreducible two-entry cycle must restructure without goto fallback");
        assert!(!output.0.is_empty());
    }

    #[test]
    fn nested_if_joining_noncopyable_tail_falls_through_to_inside_join() {
        // Inside a loop: `if a then if b then sink = 1 end end; if c then sink = 2 end`
        // `shared_tail_shape` matches `a -> b -> {body, join}` and `a -> join`, where `body`
        // also flows into `join` (`if c ...`). Failing `build_shared_tail_conditional` must
        // roll back visited/rewrite state and fall through to `inside_join` instead of failing.
        let mut function = Function::new(0);
        let header = function.new_block();
        let outer = function.new_block();
        let inner = function.new_block();
        let body = function.new_block();
        let join = function.new_block();
        let join_then = function.new_block();
        let exit = function.new_block();
        function.set_entry(header);

        let sink = Global::from("sink");
        let add_if = |func: &mut Function, node: super::NodeIndex, cond_name: &str| {
            func.block_mut(node).unwrap().push(
                If::new(
                    RValue::Global(Global::from(cond_name)),
                    Block::default(),
                    Block::default(),
                )
                .into(),
            );
        };
        let add_set = |func: &mut Function, node: super::NodeIndex, v: f64| {
            func.block_mut(node).unwrap().push(
                Assign::new(
                    vec![LValue::Global(sink.clone())],
                    vec![RValue::Literal(Literal::Number(v))],
                )
                .into(),
            );
        };

        add_if(&mut function, header, "loop_cond");
        add_if(&mut function, outer, "cond_a");
        add_if(&mut function, inner, "cond_b");
        add_set(&mut function, body, 1.0);
        add_if(&mut function, join, "cond_c");
        add_set(&mut function, join_then, 2.0);
        function
            .block_mut(exit)
            .unwrap()
            .push(Statement::Return(Default::default()).into());

        function.set_edges(
            header,
            vec![
                (outer, BlockEdge::new(BranchType::Then)),
                (exit, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            outer,
            vec![
                (inner, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            inner,
            vec![
                (body, BlockEdge::new(BranchType::Then)),
                (join, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            body,
            vec![(join, BlockEdge::new(BranchType::Unconditional))],
        );
        function.set_edges(
            join,
            vec![
                (join_then, BlockEdge::new(BranchType::Then)),
                (header, BlockEdge::new(BranchType::Else)),
            ],
        );
        function.set_edges(
            join_then,
            vec![(header, BlockEdge::new(BranchType::Unconditional))],
        );

        let attempt = lift_attempt_with_ignored_locals(function, &FxHashSet::default());
        assert!(
            matches!(attempt, StructureAttempt::Structured(_)),
            "nested if joining a non-copyable sequential conditional inside a loop must structure cleanly, got {attempt:?}"
        );
    }
}
