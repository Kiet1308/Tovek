//! Liveness and interference for functions that exceed the source local limit.
//! Each node owns sparse uses/definitions and its live-in set. Live-out is
//! the union of the successor inputs and is computed in one scratch row.

use super::CfgNode;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;

const WORK: usize = 256 * 1024 * 1024;
const MAX_ROW_BYTES: usize = if cfg!(target_arch = "wasm32") {
    16 << 20
} else {
    48 << 20
};

#[derive(Default)]
enum Row {
    #[default]
    Empty,
    Word(usize, u64),
    Span(usize, Box<[u64]>),
}

impl Row {
    fn merge(&self, dst: &mut [u64]) {
        match self {
            Self::Empty => {}
            Self::Word(start, bits) => dst[*start] |= bits,
            Self::Span(start, data) => {
                for (dest, bits) in dst[*start..].iter_mut().zip(data.iter()) {
                    *dest |= bits;
                }
            }
        }
    }

    /// A live set only grows. Charge the new storage before allocating it.
    fn update(&mut self, bits: &[u64], bytes: &mut usize) -> Option<bool> {
        let Some(first) = bits.iter().position(|&word| word != 0) else {
            debug_assert!(matches!(self, Self::Empty));
            return Some(false);
        };
        let last = bits.iter().rposition(|&word| word != 0)?;
        if first == last {
            if matches!(*self, Self::Word(n, value) if n == first && value == bits[first]) {
                return Some(false);
            }
            *self = Self::Word(first, bits[first]);
        } else {
            let slice = &bits[first..=last];
            let old = if let Self::Span(start, data) = self {
                if *start == first && data.len() == slice.len() {
                    if **data == *slice {
                        return Some(false);
                    }
                    data.copy_from_slice(slice);
                    return Some(true);
                }
                data.len()
            } else {
                0
            };
            *bytes = bytes.checked_sub(std::mem::size_of_val(slice))?;
            *self = Self::Span(first, slice.into());
            *bytes += old * 8;
        }
        Some(true)
    }
}

fn union(nodes: &[CfgNode], live: &[Row], index: usize, out: &mut [u64]) {
    out.fill(0);
    for &to in &nodes[index].succs {
        live[to].merge(out);
    }
}

fn live_in(nodes: &[CfgNode], scratch: &mut [u64], fuel: &mut usize) -> Option<Vec<Row>> {
    let mut rows: Vec<Row> = (0..nodes.len()).map(|_| Row::Empty).collect();
    let mut bytes = MAX_ROW_BYTES;
    // Postorder gives a complete solution for a DAG in one visit. Back
    // edges only requeue predecessors of a changed input, including self.
    let mut offsets = vec![0usize; nodes.len() + 1];
    for node in nodes {
        for &to in &node.succs {
            offsets[to + 1] += 1;
        }
    }
    for i in 0..nodes.len() {
        offsets[i + 1] += offsets[i];
    }
    let mut predecessors = vec![0u32; offsets[nodes.len()]];
    for (i, node) in nodes.iter().enumerate() {
        for &to in &node.succs {
            offsets[to + 1] -= 1;
            predecessors[offsets[to + 1]] = i as u32;
        }
    }
    offsets.copy_within(1.., 0);
    offsets[nodes.len()] = predecessors.len();

    let mut queued = vec![true; nodes.len()];
    let mut pending: VecDeque<_> = (0..nodes.len()).collect();
    while let Some(index) = pending.pop_front() {
        queued[index] = false;
        let node = &nodes[index];
        let cost = scratch.len().checked_mul(1 + node.succs.len())?;
        *fuel = fuel.checked_sub(cost + node.reads.len() + node.defs.len())?;
        union(nodes, &rows, index, scratch);
        for &d in &node.defs {
            scratch[d as usize / 64] &= !(1 << (d % 64));
        }
        for &u in &node.reads {
            scratch[u as usize / 64] |= 1 << (u % 64);
        }
        if rows[index].update(scratch, &mut bytes)? {
            for &pred in &predecessors[offsets[index]..offsets[index + 1]] {
                let pred = pred as usize;
                if !std::mem::replace(&mut queued[pred], true) {
                    pending.push_back(pred);
                }
            }
        }
    }
    Some(rows)
}

pub(super) struct Interference {
    pub adjacency: Vec<u64>,
    pub live_resets: FxHashMap<usize, Vec<u16>>,
}

/// Every set bit in `left` conflicts with every distinct bit in `right`.
fn connect(adj: &mut [u64], left: &[u64], right: &[u64], fuel: &mut usize) -> Option<()> {
    let words = left.len();
    for (lane, &word) in left.iter().enumerate() {
        *fuel = fuel.checked_sub(word.count_ones() as usize * words)?;
        let mut remaining = word;
        while remaining != 0 {
            let bit = remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            let offset = (lane * 64 + bit) * words;
            for (slot, &mask) in adj[offset..offset + words].iter_mut().zip(right) {
                *slot |= mask;
            }
            adj[offset + lane] &= !(1 << bit);
        }
    }
    Some(())
}

