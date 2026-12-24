//! Code whose blocks lie in an order no compiler has, though control goes ways
//! that a source has words for: somebody moved them. They are put where Luau
//! would have them: an arm behind its test, a loop in one piece with the jump
//! back at its end, and what follows behind that. No operation changes, only
//! where it lies, and blocks nothing leads to are gone. A loop with two
//! entries has no such order; a few words of it stand there twice.
//!
//! Asked for only once a chunk was refused.

mod entries;

use super::{Before, Guarded, exchange, settle::Regs};
use crate::{
    deserializer::chunk::Chunk,
    instruction::Word,
    op_code::OpCode::{self, *},
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{cmp::Reverse, collections::BinaryHeap};

pub(super) const NONE: u32 = u32::MAX;

/// What tells where a program goes on behind a loop: of what leaves it the most
/// lead there, or some of it right from the loop and not from one inside, or its
/// condition at the end or at the start. The blocks do not say which it was, but
/// only one may leave every variable where it is read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::engine) enum Behind {
    Most,
    Own,
    Until,
    While,
}

impl Behind {
    /// What to try once one did not do.
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Most => Some(Self::Own),
            Self::Own => Some(Self::Until),
            Self::Until => Some(Self::While),
            Self::While => None,
        }
    }
}

/// Put the blocks of a chunk in order, with the calls in them that were
/// `guarded`. The functions that changed, as they were. `behind`: by function.
pub(in crate::engine) fn mend<'a>(
    chunk: &mut Chunk<'a>,
    guarded: &mut Vec<Guarded>,
    behind: impl Fn(usize) -> Behind,
) -> Vec<Before<'a>> {
    let mut before = Vec::new();
    for (id, function) in chunk.functions.iter().enumerate() {
        let laid = Blocks::split(&function.instructions).and_then(|blocks| blocks.laid(behind(id)));
        let Some((instructions, from)) = laid.filter(|(code, _)| *code != function.instructions) else { continue };
        if guarded.iter().any(|call| call.caller == id) {
            let calls: FxHashMap<u32, Guarded> = guarded.extract_if(.., |call| call.caller == id).map(|call| (call.pc as u32, call)).collect();
            // A jump written anew counts as the word before it, and one may stand
            // there twice.
            let places = from.iter().enumerate().filter(|&(to, _)| matches!(instructions[to].code, LOP_CALL | LOP_NAMECALL));
            guarded.extend(places.filter_map(|(pc, from)| Some(Guarded { pc, ..*calls.get(from)? })));
        }
        // What is known by word is gone.
        before.push(Before { id, instructions, moved: true, left_out: function.left_out.clone(), ..Before::default() });
    }
    guarded.sort_unstable_by_key(|call| (call.caller, call.pc));
    exchange(chunk, &mut before);
    before
}

/// Where control goes behind an operation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    On,
    Goto,
    Test,
    /// The header of a `for`, and its step.
    Enter,
    Step,
    Leave,
}

impl Way {
    fn of(word: Word) -> Self {
        match word.code {
            LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK => Self::Goto,
            LOP_LOADB if word.c != 0 => Self::Goto,
            LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => Self::Enter,
            LOP_FORNLOOP | LOP_FORGLOOP => Self::Step,
            LOP_RETURN => Self::Leave,
            code if turned(code).is_some() => Self::Test,
            _ => Self::On,
        }
    }
}

/// The test that jumps where another one goes on. Those with a constant say
/// themselves which way they are.
fn turned(code: OpCode) -> Option<OpCode> {
    Some(match code {
        LOP_JUMPIF => LOP_JUMPIFNOT,
        LOP_JUMPIFNOT => LOP_JUMPIF,
        LOP_JUMPIFEQ => LOP_JUMPIFNOTEQ,
        LOP_JUMPIFNOTEQ => LOP_JUMPIFEQ,
        LOP_JUMPIFLT => LOP_JUMPIFNOTLT,
        LOP_JUMPIFNOTLT => LOP_JUMPIFLT,
        LOP_JUMPIFLE => LOP_JUMPIFNOTLE,
        LOP_JUMPIFNOTLE => LOP_JUMPIFLE,
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => code,
        _ => return None,
    })
}

/// Whether a closure shares a variable from here on, with the function or others.
fn shares(word: &Word) -> bool {
    word.code == LOP_CAPTURE && word.a == 1
}

/// Where the jump of an operation goes: never into another one.
fn target(code: &[Word], pc: usize) -> Option<usize> {
    let word = code[pc];
    let offset = if word.code == LOP_LOADB { i32::from(word.c) } else { word.d() };
    (pc + 1).checked_add_signed(offset as isize).filter(|&to| to < code.len() && (to == 0 || !code[to - 1].code.has_aux()))
}

