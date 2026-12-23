//! Per-block line evidence for helper windows. A plain scalar statement
//! answers most queries by itself. Only uncertain heads need the lines
//! of their nested arms and the remaining suffix. No target-by-statement
//! matrix is allocated. After a forward replacement the unchanged suffix
//! keeps the same distances from the end of the block.

use super::{Statement, Traverse, nested_blocks, statement_lines};
use crate::source_lines::{self, SourceLines};
use std::cell::{OnceCell, RefCell};

#[derive(Default)]
pub(super) struct LineFilter {
    // Discovery and scanning are monotone until a splice. Nothing preceding
    // the current index can contribute to a future candidate.
    block: OnceCell<Suffix>,
}

struct Suffix {
    rows: Vec<Row>,
    nested: OnceCell<Descendants>,
}

struct Row {
    own: SourceLines,
    head: SourceLines,
    compound: bool,
}

impl Row {
    fn of(node: &Statement) -> Self {
        let own = statement_lines(node);
        let compound = source_lines::compound(node);
        let head = match node {
            // The jump has the helper's line, its operand can be the caller's.
            Statement::If(branch)
                if branch.node_origin.1.known() && !source_lines::rebuilt(&branch.condition) =>
            {
                source_lines::condition(branch)
            }
            Statement::Call(call) if call.is_inferred() => SourceLines::default(),
            Statement::Assign(assign) if matches!(assign.right[..], [super::RValue::Table(_)]) => {
                SourceLines::default()
            }
            _ if !compound && node.visit_rvalues(&mut |v| !source_lines::rebuilt(v)) => own,
            _ => SourceLines::default(),
        };
        Self {
            own,
            head,
            compound,
        }
    }
}

struct Descendants {
    hulls: Vec<SourceLines>,
    ends: Vec<usize>,
    // Only helpers for which the ordinary head was insufficient.
    last: RefCell<super::FxHashMap<(u32, u32), usize>>,
}

impl Descendants {
    fn of(rows: &[Row], nodes: &[Statement]) -> Self {
        fn children(node: &Statement, hulls: &mut Vec<SourceLines>) {
            for block in nested_blocks(node) {
                for child in &block.lock().0 {
                    let lines = statement_lines(child);
                    if lines.known() {
                        hulls.push(lines)
                    }
                    children(child, hulls);
                }
            }
        }
        let mut hulls = Vec::new();
        let mut ends = Vec::with_capacity(rows.len() + 1);
        ends.push(0);
        for (row, node) in rows.iter().zip(nodes) {
            if row.own.known() {
                hulls.push(row.own)
            }
            if row.compound {
                children(node, &mut hulls)
            }
            ends.push(hulls.len());
        }
        Self {
            hulls,
            ends,
            last: Default::default(),
        }
    }

    fn last(&self, lines: SourceLines) -> usize {
        let key = (lines.first().unwrap(), lines.last().unwrap());
        *self.last.borrow_mut().entry(key).or_insert_with(|| {
            self.hulls
                .iter()
                .rposition(|range| range.overlaps(lines))
                .map_or(0, |at| self.ends.partition_point(|&end| end <= at))
        })
    }
}

impl LineFilter {
    /// A direct replacement consumes a prefix ending just before `first`.
    /// A retry can move statements outside that prefix. A rescan can
    /// revisit the new call. Neither may use the previous index.
    pub fn spliced(&mut self, first: usize, next: usize, direct: bool) {
        if !direct || next < first {
            self.block.take();
        }
    }

    fn suffix(&self, nodes: &[Statement], index: usize) -> (&Suffix, usize) {
        let suffix = self.block.get_or_init(|| Suffix {
            rows: nodes[index..].iter().map(Row::of).collect(),
            nested: OnceCell::new(),
        });
        (suffix, suffix.rows.len() - (nodes.len() - index))
    }

    pub fn reach(&self, nodes: &[Statement], index: usize, lines: SourceLines) -> usize {
        if !lines.known() {
            return nodes.len();
        }
        let (suffix, at) = self.suffix(nodes, index);
        let end = suffix.rows[at..]
            .iter()
            .position(|r| r.head.known() && !r.head.overlaps(lines))
            .map_or(nodes.len(), |offset| index + offset);
        #[cfg(debug_assertions)]
        if nodes.len() <= 128 {
            debug_assert_eq!(
                end,
                (index..nodes.len())
                    .find(|&i| {
                        let head = Row::of(&nodes[i]).head;
                        head.known() && !head.overlaps(lines)
                    })
                    .unwrap_or(nodes.len())
            );
        }
        end
    }

