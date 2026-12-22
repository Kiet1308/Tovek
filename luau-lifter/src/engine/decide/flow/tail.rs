//! Jumps past code that follows. Only a `return` in the middle of a function
//! that Luau copied into another makes them, where no call was put back. The
//! exit goes to the end of its own statement, as everything in there can, and
//! what stands between there and the place it wants runs under a flag:
//!
//! ```lua
//! local found = false
//! for _, v in list do if v.id == id then r = v found = true break end end
//! if not found then r = make(id) end
//! ```
//!
//! That is right whatever the code is: an exit sets the flag and nothing else
//! does, the stretch is entered at its start alone, and an exit still gets out
//! of what is around it by the ways every statement there has.

use super::{region::Frame, *};

/// A thousand real scripts have thirty flags together. Forged code with a jump
/// over the next one in every line would take hours.
const MOST: usize = 1000;

/// A stretch the exits skip, until the walk gets there.
#[derive(Clone, Copy)]
pub(super) struct Skipped {
    /// The frame whose statements it is part of.
    pub around: u32,
    pub first: u32,
    pub end: u32,
    pub next: u32,
}

impl Flow<'_, '_> {
    /// An exit behind the blocks `at..=last` to a place no statement leads to.
    pub(super) fn passes(&mut self, at: u32, last: u32, to: u32) -> Result<Leave, Fault> {
        let frames = &self.work.frames;
        // The arm above an `else` cannot get into it: that is no `else`.
        if let Some(frame) = frames.iter().find(|frame| frame.range == NONE && frame.first < to && to < frame.end) {
            self.work.flat.push(frame.first);
            self.work.again = true;
            return Err(self.fault(last, "a jump into an `else`"));
        }
        // Outwards to the list of statements that has the place.
        let innermost = frames.len() as u32 - 1;
        let (mut list, mut from, mut behind) = (innermost, at, last + 1);
        let next = loop {
            let frame = &frames[list as usize];
            if behind <= to && to < frame.end {
                break to;
            }
            if self.meets(to, frame.next) {
                break frame.end;
            }
            if list == 0 {
                return Err(self.fault(last, "control flow without a source form"));
            }
            (from, behind) = (frame.from, frame.behind);
            list = frame.around;
        };
        let flag = match self.work.flags.iter().position(|&flag| flag == (list, behind, to)) {
            Some(flag) => flag,
            None if self.work.flags.len() == MOST => return Err(self.fault(last, "more jumps past code than any source has")),
            None => {
                self.work.flags.push((list, behind, to));
                self.work.flags.len() - 1
            }
        };
        let how = How::Flag(VarId(flag as u32));
        let mut skipped = self.skip(list, from, behind, next, to, how);
        // On the way there: a `break` leaves the innermost loop with all that
        // is in it, any other rest is skipped as well.
        let mut path = innermost;
        let mut within = (at, last + 1);
        let mut rests = Vec::new();
        while path != list {
            let frame = self.work.frames[path as usize];
            rests.push((path, within));
            within = (frame.from, frame.behind);
            path = frame.around;
        }
        let first = rests.iter().position(|&(frame, _)| self.work.frames[frame as usize].body).map_or(0, |at| at + 1);
        for &(frame, (from, behind)) in &rests[first..] {
            let Frame { end, next, body, .. } = self.work.frames[frame as usize];
            skipped = if body {
                self.tail(from, behind, behind, How::Further(VarId(flag as u32)))
            } else {
                self.skip(frame, from, behind, end, next, how)
            }
            .or(skipped);
        }
        match skipped {
            Some(id) => Ok(Leave::Past(id)),
            // Nothing stands in between after all.
            None if first > 0 => {
                let exit = self.work.scopes[self.work.frames[innermost as usize].lasting as usize].exit;
                self.work.reached[exit as usize] = true;
                Ok(Leave::Break)
            }
            None => Err(self.fault(last, "a jump past nothing")),
        }
    }

    /// What follows a statement in its list, up to `end`, goes under a flag.
    fn skip(&mut self, list: u32, from: u32, behind: u32, end: u32, next: u32, how: How) -> Option<TailId> {
        let first = self.work.alive[behind as usize];
        if first >= end {
            return None;
        }
        self.work.reached[first as usize] = true;
        self.work.skipped.push(Skipped { around: list, first, end, next });
        self.tail(from, first, end, how)
    }

    fn tail(&mut self, body: u32, tail: u32, join: u32, how: How) -> Option<TailId> {
        let tail = Tail { body: BlockId(body), tail: BlockId(tail), join: BlockId(join), how };
        let at = self.plan.tails.iter().position(|&other| other == tail).unwrap_or_else(|| {
            self.plan.tails.push(tail);
            self.plan.tails.len() - 1
        });
        Some(TailId(at as u32))
    }
}
