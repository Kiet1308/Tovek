//! Variables that closures share. CAPTURE REF opens a cell on a register, and
//! until CLOSEUPVALS every value written there goes into it, whoever reads it:
//! all of them are one variable of the source. Between two closes the register
//! holds another variable.

use super::{Operands, webs::Webs};
use crate::{engine::ssa::*, op_code::OpCode::*};

#[derive(Default)]
pub(super) struct Cells {
    /// The registers some closure shares, in order.
    regs: Vec<Reg>,
    /// By block and place in `regs`: a value of the cell open at its end.
    open: Vec<ValueId>,
    /// The same at the operation at hand.
    now: Vec<ValueId>,
    /// (a value of it, first block of the loop): all turns of the loop share
    /// the cell, so the variable is declared above.
    pub kept: Vec<(ValueId, BlockId)>,
    /// Operations that make a table right in a cell that is open.
    pub tables: Vec<OpId>,
}

/// Mark what is in a cell, and join the values of each.
pub(super) fn find(ir: &Ir<'_>, operands: &mut Operands, webs: &mut Webs, cells: &mut Cells) {
    let Cells { regs, open, now, kept, tables } = cells;
    regs.clear();
    kept.clear();
    tables.clear();
    regs.extend(ir.captures.iter().filter_map(|capture| match *capture {
        Capture::Shared(value) => Some(ir.value(value).reg),
        _ => None,
    }));
    if regs.is_empty() {
        return;
    }
    regs.sort_unstable();
    regs.dedup();
    let width = regs.len();
    // By register, one above its place in `regs`: most writes go to none of them.
    let mut places = [0u16; 256];
    regs.iter().zip(1..).for_each(|(reg, above)| places[usize::from(reg.0)] = above);
    let place = |reg: Reg| usize::from(places[usize::from(reg.0)]).checked_sub(1);
    open.clear();
    open.resize(width * ir.blocks.len(), ValueId::NONE);
    let mut enter = |held: &mut ValueId, value: ValueId, webs: &mut Webs| {
        if held.known() {
            webs.join(*held, value);
        }
        operands.of[value.index()].shared = true;
        *held = value;
    };
    let loops = ir.edges.iter().any(|edge| edge.kind == EdgeKind::Back);
    let mut last = 0;
    // What is open at the end of a loop is open at its start, seen in the next
    // round. There are no more rounds than loops inside each other.
    loop {
        let mut known = 0;
        for (at, block) in ir.blocks.iter().enumerate().filter(|(_, block)| block.live) {
            let id = BlockId(at as u32);
            let start = at * width;
            now.clear();
            now.resize(width, ValueId::NONE);
            for &edge in ir.entries(id) {
                let source = ir.edges[edge.index()].source.index() * width;
                for (now, &there) in now.iter_mut().zip(&open[source..source + width]) {
                    if now.known() && there.known() {
                        webs.join(*now, there);
                    } else if there.known() {
                        *now = there;
                    }
                }
            }
            if let Some(low) = ir.closed_above(id) {
                now[regs.partition_point(|&reg| reg < low)..].fill(ValueId::NONE);
            }
            for join in ir.joins(id) {
                if let Some(place) = place(ir.value(join).reg)
                    && now[place].known()
                {
                    enter(&mut now[place], join, webs);
                }
            }
            for (op, id) in ir.ops[block.ops.range()].iter().zip(block.ops.start..) {
                if let Effect::Close(low) = op.effect {
                    now[regs.partition_point(|&reg| reg < low)..].fill(ValueId::NONE);
                }
                for value in op.writes.range() {
                    if let Some(place) = place(ir.values[value].reg)
                        && now[place].known()
                    {
                        enter(&mut now[place], ValueId(value as u32), webs);
                        if matches!(op.code, LOP_NEWTABLE | LOP_DUPTABLE) {
                            tables.push(OpId(id));
                        }
                    }
                }
                if op.closure.known() {
                    for capture in ir.taken(op) {
                        if let Capture::Shared(value) = *capture
                            && let Some(place) = place(ir.value(value).reg)
                        {
                            enter(&mut now[place], value, webs);
                        }
                    }
                }
            }
            known += now.iter().filter(|value| value.known()).count();
            open[start..start + width].copy_from_slice(now);
        }
        if !loops || known == last {
            break;
        }
        last = known;
    }
    for edge in ir.edges.iter().filter(|edge| edge.kind == EdgeKind::Back && ir.block(edge.source).live) {
        let end = &open[edge.source.index() * width..][..width];
        kept.extend(end.iter().filter(|value| value.known()).map(|&value| (value, edge.target)));
    }
}
