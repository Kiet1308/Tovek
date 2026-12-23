//! A nested lexical block sees exactly the declarations made before it.
//! It can borrow the parent's ordered candidates until its first relevant
//! declaration. A nested function gets new roles and starts from the
//! visible ids, never from its parent's priorities.

use super::{BodyTargets, Role};
use std::{borrow::Cow, ops::Range};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Order {
    /// The leading stable subsequence with the body's priority bit set.
    preferred: usize,
    pub tried: Vec<usize>,
    pub rivals: Vec<usize>,
}

impl Order {
    pub fn initial(body: &BodyTargets, visible: &[usize]) -> Self {
        let mut order = Self::default();
        order.extend(body, visible.iter().copied());
        order
    }

    pub fn declare(current: &mut Cow<'_, Self>, body: &BodyTargets, added: Range<usize>) {
        if body.roles[added.clone()]
            .iter()
            .all(|&role| role == Role::Out)
        {
            return;
        }
        current.to_mut().extend(body, added);
    }

    fn extend(&mut self, body: &BodyTargets, added: impl Iterator<Item = usize> + Clone) {
        if let Some(keys) = &body.keys {
            let before = self.tried.len();
            self.tried.extend(
                added
                    .clone()
                    .filter(|&i| body.roles[i] == Role::Tried && keys[i]),
            );
            let count = self.tried.len() - before;
            if count != 0 {
                self.tried[self.preferred..].rotate_right(count);
                self.preferred += count;
            }
        }
        for i in added {
            match body.roles[i] {
                Role::Tried if body.keys.as_ref().is_none_or(|keys| !keys[i]) => self.tried.push(i),
                Role::Rival => self.rivals.push(i),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_extensions_match_a_full_stable_partition_without_changing_siblings() {
        for seed in 0..96u32 {
            let mut value = seed;
            let mut random = |n: u32| {
                value = value.wrapping_mul(1664525).wrapping_add(1013904223);
                ((value >> 12) % n) as usize
            };
            let roles = (0..128)
                .map(|_| [Role::Out, Role::Tried, Role::Rival][random(3)])
                .collect();
            let keys = (seed % 3 != 0).then(|| (0..128).map(|_| random(2) == 0).collect());
            let body = BodyTargets {
                roles,
                keys,
                any_tried: true,
                continuations: false,
            };
            let mut active = (0..random(10)).map(|_| random(20)).collect::<Vec<_>>();
            let parent = Order::initial(&body, &active);
            let check = |order: &Order, ids: &[usize]| {
                let (tried, rivals) = body.prioritize(ids);
                assert_eq!(order.tried, tried);
                assert_eq!(order.rivals, rivals);
            };
            check(&parent, &active);
            let sibling = active.clone();
            let mut child = Cow::Borrowed(&parent);
            let mut at = 20;
            while at < 128 {
                let end = (at + 1 + random(7)).min(128);
                Order::declare(&mut child, &body, at..end);
                active.extend(at..end);
                check(&child, &active);
                check(&parent, &sibling);
                at = end;
            }
        }
    }
}