/// How a block ends, by the numbers of other blocks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Exit {
    Goto(u32),
    Test { word: Word, taken: u32, next: u32 },
    /// Into the body or past the loop. `step`: where it ends.
    Enter { word: Word, body: u32, step: u32, out: u32 },
    /// Back to the body or out of the loop.
    Step { word: Word, body: u32, out: u32 },
    Leave,
}

#[derive(Clone, Copy)]
pub(super) struct Block {
    /// Its words but for the jump at its end.
    pub start: u32,
    pub end: u32,
    pub exit: Exit,
}

pub(super) struct Blocks<'c> {
    pub code: &'c [Word],
    /// Behind those of the code one in front of the body of each `for`, and one
    /// for the jump back of every other loop.
    pub all: Vec<Block>,
}

impl<'c> Blocks<'c> {
    /// The blocks as they stand in the code.
    pub fn split(code: &'c [Word]) -> Option<Self> {
        let words = |pc: usize| 1 + usize::from(code[pc].code.has_aux());
        let mut leads = vec![false; code.len() + 1];
        leads[0] = true;
        let mut pc = 0;
        while pc < code.len() {
            let way = Way::of(code[pc]);
            if way != Way::On {
                leads[(pc + words(pc)).min(code.len())] = true;
                if way != Way::Leave {
                    leads[target(code, pc)?] = true;
                }
            }
            pc += words(pc);
        }
        // By word: the block there, or the last one before.
        let mut at = Vec::with_capacity(code.len());
        let mut count = 0;
        for &leads in &leads[..code.len()] {
            count += u32::from(leads);
            at.push(count - 1);
        }
        let mut all = Vec::with_capacity(count as usize);
        let mut pc = 0;
        while pc < code.len() {
            let start = pc as u32;
            let mut block = Block { start, end: start, exit: Exit::Leave };
            loop {
                let (word, next) = (code[pc], pc + words(pc));
                let on = || at.get(next).copied();
                let to = |pc: usize| Some(at[target(code, pc)?]);
                block.end = pc as u32;
                block.exit = match Way::of(word) {
                    // Behind a `return` Luau may leave words that nothing gets to.
                    Way::On if next == code.len() => {
                        block.end = next as u32;
                        Exit::Leave
                    }
                    Way::On if !leads[next] => {
                        pc = next;
                        continue;
                    }
                    Way::On => {
                        block.end = next as u32;
                        Exit::Goto(on()?)
                    }
                    Way::Goto => {
                        // The boolean is loaded before it.
                        block.end += u32::from(word.code == LOP_LOADB);
                        Exit::Goto(to(pc)?)
                    }
                    Way::Test => Exit::Test { word, taken: to(pc)?, next: on()? },
                    Way::Enter if word.code == LOP_FORNPREP => Exit::Enter { word, body: on()?, step: NONE, out: to(pc)? },
                    // It jumps right to the step, which knows the body.
                    Way::Enter => Exit::Enter { word, body: NONE, step: to(pc)?, out: NONE },
                    Way::Step => Exit::Step { word, body: to(pc)?, out: on()? },
                    Way::Leave => Exit::Leave,
                };
                pc = next;
                break;
            }
            all.push(block);
        }
        Some(Self { code, all })
    }

    /// Send jumps to where an empty block goes on.
    fn thread(&mut self) {
        // By block: where it goes on, once that is known.
        let mut lands = vec![NONE; self.all.len()];
        let mut path = Vec::new();
        for first in 0..self.all.len() as u32 {
            let mut at = first;
            while lands[at as usize] == NONE {
                path.push(at);
                // Jumps that go round and round end where this one does.
                lands[at as usize] = at;
                match self.all[at as usize] {
                    Block { start, end, exit: Exit::Goto(to) } if start == end => at = to,
                    _ => break,
                }
            }
            let last = lands[at as usize];
            path.drain(..).for_each(|at| lands[at as usize] = last);
        }
        let land = |at: u32| lands[at as usize];
        let sent = |exit: Exit| match exit {
            Exit::Goto(to) => Exit::Goto(land(to)),
            Exit::Test { word, taken, next } => Exit::Test { word, taken: land(taken), next: land(next) },
            Exit::Enter { word, body, step, out } => {
                Exit::Enter { word, body: if body == NONE { NONE } else { land(body) }, step, out: if out == NONE { NONE } else { land(out) } }
            }
            Exit::Step { word, body, out } => Exit::Step { word, body: land(body), out: land(out) },
            Exit::Leave => Exit::Leave,
        };
        let sent: Vec<Exit> = self.all.iter().map(|block| sent(block.exit)).collect();
        self.all.iter_mut().zip(sent).for_each(|(block, exit)| block.exit = exit);
    }

    /// The steps of numeric loops, by their registers and where the body begins.
    pub fn steps(&self) -> Option<FxHashMap<(u8, u32), u32>> {
        let mut steps = FxHashMap::default();
        for (at, block) in self.all.iter().enumerate() {
            if let Exit::Step { word, body, .. } = block.exit
                && word.code == LOP_FORNLOOP
                && steps.insert((word.a, body), at as u32).is_some()
            {
                return None;
            }
        }
        Some(steps)
    }