pub(super) fn build(nodes: &[CfgNode], vars: usize) -> Option<Interference> {
    let words = vars.div_ceil(64);
    let mut fuel = WORK;
    let mut out = vec![0; words];
    let live = live_in(nodes, &mut out, &mut fuel)?;
    let mut input = vec![0; words];
    let mut definitions = vec![0; words];
    let mut adj = vec![0; vars.checked_mul(words)?];
    let mut live_resets = FxHashMap::default();
    for (index, node) in nodes.iter().enumerate() {
        // If a node neither reads nor branches, all live-in pairs are also
        // pairs at its sole successor. Skipping that duplicate clique is
        // exact: a use-free cycle with no exit has an empty least fixed point.
        if !node.reads.is_empty() || node.succs.len() > 1 {
            input.fill(0);
            live[index].merge(&mut input);
            connect(&mut adj, &input, &input, &mut fuel)?;
        }
        if node.defs.is_empty() {
            continue;
        }
        union(nodes, &live, index, &mut out);
        definitions.fill(0);
        for &d in &node.defs {
            let mask = 1u64 << (d % 64);
            let lane = d as usize / 64;
            if let Some(id) = node.empty_decl_id {
                if out[lane] & mask == 0 {
                    continue;
                }
                live_resets.entry(id).or_insert_with(Vec::new).push(d);
            }
            definitions[lane] |= mask;
        }
        connect(&mut adj, &definitions, &definitions, &mut fuel)?;
        connect(&mut adj, &definitions, &out, &mut fuel)?;
        connect(&mut adj, &out, &definitions, &mut fuel)?;
    }
    Some(Interference {
        adjacency: adj,
        live_resets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Simple simultaneous iteration from the bottom of the finite lattice.
    /// Compare the exact edge set and nil resets, independently of coloring.
    fn reference(nodes: &[CfgNode], vars: usize) -> Interference {
        let mut inputs = vec![BTreeSet::new(); nodes.len()];
        let output = |i: usize, rows: &[BTreeSet<u16>]| {
            nodes[i]
                .succs
                .iter()
                .flat_map(|&s| rows[s].iter().copied())
                .collect::<BTreeSet<_>>()
        };
        loop {
            let next: Vec<_> = nodes
                .iter()
                .enumerate()
                .map(|(i, node)| {
                    let mut row = output(i, &inputs);
                    row.retain(|v| !node.defs.contains(v));
                    row.extend(&node.reads);
                    row
                })
                .collect();
            if next == inputs {
                break;
            }
            inputs = next;
        }
        let words = vars.div_ceil(64);
        let mut adjacency = vec![0u64; vars * words];
        let mut live_resets = FxHashMap::default();
        let mut edge = |a: u16, b: u16| {
            if a == b {
                return;
            }
            for (x, y) in [
                (usize::from(a), usize::from(b)),
                (usize::from(b), usize::from(a)),
            ] {
                adjacency[x * words + y / 64] |= 1 << (y % 64);
            }
        };
        for (i, node) in nodes.iter().enumerate() {
            let out = output(i, &inputs);
            let mut defs = node.defs.clone();
            if let Some(id) = node.empty_decl_id {
                defs.retain(|v| out.contains(v));
                if !defs.is_empty() {
                    live_resets.insert(id, defs.clone());
                }
            }
            for &a in &inputs[i] {
                for &b in &inputs[i] {
                    edge(a, b);
                }
            }
            for &a in &defs {
                for &b in defs.iter().chain(&out) {
                    edge(a, b);
                }
            }
        }
        Interference {
            adjacency,
            live_resets,
        }
    }

    #[test]
    fn random_cfg_interference_and_resets_equal_full_sets() {
        let mut state = 0x51c2_baa4_e651_86ad_u64;
        let mut next = |limit: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 32) as usize) % limit
        };
        for seed in 0..240 {
            let vars = [1, 7, 63, 64, 65, 131, 257, 4096][seed % 8];
            let count = 1 + next(16usize);
            let mut nodes = Vec::new();
            for i in 0..count {
                let mut node = CfgNode::default();
                for _ in 0..next(4) {
                    node.succs.push(next(count));
                }
                for _ in 0..next(5) {
                    node.reads.push(next(vars) as u16);
                }
                for _ in 0..next(4) {
                    node.defs.push(next(vars) as u16);
                }
                node.empty_decl_id = (next(4) == 0).then_some(i);
                nodes.push(node);
            }
            let full = reference(&nodes, vars);
            let compact = build(&nodes, vars).unwrap();
            assert!(
                full.adjacency == compact.adjacency,
                "interference at seed {seed}"
            );
            assert_eq!(
                full.live_resets, compact.live_resets,
                "nil resets at seed {seed}"
            );
        }
    }

    #[test]
    fn maximum_sparse_graph_does_not_allocate_a_matrix_per_fact() {
        let count = 131_072;
        let nodes: Vec<_> = (0..count)
            .map(|i| CfgNode {
                reads: vec![(i % 4096) as u16],
                ..Default::default()
            })
            .collect();
        let mut fuel = WORK;
        let rows = live_in(&nodes, &mut [0; 64], &mut fuel).unwrap();
        assert!(rows.iter().all(|row| matches!(row, Row::Word(..))));
        assert!(std::mem::size_of_val(rows.as_slice()) <= 4 << 20);
    }

    #[test]
    fn bounded_solver_never_returns_partial_facts() {
        let nodes = [CfgNode {
            reads: vec![1, 70],
            ..Default::default()
        }];
        let mut fuel = 1;
        assert!(live_in(&nodes, &mut [0; 2], &mut fuel).is_none());
        let mut row = Row::Empty;
        assert_eq!(row.update(&[1, 1], &mut 7), None);
        assert!(matches!(row, Row::Empty));
    }
}
