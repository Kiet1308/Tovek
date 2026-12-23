//! Demand-filled live block sets. Construction and post-SSA structuring
//! use different transfer equations, but share the same storage and lookup.
//! A function with at most 64 blocks never allocates per-local vectors.

use std::cell::OnceCell;

#[derive(Debug, Default)]
pub struct Blocks {
    bits: u64,
    high: Vec<u32>,
}

impl Blocks {
    #[inline]
    pub fn insert(&mut self, block: u32) {
        if block < 64 {
            self.bits |= 1u64 << block;
        } else {
            self.high.push(block);
        }
    }

    fn contains(&self, block: u32) -> bool {
        if block < 64 {
            self.bits & (1u64 << block) != 0
        } else {
            self.high.binary_search(&block).is_ok()
        }
    }
}

type Sparse = Box<(Blocks, Blocks)>;

#[derive(Debug, Default)]
pub struct Rows {
    small: Vec<OnceCell<(u64, u64)>>,
    large: Vec<OnceCell<Sparse>>,
}

impl Rows {
    pub fn new(locals: usize, slots: usize) -> Self {
        if slots <= 64 {
            Self {
                small: (0..locals).map(|_| OnceCell::new()).collect(),
                large: Vec::new(),
            }
        } else {
            Self {
                small: Vec::new(),
                large: (0..locals).map(|_| OnceCell::new()).collect(),
            }
        }
    }

    /// The builder supplies the incoming set followed by the outgoing set.
    /// Each row is computed only once, on whichever query arrives first.
    #[inline]
    pub fn contains(
        &self,
        local: u32,
        block: u32,
        out: bool,
        build: impl FnOnce() -> (Blocks, Blocks),
    ) -> bool {
        if self.large.is_empty() {
            let &(entry, exit) = self.small[local as usize].get_or_init(|| {
                let (entry, exit) = build();
                debug_assert!(entry.high.is_empty() && exit.high.is_empty());
                (entry.bits, exit.bits)
            });
            block < 64 && (if out { exit } else { entry }) & (1u64 << block) != 0
        } else {
            let row = self.large[local as usize].get_or_init(|| {
                let (mut entry, mut exit) = build();
                entry.high.sort_unstable();
                exit.high.sort_unstable();
                Box::new((entry, exit))
            });
            if out {
                row.1.contains(block)
            } else {
                row.0.contains(block)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions_share_a_walk_at_the_word_boundary() {
        for n in [1, 63, 64, 65, 129, 999] {
            let rows = Rows::new(1, n);
            assert!(rows.contains(0, 0, false, || {
                let (mut entry, mut exit) = (Blocks::default(), Blocks::default());
                for i in (0..n as u32).rev() {
                    if i % 3 == 0 {
                        entry.insert(i);
                    }
                    if i % 5 == 0 {
                        exit.insert(i);
                    }
                }
                (entry, exit)
            }));
            for i in 0..n as u32 {
                assert_eq!(rows.contains(0, i, false, || panic!("rebuilt")), i % 3 == 0);
                assert_eq!(rows.contains(0, i, true, || panic!("rebuilt")), i % 5 == 0);
            }
        }
    }
}