    /// Find the step of each `for`, and give both a block of their own where the
    /// body begins: what is there may begin another loop.
    fn pair(&mut self) -> Option<()> {
        let steps = self.steps()?;
        let mut paired = vec![false; self.all.len()];
        for at in 0..self.all.len() {
            let Exit::Enter { word: head, body: first, step, out: skipped } = self.all[at].exit else { continue };
            let step = match steps.get(&(head.a, first)) {
                _ if step != NONE => step,
                Some(&step) => step,
                // It would jump to where a body ends that is only a `return`.
                None => (0..paired.len()).find(|&at| !paired[at] && match self.all[at].exit {
                    Exit::Step { word, body, out } => {
                        word.code == LOP_FORNLOOP && word.a == head.a && self.is_same(body, first) && self.is_same(out, skipped)
                    }
                    _ => false,
                })? as u32,
            };
            let Block { start, end, exit: Exit::Step { word, body, out } } = self.all[step as usize] else { return None };
            let fits = match head.code {
                LOP_FORNPREP => word.code == LOP_FORNLOOP && self.is_same(body, first) && self.is_same(out, skipped),
                _ => word.code == LOP_FORGLOOP && start == end,
            };
            if !fits || word.a != head.a || std::mem::replace(&mut paired[step as usize], true) {
                return None;
            }
            let top = self.all.len() as u32;
            self.all.push(Block { start: 0, end: 0, exit: Exit::Goto(if first == NONE { body } else { first }) });
            self.all[at].exit = Exit::Enter { word: head, body: top, step, out };
            self.all[step as usize].exit = Exit::Step { word, body: top, out };
        }
        Some(())
    }

    /// Whether two blocks are one, or both the same `return`: Luau has one for
    /// each jump that would go to it.
    fn is_same(&self, a: u32, b: u32) -> bool {
        a == b || self.given(a).is_some() && self.given(a) == self.given(b)
    }

    /// The `return` that is all there is in a block.
    fn given(&self, at: u32) -> Option<Word> {
        match self.all[at as usize] {
            Block { start, end, exit: Exit::Leave } if start == end => self.code.get(end as usize).copied(),
            _ => None,
        }
    }

    /// Where control goes behind a block: what is nearest to it comes last.
    fn ways(&self, at: u32) -> [u32; 2] {
        match self.all[at as usize].exit {
            Exit::Goto(to) => [NONE, to],
            Exit::Test { taken, next, .. } => [taken, next],
            Exit::Enter { body, out, .. } | Exit::Step { body, out, .. } => [out, body],
            Exit::Leave => [NONE; 2],
        }
    }

    /// The words in the order of the compiler, and of each the one of the code
    /// it was, or ended the block of.
    pub fn laid(mut self, behind: Behind) -> Option<(Vec<Word>, Vec<u32>)> {
        self.thread();
        self.pair()?;
        let flow = match Flow::of(&self) {
            Some(flow) => flow,
            None => {
                self.untangle()?;
                Flow::of(&self)?
            }
        };
        self.join_ends(&flow);
        let order = Flow::of(&self)?.lay(&self, behind)?;
        self.write(&order)
    }

    /// Every loop but a `for` goes back from one block, which does only that.
    fn join_ends(&mut self, flow: &Flow) {
        let mut ends: FxHashMap<u32, u32> = FxHashMap::default();
        for &at in &flow.order {
            for head in self.ways(at).into_iter().filter(|&to| to != NONE && flow.is_back(at, to)) {
                if matches!(self.all[at as usize].exit, Exit::Step { body, .. } if body == head) {
                    continue;
                }
                let end = *ends.entry(head).or_insert_with(|| {
                    self.all.push(Block { start: 0, end: 0, exit: Exit::Goto(head) });
                    self.all.len() as u32 - 1
                });
                let sent = |to: &mut u32| *to = if *to == head { end } else { *to };
                match &mut self.all[at as usize].exit {
                    Exit::Goto(to) | Exit::Enter { out: to, .. } | Exit::Step { out: to, .. } => sent(to),
                    Exit::Test { taken, next, .. } => {
                        sent(taken);
                        sent(next);
                    }
                    Exit::Leave => {}
                }
            }
        }
        // Nothing may lead to the step of a `for`, but it leaves where the
        // header does.
        for at in 0..self.all.len() {
            if let Exit::Enter { step, out: to, .. } = self.all[at].exit
                && let Exit::Step { out, .. } = &mut self.all[step as usize].exit
            {
                *out = to;
            }
        }
    }

