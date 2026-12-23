//! Which recorded variable a value is. A definition inside a range belongs to
//! it, and so does what the register holds where the range begins: the value of
//! the initializer.
//!
//! Native code records where the register was taken, above the initializer. So
//! the values that only go into the next one are taken out again: `local x =
//! a.b.c` writes its register twice.

use super::{values::*, *};
use crate::deserializer::function::DebugLocal;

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
    pub(super) fn arrive(&mut self, op: &Op) {
        // The entry before a loop at the first word has no word of its own.
        if op.pc != op.end {
            self.note_places(op.pc);
        }
        let (ir, work) = (&mut self.ir, &mut *self.work);
        while let Some(range) = ir.ranges.get(work.next_range).filter(|range| range.start <= op.pc) {
            let id = RangeId(work.next_range as u32);
            work.next_range += 1;
            let gone = range.end <= op.pc && range.start < op.pc;
            if range.owner != id || gone || in_copy(self.program, ir.restored, ir.ranges, id) {
                continue;
            }
            if range.start < range.end {
                work.active[usize::from(range.reg.0)] = id;
            }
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

    /// Take the operands of initializers out of the ranges of native code.
    pub(super) fn trim_ranges(&mut self) {
        let ir = &mut self.ir;
        if !ir.ranges.first().is_some_and(|range| range.native) {
            return;
        }
        let made = &mut self.work.made;
        made.clear();
        for (at, value) in ir.values.iter().enumerate().filter(|(_, value)| value.range.known()) {
            // A join is made before the first operation of its block.
            let place = match value.definition {
                Definition::Result(op) => op.0 * 2 + 1,
                Definition::Join { block, .. } => ir.block(block).ops.start * 2,
                Definition::Parameter => continue,
            };
            made.push((value.range, place, ValueId(at as u32)));
        }
        made.sort_unstable();
        for variable in made.chunk_by(|a, b| a.0 == b.0) {
            let mut meeting = 0;
            for (at, pair) in variable.windows(2).enumerate() {
                while meeting <= at || variable.get(meeting).is_some_and(|made| ir.maker(made.2).is_some()) {
                    meeting += 1;
                }
                if !goes_into(ir, pair[0].2, pair[1].2, variable.get(meeting).map(|made| made.2)) {
                    break;
                }
                ir.values[pair[0].2.index()].range = RangeId::NONE;
            }
        }
    }
}

/// Whether a value of a register is a part of the expression that computes the
/// next one. `meeting`: the next join of the register.
fn goes_into(ir: &Ir<'_>, id: ValueId, next: ValueId, meeting: Option<ValueId>) -> bool {
    let value = ir.value(id);
    let next_maker = ir.maker(next);
    // A numeric loop whose variable is written copies it first.
    let counter = |copy: &Op| {
        let from = ir.maker(ir.reads[copy.reads.start as usize]);
        from.is_some_and(|from| ir.op(from).code == LOP_FORNPREP)
    };
    if ir.maker(id).is_some_and(|maker| ir.op(maker).code == LOP_MOVE && counter(ir.op(maker))) {
        return false;
    }
    if value.reads == 1 {
        let block = |op: OpId| ir.op(op).block;
        let test = ir.op(value.reader);
        // `a and b`: tested where it was made, and never seen again but as the
        // whole value. On a line of its own the next one is a statement.
        if matches!(test.code, LOP_JUMPIF | LOP_JUMPIFNOT) {
            let beside = match value.definition {
                Definition::Result(maker) => maker.0 + 1 == value.reader.0,
                Definition::Join { block, .. } => ir.block(block).ops.start == value.reader.0,
                Definition::Parameter => false,
            };
            return beside && next_maker.is_none_or(|maker| ir.line(maker) <= ir.line(value.reader));
        }
        if value.joined != 0 {
            return false;
        }
        let Some(maker) = next_maker else { return false };
        // Through temporaries, each read once.
        let mut reader = value.reader;
        while reader < maker && block(reader) == block(maker) {
            let made = ir.op(reader).writes;
            let [result] = &ir.values[made.range()] else { return false };
            if result.reads != 1 || result.joined != 0 {
                return false;
            }
            reader = result.reader;
        }
        return reader == maker;
    }
    // The value of an arm: another way leads around it to where they meet.
    let (Definition::Result(maker), Some(meeting)) = (value.definition, meeting) else { return false };
    let Definition::Join { block: to, .. } = ir.value(meeting).definition else { return false };
    let from = ir.op(maker).block;
    value.reads == 0
        && value.joined != 0
        && (from.0 + 1..=to.0)
            .any(|at| ir.entries(BlockId(at)).iter().any(|edge| ir.edges[edge.index()].source < from))
}

/// How many words can stand between the arguments of a copy and its code: the
/// constants among them, and room for the results.
const LOADS: u32 = 8;

/// Whether a range is a variable of a function whose copy a call stands for.
fn in_copy(program: &Program<'_>, restored: &[Restored], ranges: &[Range], id: RangeId) -> bool {
    let range = &ranges[id.index()];
    let above = restored.partition_point(|call| call.start <= range.start);
    let inside = |call: &Restored| range.end <= call.end || call.start < range.start && range.start < call.end;
    if above != 0 && inside(&restored[above - 1]) {
        return true;
    }
    // A parameter begins above the copy, and lasts until the results are moved
    // to their places. A local of the caller can end there too, but begins
    // somewhere else or is not called so. Without names it reads as well in its
    // place.
    let last = restored.partition_point(|call| call.start < range.end);
    let Some(call) = last.checked_sub(1).map(|at| &restored[at]) else { return false };
    if call.start < range.start || range.end.0 > call.end.0 + call.results.len() as u32 {
        return false;
    }
    if range.native {
        let given = |place: &Place| matches!(*place, Place::Made { pc, reg } if reg == range.reg && pc >= range.start);
        // That of a variable the caller hands over is another one, around it.
        let mut within = ranges[id.index() + 1..].iter().take_while(|other| other.start < call.end);
        return call.arguments.iter().any(given) && !within.any(|other| other.owner == id && other.start >= call.start);
    }
    let helper = program.function(call.helper);
    let named = |local: &DebugLocal| local.name_index == range.name as usize && local.register < helper.num_parameters;
    range.name != 0 && call.start.0 - range.start.0 <= LOADS && helper.debug_locals.iter().any(named)
}
