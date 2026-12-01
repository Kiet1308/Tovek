use std::cell::{OnceCell, RefCell};

/// The blocks reading each local, ascending, with the last statement of each
/// that does.
#[derive(Debug, Default)]
pub struct Uses {
    starts: Vec<u32>,
    entries: Vec<(u32, u32)>,
}

impl Uses {
    /// `reads` are `(local, block, last statement)`, each local's blocks
    /// ascending.
    pub fn new(locals: usize, reads: &[(u32, u32, u32)]) -> Self {
        let mut starts = vec![0; locals + 1];
        for &(local, ..) in reads {
            starts[local as usize + 1] += 1;
        }
        for local in 0..locals {
            starts[local + 1] += starts[local];
        }
        let mut next = starts.clone();
        let mut entries = vec![(0, 0); reads.len()];
        for &(local, block, statement) in reads {
            let at = &mut next[local as usize];
            entries[*at as usize] = (block, statement);
            *at += 1;
        }
        Self { starts, entries }
    }

    fn of(&self, local: u32) -> &[(u32, u32)] {
        let local = local as usize;
        &self.entries[self.starts[local] as usize..self.starts[local + 1] as usize]
    }

    /// The last statement of `block` reading `local`.
    pub fn last(&self, local: u32, block: u32) -> Option<u32> {
        let uses = self.of(local);
        uses.binary_search_by_key(&block, |&(block, _)| block).ok().map(|index| uses[index].1)
    }
}

/// SSA liveness with block parameters, per local on its first query:
///
/// * LiveOut(B) = arg_out_uses(B) ⋃ ( ⋃_{S ∊ successor(B)} [live_in(S) ∖ params(S)] )
/// * LiveIn(B) = [uses(B) ⋃ live_out(B)] ∖ defs(B)
///
/// `uses` are all reads of the block, `arg_out_uses` the reads of the
/// arguments passed to its successors and `params` the destinations those
/// arguments define. A local's live blocks are found by walking back from its
/// reads to its definitions, so the work and memory are the live ranges of the
/// locals interference actually asks about. Precomputing every local is
/// quadratic in a long function: each incoming upvalue read is an entry
/// definition, live from the entry to its read.
///
/// Blocks and locals go by the numbers the facts give them.
#[derive(Debug, Default)]
pub struct Liveness {
    uses: Uses,
    facts: Facts,
    /// Where each local is live in and out, once asked.
    rows: Vec<OnceCell<Box<Row>>>,
    scratch: RefCell<Scratch>,
}

type Row = (Box<[u32]>, Box<[u32]>);

/// What a function's blocks write and pass on, per `(local, block)`.
#[derive(Debug, Default)]
pub struct Facts {
    /// The one block writing each local, `u32::MAX` for none; any other is
    /// in `rewritten`.
    pub written: Vec<u32>,
    pub rewritten: Vec<(u32, u32)>,
    pub params: Vec<(u32, u32)>,
    pub arguments: Vec<(u32, u32)>,
    pub predecessors: Vec<Vec<u32>>,
}

/// Marks of the walk in progress: a block counts as marked when it holds the
/// walk's number, so a walk never clears the last one's.
#[derive(Debug, Default)]
struct Scratch {
    defined: Vec<u32>,
    parameter: Vec<u32>,
    entered: Vec<u32>,
    exited: Vec<u32>,
    work: Vec<u32>,
}

/// The blocks of `local`'s facts; `facts` is sorted.
fn blocks_of(facts: &[(u32, u32)], local: u32) -> impl Iterator<Item = u32> + '_ {
    facts[facts.partition_point(|&(id, _)| id < local)..].iter()
        .take_while(move |&&(id, _)| id == local)
        .map(|&(_, block)| block)
}

impl Liveness {
    pub fn new(uses: Uses, mut facts: Facts) -> Self {
        facts.params.sort_unstable();
        facts.arguments.sort_unstable();
        let blocks = facts.predecessors.len();
        let scratch = Scratch {
            defined: vec![0; blocks],
            parameter: vec![0; blocks],
            entered: vec![0; blocks],
            exited: vec![0; blocks],
            work: Vec::new(),
        };
        let rows = facts.written.iter().map(|_| OnceCell::new()).collect();
        Self { uses, facts, rows, scratch: RefCell::new(scratch) }
    }

    /// The last statement of `block` reading `local`.
    pub fn last_use(&self, block: u32, local: u32) -> Option<u32> {
        self.uses.last(local, block)
    }

    pub fn live_in(&self, block: u32, local: u32) -> bool {
        self.row(local).0.binary_search(&block).is_ok()
    }

    pub fn live_out(&self, block: u32, local: u32) -> bool {
        self.row(local).1.binary_search(&block).is_ok()
    }

    fn row(&self, local: u32) -> &Row {
        self.rows[local as usize].get_or_init(|| Box::new(self.walk(local)))
    }