    /// The words of the blocks in an order.
    fn write(&self, order: &[u32]) -> Option<(Vec<Word>, Vec<u32>)> {
        let mut out: Vec<Word> = Vec::with_capacity(self.code.len());
        let mut from: Vec<u32> = Vec::with_capacity(self.code.len());
        let mut place = vec![NONE; self.all.len()];
        // Behind the step of a `for`, where its header goes if there is no turn.
        let mut behind = vec![NONE; self.all.len()];
        let mut jumps: Vec<(usize, Goal)> = Vec::new();
        for (index, &at) in order.iter().enumerate() {
            place[at as usize] = out.len() as u32;
            let Block { start, end, exit } = self.all[at as usize];
            out.extend_from_slice(&self.code[start as usize..end as usize]);
            from.extend(start..end);
            // Those that skip words belong to a jump that is written anew.
            if let Some(last) = out.last_mut().filter(|last| end > start && last.code == LOP_LOADB) {
                last.c = 0;
            }
            let next = order.get(index + 1).copied();
            let mut jump = |out: &mut Vec<Word>, word: Word, goal: Goal| {
                jumps.push((out.len(), goal));
                out.push(word);
                out.extend(word.code.has_aux().then_some(Word::NOP));
            };
            let goto = Word::bc(LOP_JUMP, 0, 0, 0);
            match exit {
                Exit::Goto(to) if place[to as usize] != NONE => jump(&mut out, Word { code: LOP_JUMPBACK, ..goto }, Goal::Block(to)),
                Exit::Goto(to) if next != Some(to) => {
                    if !self.loads_boolean(at, to, &order[index + 1..]) {
                        jump(&mut out, goto, Goal::Block(to));
                    } else if let Some(last) = out.last_mut() {
                        last.c = 1;
                    }
                }
                Exit::Goto(_) => {}
                Exit::Leave => {
                    let word = *self.code.get(end as usize)?;
                    // `return a or b`: what stood between the two was never run.
                    let same = |next: u32| self.given(next) == Some(word);
                    if word.b == 1 || !next.is_some_and(same) {
                        out.push(word);
                    }
                }
                Exit::Test { word, taken, next: on } => {
                    if next == Some(taken) && on != taken {
                        let constant = matches!(word.code, LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS);
                        let aux = if constant { word.aux ^ 1 << 31 } else { word.aux };
                        jump(&mut out, Word { code: turned(word.code)?, aux, ..word }, Goal::Block(on));
                    } else {
                        jump(&mut out, word, Goal::Block(taken));
                        if next != Some(on) {
                            jump(&mut out, goto, Goal::Block(on));
                        }
                    }
                }
                Exit::Enter { word, step, .. } => {
                    jump(&mut out, word, if word.code == LOP_FORNPREP { Goal::Behind(step) } else { Goal::Block(step) });
                }
                Exit::Step { word, body, out: leaves } => {
                    jump(&mut out, word, Goal::Block(body));
                    behind[at as usize] = out.len() as u32;
                    if next != Some(leaves) {
                        jump(&mut out, goto, Goal::Block(leaves));
                    }
                }
            }
            from.resize(out.len(), if matches!(exit, Exit::Goto(_)) { end.max(start + 1) - 1 } else { end });
        }
        for (pc, goal) in jumps {
            let to = match goal {
                Goal::Block(at) => place[at as usize],
                Goal::Behind(at) => behind[at as usize],
            };
            let [b, c] = i16::try_from(i64::from(to) - pc as i64 - 1).ok()?.to_le_bytes();
            (out[pc].b, out[pc].c) = (b, c);
        }
        Some((out, from))
    }

    /// `LOADB r x +1; LOADB r y`: a comparison as a value.
    fn loads_boolean(&self, at: u32, to: u32, rest: &[u32]) -> bool {
        let last = |at: u32| {
            let Block { start, end, .. } = self.all[at as usize];
            self.code[start as usize..end as usize].last().filter(|word| word.code == LOP_LOADB).map(|word| word.a)
        };
        let &[other, behind, ..] = rest else { return false };
        let Block { start, end, exit } = self.all[other as usize];
        behind == to && exit == Exit::Goto(to) && end - start == 1 && last(at).is_some() && last(at) == last(other)
    }
}

#[derive(Clone, Copy)]
enum Goal {
    Block(u32),
    /// The word behind the jump of a block.
    Behind(u32),
}

/// How control goes through the blocks.
struct Flow {
    /// The blocks something leads to, each behind the first way there.
    order: Vec<u32>,
    /// By block: its place in there.
    place: Vec<u32>,
    /// By block: the last one that every way there goes through.
    above: Vec<u32>,
    /// By block: its number, and how many from there on have it above them.
    below: Vec<(u32, u32)>,
    /// By block: what leads there, in order.
    into: Vec<Vec<u32>>,
    /// By block: the innermost loop it is in; of the first block of a loop the
    /// one around that.
    inside: Vec<u32>,
    /// By the first block of a loop: a block that jumps back there.
    back: Vec<u32>,
    /// Every `for` whose body always leaves it on its first turn, by the block
    /// in front of the body, and the end that nothing leads to.
    once: Vec<(u32, u32)>,
    /// By block: the block in front of the innermost body of such a `for` it is in.
    body: Vec<u32>,
}

