//! A call put back over the code Luau copied there. It reads values, not
//! registers: what an argument was may be long overwritten where the call
//! stands.

use super::{decode::Word, operands::clobbered, values::*, *};

/// A register whose value is asked for where a block begins.
#[derive(Clone, Copy)]
pub(super) struct Entered {
    pub pc: Pc,
    reg: Reg,
    held: Held,
}

impl Builder<'_, '_> {
    pub(super) fn start_places(&mut self) {
        let work = &mut *self.work;
        work.entered.clear();
        for argument in self.ir.restored.iter().flat_map(|call| &call.arguments) {
            if let Place::Entered { pc, reg } = *argument {
                work.entered.push(Entered { pc, reg, held: UNSET });
            }
        }
        work.entered.sort_unstable_by_key(|place| (place.pc, place.reg));
        work.next_entered = 0;
        if let Some(first) = work.entered.first() {
            work.next_event = work.next_event.min(first.pc.0);
        }
    }

    /// Keep what the registers hold where an operation begins, if a call asks.
    pub(super) fn note_places(&mut self, pc: Pc) {
        let work = &mut *self.work;
        while let Some(place) = work.entered.get_mut(work.next_entered).filter(|place| place.pc <= pc) {
            if place.pc == pc {
                place.held = self.regs.get(place.reg.0);
            }
            work.next_entered += 1;
        }
    }

    /// The call that stands for the copy at the word at hand. The word behind it.
    pub(super) fn called(&mut self, at: usize) -> Result<u32, Fault> {
        let here = self.pc;
        self.op = OpId(self.ir.ops.len() as u32);
        let reads = self.ir.reads.len();
        let call = &self.ir.restored[at];
        let bad = || here.fault("a value no call can be given");
        let made = |ir: &Ir, pc: Pc| ir.by_pc.get(pc.index()).map(|&op| *ir.op(op)).filter(|op| op.pc == pc && pc < here);
        if let Callee::Made(pc) = call.callee {
            let closure = made(&self.ir, pc).filter(|op| op.closure.known() || call.member.is_some()).ok_or_else(bad)?;
            self.take(closure.writes.start);
        }
        for argument in &call.arguments {
            let value = match *argument {
                Place::Made { pc, reg } => {
                    let op = made(&self.ir, pc).ok_or_else(bad)?;
                    let value = op.writes.range().find(|&value| self.ir.values[value].reg == reg).ok_or_else(bad)?;
                    value as u32
                }
                Place::Entered { pc, reg } => {
                    let index = self.work.entered.binary_search_by_key(&(pc, reg), |place| (place.pc, place.reg));
                    self.work.entered[index.expect("noted at the start")].held
                }
                _ => continue,
            };
            self.take(value);
        }
        // Whatever else the copy leaves in registers is its own.
        for &word in &self.ir.code[here.index()..call.end.index()] {
            let (first, count) = clobbered(Word::from(word));
            for reg in (first..first.saturating_add(count)).filter(|&reg| !call.keeps.contains(&Reg(reg))) {
                self.regs.clear(reg);
            }
        }
        let writes = self.ir.values.len();
        for &reg in &call.results {
            let value = self.make(reg, Kind::Unknown);
            if reg.0 != u8::MAX {
                self.regs.set(reg.0, value.0);
            }
        }
        let demand = match call.results.len() {
            0 => Demand::Discard,
            1 => Demand::One,
            count => Demand::Fixed(count as u8),
        };
        if let Some(fault) = self.unset {
            return Err(fault);
        }
        let produces = self.pack(self.op, demand);
        let op = self.call_of(at as u32);
        let (reads, writes) = (Span::between(reads, self.ir.reads.len()), Span::between(writes, self.ir.values.len()));
        self.push(Op { reads, writes, produces, ..op });
        Ok(op.end.0)
    }
}
