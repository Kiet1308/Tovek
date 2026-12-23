//! Whether new code does what the old code does: both run side by side from
//! every place, operation by operation, on the least that is known there. The
//! same operation has to come next on both sides and to read registers that hold
//! the same. The old side alone may load what the new one does not read, and ask
//! what has one answer.

use super::*;

/// How much work the proof of a function may be, for each of its words.
const STEPS: usize = 1 << 7;
/// So many words in a row that do nothing are a loop that never ends.
const QUIET: usize = 1 << 12;

/// What is known at one place.
#[derive(Clone, PartialEq, Eq)]
struct State<'a> {
    ours: Vec<Fact<'a>>,
    theirs: Vec<Fact<'a>>,
    /// Registers that hold the same on both sides.
    same: Regs,
    /// The old side has asked alone since the last operation of both.
    asked: bool,
}

impl<'a> State<'a> {
    fn meet(&self, other: &Self) -> Self {
        let both = |a: &[Fact<'a>], b: &[Fact<'a>]| a.iter().zip(b).map(|(a, b)| a.meet(*b)).collect();
        Self {
            ours: both(&self.ours, &other.ours),
            theirs: both(&self.theirs, &other.theirs),
            same: self.same.without(self.same.without(other.same)),
            asked: self.asked || other.asked,
        }
    }

    /// The old side knows `env` now, and the new one as much of what it has too.
    fn learn(&mut self, env: Vec<Fact<'a>>) {
        for (reg, (theirs, &ours)) in self.theirs.iter_mut().zip(&env).enumerate() {
            if self.same.has(reg) {
                *theirs = ours;
            }
        }
        self.ours = env;
    }
}

struct Sides<'s, 'c, 'a> {
    body: &'s Body<'c, 'a>,
    old: &'s [Word],
    new: &'s [Word],
    uses: [Vec<Use>; 2],
    /// What the upvalues of the functions made here are taken for.
    given: Option<&'s Given<'a>>,
    left: usize,
}

/// Where both sides go on, and what is known there.
type Ways<'a> = Vec<((u32, u32), State<'a>)>;

impl<'a> Body<'_, 'a> {
    pub fn agrees(&self, old: &[Word], new: &[Word], given: Option<&Given<'a>>) -> bool {
        let uses = [old, new].map(|code| self.uses(code, &[]));
        let [Some(ours), Some(theirs)] = uses else { return false };
        let left = old.len().max(1 << 10) * STEPS;
        Sides { body: self, old, new, uses: [ours, theirs], given, left }.agree().is_some()
    }
}

impl<'a> Sides<'_, '_, 'a> {
    fn agree(&mut self) -> Option<()> {
        let size = usize::from(self.body.function.max_stack_size);
        let mut same = Regs::default();
        (0..size).for_each(|reg| same.add(reg));
        let start = State { ours: vec![Fact::ANY; size], theirs: vec![Fact::ANY; size], same, asked: false };
        let mut seen: FxHashMap<(u32, u32), State<'a>> = FxHashMap::default();
        seen.insert((0, 0), start.clone());
        let mut waiting = vec![((0, 0), start)];
        while let Some((at, state)) = waiting.pop() {
            for (to, state) in self.run(at, state)? {
                let met = seen.get(&to).map_or_else(|| state.clone(), |known| known.meet(&state));
                if seen.get(&to) != Some(&met) {
                    seen.insert(to, met.clone());
                    waiting.push((to, met));
                }
            }
        }
        Some(())
    }

