//! Values that are one variable: a union-find over all values of a function.

use crate::engine::ssa::ValueId;

#[derive(Default)]
pub(super) struct Webs {
    /// The one it belongs to; itself for the first value of each.
    parent: Vec<u32>,
}

impl Webs {
    pub fn reset(&mut self, values: usize) {
        self.parent.clear();
        self.parent.extend(0..values as u32);
    }

    pub fn root(&mut self, value: ValueId) -> ValueId {
        let mut at = value.0;
        while self.parent[at as usize] != at {
            let up = self.parent[self.parent[at as usize] as usize];
            self.parent[at as usize] = up;
            at = up;
        }
        ValueId(at)
    }

    pub fn join(&mut self, a: ValueId, b: ValueId) {
        let (a, b) = (self.root(a), self.root(b));
        self.parent[a.max(b).index()] = a.min(b).0;
    }

    pub fn same(&mut self, a: ValueId, b: ValueId) -> bool {
        self.root(a) == self.root(b)
    }
}
