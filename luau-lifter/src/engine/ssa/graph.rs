//! Blocks and edges, what control reaches, and which registers a loop changes.

use super::{kinds::USUAL, operands::clobbered, *};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Registers([u64; 4]);

impl Registers {
    pub fn insert(&mut self, reg: u8) {
        self.0[usize::from(reg >> 6)] |= 1 << (reg & 63);
    }

    /// All from one on.
    fn insert_from(&mut self, reg: u8) {
        for (at, word) in self.0.iter_mut().enumerate().skip(usize::from(reg >> 6)) {
            *word |= if at == usize::from(reg >> 6) { u64::MAX << (reg & 63) } else { u64::MAX };
        }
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

/// For a block that no jump ends.
pub(super) const NO_JUMP: u32 = u32::MAX;

impl Builder<'_, '_> {
    /// Whether a block begins at a word.
    pub(super) fn leads(&self, pc: u32) -> bool {
        self.work.lead[pc as usize / 64] >> (pc % 64) & 1 != 0
    }

    pub(super) fn graph(&mut self) -> Result<(), Fault> {
        let words = self.ir.code.len() as u32;
        let (ir, work) = (&mut self.ir, &mut *self.work);
        work.starts.clear();
        work.ends.clear();
        // A loop starts at the first word, so what enters the function needs a
        // block of its own before it.
        self.entry = work.loops.iter().any(|lasting| lasting.head == 0);
        if self.entry {
            work.starts.push(0);
        }
        work.lead[0] |= 1;
        work.rank.clear();
        for (at, &leads) in work.lead.iter().enumerate() {
            work.rank.push(work.starts.len() as u32);
            let mut left = leads;
            while left != 0 {
                work.starts.push(at as u32 * 64 + left.trailing_zeros());
                left &= left - 1;
            }
        }
        if work.starts.last() == Some(&words) {
            work.starts.pop();
        }
        let blocks = work.starts.len();
        work.starts.push(words);
        // The block that begins at a word.
        let block_at = |pc: u32| {
            let below = work.lead[pc as usize / 64] & ((1 << (pc % 64)) - 1);
            BlockId(work.rank[pc as usize / 64] + below.count_ones())
        };
        ir.blocks.resize(blocks, Block {
            ops: Span::default(),
            out: Span::default(),
            into: Span::default(),
            joins: Span::default(),
            live: false,
            lands: 0,
        });
        ir.blocks[0].live = true;
        // Every edge but the jump back of a loop goes forwards, so what enters
        // a block has been seen before it.
        let mut looping = false;
        let mut next = 0;
        for at in 0..blocks {
            let source = BlockId(at as u32);
            let live = ir.blocks[at].live;
            let start = ir.edges.len();
            let jump = work.jumps.get(next).filter(|jump| jump.pc < work.starts[at + 1]);
            work.ends.push(if jump.is_some() { next as u32 } else { NO_JUMP });
            next += usize::from(jump.is_some());
            let mut falls = Some(EdgeKind::Next);
            if let Some(jump) = jump {
                falls = match jump.code {
                    LOP_RETURN | LOP_JUMP | LOP_JUMPBACK | LOP_LOADB => None,
                    _ => Some(EdgeKind::Fallthrough),
                };
                if jump.target != NOWHERE {
                    let kind = match (jump.form, jump.code) {
                        (Form::Step, _) => EdgeKind::Back,
                        (_, LOP_JUMP | LOP_LOADB) => EdgeKind::Jump,
                        _ => EdgeKind::Taken,
                    };
                    // A loop at the first word goes back behind the entry.
                    let target = block_at(jump.target);
                    if kind == EdgeKind::Back {
                        if live && !ir.blocks[target.index()].live {
                            return Err(Pc(jump.pc).fault("a loop that is not entered at its start"));
                        }
                        looping |= live;
                    } else if live && target <= source {
                        return Err(Pc(jump.pc).fault("a jump backwards that is no loop"));
                    }
                    ir.blocks[target.index()].live |= live;
                    ir.edges.push(Edge { source, target, kind });
                }
            }
            if let Some(kind) = falls {
                if at + 1 < blocks {
                    ir.blocks[at + 1].live |= live;
                    ir.edges.push(Edge { source, target: BlockId(at as u32 + 1), kind });
                } else if live {
                    return Err(Pc(words - 1).fault("control runs out of the function"));
                }
            }
            ir.blocks[at].out = Span::between(start, ir.edges.len());
        }
        self.entries();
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

    /// Where control goes on from each block, once the operations are there.
    pub(super) fn landings(&mut self) {
        for at in (0..self.ir.blocks.len()).rev() {
            let block = self.ir.blocks[at];
            let last = OpId(block.ops.end - 1);
            let alone = || (block.ops.range()).all(|op| op == last.index() || self.ir.ops[op].form == Form::Dead);
            let lands = match self.ir.op(last).code {
                // One that goes back is dead.
                LOP_JUMP if alone() && self.ir.edges[block.out.start as usize].target.index() > at => {
                    self.ir.blocks[self.ir.edges[block.out.start as usize].target.index()].lands
                }
                LOP_RETURN if alone() => self.given(self.ir.op(last).pc.0),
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
        work.written.resize(count, None);
        work.carried.clear();
        work.carried.resize(count, Registers::default());
        work.part.clear();
        work.part.extend(0..count as u32);
        let written = |work: &mut Workspace, block: u32| {
            work.written[block as usize].unwrap_or_else(|| written(ir, work, block as usize))
        };
        let mut todo = std::mem::take(&mut work.todo);
        for (at, block) in ir.blocks.iter().enumerate().filter(|(_, block)| block.live) {
            let step = match work.jumps.get(work.ends[at] as usize) {
                Some(jump) if jump.form == Form::Step => *jump,
                _ => continue,
            };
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
                round.add(&written(work, of));
                for &edge in ir.entries(BlockId(of)) {
                    let source = find(&mut work.part, ir.edges[edge.index()].source.0);
                    if source == head.0 {
                        continue;
                    }
                    if source < head.0 || source > at as u32 {
                        return Err(Pc(step.pc).fault("a loop that is entered in the middle"));
                    }
                    work.part[source as usize] = head.0;
                    todo.push(source);
                }
            }
            round.add(&written(work, head.0));
            work.written[head.index()] = Some(round);
            // The variables of a generic `for` are made anew on every trip.
            let word = ir.code[step.pc as usize];
            if word.code == LOP_FORGLOOP {
                (word.a + 3..word.a + 3 + word.aux as u8).for_each(|reg| round.remove(reg));
            }
            work.carried[head.index()].add(&round);
        }
        work.todo = todo;
        Ok(())
    }
}

/// The registers something writes in a block, as far as they still hold it
/// where it ends.
fn written(ir: &Ir<'_>, work: &Workspace, block: usize) -> Registers {
    let mut all = Registers::default();
    let write = |all: &mut Registers, (first, count): (u8, u8), kept: &[Reg]| {
        for reg in (first..first.saturating_add(count)).filter(|&reg| kept.is_empty() || !kept.contains(&Reg(reg))) {
            all.insert(reg);
        }
    };
    let (mut pc, end) = (work.starts[block] as usize, work.starts[block + 1] as usize);
    let mut copies = &ir.restored[ir.restored.partition_point(|copy| copy.start.index() < pc)..];
    while pc < end {
        if let [copy, others @ ..] = copies && copy.start.index() == pc {
            copy.results.iter().for_each(|&Reg(reg)| write(&mut all, (reg, 1), &[]));
            for &word in &ir.code[pc..copy.end.index()] {
                write(&mut all, clobbered(word), &copy.keeps);
            }
            (pc, copies) = (copy.end.index(), others);
            continue;
        }
        let word = ir.code[pc];
        pc += USUAL[word.code as usize].words as usize;
        match word.code {
            // The call has its results.
            LOP_NAMECALL | LOP_NAMECALLUDATA => {}
            // What runs has its own registers there, and so has a generic `for`,
            // whose step calls.
            LOP_CALL | LOP_CALLFB | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => all.insert_from(word.a),
            LOP_GETVARARGS if word.b == 0 => all.insert_from(word.a),
            LOP_FORNLOOP | LOP_FORGLOOP => {}
            _ => write(&mut all, clobbered(word), &[]),
        }
    }
    all
}
