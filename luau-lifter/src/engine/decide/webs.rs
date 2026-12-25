//! Values that are one variable: a union-find over all values of a function.

use crate::engine::ssa::ValueId;

#[derive(Default)]
pub(super) struct Webs {
    /// The one it belongs to; itself for the first value of each. Empty until
    /// two are joined, which most functions have none of.
    parent: Vec<u32>,
    values: u32,
}

impl Webs {
    pub fn reset(&mut self, values: usize) {
        self.values = values as u32;
        self.parent.clear();
    }

    pub fn root(&mut self, value: ValueId) -> ValueId {
        if self.parent.is_empty() {
            return value;
        }
        let mut at = value.0;
        while self.parent[at as usize] != at {
            let up = self.parent[self.parent[at as usize] as usize];
            self.parent[at as usize] = up;
            at = up;
        }
        ValueId(at)
    }

    pub fn join(&mut self, a: ValueId, b: ValueId) {
        if self.parent.is_empty() {
            self.parent.extend(0..self.values);
        }
        let (a, b) = (self.root(a), self.root(b));
        self.parent[a.max(b).index()] = a.min(b).0;
    }

    /// Whether two values are known to be one variable.
    pub fn one(&self, a: ValueId, b: ValueId) -> bool {
        let root = |value: ValueId| {
            let mut at = value.0;
            while self.parent[at as usize] != at {
                at = self.parent[at as usize];
            }
            at
        };
        a == b || self.any() && root(a) == root(b)
    }

    /// Whether a variable had a value before this one.
    pub fn follows(&self, value: ValueId) -> bool {
        self.any() && self.parent[value.index()] != value.0
    }

    /// Whether some variable has several values.
    pub fn any(&self) -> bool {
        !self.parent.is_empty()
    }
}
