//! Injective local renaming during a single unification attempt.
//! A pattern ID may name one site local and no two pattern IDs can
//! name the same local. Most attempts reject after zero to two pairs.
//! Keep those here and index any additional pairs in both directions.

use crate::RcLocal;
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Default, Clone)]
pub(super) struct LocalPairs {
    inline: [Option<(u64, RcLocal)>; 2],
    extra: Option<Box<Extra>>,
}

#[derive(Default, Clone)]
struct Extra {
    forward: FxHashMap<u64, RcLocal>,
    occupied: FxHashSet<u64>,
}

impl LocalPairs {
    pub fn bind(&mut self, pattern: &RcLocal, site: &RcLocal) -> Result<(), ()> {
        let key = pattern.stable_id();
        for slot in &mut self.inline {
            match slot {
                Some((id, bound)) if *id == key => return (bound == site).then_some(()).ok_or(()),
                Some((_, bound)) if bound == site => return Err(()),
                Some(_) => continue,
                None => {
                    *slot = Some((key, site.clone()));
                    return Ok(());
                }
            }
        }
        let extra = self.extra.get_or_insert_with(Default::default);
        if let Some(bound) = extra.forward.get(&key) {
            return (bound == site).then_some(()).ok_or(());
        }
        if !extra.occupied.insert(site.stable_id()) {
            return Err(());
        }
        extra.forward.insert(key, site.clone());
        Ok(())
    }

    pub fn get(&self, pattern: &RcLocal) -> Option<&RcLocal> {
        let key = pattern.stable_id();
        self.inline
            .iter()
            .flatten()
            .find(|(id, _)| *id == key)
            .map(|(_, site)| site)
            .or_else(|| self.extra.as_ref()?.forward.get(&key))
    }

    pub fn values(&self) -> impl Iterator<Item = &RcLocal> {
        self.inline
            .iter()
            .flatten()
            .map(|(_, site)| site)
            .chain(self.extra.iter().flat_map(|extra| extra.forward.values()))
    }

    pub fn into_values(self) -> impl Iterator<Item = RcLocal> {
        self.inline
            .into_iter()
            .flatten()
            .map(|(_, site)| site)
            .chain(
                self.extra
                    .into_iter()
                    .flat_map(|extra| extra.forward.into_values()),
            )
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.inline[0].is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_pairs_agree_with_bidirectional_maps_across_forks_and_rejections() {
        let locals: Vec<_> = (0..20).map(|_| RcLocal::default()).collect();
        let mut pairs = LocalPairs::default();
        let mut forward = FxHashMap::default();
        let mut reverse = FxHashMap::default();
        for i in 0..10 {
            let (p, s) = (&locals[i], &locals[i + 10]);
            pairs.bind(p, s).unwrap();
            forward.insert(p.clone(), s.clone());
            reverse.insert(s.clone(), p.clone());
            assert_eq!(pairs.extra.is_some(), i >= 2);
            for a in &locals[..10] {
                for b in &locals[10..] {
                    let mut branch = pairs.clone();
                    let allowed = forward.get(a).is_none_or(|v| v == b)
                        && reverse.get(b).is_none_or(|v| v == a);
                    assert_eq!(branch.bind(a, b).is_ok(), allowed);
                    assert_eq!(
                        branch.get(a),
                        if allowed { Some(b) } else { forward.get(a) }
                    );
                    assert_eq!(pairs.get(a), forward.get(a));
                    assert_eq!(
                        branch.values().count(),
                        forward.len() + usize::from(allowed && !forward.contains_key(a))
                    );
                }
            }
        }
        assert_eq!(
            pairs.into_values().collect::<FxHashSet<_>>(),
            reverse.into_keys().collect()
        );
    }
}