impl Flow {
    fn of(blocks: &Blocks<'_>) -> Option<Self> {
        let count = blocks.all.len();
        let mut this = Self {
            order: Vec::with_capacity(count),
            place: vec![NONE; count],
            above: vec![NONE; count],
            below: vec![(0, 1); count],
            into: vec![Vec::new(); count],
            inside: vec![NONE; count],
            back: vec![NONE; count],
            body: vec![NONE; count],
            once: Vec::new(),
        };
        // Down the ways, the farther one first: the nearer one comes right
        // behind the block once the order is turned round.
        let mut seen = vec![false; count];
        let mut open = vec![(0, 0)];
        seen[0] = true;
        while let Some((at, way)) = open.last_mut() {
            match blocks.ways(*at).get(*way) {
                Some(&to) => {
                    *way += 1;
                    if to != NONE && !std::mem::replace(&mut seen[to as usize], true) {
                        open.push((to, 0));
                    }
                }
                None => {
                    this.order.push(*at);
                    open.pop();
                }
            }
        }
        this.order.reverse();
        for (place, &at) in this.order.iter().enumerate() {
            this.place[at as usize] = place as u32;
            blocks.ways(at).into_iter().filter(|&to| to != NONE).for_each(|to| this.into[to as usize].push(at));
        }
        this.find_above();
        for &at in &this.order {
            if this.body[at as usize] == NONE {
                this.body[at as usize] = this.body[this.above[at as usize] as usize];
            }
            if let Exit::Enter { body, step, .. } = blocks.all[at as usize].exit
                && this.place[step as usize] == NONE
            {
                this.body[body as usize] = body;
                this.once.push((body, step));
            }
        }
        this.find_loops().then_some(this)
    }

    /// A way back into a loop tells nothing: it goes through the first block, or
    /// the loop has two entries.
    fn find_above(&mut self) {
        self.above[0] = 0;
        for &at in &self.order[1..] {
            // The last ones first: those are the nearest.
            let into = self.into[at as usize].iter().rev().copied().filter(|&from| !self.is_back(from, at));
            self.above[at as usize] = into.reduce(|a, b| self.meet(a, b)).expect("the first way there");
        }
        // All that a block is above of gets the numbers behind its own.
        for &at in self.order[1..].iter().rev() {
            self.below[self.above[at as usize] as usize].1 += self.below[at as usize].1;
        }
        let mut free = vec![1; self.above.len()];
        for &at in &self.order[1..] {
            let above = self.above[at as usize] as usize;
            self.below[at as usize].0 = self.below[above].0 + free[above];
            free[above] += self.below[at as usize].1;
        }
    }

    fn meet(&self, mut a: u32, mut b: u32) -> u32 {
        while a != b {
            if self.place[a as usize] > self.place[b as usize] {
                a = self.above[a as usize];
            } else {
                b = self.above[b as usize];
            }
        }
        a
    }

    /// Whether every way to a block goes through another one.
    fn is_above(&self, first: u32, at: u32) -> bool {
        let (start, count) = self.below[first as usize];
        (start..start + count).contains(&self.below[at as usize].0)
    }

    fn is_back(&self, from: u32, to: u32) -> bool {
        self.place[to as usize] <= self.place[from as usize]
    }

    /// Which blocks are in which loop, inner loops first. False if one has two
    /// entries.
    fn find_loops(&mut self) -> bool {
        for index in (0..self.order.len()).rev() {
            let head = self.order[index];
            let mut todo: Vec<u32> = self.into[head as usize].iter().copied().filter(|&from| self.is_back(from, head)).collect();
            if todo.iter().any(|&from| !self.is_above(head, from)) {
                return false;
            }
            self.back[head as usize] = todo.first().copied().unwrap_or(NONE);
            while let Some(mut at) = todo.pop() {
                while self.inside[at as usize] != NONE {
                    at = self.inside[at as usize];
                }
                if at != head {
                    self.inside[at as usize] = head;
                    todo.extend(self.into[at as usize].iter().copied().filter(|&from| !self.is_back(from, at)));
                }
            }
        }
        true
    }

    /// The innermost loop of a block, by the first block of it.
    fn loop_of(&self, at: u32) -> u32 {
        if self.back[at as usize] != NONE { at } else { self.inside[at as usize] }
    }

    fn is_in(&self, head: u32, at: u32) -> bool {
        let mut lasting = self.loop_of(at);
        while lasting != head && lasting != NONE {
            lasting = self.inside[lasting as usize];
        }
        lasting == head
    }

