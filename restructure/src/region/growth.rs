//! A marker is cheap to store but can stand for a large source block.
//! Charge each duplicated block before copying or deferring its statements.
//! Speculation consumes work too: rolling back a path does not refund fuel.

use ast::{Block, Literal, RValue, Statement, Traverse};
use rustc_hash::FxHashMap;

const MIN_COPIED_NODES: u64 = 8_192;
const MAX_COPIED_NODES: u64 = 262_144;
const MAX_COPIED_BYTES: u64 = 8 << 20;
const MAX_PATH_DEPTH: u16 = 512;

#[derive(Clone, Copy)]
struct Cost {
    nodes: u64,
    bytes: u64,
}

impl Cost {
    fn measure(block: &Block) -> Option<Self> {
        // Closure bodies belong to another function and are not cloned
        // when a closure reference is copied. Never read a sibling worker.
        let shape = ast::telemetry::count_nodes(block, false);
        if shape.incomplete {
            return None;
        }
        let mut bytes = 0u64;
        block.any_statement(&mut |statement| {
            bytes = bytes.saturating_add(match statement {
                Statement::Comment(comment) => comment.text.len() as u64,
                Statement::MethodCall(call) => call.method.len() as u64,
                _ => 0,
            });
            statement.traverse_rvalues_ref(&mut |value| {
                let len = match value {
                    RValue::Literal(Literal::String(s)) => s.len(),
                    RValue::Global(name) => name.0.len(),
                    RValue::MethodCall(call) | RValue::Select(ast::Select::MethodCall(call)) => {
                        call.method.len()
                    }
                    _ => 0,
                };
                bytes = bytes.saturating_add(len as u64);
            });
            bytes > MAX_COPIED_BYTES
        });
        Some(Self {
            nodes: (shape.statements + shape.values).max(1),
            bytes,
        })
    }

    fn reserve(&mut self, unit: Cost, copies: u64) -> Option<()> {
        let nodes = self.nodes.checked_sub(unit.nodes.checked_mul(copies)?)?;
        let bytes = self.bytes.checked_sub(unit.bytes.checked_mul(copies)?)?;
        self.nodes = nodes;
        self.bytes = bytes;
        Some(())
    }
}

pub(super) struct Growth {
    small: u64,
    high: Vec<u64>,
    costs: FxHashMap<usize, Cost>,
    remaining: Cost,
    depth: u16,
    exhausted: bool,
}

impl Growth {
    pub fn new(nodes: usize) -> Self {
        Self {
            small: 0,
            high: Vec::new(),
            costs: FxHashMap::default(),
            remaining: Cost {
                nodes: (nodes as u64)
                    .saturating_mul(32)
                    .clamp(MIN_COPIED_NODES, MAX_COPIED_NODES),
                bytes: MAX_COPIED_BYTES,
            },
            depth: 0,
            exhausted: false,
        }
    }

    #[inline]
    pub fn enter(&mut self) -> bool {
        if self.exhausted || self.depth >= MAX_PATH_DEPTH {
            self.exhausted = true;
            return false;
        }
        self.depth += 1;
        true
    }

    #[inline]
    pub fn leave(&mut self) {
        self.depth -= 1;
    }

    pub fn exhausted(&self) -> bool {
        self.exhausted
    }

    /// Most functions have no duplicate blocks. They neither allocate a
    /// cost table nor walk any statements here.
    #[inline]
    pub fn visit(&mut self, node: usize, block: &Block) -> bool {
        if self.exhausted {
            return false;
        }
        let bit = 1u64 << (node % 64);
        let word = if node < 64 {
            &mut self.small
        } else {
            let n = node / 64;
            if self.high.len() < n {
                self.high.resize(n, 0);
            }
            &mut self.high[n - 1]
        };
        if *word & bit == 0 {
            *word |= bit;
            return true;
        }
        self.exhausted = self.charge(node, block).is_none();
        !self.exhausted
    }

    #[inline(never)]
    fn charge(&mut self, node: usize, block: &Block) -> Option<()> {
        let cost = match self.costs.entry(node) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                *entry.insert(Cost::measure(block)?)
            }
        };
        self.remaining.reserve(cost, 1)
    }

    /// Recount deferred occurrences in the committed tree before the first
    /// move out of the CFG. A failed reservation cannot leave partial output.
    pub fn permits_deferred<'a>(
        mut self,
        uses: &[usize],
        mut source: impl FnMut(usize) -> Option<&'a Block>,
    ) -> bool {
        for (node, &n) in uses.iter().enumerate() {
            if n <= 1 {
                continue;
            }
            let Some(cost) = source(node).and_then(Cost::measure) else {
                return false;
            };
            if self.remaining.reserve(cost, (n - 1) as u64).is_none() {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_ownership_is_free_and_failed_copies_are_atomic() {
        let block = Block(vec![
            ast::Return::new(vec![Literal::String(vec![7; 512]).into()]).into(),
        ]);
        let mut limit = Growth::new(2);
        limit.remaining.bytes = 512;
        for id in [0, 63, 64, 127, 128, 1027] {
            assert!(limit.visit(id, &block));
        }
        assert!(limit.costs.is_empty());
        assert!(limit.visit(64, &block));
        let left = limit.remaining.nodes;
        assert!(!limit.visit(128, &block));
        assert_eq!(limit.remaining.nodes, left);
        assert!(limit.exhausted());
        assert!(!limit.enter());
    }

    #[test]
    fn deferred_repetitions_are_charged_before_the_first_take() {
        let block = Block(vec![ast::Return::new(vec![Literal::Nil.into()]).into()]);
        assert!(Growth::new(1).permits_deferred(&[0, 1], |_| panic!("no copies")));
        assert!(Growth::new(1).permits_deferred(&[3], |_| Some(&block)));
        assert!(!Growth::new(1).permits_deferred(&[usize::MAX], |_| Some(&block)));
        assert!(!Growth::new(1).permits_deferred(&[2], |_| None));
    }

    #[test]
    fn path_depth_counts_containment_not_sequential_visits() {
        let mut growth = Growth::new(1);
        for _ in 0..2000 {
            assert!(growth.enter());
            growth.leave();
        }
        for _ in 0..MAX_PATH_DEPTH {
            assert!(growth.enter());
        }
        assert!(!growth.enter());
        assert!(growth.exhausted());
    }
}
