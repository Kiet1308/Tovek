//! Incoming locals for one function occurrence. IDs are unique and the
//! pair is sorted so equality ignores order and repeated slots. The
//! larger representation shares a snapshot across recursive traversal.
//! Revisiting an aliased closure can grow the union, never the snapshot.

use rustc_hash::FxHashSet;
use std::rc::Rc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum CaptureSet {
    #[default]
    Empty,
    One(u64),
    Pair([u64; 2]),
    Many(Rc<FxHashSet<u64>>),
}

impl CaptureSet {
    pub fn contains(&self, id: &u64) -> bool {
        match self {
            Self::Empty => false,
            Self::One(value) => value == id,
            Self::Pair(pair) => pair.contains(id),
            Self::Many(values) => values.contains(id),
        }
    }

    pub fn insert(&mut self, id: u64) {
        match self {
            Self::Empty => *self = Self::One(id),
            Self::One(value) if *value != id => {
                *self = Self::Pair([id.min(*value), id.max(*value)])
            }
            Self::Pair([a, b]) if id != *a && id != *b => {
                *self = Self::Many(Rc::new(FxHashSet::from_iter([*a, *b, id])));
            }
            Self::Many(values) => {
                Rc::make_mut(values).insert(id);
            }
            _ => {}
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &u64> {
        let (inline, extra): (&[u64], Option<&FxHashSet<u64>>) = match self {
            Self::Empty => (&[], None),
            Self::One(value) => (std::slice::from_ref(value), None),
            Self::Pair(pair) => (pair, None),
            Self::Many(values) => (&[], Some(values)),
        };
        inline.iter().chain(extra.into_iter().flatten())
    }
}

impl FromIterator<u64> for CaptureSet {
    fn from_iter<I: IntoIterator<Item = u64>>(iter: I) -> Self {
        let mut result = Self::default();
        for value in iter {
            result.insert(value);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occurrence_equality_and_union_agree_with_sets_for_repeated_reordered_and_shared_slots() {
        for mut index in 0..4usize.pow(6) {
            let mut actual = CaptureSet::default();
            let mut expected = FxHashSet::default();
            for _ in 0..6 {
                let value = [0, 1, u64::MAX, 33][index % 4];
                index /= 4;
                let before = actual.clone();
                let known = expected.clone();
                actual.insert(value);
                expected.insert(value);
                assert_eq!(actual.iter().copied().collect::<FxHashSet<_>>(), expected);
                assert_eq!(before.iter().copied().collect::<FxHashSet<_>>(), known);
                assert_eq!(actual, expected.iter().copied().collect());
                assert!(actual.contains(&value));
                assert_eq!(matches!(actual, CaptureSet::Many(_)), expected.len() > 2);
            }
        }
    }
}
