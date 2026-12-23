//! Words taken out of a function, and what only they needed.

use super::*;

/// The code with what is to go marked in it. A test that goes one way only is a
/// jump there.
pub(super) struct Cut {
    pub code: Vec<Word>,
    /// By word: the one of the old code it was.
    pub from: Vec<u32>,
    pub gone: Vec<bool>,
}

impl Cut {
    fn take(&mut self, pc: usize, count: usize) {
        self.gone[pc..pc + count].fill(true);
    }

    /// Of a function that keeps its order: without what control never gets to.
    pub fn of(blocks: &Blocks<'_>, flow: &Flow<'_>) -> Option<Self> {
        let code = blocks.code;
        let count = blocks.all.len();
        let mut this = Self { code: code.to_vec(), from: (0..code.len() as u32).collect(), gone: vec![false; code.len()] };
        let mut nodes = vec![None; count];
        flow.live().for_each(|node| nodes[node.block as usize] = Some(node));
        let steps = blocks.steps()?;
        // The end of a loop stays with its header, whether or not a turn ends.
        let mut ends = vec![false; count];
        for (at, node) in nodes.iter().enumerate() {
            if let (Some(node), Exit::Enter { word, body, .. }) = (node, blocks.all[at].exit)
                && !node.is_settled(blocks)
                && let Some(&step) = steps.get(&(word.a, body))
            {
                ends[step as usize] = true;
            }
        }
        // What nothing led to before stands with what is in front of it, but for
        // the end of a loop that has no test any more.
        let reached = reached(blocks);
        let mut kept: Vec<bool> = (0..count).map(|at| nodes[at].is_some() || !reached[at]).collect();
        let mut more = true;
        while more {
            more = false;
            for at in 0..count {
                let goes = |to: u32| {
                    let settled = |to: u32| nodes[to as usize].is_some_and(|node| node.is_settled(blocks));
                    to == NONE || (kept[to as usize] || ends[to as usize]) && !(to <= at as u32 && settled(to))
                };
                let stays = nodes[at].is_some() || kept[at] && kept[at - 1] && leads(blocks.all[at].exit).into_iter().all(goes);
                more |= std::mem::replace(&mut kept[at], stays) != stays;
            }
        }
        for (at, node) in nodes.into_iter().enumerate() {
            let Block { start, end, exit } = blocks.all[at];
            let (start, end) = (start as usize, end as usize);
            let behind = blocks.all.get(at + 1).map_or(code.len(), |next| next.start as usize);
            let Some(node) = node.filter(|node| node.is_settled(blocks)) else {
                match (kept[at], ends[at]) {
                    (true, _) => {}
                    (false, true) => this.take(start, end - start),
                    (false, false) => this.take(start, behind - start),
                }
                continue;
            };
            // The first way of a test is the jump, that of a loop its body.
            let jumps = matches!(exit, Exit::Test { .. }) == (node.ways[1] == NONE);
            this.take(end, behind - end);
            if jumps {
                this.gone[end] = false;
                this.code[end] = Word { code: LOP_JUMP, a: 0, aux: 0, ..code[end] };
            }
        }
        Some(this)
    }

    /// The first word that stays, from one on.
    fn stays(&self) -> Vec<u32> {
        let mut stays = vec![self.gone.len() as u32; self.gone.len() + 1];
        for pc in (0..self.gone.len()).rev() {
            stays[pc] = if self.gone[pc] { stays[pc + 1] } else { pc as u32 };
        }
        stays
    }

    /// Take out jumps and tests over nothing, where something was.
    fn join(&mut self) -> bool {
        let mut stays = self.stays();
        let mut some = false;
        for pc in (0..self.code.len()).rev() {
            if self.gone[pc] {
                stays[pc] = stays[pc + 1];
                continue;
            }
            let words = 1 + usize::from(self.code[pc].code.has_aux());
            let to = match self.code[pc].code {
                LOP_JUMP | LOP_JUMPX | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN
                | LOP_JUMPXEQKS => target(&self.code, pc),
                _ => None,
            };
            if to.is_some_and(|to| to > pc + words && stays[to] == stays[pc + words]) {
                self.take(pc, words);
                stays[pc] = stays[pc + words];
                some = true;
            }
        }
        some
    }

