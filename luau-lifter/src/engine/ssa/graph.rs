//! Blocks and edges, what control reaches, and which registers a loop changes.

use super::{decode::*, operands::{changed, clobbered}, *};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Registers([u64; 4]);

impl Registers {
    pub fn insert(&mut self, reg: u8) {
        self.0[usize::from(reg >> 6)] |= 1 << (reg & 63);
    }

    pub fn has(&self, reg: u8) -> bool {
        self.0[usize::from(reg >> 6)] >> (reg & 63) & 1 != 0
    }

    fn remove(&mut self, reg: u8) {
        self.0[usize::from(reg >> 6)] &= !(1 << (reg & 63));
    }

    pub fn is_empty(&self) -> bool {
        self.0 == [0; 4]
    }

    fn add(&mut self, other: &Self) {
        for (word, other) in self.0.iter_mut().zip(other.0) {
            *word |= other;
        }
    }
}

impl Builder<'_, '_> {
    pub(super) fn graph(&mut self) -> Result<(), Fault> {
        let (ir, work) = (&mut self.ir, &mut *self.work);
        // The first operation of a block knows it now, the others when their
        // values are made.
        let start = |ir: &mut Ir, at: OpId| {
            if let Some(last) = ir.blocks.last_mut() {
                last.ops.end = at.0;
            }
            ir.ops[at.index()].block = BlockId(ir.blocks.len() as u32);
            ir.blocks.push(Block {
                ops: Span { start: at.0, end: ir.ops.len() as u32 },
                out: Span::default(),
                into: Span::default(),
                live: at.0 == 0,
                lands: 0,
            });
        };
        start(ir, OpId(0));
        for pc in (0..ir.code.len()).filter(|&pc| work.lead[pc]) {
            let at = ir.by_pc[pc];
            if at.0 != 0 && ir.op(at).pc.index() == pc {
                start(ir, at);
            }
        }
        // Every edge but the jump back of a loop goes forwards, so what enters
        // a block has been seen before it.
        let mut looping = false;
        for at in 0..ir.blocks.len() {
            let source = BlockId(at as u32);
            let live = ir.blocks[at].live;
            let last = OpId(ir.blocks[at].ops.end - 1);
            let op = *ir.op(last);
            let target = work.exits[last.index()];
            let start = ir.edges.len();
            if target != NOWHERE {
                let landed = ir.op(ir.by_pc[target as usize]);
                // A loop at the first word goes back behind the entry.
                if landed.pc.0 != target {
                    return Err(op.pc.fault("a jump into an operation"));
                }
                let kind = match op.form {
                    Form::Step => EdgeKind::Back,
                    _ if matches!(op.code, LOP_JUMP | LOP_LOADB) => EdgeKind::Jump,
                    _ => EdgeKind::Taken,
                };
                let target = landed.block;
                if kind == EdgeKind::Back {
                    if live && !ir.blocks[target.index()].live {
                        return Err(op.pc.fault("a loop that is not entered at its start"));
                    }
                    looping |= live;
                } else if live && target <= source {
                    return Err(op.pc.fault("a jump backwards that is no loop"));
                }
                ir.blocks[target.index()].live |= live;
                ir.edges.push(Edge { source, target, kind });
            }
            let falls = match op.code {
                LOP_RETURN | LOP_JUMP | LOP_JUMPBACK => None,
                LOP_LOADB if target != NOWHERE => None,
                _ if target != NOWHERE => Some(EdgeKind::Fallthrough),
                _ => Some(EdgeKind::Next),
            };
            if let Some(kind) = falls {
                if at + 1 < ir.blocks.len() {
                    ir.blocks[at + 1].live |= live;
                    ir.edges.push(Edge { source, target: BlockId(at as u32 + 1), kind });
                } else if live {
                    return Err(op.pc.fault("control runs out of the function"));
                }
            }
            ir.blocks[at].out = Span::between(start, ir.edges.len());
        }
        self.entries();
        self.landings();
        if looping { self.loops() } else { Ok(()) }
    }

