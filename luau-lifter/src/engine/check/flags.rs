//! Jumps past code: `found = true`, and further on `if not found then ... end`
//! or `if found then break end`. A flag is a variable the bytecode does not
//! have, so there is nothing to compare it with. But the program sets it at
//! known places alone, so wherever it is asked its value has to be known. Then
//! a way through the program goes on behind the question at once, and where
//! that ends is compared with the bytecode as for any other jump.

use super::*;

/// A question about a flag that is still to come.
#[derive(Clone, Copy)]
pub(super) struct Guard {
    flag: VarId,
    /// The block it stands in front of, and where control goes on if the flag
    /// is set.
    at: u32,
    behind: u32,
    /// The block behind the statements it guards; none if it is a `break`.
    join: u32,
    /// The lists and the loops that were open where the flag was still not set.
    frames: usize,
    rounds: usize,
    pub begun: bool,
}

impl Checker<'_, '_> {
    /// The next stretch of the program with jumps out of it begins here.
    pub(super) fn open_tail(&mut self) -> Result<(), Fault> {
        let tails = &self.plan.tails;
        let Tail { body, tail, join, how } = tails[self.next_tail];
        let at = self.ir.end(body);
        let (flag, further) = match how {
            How::Flag(flag) => (flag, false),
            How::Further(flag) => (flag, true),
            _ => return self.fault(at, "a jump past code"),
        };
        let other = |flag: &Var| flag.home != Home::At(OpId::NONE);
        if self.plan.vars.get(flag.index()).is_none_or(other) || self.work.vars[flag.index()].values != 0 || tail < body || join < tail {
            return self.fault(at, "a flag that is another variable too");
        }
        if join.0 > self.top().end {
            return self.fault(at, "a stretch that is skipped ends in another statement");
        }
        let earlier = tails[..self.next_tail].iter().any(|tail| tail.how == How::Flag(flag));
        if !further && !earlier {
            self.declare(flag, at)?;
            self.set_flag(flag, false);
        }
        if !self.work.vars[flag.index()].declared {
            return self.fault(at, "a flag that is not there yet");
        }
        self.next_tail += 1;
        let behind = if further {
            self.work.rounds.last().map(|round| round.exit).ok_or(self.ir.op(at).pc.fault("a jump out of no loop"))?
        } else {
            self.onward(join.0)
        };
        let begins = self.work.alive[tail.index()];
        // If nothing in it ever runs there is nothing to ask.
        let empty = !further && begins >= join.0;
        self.work.guards.push(Guard {
            flag,
            at: if empty { NONE } else { begins },
            behind,
            join: if further { NONE } else { join.0 },
            frames: self.work.frames.len(),
            rounds: self.work.rounds.len(),
            begun: further || empty,
        });
        Ok(())
    }

    /// The statements under the question that stands in front of a block. If
    /// there are several, each has the next one inside.
    pub(super) fn begin_guard(&mut self, block: u32) -> Result<(), Fault> {
        let around = self.work.frames.len();
        for index in 0..self.work.guards.len() {
            let Guard { at, join, frames, begun, .. } = self.work.guards[index];
            if begun || at > block {
                continue;
            }
            if at < block || frames != around || join > self.top().end {
                let first = OpId(self.ir.blocks[at as usize].ops.start);
                return self.fault(first, "a stretch that is skipped begins in another statement");
            }
            // What is skipped from here on may be all that something else jumps
            // out of: then the question about it stands in there.
            while self.plan.tails.get(self.next_tail).is_some_and(|tail| tail.body.0 == block && join <= tail.tail.0) {
                self.open_tail()?;
            }
            self.work.guards[index].begun = true;
            self.guarded(join);
        }
        Ok(())
    }

    /// Whether a jump past a tail is a `break`: a loop began since then.
    pub(super) fn breaks(&self, id: TailId) -> bool {
        self.work.rounds.len() > self.work.guards[id.index()].rounds
    }

    /// `flag = true` at a jump. Gives where the program goes on from there.
    pub(super) fn exit_past(&mut self, id: TailId, from: OpId, next: u32) -> Result<u32, Fault> {
        let Some(&Guard { flag, .. }) = self.work.guards.get(id.index()) else {
            return self.fault(from, "a jump past code that is not there yet");
        };
        self.set_flag(flag, true);
        Ok(if self.breaks(id) { self.work.rounds.last().expect("a loop").exit } else { next })
    }

    /// Where control goes on in front of a block, over all questions there.
    pub(super) fn past_guards(&mut self, mut to: u32, from: OpId) -> Result<u32, Fault> {
        let mut index = 0;
        while let Some(&Guard { flag, at, behind, .. }) = self.work.guards.get(index) {
            index += 1;
            // One that is out of scope was asked before.
            if at != to || !self.work.vars[flag.index()].declared {
                continue;
            }
            match self.flag(flag) {
                Some(false) => {}
                // The next question stands further down.
                Some(true) => (to, index) = (behind, 0),
                None => return self.fault(from, "a flag that may be set or not"),
            }
        }
        Ok(to)
    }

    /// The flag of a tail as it was before a jump out of it.
    pub(super) fn reset_flag(&mut self, id: TailId) {
        self.set_flag(self.work.guards[id.index()].flag, false);
    }
}