    pub fn rules_out(&self, nodes: &[Statement], index: usize, lines: SourceLines) -> bool {
        if !lines.known() {
            return false;
        }
        let (suffix, at) = self.suffix(nodes, index);
        let row = &suffix.rows[at];
        let different = row.head.known() && !row.head.overlaps(lines);
        let rejected = if row.own.known() && different {
            true
        } else if row.own.overlaps(lines) || !row.compound && !row.own.known() {
            false
        } else {
            let coverage = suffix
                .nested
                .get_or_init(|| Descendants::of(&suffix.rows[at..], &nodes[index..]));
            // Descendants may have been indexed later than the heads.
            // A stale last occurrence in an already consumed prefix is
            // necessarily before this query, just like no occurrence.
            let at = coverage.ends.len() - 1 - (nodes.len() - index);
            coverage.ends[at] != coverage.ends[at + 1] && (different || at >= coverage.last(lines))
        };
        // Independently walk the whole suffix without either index. Keep
        // this oracle bounded for pathological debug fixtures.
        #[cfg(debug_assertions)]
        if nodes.len() <= 128 {
            let known = has_lines(&nodes[index]);
            debug_assert_eq!(
                rejected,
                known && (different || super::written_elsewhere(&nodes[index..], lines))
            );
        }
        rejected
    }
}

#[cfg(debug_assertions)]
fn has_lines(node: &Statement) -> bool {
    statement_lines(node).known()
        || nested_blocks(node).any(|child| child.lock().0.iter().any(has_lines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, Block, If, Literal, RValue, Return, Table};

    fn result(line: u32) -> Statement {
        let mut node = Statement::Return(Return::default());
        source_lines::seed_statement(&mut node, SourceLines::at(line));
        node
    }

    #[test]
    fn rebased_heads_and_lazy_descendants_match_fresh_indices_after_edits() {
        let branch = |line| {
            Statement::If(If::new(
                Literal::Boolean(true).into(),
                Block(vec![result(line)]),
                Block::default(),
            ))
        };
        for early in [false, true] {
            let mut nodes = vec![
                result(5),
                branch(4),
                branch(8),
                result(3),
                branch(6),
                result(12),
                result(0),
                branch(3),
            ];
            let mut filter = LineFilter::default();
            assert_eq!(filter.reach(&nodes, 0, SourceLines::at(4)), 0);
            if early {
                assert!(!filter.rules_out(&nodes, 1, SourceLines::at(4)));
            }
            let pointer = filter.block.get().unwrap().rows.as_ptr();
            for (from, remove, add) in [(0, 2, 1), (1, 1, 3), (3, 2, 1)] {
                let first = from + add;
                nodes.splice(from..from + remove, (0..add).map(|_| result(40)));
                filter.spliced(first, first, true);
                assert_eq!(filter.block.get().unwrap().rows.as_ptr(), pointer);
                let fresh = LineFilter::default();
                for line in 0..=14 {
                    let lines = SourceLines::at(line);
                    assert_eq!(
                        filter.rules_out(&nodes, first, lines),
                        fresh.rules_out(&nodes, first, lines)
                    );
                    assert_eq!(
                        filter.reach(&nodes, first, lines),
                        fresh.reach(&nodes, first, lines)
                    );
                }
            }
            filter.spliced(3, 2, true);
            assert!(filter.block.get().is_none());
            filter.reach(&nodes, 0, SourceLines::at(1));
            filter.spliced(1, 1, false);
            assert!(filter.block.get().is_none());
        }
    }

    #[test]
    fn missing_heads_and_nested_arms_match_the_full_window_scan() {
        let mut table =
            Statement::Assign(Assign::new(vec![], vec![RValue::Table(Table::default())]));
        source_lines::seed_statement(&mut table, SourceLines::at(9));
        let branch = Statement::If(If::new(
            RValue::Literal(Literal::Boolean(false)),
            Block(vec![result(12)]),
            Block(vec![result(14)]),
        ));
        let nodes = [result(7), table, result(0), branch, result(18), result(0)];
        for start in 0..nodes.len() {
            let filter = LineFilter::default();
            for i in start..nodes.len() {
                for first in 0..=19 {
                    for last in first..=19 {
                        let lines = SourceLines::of([first, last]);
                        let head = |j| match j {
                            0 => 7,
                            4 => 18,
                            _ => 0,
                        };
                        let end = (i..nodes.len())
                            .find(|&j| {
                                lines.known()
                                    && head(j) != 0
                                    && !lines.overlaps(SourceLines::at(head(j)))
                            })
                            .unwrap_or(nodes.len());
                        assert_eq!(filter.reach(&nodes, i, lines), end);
                        let elsewhere = super::super::written_elsewhere(&nodes[i..], lines);
                        let known = !matches!(i, 2 | 5);
                        assert_eq!(
                            filter.rules_out(&nodes, i, lines),
                            known && (end == i || elsewhere),
                            "start {start}, index {i}, lines {first}..={last}"
                        );
                    }
                }
            }
        }
    }
}
