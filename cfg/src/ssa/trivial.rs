//! Canonical representatives of trivial SSA joins, shared by register
//! reconstruction and checked region analysis. Inputs are dense value IDs,
//! including one distinct result ID for every join.
//!
//! A join is trivial if, after ignoring itself, every incoming value is
//! the same. A pair of opposing sweeps usually settles the whole graph.
//! For intersecting cycles use an incidence worklist. Each row remembers
//! the prefix already known to agree. Each incident edge changes lists
//! at most log2(V) times because we always move the smaller class.

const NONE: u32 = u32::MAX;

#[derive(Default)]
pub struct Aliases {
    parent: Vec<u32>,
    unseeded: Option<u32>,
}

impl Aliases {
    /// Every input and every output must be less than `values` and
    /// each output must occur on the left of exactly one equation.
    pub fn solve<I, R>(values: usize, rows: R) -> Self
    where
        I: Iterator<Item = u32>,
        R: DoubleEndedIterator<Item = (u32, I)> + Clone,
    {
        if rows.clone().next().is_none() {
            return Self::default();
        }
        #[cfg(debug_assertions)]
        let reference = rows.clone();
        assert!(values < NONE as usize);
        let mut result = Self {
            parent: (0..values as u32).collect(),
            unseeded: None,
        };
        if result.sweep(rows.clone()) && result.sweep(rows.clone().rev()) {
            result.compress();
            let mut work = Work::new(values);
            for (output, inputs) in rows {
                if !result.removed(output) {
                    work.add(output, inputs.map(|x| result.value(x)));
                }
            }
            work.settle(&mut result);
        }
        result.compress();
        #[cfg(debug_assertions)]
        if result.unseeded.is_none() && values <= 4096 {
            debug_assert_eq!(result.parent, exhaustive(values, reference));
        }
        result
    }

    pub fn value(&self, id: u32) -> u32 {
        if self.parent.is_empty() {
            id
        } else {
            self.parent[id as usize]
        }
    }

    pub fn removed(&self, id: u32) -> bool {
        self.value(id) != id
    }

    /// A cycle without an incoming definition has no usable value. The
    /// checked engine declines the region. The CFG retains its parameter.
    pub fn unseeded(&self) -> Option<u32> {
        self.unseeded
    }

    fn root(&mut self, mut id: u32) -> u32 {
        while self.parent[id as usize] != id {
            let next = self.parent[id as usize];
            self.parent[id as usize] = self.parent[next as usize];
            id = next;
        }
        id
    }

    fn compress(&mut self) {
        for i in 0..self.parent.len() {
            if self.parent[i] != i as u32 {
                self.parent[i] = self.root(self.parent[i]);
            }
        }
    }

    /// Only a reduction *after* a disagreement can invalidate it.
    fn sweep<I: Iterator<Item = u32>>(&mut self, rows: impl Iterator<Item = (u32, I)>) -> bool {
        let mut blocked = false;
        let mut retry = false;
        'row: for (out, inputs) in rows {
            if self.removed(out) {
                continue;
            }
            let mut first = NONE;
            for input in inputs {
                let value = self.root(input);
                if value == out {
                    continue;
                }
                if first != NONE && first != value {
                    blocked = true;
                    continue 'row;
                }
                first = value;
            }
            if first == NONE {
                self.unseeded.get_or_insert(out);
            } else {
                self.parent[out as usize] = first;
                retry |= blocked;
            }
        }
        retry
    }
}

struct Class {
    parent: u32,
    size: u32,
    head: usize,
    tail: usize,
}

struct Incident {
    row: usize,
    value: u32,
    next: usize,
}

struct Row {
    output: u32,
    first: u32,
    cursor: usize,
    end: usize,
    queued: bool,
}

struct Work {
    sets: Vec<Class>,
    incidents: Vec<Incident>,
    rows: Vec<Row>,
    todo: Vec<usize>,
}

impl Work {
    fn new(values: usize) -> Self {
        Self {
            sets: (0..values as u32)
                .map(|id| Class {
                    parent: id,
                    size: 1,
                    head: usize::MAX,
                    tail: usize::MAX,
                })
                .collect(),
            incidents: Vec::new(),
            rows: Vec::new(),
            todo: Vec::new(),
        }
    }

    fn add(&mut self, output: u32, inputs: impl Iterator<Item = u32>) {
        let row = self.rows.len();
        let cursor = self.incidents.len() + 1;
        // Include the owner. An input can become the result itself,
        // removing it from the comparison even if that input did not move.
        for value in std::iter::once(output).chain(inputs) {
            let set = &mut self.sets[value as usize];
            let link = self.incidents.len();
            self.incidents.push(Incident {
                row,
                value,
                next: set.head,
            });
            set.head = link;
            if set.tail == usize::MAX {
                set.tail = link
            }
        }
        self.rows.push(Row {
            output,
            first: NONE,
            cursor,
            end: self.incidents.len(),
            queued: true,
        });
        self.todo.push(row);
    }

    fn class(&self, mut id: u32) -> u32 {
        while self.sets[id as usize].parent != id {
            id = self.sets[id as usize].parent;
        }
        id
    }

    fn merge(&mut self, mut small: u32, mut large: u32) {
        if self.sets[small as usize].size > self.sets[large as usize].size {
            std::mem::swap(&mut small, &mut large);
        }
        let mut link = self.sets[small as usize].head;
        while link != usize::MAX {
            let edge = &self.incidents[link];
            let row = &mut self.rows[edge.row];
            if !row.queued && row.cursor < row.end {
                row.queued = true;
                self.todo.push(edge.row);
            }
            link = edge.next;
        }
        let tail = self.sets[small as usize].tail;
        self.incidents[tail].next = self.sets[large as usize].head;
        self.sets[large as usize].head = self.sets[small as usize].head;
        self.sets[large as usize].size += self.sets[small as usize].size;
        self.sets[small as usize].parent = large;
    }