    /// Take out every value that something asked for before and nothing does now.
    fn idle(&mut self, uses: &[Use], before: &[Regs], pure: &dyn Fn(usize, Word) -> bool) -> bool {
        let live = Body::live(uses);
        let mut some = false;
        for pc in 0..self.code.len() {
            let (word, reg) = (self.code[pc], usize::from(self.code[pc].a));
            if !self.gone[pc]
                && uses[pc].writes.has(reg)
                && !live[pc].has(reg)
                && before[self.from[pc] as usize].has(reg)
                && pure(self.from[pc] as usize, word)
            {
                self.take(pc, uses[pc].next() - pc);
                some = true;
            }
        }
        some
    }

    /// The code that is left, and of each word the one it was.
    pub fn done(mut self, body: &Body<'_, '_>, before: &[Regs], pure: &dyn Fn(usize, Word) -> bool) -> Option<(Vec<Word>, Vec<u32>)> {
        loop {
            let uses = body.uses(&self.code, &self.gone)?;
            if !(self.join() | self.idle(&uses, before, pure)) {
                break;
            }
        }
        let stays = self.stays();
        let mut place = vec![0_u32; self.code.len() + 1];
        for pc in 0..self.code.len() {
            place[pc + 1] = place[pc] + u32::from(!self.gone[pc]);
        }
        let lands = |pc: usize| i64::from(place[stays[pc] as usize]);
        let mut code = Vec::with_capacity(place[self.code.len()] as usize);
        let mut from = Vec::with_capacity(code.capacity());
        for pc in (0..self.code.len()).filter(|&pc| !self.gone[pc]) {
            let mut word = self.code[pc];
            let skips = |to: usize| lands(to) - i64::from(place[pc]) - 1;
            match word.code {
                LOP_LOADB if word.c == 0 => {}
                LOP_LOADB | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                    word.c = u8::try_from(skips(pc + 1 + usize::from(word.c))).ok()?;
                }
                LOP_JUMPX => {
                    let [a, b, c, _] = i32::try_from(skips(target(&self.code, pc)?)).ok()?.to_le_bytes();
                    (word.a, word.b, word.c) = (a, b, c);
                }
                code if jumps(code) => {
                    // Not over a longer jump: that is another word.
                    let to = (pc + 1).checked_add_signed(word.d() as isize)?;
                    [word.b, word.c] = i16::try_from(skips(to)).ok()?.to_le_bytes();
                }
                _ => {}
            }
            code.push(word);
            from.push(self.from[pc]);
        }
        Some((code, from))
    }
}

/// Where a block may go on.
pub(super) fn leads(exit: Exit) -> [u32; 2] {
    match exit {
        Exit::Goto(to) => [to, NONE],
        Exit::Test { taken, next, .. } => [taken, next],
        Exit::Enter { body, step, out, .. } => [if body == NONE { step } else { body }, out],
        Exit::Step { body, out, .. } => [body, out],
        Exit::Leave => [NONE; 2],
    }
}

/// By block: whether something leads there, whatever the tests say.
fn reached(blocks: &Blocks<'_>) -> Vec<bool> {
    let mut reached = vec![false; blocks.all.len()];
    let mut open = vec![0];
    while let Some(at) = open.pop() {
        if at != NONE && !std::mem::replace(&mut reached[at as usize], true) {
            open.extend(leads(blocks.all[at as usize].exit));
        }
    }
    reached
}

/// Whether an operation has the offset of a jump in its first word.
fn jumps(code: OpCode) -> bool {
    matches!(
        code,
        LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ
            | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS
            | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORGLOOP
    )
}
