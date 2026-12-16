//! Per-block line evidence for helper windows. A plain scalar statement
//! answers most queries by itself. Only uncertain heads need the lines
//! of their nested arms and the remaining suffix. No target-by-statement
//! matrix is allocated. A splice drops this index before the next query.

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
    start: usize,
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
    fn suffix(&self, nodes: &[Statement], index: usize) -> &Suffix {
        let suffix = self.block.get_or_init(|| Suffix {
            start: index,
            rows: nodes[index..].iter().map(Row::of).collect(),
            nested: OnceCell::new(),
        });
        debug_assert!(index >= suffix.start);
        debug_assert_eq!(suffix.start + suffix.rows.len(), nodes.len());
        suffix
    }

    pub fn reach(&self, nodes: &[Statement], index: usize, lines: SourceLines) -> usize {
        if !lines.known() {
            return nodes.len();
        }
        let suffix = self.suffix(nodes, index);
        suffix.rows[index - suffix.start..]
            .iter()
            .position(|r| r.head.known() && !r.head.overlaps(lines))
            .map_or(nodes.len(), |offset| index + offset)
    }

    pub fn rules_out(&self, nodes: &[Statement], index: usize, lines: SourceLines) -> bool {
        if !lines.known() {
            return false;
        }
        let suffix = self.suffix(nodes, index);
        let at = index - suffix.start;
        let row = &suffix.rows[at];
        let different = row.head.known() && !row.head.overlaps(lines);
        let rejected = if row.own.known() && different {
            true
        } else if row.own.overlaps(lines) || !row.compound && !row.own.known() {
            false
        } else {
            let coverage = suffix
                .nested
                .get_or_init(|| Descendants::of(&suffix.rows, &nodes[suffix.start..]));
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