    fn settle(&mut self, aliases: &mut Aliases) {
        'visit: while let Some(i) = self.todo.pop() {
            self.rows[i].queued = false;
            let out = self.rows[i].output;
            let target = self.class(out);
            let mut first = self.rows[i].first;
            if first != NONE && self.class(first) == target {
                first = NONE;
            }
            // A consumed input was equal either to the output or to
            // first. Merging equivalence classes can never undo equality.
            while self.rows[i].cursor < self.rows[i].end {
                let actual = self.incidents[self.rows[i].cursor].value;
                let class = self.class(actual);
                if class != target {
                    if first != NONE && self.class(first) != class {
                        self.rows[i].first = first;
                        continue 'visit;
                    }
                    first = actual;
                }
                self.rows[i].cursor += 1;
            }
            if first == NONE {
                aliases.unseeded.get_or_insert(out);
            } else {
                // Semantic forwarding follows the operand even when set
                // balancing chooses the other physical root.
                aliases.parent[out as usize] = first;
                self.merge(target, self.class(first));
            }
        }
    }
}

/// Slow oracle. Replace every occurrence of a trivial result and rescan
/// all equations until none changes. No shared worklist or disjoint sets.
#[cfg(any(test, debug_assertions))]
fn exhaustive<I: Iterator<Item = u32>>(
    count: usize,
    rows: impl Clone + Iterator<Item = (u32, I)>,
) -> Vec<u32> {
    let mut reps: Vec<u32> = (0..count as u32).collect();
    loop {
        let mut changed = false;
        for (out, args) in rows.clone() {
            if reps[out as usize] != out {
                continue;
            }
            let mut different = args.map(|id| reps[id as usize]).filter(|&id| id != out);
            let Some(only) = different.next() else {
                continue;
            };
            if different.all(|id| id == only) {
                for value in &mut reps {
                    if *value == out {
                        *value = only;
                    }
                }
                changed = true;
            }
        }
        if !changed {
            return reps;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Rows = Vec<(u32, Vec<u32>)>;

    fn solve(count: usize, rows: &Rows) -> Aliases {
        Aliases::solve(
            count,
            rows.iter().map(|(out, args)| (*out, args.iter().copied())),
        )
    }

    #[test]
    fn a_cycle_can_still_collapse_after_the_number_of_aliases_stops_growing() {
        // After 3 -> 2 -> 1, the last row must see the end of the chain.
        // Looking only one hop ahead misses that 1 = phi(0, 1).
        let rows = vec![(2, vec![1, 3]), (3, vec![2, 3]), (1, vec![0, 3])];
        let solution = solve(4, &rows);
        assert_eq!(solution.parent, [0, 0, 0, 0]);
        assert_eq!(solution.unseeded(), None);
    }

    #[test]
    fn aliases_agree_with_full_substitution_in_mixed_diamonds_and_loops() {
        for seed in 1..=1024u64 {
            let mut state = seed;
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u32
            };
            let count = 8 + next() % 29;
            let mut rows = Rows::new();
            for output in 3..count {
                // At least one incoming path reaches an earlier definition.
                let mut args = vec![next() % output];
                for _ in 0..next() % 5 {
                    args.push(match next() % 4 {
                        0 => output,
                        1 => args[0],
                        _ => next() % count,
                    });
                }
                rows.push((output, args));
            }
            for i in 0..rows.len() {
                let other = next() as usize % rows.len();
                rows.swap(i, other);
            }
            let oracle = exhaustive(
                count as usize,
                rows.iter().map(|(out, args)| (*out, args.iter().copied())),
            );
            let solution = solve(count as usize, &rows);
            assert_eq!(solution.unseeded(), None, "{seed}");
            for i in 0..count {
                assert_eq!(
                    solution.value(i),
                    oracle[i as usize],
                    "seed={seed} id={i} rows={rows:?}"
                );
            }
        }
    }

    #[test]
    fn alternating_dependencies_and_one_wide_join_finish_without_whole_graph_rescans() {
        const LAST: u32 = 16_384;
        let mut rows: Rows = (2..=LAST)
            .step_by(2)
            .chain((1..=LAST).step_by(2))
            .map(|id| (id, vec![id - 1, 0, id]))
            .collect();
        rows.push((LAST + 1, (0..=LAST).collect()));
        rows.push((LAST + 2, vec![LAST, LAST + 3]));
        let solution = solve(LAST as usize + 4, &rows);
        for id in 0..=LAST + 1 {
            assert_eq!(solution.value(id), 0);
        }
        assert_eq!(solution.value(LAST + 2), LAST + 2);
        assert_eq!(solution.unseeded(), None);
    }

    #[test]
    fn reject_missing_external_definitions_without_inventing_a_representative() {
        let orphan = solve(3, &vec![(1, vec![2]), (2, vec![1, 2])]);
        assert!(orphan.unseeded().is_some());
        assert_ne!(orphan.value(1), 0);
        assert_eq!(orphan.value(1), orphan.value(2));
        let empty = solve(2, &vec![(1, vec![])]);
        assert_eq!(empty.unseeded(), Some(1));
        assert_eq!(solve(3, &vec![]).value(2), 2);
    }
}