    /// The blocks `local` is live in and the blocks it is live out of. A block
    /// is live out as soon as one edge or argument needs the local after it,
    /// live in when it does not define it.
    fn walk(&self, local: u32) -> Row {
        let mut scratch = self.scratch.borrow_mut();
        let Scratch { defined, parameter, entered, exited, work } = &mut *scratch;
        let mark = local + 1;
        let written = self.facts.written[local as usize];
        if written != u32::MAX {
            defined[written as usize] = mark;
        }
        for &(other, block) in &self.facts.rewritten {
            if other == local {
                defined[block as usize] = mark;
            }
        }
        for block in blocks_of(&self.facts.params, local) {
            parameter[block as usize] = mark;
        }
        let (mut live_in, mut live_out) = (Vec::new(), Vec::new());
        for block in blocks_of(&self.facts.arguments, local) {
            if exited[block as usize] != mark {
                exited[block as usize] = mark;
                live_out.push(block);
            }
            work.push(block);
        }
        work.extend(self.uses.of(local).iter().map(|&(block, _)| block));
        while let Some(block) = work.pop() {
            let at = block as usize;
            if defined[at] == mark || entered[at] == mark {
                continue;
            }
            entered[at] = mark;
            live_in.push(block);
            if parameter[at] == mark {
                continue;
            }
            for &predecessor in &self.facts.predecessors[at] {
                if exited[predecessor as usize] != mark {
                    exited[predecessor as usize] = mark;
                    live_out.push(predecessor);
                }
                work.push(predecessor);
            }
        }
        live_in.sort_unstable();
        live_out.sort_unstable();
        (live_in.into(), live_out.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ast::{LocalRw, RcLocal};
    use petgraph::stable_graph::NodeIndex;
    use rustc_hash::{FxHashMap, FxHashSet};
    use crate::block::{BlockEdge, BranchType};
    use crate::function::Function;

    /// The facts of every block, reachable or not, numbered by node index.
    struct Live(Liveness, Vec<RcLocal>);

    impl Live {
        fn calculate(function: &Function, locals: &[RcLocal]) -> Self {
            let number = |local: &RcLocal| locals.iter().position(|other| other == local).unwrap() as u32;
            let mut facts = Facts { written: vec![u32::MAX; locals.len()], ..Default::default() };
            let mut reads = Vec::new();
            for (node, block) in function.blocks() {
                let at = node.index() as u32;
                for (index, statement) in block.iter().enumerate() {
                    statement.visit_local_reads(&mut |local| {
                        reads.retain(|&(other, block, _)| (other, block) != (number(local), at));
                        reads.push((number(local), at, index as u32));
                        true
                    });
                    statement.visit_local_writes(&mut |local| {
                        let written = std::mem::replace(&mut facts.written[number(local) as usize], at);
                        if written != u32::MAX { facts.rewritten.push((number(local), written)); }
                        true
                    });
                }
                for (predecessor, edge) in function.edges_to_block(node) {
                    for (param, argument) in &edge.arguments {
                        facts.params.push((number(param), at));
                        argument.visit_local_reads(&mut |local| {
                            facts.arguments.push((number(local), predecessor.index() as u32));
                            true
                        });
                    }
                }
                facts.predecessors.push(function.predecessor_blocks(node).map(|node| node.index() as u32).collect());
            }
            Self(Liveness::new(Uses::new(locals.len(), &reads), facts), locals.to_vec())
        }

        fn live_in(&self, node: NodeIndex, local: &RcLocal) -> bool {
            self.0.live_in(node.index() as u32, self.1.iter().position(|other| other == local).unwrap() as u32)
        }

        fn live_out(&self, node: NodeIndex, local: &RcLocal) -> bool {
            self.0.live_out(node.index() as u32, self.1.iter().position(|other| other == local).unwrap() as u32)
        }

        fn live_in_set(&self, node: NodeIndex) -> FxHashSet<RcLocal> {
            self.1.iter().filter(|local| self.live_in(node, local)).cloned().collect()
        }

        fn live_out_set(&self, node: NodeIndex) -> FxHashSet<RcLocal> {
            self.1.iter().filter(|local| self.live_out(node, local)).cloned().collect()
        }
    }

    /// Random graphs with loops, parallel edges and edge arguments: the walk
    /// per local gives the least fixed point of the equations above.
    #[test]
    fn walks_match_the_fixed_point() {
        for seed in 0..300u64 {
            let mut state = seed;
            let mut next = |bound: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 33) as usize % bound
            };
            let mut function = Function::new(0);
            let blocks = (0..2 + next(7)).map(|_| function.new_block()).collect::<Vec<_>>();
            function.set_entry(blocks[0]);
            let locals = (0..2 + next(8)).map(|_| RcLocal::default()).collect::<Vec<_>>();
            let pick = |next: &mut dyn FnMut(usize) -> usize| locals[next(locals.len())].clone();
            for &block in &blocks {
                for _ in 0..next(4) {
                    let read: ast::RValue = if next(2) == 0 {
                        pick(&mut next).into()
                    } else {
                        ast::Binary::new(pick(&mut next).into(), pick(&mut next).into(), ast::BinaryOperation::Add).into()
                    };
                    function.block_mut(block).unwrap().push(ast::Assign::new(vec![pick(&mut next).into()], vec![read]).into());
                }
                let edges = (0..next(3)).map(|index| {
                    let arguments = (0..next(3)).map(|_| (pick(&mut next), pick(&mut next).into())).collect();
                    let branch_type = match index { 0 => BranchType::Unconditional, 1 => BranchType::Then, _ => BranchType::Else };
                    (blocks[next(blocks.len())], BlockEdge { branch_type, arguments })
                }).collect();
                function.set_edges(block, edges);
            }

            let nodes = function.graph().node_indices().collect::<Vec<_>>();
            let reads = |statements: &[ast::Statement]| statements.iter().flat_map(|s| s.values_read()).cloned().collect::<FxHashSet<_>>();
            let writes = |statements: &[ast::Statement]| statements.iter().flat_map(|s| s.values_written()).cloned().collect::<FxHashSet<_>>();
            let params = |node| function.edges_to_block(node).flat_map(|(_, edge)| edge.arguments.iter().map(|(p, _)| p.clone())).collect::<FxHashSet<_>>();
            let mut live_in = nodes.iter().map(|&node| (node, FxHashSet::default())).collect::<FxHashMap<_, _>>();
            let mut live_out = live_in.clone();
            loop {
                let mut changed = false;
                for &node in &nodes {
                    let mut out = FxHashSet::default();
                    for edge in function.graph().edges(node) {
                        let successor = petgraph::visit::EdgeRef::target(&edge);
                        for argument in &edge.weight().arguments {
                            out.extend(argument.1.values_read().into_iter().cloned());
                        }
                        let parameters = params(successor);
                        out.extend(live_in[&successor].iter().filter(|local| !parameters.contains(*local)).cloned());
                    }
                    let block = function.block(node).unwrap();
                    let defined = writes(&block.0);
                    let mut into = reads(&block.0);
                    into.extend(out.iter().cloned());
                    into.retain(|local| !defined.contains(local));
                    changed |= live_out[&node] != out || live_in[&node] != into;
                    live_out.insert(node, out);
                    live_in.insert(node, into);
                }
                if !changed {
                    break;
                }
            }
            let liveness = Live::calculate(&function, &locals);
            for &node in &nodes {
                for local in &locals {
                    assert_eq!(liveness.live_in(node, local), live_in[&node].contains(local), "seed {seed}");
                    assert_eq!(liveness.live_out(node, local), live_out[&node].contains(local), "seed {seed}");
                }
            }
        }
    }

