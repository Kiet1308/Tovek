//! Loops that control enters at several places: no statement does that. One of
//! them is taken for the first block of the loop, and what runs from the others
//! up to there stands in front of the loop once more.

use super::*;

/// So many words may be written twice for one loop, and so many loops.
const TWICE: usize = 160;
const LOOPS: usize = 16;
/// So often all blocks are looked at, once for each loop around them, and so
/// many in any case.
const DEEP: usize = 16;
const FEW: usize = 1 << 16;

/// The blocks of a loop, and those that something outside leads to.
struct Tangle {
    blocks: FxHashSet<u32>,
    entries: Vec<u32>,
}

impl Blocks<'_> {
    /// Give every loop one entry. None if that is too much code.
    pub(super) fn untangle(&mut self) -> Option<()> {
        let mut left = FEW + DEEP * self.all.len();
        for _ in 0..LOOPS {
            let Some(tangle) = self.tangle(&mut left)? else { return Some(()) };
            self.enter_once(&tangle)?;
        }
        None
    }

    fn leads(&self, at: u32) -> impl Iterator<Item = u32> + use<> {
        self.ways(at).into_iter().filter(|&to| to != NONE)
    }

    /// An outermost loop with more than one entry. None if that takes too long.
    fn tangle(&self, left: &mut usize) -> Option<Option<Tangle>> {
        let mut into: Vec<Vec<u32>> = vec![Vec::new(); self.all.len()];
        let mut reached = FxHashSet::from_iter([0]);
        let mut open = vec![0];
        while let Some(at) = open.pop() {
            for to in self.leads(at) {
                into[to as usize].push(at);
                if reached.insert(to) {
                    open.push(to);
                }
            }
        }
        let mut regions = vec![reached];
        while let Some(region) = regions.pop() {
            *left = left.checked_sub(region.len())?;
            for blocks in self.loops(&region) {
                let from_outside = |at: u32| at == 0 || into[at as usize].iter().any(|from| !blocks.contains(from));
                let mut entries: Vec<u32> = blocks.iter().copied().filter(|&at| from_outside(at)).collect();
                entries.sort_unstable();
                if entries.len() > 1 {
                    return Some(Some(Tangle { blocks, entries }));
                }
                // Without its first block only the loops inside are left.
                let mut inside = blocks;
                inside.retain(|at| !entries.contains(at));
                regions.push(inside);
            }
        }
        Some(None)
    }

    /// The blocks of a region that all lead to each other.
    fn loops(&self, region: &FxHashSet<u32>) -> Vec<FxHashSet<u32>> {
        let mut found = Vec::new();
        // By block: when it was come to, and the first one it leads back to.
        let mut known: FxHashMap<u32, (u32, u32)> = FxHashMap::default();
        let mut done: FxHashSet<u32> = FxHashSet::default();
        let mut row: Vec<u32> = Vec::new();
        for &start in region {
            if known.contains_key(&start) {
                continue;
            }
            let mut open = vec![(start, 0)];
            known.insert(start, (known.len() as u32, known.len() as u32));
            row.push(start);
            while let Some((at, way)) = open.last_mut() {
                let at = *at;
                if let Some(to) = self.leads(at).nth(*way) {
                    *way += 1;
                    if !region.contains(&to) || done.contains(&to) {
                        continue;
                    }
                    let next = known.len() as u32;
                    let (number, _) = *known.entry(to).or_insert_with(|| {
                        open.push((to, 0));
                        row.push(to);
                        (next, next)
                    });
                    let first = &mut known.get_mut(&at).expect("it was come to").1;
                    *first = (*first).min(number);
                    continue;
                }
                open.pop();
                let (number, first) = known[&at];
                if let Some(&(above, _)) = open.last() {
                    let to = &mut known.get_mut(&above).expect("it was come to").1;
                    *to = (*to).min(first);
                }
                if number == first {
                    let start = row.iter().rposition(|&other| other == at).expect("it is in the row");
                    let blocks: FxHashSet<u32> = row.drain(start..).collect();
                    done.extend(&blocks);
                    if blocks.len() > 1 || self.leads(at).any(|to| to == at) {
                        found.push(blocks);
                    }
                }
            }
        }
        found
    }

    /// Copy what leads from the other entries to the one where that is least.
    fn enter_once(&mut self, tangle: &Tangle) -> Option<()> {
        let ways = tangle.entries.iter().filter_map(|&first| {
            let mut copied: Vec<u32> = tangle.entries.iter().copied().filter(|&entry| entry != first).collect();
            let mut seen: FxHashSet<u32> = copied.iter().copied().collect();
            let mut next = 0;
            while let Some(&at) = copied.get(next) {
                next += 1;
                for to in self.leads(at).filter(|to| *to != first && tangle.blocks.contains(to)) {
                    if seen.insert(to) {
                        copied.push(to);
                    }
                }
            }
            // A `for` stands there with its end or not at all.
            let whole = |at: u32| match self.all[at as usize].exit {
                Exit::Enter { step, .. } => seen.contains(&step),
                Exit::Step { .. } => seen.iter().any(|&other| matches!(self.all[other as usize].exit, Exit::Enter { step, .. } if step == at)),
                _ => true,
            };
            let words: usize = copied.iter().map(|&at| 1 + (self.all[at as usize].end - self.all[at as usize].start) as usize).sum();
            // Best it is the test of a `while`, which leaves the loop.
            let leaves = self.leads(first).any(|to| !tangle.blocks.contains(&to));
            let cost = if leaves { words } else { 4 * words };
            (words <= TWICE && copied.iter().all(|&at| whole(at))).then_some((cost, copied))
        });
        let (_, copied) = ways.min_by_key(|way| way.0)?;
        let count = self.all.len() as u32;
        let copies: FxHashMap<u32, u32> = copied.iter().copied().zip(count..).collect();
        let sent = |exit: Exit, to: &dyn Fn(u32) -> u32| match exit {
            Exit::Goto(at) => Exit::Goto(to(at)),
            Exit::Test { word, taken, next } => Exit::Test { word, taken: to(taken), next: to(next) },
            Exit::Enter { word, body, step, out } => Exit::Enter { word, body: to(body), step: to(step), out: to(out) },
            Exit::Step { word, body, out } => Exit::Step { word, body: to(body), out: to(out) },
            Exit::Leave => Exit::Leave,
        };
        let copy = |at: u32| copies.get(&at).copied().unwrap_or(at);
        for &at in &copied {
            let block = self.all[at as usize];
            self.all.push(Block { exit: sent(block.exit, &copy), ..block });
        }
        for at in (0..count).filter(|at| !tangle.blocks.contains(at)) {
            let exit = self.all[at as usize].exit;
            self.all[at as usize].exit = sent(exit, &|to| if tangle.entries.contains(&to) { copy(to) } else { to });
        }
        Some(())
    }
}
