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
                place.held = work.held[self.start + usize::from(place.reg.0)];
            }
            work.next_entered += 1;
        }
    }

    /// The operands and results of a restored call.
    pub(super) fn restore(&mut self, at: usize) -> Result<Demand, Fault> {
        let here = self.pc;
        let call = &self.ir.restored[at];
        let bad = || here.fault("a value no call can be given");
        let made = |ir: &Ir, pc: Pc| ir.by_pc.get(pc.index()).map(|&op| *ir.op(op)).filter(|op| op.pc == pc && pc < here);
        if let Callee::Made(pc) = call.callee {
            let closure = made(&self.ir, pc).filter(|op| op.closure.known()).ok_or_else(bad)?;
            self.ir.reads.push(ValueId(closure.writes.start));
        }
        for argument in &call.arguments {
            let value = match *argument {
                Place::Made { pc, reg } => {
                    let op = made(&self.ir, pc).ok_or_else(bad)?;
                    let value = op.writes.range().find(|&value| self.ir.values[value].reg == reg).ok_or_else(bad)?;
                    ValueId(value as u32)
                }
                Place::Restored { call: earlier, result } => {
                    let earlier = self.ir.restored.get(earlier as usize).ok_or_else(bad)?;
                    let op = made(&self.ir, earlier.start).ok_or_else(bad)?;
                    let value = op.writes.start + u32::from(result);
                    ValueId(op.writes.contains(value as usize).then_some(value).ok_or_else(bad)?)
                }
                Place::Entered { pc, reg } => {
                    let index = self.work.entered.binary_search_by_key(&(pc, reg), |place| (place.pc, place.reg));
                    let held = self.work.entered[index.expect("noted at the start")].held;
                    if held < WAITING { ValueId(held) } else { self.want(held) }
                }
                _ => continue,
            };
            self.ir.reads.push(value);
        }
        // Whatever else the copy leaves in registers is its own.
        for &word in &self.ir.code[here.index()..call.end.index()] {
            let (first, count) = clobbered(Word::from(word));
            for reg in first..first.saturating_add(count) {
                self.work.held[self.start + usize::from(reg)] = UNSET;
            }
        }
        for &reg in &call.results {
            let value = self.make(reg);
            if reg.0 != u8::MAX {
                self.work.held[self.start + usize::from(reg.0)] = value.0;
            }
        }
        Ok(match call.results.len() {
            0 => Demand::Discard,
            1 => Demand::One,
            count => Demand::Fixed(count as u8),
        })
    }
}