    /// Go on up to an operation that goes several ways, or back: to where these
    /// lead.
    fn run(&mut self, (mut our, mut their): (u32, u32), mut state: State<'a>) -> Option<Ways<'a>> {
        // Words since something was done, and whether it was since `at`.
        let (mut quiet, mut acted) = (0, false);
        loop {
            self.left = self.left.checked_sub(1)?;
            quiet += 1;
            if quiet == QUIET {
                return None;
            }
            let (pc, there) = (our as usize, their as usize);
            let (word, other) = (*self.old.get(pc)?, *self.new.get(there)?);
            if is_silent(word) {
                let to = self.uses[0][pc].ways[0];
                if to <= our && state.asked {
                    return None;
                }
                if to <= our && acted {
                    return Some(vec![((to, their), state)]);
                }
                our = to;
                continue;
            }
            if is_silent(other) {
                their = self.uses[1][there].ways[0];
                continue;
            }
            let [this, that] = [self.uses[0][pc], self.uses[1][there]];
            if alike(word) != alike(other) {
                match &self.alone(pc, word, &mut state)?[..] {
                    &[to] => our = to,
                    // It is all the same to the new side.
                    ways if ways.iter().all(|&to| to > our) => {
                        state.asked = true;
                        return Some(ways.iter().map(|&to| ((to, their), state.clone())).collect());
                    }
                    _ => return None,
                }
                continue;
            }
            let shared = self.body.shared;
            if this.reads != that.reads || !this.reads.with(shared).without(state.same).is_empty() {
                return None;
            }
            (quiet, acted, state.asked) = (0, true, false);
            self.takes(pc, word, &state)?;
            if word.code == LOP_RETURN {
                return Some(Vec::new());
            }
            let known = is_test(word).then(|| self.body.test(word, &state.ours));
            let mut env = state.ours.clone();
            self.body.step(self.old, pc, &mut env)?;
            state.same = state.same.without(this.frees).with(this.writes);
            state.learn(env);
            if this.ways[1] == NONE {
                (our, their) = (this.ways[0], that.ways[0]);
                continue;
            }
            // What a test tells holds on the way it is told for.
            let mut ways = Vec::new();
            for side in 0..2 {
                let mut state = state.clone();
                match known.as_ref().map(|ways| &ways[side]) {
                    None => {}
                    Some(None) => continue,
                    Some(Some(env)) => state.learn(env.clone()),
                }
                ways.push(((this.ways[side], that.ways[side]), state));
            }
            return Some(ways);
        }
    }

    /// An operation the new side does not have: where the old one goes on.
    fn alone(&self, pc: usize, word: Word, state: &mut State<'a>) -> Option<Vec<u32>> {
        let this = self.uses[0][pc];
        if is_test(word) {
            let ways = self.body.test(word, &state.ours);
            // Only two objects have a say in how they compare.
            let asks = !matches!(word.code, LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ | LOP_JUMPIFLE | LOP_JUMPIFNOTLE | LOP_JUMPIFLT | LOP_JUMPIFNOTLT);
            return match ways.iter().position(Option::is_none) {
                Some(never) => {
                    state.learn(ways.into_iter().flatten().next()?);
                    Some(vec![this.ways[1 - never]])
                }
                None => asks.then(|| this.ways.to_vec()),
            };
        }
        if word.code == LOP_FORNPREP {
            // To where it goes without a turn.
            return (self.body.enters(word, &state.ours) == Some(false)).then(|| vec![this.ways[0]]);
        }
        let reg = usize::from(word.a);
        if self.body.shared.has(reg) {
            return None;
        }
        self.body.step(self.old, pc, &mut state.ours)?;
        let value = state.ours[reg].known();
        let quiet = match word.code {
            LOP_LOADNIL | LOP_LOADB | LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_MOVE | LOP_NOT | LOP_AND | LOP_OR | LOP_ANDK
            | LOP_ORK | LOP_GETUPVAL | LOP_NEWTABLE | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE => true,
            code => works_out(code) && value.is_some(),
        };
        state.same = state.same.without(this.writes);
        if value.is_some() && value == state.theirs[reg].known() {
            state.same.add(reg);
        }
        quiet.then(|| vec![this.ways[0]])
    }

    /// Whether a closure takes the constants its function is said to be given.
    fn takes(&self, pc: usize, word: Word, state: &State<'a>) -> Option<()> {
        let (Some(given), Some(child)) = (self.given, self.body.made(word)) else { return Some(()) };
        for (capture, slot) in self.old[pc + 1..].iter().zip(given[child].iter().flatten()) {
            let Some(value) = slot else { continue };
            let taken = match *capture {
                Word { a: 0, b, .. } if b != word.a => state.ours[usize::from(b)].known(),
                Word { a: 2, b, .. } => self.body.given.get(usize::from(b)).copied().flatten(),
                _ => None,
            };
            if taken != Some(*value) {
                return None;
            }
        }
        Some(())
    }
}

/// Words that do nothing but go on somewhere.
fn is_silent(word: Word) -> bool {
    matches!(word.code, LOP_NOP | LOP_COVERAGE | LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK)
}

fn is_test(word: Word) -> bool {
    matches!(
        word.code,
        LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ | LOP_JUMPIFLE | LOP_JUMPIFNOTLE | LOP_JUMPIFLT | LOP_JUMPIFNOTLT
            | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS
    )
}

/// A word without what only says where it goes, and which way round.
fn alike(word: Word) -> Word {
    match word.code {
        // The constant tells the kind of these, the highest bit the way.
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => Word { b: 0, c: 0, aux: word.aux & !(1 << 31), ..word },
        _ if is_test(word) => Word { b: 0, c: 0, code: plain(word.code), ..word },
        LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORGLOOP => Word { b: 0, c: 0, ..word },
        LOP_LOADB | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => Word { c: 0, ..word },
        _ => word,
    }
}