    /// The edges into each block, of those control can take.
    fn entries(&mut self) {
        let ir = &mut self.ir;
        for edge in &ir.edges {
            if ir.blocks[edge.source.index()].live {
                ir.blocks[edge.target.index()].into.end += 1;
            }
        }
        let mut start = 0;
        for block in &mut ir.blocks {
            let count = block.into.end;
            block.into = Span { start, end: start };
            start += count;
        }
        ir.into.resize(start as usize, EdgeId::NONE);
        for (at, edge) in ir.edges.iter().enumerate() {
            if ir.blocks[edge.source.index()].live {
                let into = &mut ir.blocks[edge.target.index()].into;
                ir.into[into.end as usize] = EdgeId(at as u32);
                into.end += 1;
            }
        }
    }

    fn landings(&mut self) {
        for at in (0..self.ir.blocks.len()).rev() {
            let block = self.ir.blocks[at];
            let last = OpId(block.ops.end - 1);
            let alone = || (block.ops.range()).all(|op| op == last.index() || self.ir.ops[op].form == Form::Dead);
            let lands = match self.ir.op(last).code {
                // One that goes back is dead.
                LOP_JUMP if alone() && self.ir.edges[block.out.start as usize].target.index() > at => {
                    self.ir.blocks[self.ir.edges[block.out.start as usize].target.index()].lands
                }
                LOP_RETURN if alone() => self.given(last),
                _ => at as u32,
            };
            self.ir.blocks[at].lands = lands;
        }
    }

    /// Of each loop, the registers something writes on a way round. Inner loops
    /// end first; one that is done counts as its first block, so no block is
    /// looked at for more than one loop.
    fn loops(&mut self) -> Result<(), Fault> {
        let (ir, work) = (&self.ir, &mut *self.work);
        let count = ir.blocks.len();
        work.written.clear();
        work.written.resize(count, Registers::default());
        work.carried.clear();
        work.carried.resize(count, Registers::default());
        work.part.clear();
        work.part.extend(0..count as u32);
        for (block, written) in ir.blocks.iter().zip(&mut work.written) {
            for op in &ir.ops[block.ops.range()] {
                let (first, many) = changed(ir.code, op);
                (first..first.saturating_add(many)).for_each(|reg| written.insert(reg));
                if let Form::Restored(at) = op.form {
                    let call = &ir.restored[at as usize];
                    call.results.iter().for_each(|reg| written.insert(reg.0));
                    for &word in &ir.code[op.pc.index()..op.end.index()] {
                        let (first, many) = clobbered(Word::from(word));
                        let changed = (first..first.saturating_add(many)).filter(|&reg| !call.keeps.contains(&Reg(reg)));
                        changed.for_each(|reg| written.insert(reg));
                    }
                }
            }
        }
        let mut todo = std::mem::take(&mut work.todo);
        for (at, block) in ir.blocks.iter().enumerate() {
            let step = OpId(block.ops.end - 1);
            if !block.live || ir.op(step).form != Form::Step {
                continue;
            }
            let head = ir.edges[block.out.start as usize].target;
            let find = |part: &mut [u32], mut of: u32| {
                while part[of as usize] != of {
                    part[of as usize] = part[part[of as usize] as usize];
                    of = part[of as usize];
                }
                of
            };
            let mut round = Registers::default();
            todo.clear();
            let latch = find(&mut work.part, at as u32);
            if latch != head.0 {
                work.part[latch as usize] = head.0;
                todo.push(latch);
            }
            while let Some(of) = todo.pop() {
                round.add(&work.written[of as usize]);
                for &edge in ir.entries(BlockId(of)) {
                    let source = find(&mut work.part, ir.edges[edge.index()].source.0);
                    if source == head.0 {
                        continue;
                    }
                    if source < head.0 || source > at as u32 {
                        return Err(ir.op(step).pc.fault("a loop that is entered in the middle"));
                    }
                    work.part[source as usize] = head.0;
                    todo.push(source);
                }
            }
            round.add(&work.written[head.index()]);
            work.written[head.index()] = round;
            // The variables of a generic `for` are made anew on every trip.
            let word = Word::from(ir.word(step));
            if word.code == LOP_FORGLOOP {
                (word.a + 3..word.a + 3 + word.aux as u8).for_each(|reg| round.remove(reg));
            }
            work.carried[head.index()].add(&round);
        }
        work.todo = todo;
        Ok(())
    }
}
