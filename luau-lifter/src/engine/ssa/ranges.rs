//! Which recorded variable a value is. A definition inside a range belongs to
//! it, and so does what the register holds where the range begins: the value of
//! the initializer.

use super::{values::*, *};

impl Builder<'_, '_> {
    pub(super) fn start_ranges(&mut self) {
        let work = &mut *self.work;
        work.active.clear();
        work.next_range = 0;
        work.next_event = u32::MAX;
        if let Some(first) = self.ir.ranges.first() {
            work.active.resize(usize::from(self.function.max_stack_size), RangeId::NONE);
            work.next_event = first.start.0;
        }
    }

    /// Open the ranges that begin at an operation or above it.
    pub(super) fn arrive(&mut self, op: Op) {
        self.note_places(op.pc);
        let (ir, work) = (&mut self.ir, &mut *self.work);
        while let Some(range) = ir.ranges.get(work.next_range).filter(|range| range.start <= op.pc) {
            let id = RangeId(work.next_range as u32);
            work.next_range += 1;
            if range.owner != id || range.end <= op.pc {
                continue;
            }
            work.active[usize::from(range.reg.0)] = id;
            // Native code counts the initializer as inside.
            if !range.native {
                match self.held[self.start + usize::from(range.reg.0)] {
                    UNSET => {}
                    held if held >= WAITING => work.meetings[(held ^ WAITING) as usize].range = id,
                    held => ir.values[held as usize].range = id,
                }
            }
        }
        let range = ir.ranges.get(work.next_range).map(|range| range.start);
        let place = work.entered.get(work.next_entered).map(|place| place.pc);
        work.next_event = range.into_iter().chain(place).min().map_or(u32::MAX, |pc| pc.0);
    }
}
