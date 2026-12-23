//! Values that are one variable: a union-find over all values of a function.

use crate::engine::ssa::ValueId;

#[derive(Default)]
pub(super) struct Webs {
    /// The one it belongs to; itself for the first value of each.
    parent: Vec<u32>,
    joined: bool,
}

impl Webs {
    pub fn reset(&mut self, values: usize) {
        self.joined = false;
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
        self.joined = true;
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
        a == b || self.joined && root(a) == root(b)
    }

    /// Whether some variable has several values.
    pub fn any(&self) -> bool {
        self.joined
    }
}
