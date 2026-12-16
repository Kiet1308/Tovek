//! Exact interval coverage of a return pack. Only pure projections of
//! stable inputs enter this solver. The selected calls share no writes,
//! captures or observable evaluation. Partial and ambiguous covers abstain.

use super::{Atom, Choice, Declaration, Projection, evidence::Evidence, summary::Summary};
use crate::engine::{
    analysis,
    facts::Facts,
    ir::{Definition, OpId, ProtoId},
};

const LIMIT: usize = 64;

#[derive(Debug)]
struct Interval {
    start: usize,
    end: usize,
    call: Choice,
    gain: u16,
}

#[derive(Default, Clone, Copy)]
struct Best {
    gain: u16,
    ways: u8,
    last: Option<usize>,
}

fn select(mut offers: Vec<Interval>, slots: usize) -> Option<Vec<Choice>> {
    if offers.len() > LIMIT
        || slots == 0
        || slots > 8
        || offers.iter().any(|c| c.start >= c.end || c.end > slots)
    {
        return None;
    }
    offers.sort_by_key(|c| (c.end, c.start, c.call.helper));
    let mut best = [Best::default(); 9];
    best[0].ways = 1;
    let mut i = 0;
    while i < offers.len() {
        let interval = &offers[i];
        let mut next = i + 1;
        while next < offers.len()
            && offers[next].start == interval.start
            && offers[next].end == interval.end
        {
            next += 1;
        }
        // A second binding or substitution is a real rival even if its
        // readability score would have been lower.
        if next == i + 1 && best[interval.start].ways != 0 {
            let prefix = best[interval.start];
            let gain = prefix.gain.checked_add(interval.gain)?;
            let current = &mut best[interval.end];
            if current.ways == 0 || gain > current.gain {
                *current = Best {
                    gain,
                    ways: prefix.ways,
                    last: Some(i),
                };
            } else if gain == current.gain {
                current.ways = 2;
            }
        }
        i = next;
    }
    if best[slots].ways != 1 {
        return None;
    }
    let mut chosen = Vec::new();
    let mut end = slots;
    while end != 0 {
        let interval = &offers[best[end].last?];
        chosen.push(interval.call.clone());
        end = interval.start;
    }
    chosen.reverse();
    Some(chosen)
}

/// Demand an actual defining PC for each projected result, excluding an
/// unchanged parameter. This prevents a private line for *one* tuple in a
/// return from authenticating a hand-written tuple in the same statement.
fn result_lines(facts: &Facts<'_>, owner: ProtoId) -> Option<Vec<u32>> {
    let f = &facts.chunk.functions[owner.index()];
    let ir = analysis::build(owner, f).ok()?;
    let lines = facts.source_lines(owner.index());
    let ret = OpId(ir.ops.len().checked_sub(1)? as u32);
    ir.operands(ret)
        .iter()
        .map(|&v| {
            let Definition::Result(producer) = ir.value(v).definition else {
                return None;
            };
            lines.get(ir.op(producer).pc.index()).copied().flatten()
        })
        .collect()
}

pub(super) fn pack(
    decls: &[Declaration],
    target: usize,
    candidates: &[usize],
    site: &Summary,
    facts: &Facts<'_>,
) -> Option<Vec<Choice>> {
    let values = site.tuple()?;
    if values.len() < 4 {
        return None;
    }
    let caller = decls[target].proto;
    let lines = result_lines(facts, caller)?;
    if lines.len() != values.len() {
        return None;
    }
    let mut offers = Vec::new();
    for &helper in candidates {
        let h = &decls[helper];
        let Some(pattern) = h.summary(&facts.chunk) else {
            continue;
        };
        let Some(tuple) = pattern.tuple() else {
            continue;
        };
        let width = tuple.len();
        if width < 2 || width >= values.len() {
            continue;
        }
        let original = facts.source_lines(h.proto.index());
        let from = facts.chunk.functions[h.proto.index()].line_defined;
        let until = facts.chunk.functions[caller.index()].line_defined;
        for start in 0..=values.len() - width {
            let end = start + width;
            if !lines[start..end].iter().all(|&line| {
                line != 0
                    && (from..until).contains(&(line as usize))
                    && original.contains(&Some(line))
            }) {
                continue;
            }
            let part = site.project(&values[start..end]);
            let Some(args) = pattern.solve(&part, |_| None) else {
                continue;
            };
            if !pattern.certifies(&args, &part) {
                continue;
            }
            if offers.len() == LIMIT {
                return None;
            }
            offers.push(Interval {
                start,
                end,
                gain: width as u16 + 1,
                call: Choice {
                    helper,
                    args,
                    projection: Projection::All,
                    evidence: Evidence::PrivateLine,
                    outputs: width,
                },
            });
        }
    }
    let chosen = select(offers, values.len())?;
    // Repeat the substitution against the assembled parent pack. This also
    // binds the order to the source slots, independently of offer order.
    let mut joined: Vec<Atom> = Vec::with_capacity(values.len());
    for call in &chosen {
        let pattern = decls[call.helper].summary(&facts.chunk)?;
        for atom in pattern.tuple()? {
            joined.push(match *atom {
                Atom::Argument(i) => *call.args.get(i as usize)?,
                value => value,
            });
        }
    }
    (joined == values).then_some(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interval(start: usize, end: usize, helper: usize, gain: u16) -> Interval {
        Interval {
            start,
            end,
            gain,
            call: Choice {
                helper,
                args: vec![Atom::Argument(1)],
                projection: Projection::All,
                evidence: Evidence::PrivateLine,
                outputs: end - start,
            },
        }
    }

    #[test]
    fn independent_slices_can_outscore_a_single_span() {
        let choices = select(
            vec![
                interval(0, 4, 3, 5),
                interval(2, 4, 2, 3),
                interval(0, 2, 1, 3),
            ],
            4,
        )
        .unwrap();
        assert_eq!(choices.iter().map(|c| c.helper).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn ties_and_partial_competitions_never_win_by_accident() {
        assert!(select(vec![interval(0, 2, 1, 9), interval(0, 2, 2, 1)], 2).is_none());
        assert!(
            select(
                vec![
                    interval(0, 4, 3, 6),
                    interval(0, 2, 2, 3),
                    interval(2, 4, 1, 3)
                ],
                4
            )
            .is_none()
        );
        assert!(select(vec![interval(0, 1, 0, 1), interval(2, 4, 2, 3)], 4).is_none());
        let many = (0..=LIMIT).map(|id| interval(0, 2, id, 1)).collect();
        assert!(select(many, 2).is_none());
    }
}