    /// By loop: the blocks outside that something in it leads to.
    fn exits(&self, blocks: &Blocks<'_>) -> FxHashMap<u32, Vec<u32>> {
        let mut exits: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut known = FxHashSet::default();
        for &at in &self.order {
            for to in blocks.ways(at).into_iter().filter(|&to| to != NONE) {
                let mut lasting = self.loop_of(at);
                while lasting != NONE && !self.is_in(lasting, to) {
                    if known.insert((lasting, to)) {
                        exits.entry(lasting).or_default().push(to);
                    }
                    lasting = self.inside[lasting as usize];
                }
            }
        }
        exits
    }

    /// Where the program goes on behind a loop: in the loop around it, if any way
    /// out leads there, and at the block that most of them lead to. Of those
    /// rather right from this loop and not from one inside, at something else than
    /// a `return`, and from the condition of the loop; and the first.
    /// `arms`: by block the innermost loop it stands in and never comes back to.
    /// `held`: whether a variable of the loop has not ended where a block begins.
    fn follow(
        &self,
        blocks: &Blocks<'_>,
        head: u32,
        exits: &[u32],
        (lone, arms): (&[u32], &[u32]),
        held: impl Fn(u32) -> bool,
        behind: Behind,
    ) -> u32 {
        let end = self.back[head as usize];
        if let Exit::Step { out, .. } = blocks.all[end as usize].exit {
            return out;
        }
        let within = |from: u32| {
            let body = self.body[from as usize];
            arms[from as usize] != NONE || body != NONE && self.is_above(head, body)
        };
        let leaves = |at: u32| self.into[at as usize].iter().any(|&from| self.loop_of(from) == head && !within(from));
        // What only leaves loops inside this one leaves the function too.
        if !exits.iter().any(|&exit| leaves(exit)) {
            return NONE;
        }
        if let [exit] = *exits
            && !held(exit)
        {
            return exit;
        }
        // What closures share ends right in front of the jump back.
        let ends_turn = |at: u32| match blocks.all.get(at as usize) {
            Some(&Block { start, end: last, exit: Exit::Goto(to) }) if to == end => {
                blocks.code[start as usize..last as usize].iter().all(|word| word.code == LOP_CLOSEUPVALS)
            }
            _ => at == end,
        };
        // The condition of a `while` or `until`.
        let is_last = |from: u32| self.is_in(head, from) && blocks.ways(from).into_iter().any(ends_turn);
        let around = self.inside[head as usize];
        let mut best = ((false, 0, 0, false, false), Reverse(NONE));
        let mut look = |at: u32, ways: u64| {
            if lone[at as usize] != NONE || held(at) {
                return;
            }
            let from = &self.into[at as usize];
            let returns = matches!(blocks.all[at as usize], Block { exit: Exit::Leave, start, end } if end - start <= 1);
            let own = u32::from(leaves(at));
            let until = from.iter().any(|&from| is_last(from));
            let test = until || from.contains(&head);
            let (first, second) = match behind {
                Behind::Most => (ways.count_ones(), own),
                Behind::Own => (own, ways.count_ones()),
                Behind::Until => (until.into(), ways.count_ones()),
                Behind::While => (from.contains(&head).into(), ways.count_ones()),
            };
            let this = (around == NONE || self.is_in(around, at), first, second, !returns, test);
            best = best.max((this, Reverse(self.place[at as usize])));
        };
        let mut reach: FxHashMap<u32, u64> = FxHashMap::default();
        let mut next = BinaryHeap::new();
        for (&exit, bit) in exits.iter().zip(0..64) {
            // No other way meets one that only this loop leads to and that leaves.
            let last = self.into[exit as usize].last().copied();
            if blocks.all[exit as usize].exit == Exit::Leave && last.is_some_and(|from| self.is_in(head, from)) {
                look(exit, 1 << bit);
            } else {
                reach.insert(exit, 1 << bit);
                next.push(Reverse(self.place[exit as usize]));
            }
        }
        while let Some(Reverse(place)) = next.pop() {
            let at = self.order[place as usize];
            let ways = reach[&at];
            look(at, ways);
            // All that is left goes through here.
            if next.is_empty() && !held(at) {
                break;
            }
            for to in blocks.ways(at).into_iter().filter(|&to| to != NONE && !self.is_back(at, to)) {
                *reach.entry(to).or_insert_with(|| {
                    next.push(Reverse(self.place[to as usize]));
                    0
                }) |= ways;
            }
        }
        self.order.get(best.1.0 as usize).copied().unwrap_or(NONE)
    }

    /// By block the registers whose variables closures share where it begins.
    fn open(&self, blocks: &Blocks<'_>) -> Vec<Regs> {
        let mut open = vec![Regs::default(); blocks.all.len()];
        if !blocks.code.iter().any(shares) {
            return open;
        }
        let mut more = true;
        while more {
            more = false;
            for &at in &self.order {
                let mut now = open[at as usize];
                let Block { start, end, .. } = blocks.all[at as usize];
                for word in &blocks.code[start as usize..end as usize] {
                    match word.code {
                        LOP_CAPTURE if shares(word) => now.add(word.b.into()),
                        LOP_CLOSEUPVALS => now = now.without(Regs::run(word.a.into(), 256)),
                        _ => {}
                    }
                }
                for to in blocks.ways(at).into_iter().filter(|&to| to != NONE) {
                    let there = open[to as usize].with(now);
                    more |= std::mem::replace(&mut open[to as usize], there) != there;
                }
            }
        }
        open
    }

