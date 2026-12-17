//! By-reference captures open disjoint intervals in statement order. Reopening
//! a live slot unions its labels, so only a CLOSE can end one interval and
//! make a later capture start another. Most slots have at most one interval.

use smallvec::SmallVec;
use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Intervals<T>(SmallVec<[(Range<usize>, T); 1]>);

impl<T> Default for Intervals<T> {
    fn default() -> Self {
        Self(SmallVec::new())
    }
}

impl<T> Intervals<T> {
    pub(super) fn open(&mut self, start: usize, end: usize, label: T) {
        debug_assert!(start < end);
        debug_assert!(self.0.last().is_none_or(|(range, _)| range.end < start));
        self.0.push((start..end, label));
    }

    pub(super) fn close(&mut self, index: usize) {
        let Some((range, _)) = self.0.last_mut() else {
            return;
        };
        if index <= range.start {
            // CLOSE at entry kills even the phis at statement zero.
            debug_assert_eq!(index, range.start);
            self.0.pop();
        } else if index < range.end {
            range.end = index;
        }
    }

    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        let (range, value) = match self.0.as_slice() {
            [] => return None,
            [only] => only,
            many => many.get(many.partition_point(|(r, _)| r.end <= index))?,
        };
        range.contains(&index).then_some(value)
    }

    pub(super) fn first(&self) -> Option<(usize, &T)> {
        self.0.first().map(|(range, value)| (range.start, value))
    }

    pub(super) fn resolve<U>(self, mut lookup: impl FnMut(T) -> U) -> Intervals<U> {
        Intervals(
            self.0
                .into_iter()
                .map(|(range, label)| (range, lookup(label)))
                .collect(),
        )
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = &(Range<usize>, T)> {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::Intervals;

    #[test]
    fn every_capture_and_close_order_matches_statement_states() {
        // A slot can arrive open. A close kills it at the close statement
        // itself. A repeated capture keeps the original open position.
        for len in 0..=8_usize {
            let end = len.max(1);
            for incoming in [false, true] {
                for mut code in 0..3_usize.pow(len as u32) {
                    let mut ranges = Intervals::default();
                    let mut current = incoming.then_some(0);
                    if let Some(label) = current {
                        ranges.open(0, end, label);
                    }
                    let mut expected = [current; 8];
                    for (i, slot) in expected.iter_mut().take(len).enumerate() {
                        match code % 3 {
                            1 if current.is_none() => {
                                current = Some(i + 1);
                                ranges.open(i, end, i + 1);
                            }
                            2 => {
                                current = None;
                                ranges.close(i);
                            }
                            _ => {}
                        }
                        *slot = current;
                        code /= 3;
                    }
                    let resolved = ranges.resolve(|label| label % 2);
                    for (i, &value) in expected.iter().take(end).enumerate() {
                        assert_eq!(resolved.get(i).copied(), value.map(|v| v % 2));
                    }
                    assert!(resolved.get(end).is_none());
                    let first = expected[..end].iter().position(Option::is_some);
                    assert_eq!(resolved.first().map(|(start, _)| start), first);
                    if resolved.iter().count() <= 1 {
                        assert!(!resolved.0.spilled());
                    }
                }
            }
        }
    }
}
