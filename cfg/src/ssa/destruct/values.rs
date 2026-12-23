//! Value equality during SSA destruction.
//!
//! Each participating local appears in exactly one circular list. Its
//! representative is stored in `Info::value`, so a liveness query compares
//! two numbers. Joining rewrites only the smaller list: each rewritten
//! local at least doubles its class size. No hashing or local clones are
//! needed, even for the first pair in a class.

use super::{ALONE, Id, Locals};

#[derive(Default, Clone, Copy)]
struct Link {
    next: Id,
    // Valid only at a representative.
    len: u32,
}

#[derive(Default)]
pub(super) struct Values {
    links: Vec<Link>,
}

impl Values {
    fn representative(&mut self, locals: &mut Locals, local: Id) -> Id {
        let value = &mut locals[local].value;
        if *value >= ALONE {
            self.links[local as usize] = Link {
                next: local,
                len: 1,
            };
            *value = local;
        }
        *value
    }

    /// Both sides of a copy hold one value unless a captured cell can
    /// change underneath it. Such copies say nothing about later reads.
    pub(super) fn record(&mut self, locals: &mut Locals, left: Id, right: Id) {
        if locals[left].unstable || locals[right].unstable {
            return;
        }
        if self.links.len() <= left.max(right) as usize {
            self.links.resize(locals.infos.len(), Link::default());
        }

        let mut large = self.representative(locals, right);
        let mut small = self.representative(locals, left);
        if large == small {
            return;
        }
        if self.links[small as usize].len > self.links[large as usize].len {
            std::mem::swap(&mut large, &mut small);
        }
        let donor = self.links[small as usize];
        let mut member = small;
        for _ in 0..donor.len {
            locals[member].value = large;
            member = self.links[member as usize].next;
        }
        debug_assert_eq!(member, small);
        self.links[small as usize].next = self.links[large as usize].next;
        self.links[large as usize].next = donor.next;
        self.links[large as usize].len += donor.len;
    }

    /// A cursor can survive a mutable interference check. Value classes
    /// stay frozen during coalescing, only *storage* classes may change.
    pub(super) fn members(&self, representative: Id) -> Members {
        let remaining = if representative >= ALONE {
            0
        } else {
            self.links[representative as usize].len
        };
        Members {
            current: representative,
            remaining,
        }
    }
}

pub(super) struct Members {
    current: Id,
    remaining: u32,
}

impl Members {
    pub(super) fn next(&mut self, values: &Values) -> Option<Id> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let current = self.current;
        self.current = values.links[current as usize].next;
        Some(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ast::RcLocal;

    #[test]
    fn membership_matches_relabeling_with_late_locals_self_copies_and_unstable_cells() {
        for seed in 0..96u32 {
            let mut state = seed;
            let mut random = |n| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 12) % n
            };
            let mut values = Values::default();
            let mut locals = Locals::default();
            let mut oracle = Vec::<Option<Id>>::new();
            for step in 0..160 {
                if step < 3 || random(4) == 0 {
                    let local = locals.number(&RcLocal::default());
                    locals[local].unstable = random(7) == 0;
                    if random(2) == 0 {
                        locals[local].value = ALONE;
                    }
                    oracle.push(None);
                }
                let [a, b] = std::array::from_fn(|_| random(oracle.len() as u32));
                values.record(&mut locals, a, b);
                if !locals[a].unstable && !locals[b].unstable {
                    let previous = oracle[a as usize].unwrap_or(a);
                    let value = oracle[b as usize].unwrap_or(b);
                    for key in &mut oracle {
                        if *key == Some(previous) {
                            *key = Some(value);
                        }
                    }
                    oracle[a as usize] = Some(value);
                    oracle[b as usize] = Some(value);
                }
                for i in [a, b] {
                    let key = oracle[i as usize];
                    let expected = (0..oracle.len() as Id)
                        .filter(|&j| key.is_some() && oracle[j as usize] == key)
                        .collect::<Vec<_>>();
                    let value = locals[i].value;
                    let mut members = values.members(value);
                    let mut actual =
                        std::iter::from_fn(|| members.next(&values)).collect::<Vec<_>>();
                    actual.sort_unstable();
                    assert_eq!(actual, expected, "seed {seed}, step {step}");
                    assert!(actual.iter().all(|&local| locals[local].value == value));
                }
            }
        }
    }
}
