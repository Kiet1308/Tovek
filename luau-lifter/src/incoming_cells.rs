//! Read-only incoming SSA cells. A missing fact is unknown. The common
//! case uses the caller's existing membership set without another index.

use ast::RcLocal;
use rustc_hash::FxHashSet;
use std::borrow::Cow;

pub(super) fn readonly<'a>(
    upvalues: &[RcLocal],
    flags: &[bool],
    groups: &[(RcLocal, FxHashSet<RcLocal>)],
    incoming: &'a FxHashSet<u64>,
) -> Cow<'a, FxHashSet<u64>> {
    let flags = &flags[..flags.len().min(upvalues.len())];
    if groups.is_empty() || !flags.contains(&true) {
        return Cow::Owned(FxHashSet::default());
    }
    let aligned = groups.iter().map(|(root, _)| root).eq(upvalues.iter());
    if aligned && flags.len() == groups.len() && !flags.contains(&false) {
        return Cow::Borrowed(incoming);
    }
    // A partial or mixed mask can be read by position only when each
    // root occurs once. Creation order proves uniqueness without a set.
    if aligned && upvalues.windows(2).all(|pair| pair[0] < pair[1]) {
        let mut out = FxHashSet::default();
        for ((root, versions), &is_readonly) in groups.iter().zip(flags) {
            if is_readonly {
                out.insert(root.stable_id());
                out.extend(versions.iter().map(RcLocal::stable_id));
            }
        }
        return Cow::Owned(out);
    }
    // A different order, duplicate slot or partial group list still
    // resolves by identity, including the root itself.
    let roots = upvalues
        .iter()
        .zip(flags)
        .filter_map(|(local, &readonly)| readonly.then_some(local.stable_id()))
        .collect::<FxHashSet<_>>();
    Cow::Owned(
        groups
            .iter()
            .filter(|(root, _)| roots.contains(&root.stable_id()))
            .flat_map(|(root, versions)| std::iter::once(root).chain(versions))
            .map(RcLocal::stable_id)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_matches_root_lookup_including_missing_and_repeated_slots() {
        let roots: Vec<_> = (0..4).map(|i| RcLocal::with_id((i << 40) + 1)).collect();
        for order in [
            vec![0, 1, 2, 3],
            vec![2, 3, 0, 1],
            vec![1, 2],
            vec![],
            vec![1, 2, 1, 1],
        ] {
            let inputs: Vec<_> = order.iter().map(|&k| roots[k].clone()).collect();
            for unique in [true, false] {
                let positions = if unique {
                    vec![0, 1, 2, 3]
                } else {
                    order.clone()
                };
                let groups: Vec<_> = positions
                    .iter()
                    .enumerate()
                    .map(|(i, &k)| {
                        let versions = (0..i as u64)
                            .map(|j| RcLocal::with_id((i as u64 + 8) << 40 | j))
                            .collect();
                        (roots[k].clone(), versions)
                    })
                    .collect();
                let all: FxHashSet<_> = groups
                    .iter()
                    .flat_map(|(r, v)| std::iter::once(r).chain(v))
                    .map(RcLocal::stable_id)
                    .collect();
                for n in 0..=5 {
                    for mask in 0..(1 << n) {
                        let flags: Vec<_> = (0..n).map(|i| mask & (1 << i) != 0).collect();
                        let actual = readonly(&inputs, &flags, &groups, &all);
                        let mut expected = FxHashSet::default();
                        for (r, values) in &groups {
                            if inputs.iter().zip(&flags).any(|(x, &b)| b && x == r) {
                                expected.extend(
                                    std::iter::once(r).chain(values).map(RcLocal::stable_id),
                                );
                            }
                        }
                        assert_eq!(*actual, expected, "order {order:?}, mask {flags:?}");
                        if order == [0, 1, 2, 3] && flags == [true; 4] {
                            assert!(matches!(actual, Cow::Borrowed(_)));
                        }
                    }
                }
            }
        }
    }
}