    /// The blocks as Luau has them: each behind all that lead to it, and of
    /// those that may come next the one that is nearest to the last. What
    /// follows a loop waits for its end.
    fn lay(&self, blocks: &Blocks<'_>, behind: Behind) -> Option<Vec<u32>> {
        let count = blocks.all.len();
        let expected = self.order.len() + self.once.len();
        let mut waits = vec![0_u32; count];
        let mut frees: Vec<Vec<u32>> = vec![Vec::new(); count];
        let mut follow = vec![NONE; count];
        // By the first block of a `for`: its end, if nothing leads there.
        let mut lone = vec![NONE; count];
        let mut wait = |to: u32, from: u32| {
            frees[from as usize].push(to);
            waits[to as usize] += 1;
        };
        for &at in &self.order {
            blocks.ways(at).into_iter().filter(|&to| to != NONE && !self.is_back(at, to)).for_each(|to| wait(to, at));
        }
        for &(body, step) in &self.once {
            lone[body as usize] = step;
            if let Exit::Step { out, .. } = blocks.all[step as usize].exit {
                wait(out, step);
            }
        }
        // Where a body goes that others get to as well is behind its loop.
        for &at in &self.order {
            for to in blocks.ways(at).into_iter().filter(|&to| to != NONE && !self.is_back(at, to)) {
                let mut body = self.body[at as usize];
                while body != NONE && !self.is_above(body, to) {
                    wait(to, lone[body as usize]);
                    body = self.body[self.above[body as usize] as usize];
                }
            }
        }
        let mut arms = vec![NONE; count];
        let open = self.open(blocks);
        // By loop: the registers whose variables closures take in it.
        let mut shared: FxHashMap<u32, Regs> = FxHashMap::default();
        for &at in &self.order {
            let Block { start, end, .. } = blocks.all[at as usize];
            for word in blocks.code[start as usize..end as usize].iter().filter(|word| shares(word)) {
                let mut lasting = self.loop_of(at);
                while lasting != NONE {
                    shared.entry(lasting).or_default().add(word.b.into());
                    lasting = self.inside[lasting as usize];
                }
            }
        }
        // Inner loops first: what stands in an arm of one is not of those around it.
        let mut loops: Vec<(u32, Vec<u32>)> = self.exits(blocks).into_iter().collect();
        loops.sort_unstable_by_key(|(head, _)| Reverse(self.place[*head as usize]));
        for (head, exits) in loops {
            // What a turn leaves open is not a variable of the loop. Those of a
            // `repeat` end right behind it.
            let own = shared.get(&head).map(|own| own.without(open[head as usize]));
            let ends = |at: u32| match blocks.code.get(blocks.all[at as usize].start as usize) {
                Some(&Word { code: LOP_CLOSEUPVALS, a, .. }) => Regs::run(a.into(), 256),
                _ => Regs::default(),
            };
            let held = |at: u32| own.is_some_and(|own| own != own.without(open[at as usize].without(ends(at))));
            let next = self.follow(blocks, head, &exits, (&lone, &arms), held, behind);
            follow[head as usize] = next;
            // An arm that leaves it stands in the loop as far as nothing else
            // leads there.
            let mut seen = FxHashSet::default();
            let mut open = exits;
            open.extend((next != NONE).then_some(next));
            while let Some(at) = open.pop() {
                if !seen.insert(at) {
                    continue;
                }
                if at == next || !self.is_above(head, at) {
                    wait(at, self.back[head as usize]);
                } else {
                    if arms[at as usize] == NONE {
                        arms[at as usize] = head;
                    }
                    open.extend(blocks.ways(at).into_iter().filter(|&to| to != NONE && !self.is_back(at, to)));
                }
            }
        }
        let mut order = Vec::with_capacity(expected);
        let mut ready = vec![0];
        while let Some(at) = ready.pop() {
            order.push(at);
            if lone[at as usize] != NONE {
                ready.push(lone[at as usize]);
            }
            let lasting = if self.place[at as usize] == NONE { NONE } else { self.loop_of(at) };
            // What leaves the loop for good stands behind it, and an arm that
            // leaves it in the end right here.
            let near = |to: u32| match () {
                _ if lasting == NONE || self.is_in(lasting, to) => 1,
                _ if follow[lasting as usize] == to || !self.is_above(lasting, to) => 0,
                _ => 2,
            };
            let first = ready.len();
            for &to in &frees[at as usize] {
                waits[to as usize] -= 1;
                if waits[to as usize] == 0 {
                    ready.push(to);
                }
            }
            ready[first..].sort_by_key(|&to| near(to));
        }
        (order.len() == expected).then_some(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deserializer::{self, bytecode::Bytecode};

    fn lay(code: &[Word]) -> Option<Vec<Word>> {
        Blocks::split(code).and_then(|blocks| blocks.laid(Behind::Most)).map(|(code, _)| code)
    }

    /// `while` with its test behind the body, as no version of Luau has it.
    #[test]
    fn a_loop_begins_with_its_test_and_ends_with_the_jump_back() {
        let test = |d| Word::ad(LOP_JUMPIFNOT, 0, d);
        let body = Word::ad(LOP_LOADN, 1, 7);
        let done = Word::bc(LOP_RETURN, 0, 1, 0);
        let moved = [Word::ad(LOP_JUMP, 0, 1), body, test(1), Word::ad(LOP_JUMP, 0, -3), done];
        assert_eq!(lay(&moved), Some(vec![test(2), body, Word::ad(LOP_JUMPBACK, 0, -3), done]));
    }

    /// Control enters it at the first word of the body and behind it: that word
    /// stands in front of the loop too, unless it is a lot of code either way.
    #[test]
    fn a_loop_with_two_entries_gets_one() {
        let set = |to| Word::ad(LOP_LOADN, 1, to);
        let test = |code, d| Word::ad(code, 0, d);
        let done = Word::bc(LOP_RETURN, 0, 1, 0);
        let entered = |first: usize, second: usize| {
            let body = [vec![set(1); first], vec![set(2); second]].concat();
            let back = -(body.len() as i32) - 1;
            [vec![test(LOP_JUMPIF, first as i32)], body, vec![test(LOP_JUMPIF, back), done]].concat()
        };
        let once = vec![test(LOP_JUMPIF, 1), set(1), set(2), test(LOP_JUMPIFNOT, 2), set(1), Word::ad(LOP_JUMPBACK, 0, -4), done];
        assert_eq!(lay(&entered(1, 1)), Some(once));
        assert!(lay(&entered(1, 1000)).is_some());
        assert!(lay(&entered(1000, 1)).is_some());
        assert_eq!(lay(&entered(1000, 1000)), None);
    }

    /// What is known of a word goes along with it.
    #[test]
    fn a_call_is_found_where_its_block_went() {
        let bytes = include_bytes!("../../../tests/fixtures/moved_blocks_all.luaubc");
        let Ok(Bytecode::Chunk(mut chunk)) = deserializer::deserialize(bytes, 1) else { panic!("the fixture is bytecode") };
        let calls = |chunk: &Chunk<'_>| -> Vec<Guarded> {
            let words = chunk.functions.iter().enumerate().flat_map(|(caller, function)| (0..function.instructions.len()).map(move |pc| (caller, pc)));
            let calls = words.filter(|&(caller, pc)| chunk.functions[caller].instructions[pc].code == LOP_CALL);
            calls.map(|(caller, pc)| Guarded { caller, pc, callee: None }).collect()
        };
        let before = calls(&chunk);
        let mut known = before.clone();
        assert!(!mend(&mut chunk, &mut known, |_| Behind::Most).is_empty());
        assert_ne!(known, before);
        assert_eq!(known, calls(&chunk));
    }

    /// Whoever sends a chain of jumps or a row of loops waits no longer for it
    /// than its length says.
    #[test]
    fn a_long_function_is_laid_at_once() {
        let test = |d| Word::ad(LOP_JUMPIFNOT, 0, d);
        // `while a do if b then c = 3 break end end`, and what follows differs.
        let lasting = [test(5), Word::ad(LOP_LOADN, 1, 3), test(2), Word::ad(LOP_LOADN, 2, 3), Word::ad(LOP_JUMP, 0, 2), Word::ad(LOP_JUMPBACK, 0, -6)];
        let mut code = Vec::new();
        for _ in 0..20_000 {
            code.extend(lasting);
            code.push(Word::ad(LOP_LOADN, 2, 4));
        }
        code.extend(std::iter::repeat_n(Word::ad(LOP_JUMP, 0, 0), 100_000));
        code.push(Word::bc(LOP_RETURN, 0, 1, 0));
        let start = std::time::Instant::now();
        assert!(lay(&code).is_some());
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    /// The loops around a loop with two entries are looked at one by one.
    #[test]
    fn loops_nested_too_deep_keep_their_entries() {
        let nested = |depth: usize| {
            let test = |d| Word::ad(LOP_JUMPIF, 0, d);
            let mut code = vec![Word::ad(LOP_LOADN, 1, 1); depth];
            code.extend((1..=depth as i32).map(|at| test(-2 * at)));
            code.extend([test(1), Word::ad(LOP_LOADN, 1, 1), Word::ad(LOP_LOADN, 1, 2), test(-3), Word::bc(LOP_RETURN, 0, 1, 0)]);
            lay(&code).is_some()
        };
        assert!(nested(200));
        assert!(!nested(8000));
    }
}