    #[test]
    fn visitor_liveness_keeps_phi_transport_and_generic_control_live() {
        for backedge in [false, true] {
            let mut function = Function::new(0);
            let entry = function.new_block();
            let step = function.new_block();
            let exhausted = function.new_block();
            let body = function.new_block();
            function.set_entry(entry);
            let [generator, state, control, result, phi] = std::array::from_fn(|_| RcLocal::default());
            function.parameters = vec![generator.clone(), state.clone(), control.clone()];
            function.graph_mut().add_edge(entry, step, BlockEdge::default());
            function.graph_mut().add_edge(step, exhausted, BlockEdge::default());
            let argument = ast::Binary::new(result.clone().into(), result.clone().into(),
                ast::BinaryOperation::Add).into();
            let edge = BlockEdge { arguments: vec![(phi.clone(), argument)], ..Default::default() };
            // Parallel edges and duplicate reads in an argument must not lose
            // the transport's use at its source or its definition at its target.
            function.graph_mut().add_edge(step, body, edge.clone());
            function.graph_mut().add_edge(step, body, edge);
            if backedge { function.graph_mut().add_edge(step, step, BlockEdge::default()); }
            function.block_mut(step).unwrap().push(ast::GenericForNext::new(
                vec![result.clone(), result.clone()], generator.clone().into(),
                state.clone(), control.clone(),
            ).into());
            function.block_mut(exhausted).unwrap().push(ast::Return::new(vec![control.clone().into()]).into());
            function.block_mut(body).unwrap().push(ast::Return::new(vec![phi.clone().into(), control.clone().into()]).into());

            let live = Live::calculate(&function, &[&generator, &state, &control, &result, &phi].map(Clone::clone));
            let inputs: FxHashSet<_> = [generator, state, control.clone()].into_iter().collect();
            assert_eq!(live.live_in_set(entry), inputs);
            assert_eq!(live.live_out_set(entry), inputs);
            assert_eq!(live.live_in_set(step), inputs);
            let mut outputs: FxHashSet<_> = [result, control.clone()].into_iter().collect();
            if backedge { outputs.extend(inputs); }
            assert_eq!(live.live_out_set(step), outputs);
            assert_eq!(live.live_in_set(exhausted), [control.clone()].into_iter().collect());
            assert_eq!(live.live_in_set(body), [phi, control].into_iter().collect());
            assert!(live.live_out_set(exhausted).is_empty());
            assert!(live.live_out_set(body).is_empty());
        }
    }
}
