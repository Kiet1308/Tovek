//! What every register holds, followed through the blocks in order. All that
//! enters a block is known when it begins, but for the jump back of a loop, and
//! the graph told which registers that one changes. So a join is made only
//! where two values meet, and only if something reads it.

use super::{decode::*, kinds::USUAL, operands::{Frame, operands, simple}, *};

/// A register holds the value of this number, or a join that waits for a reader
/// ([`WAITING`] and its place in [`Workspace::meetings`]), or [`UNSET`].
pub(super) type Held = u32;

pub(super) const WAITING: u32 = 1 << 31;
/// Nothing Luau reads: never written, or private to a loop.
pub(super) const UNSET: u32 = u32::MAX;

/// Different values meet in a register where a block begins.
#[derive(Clone, Copy)]
pub(super) struct Meeting {
    block: BlockId,
    reg: Reg,
    pub range: RangeId,
    /// Its value, once something reads it.
    value: ValueId,
}

/// By block and register: a gigabyte for what follows from it. The largest
/// real functions have a hundredth of that.
const MOST_HELD: usize = 1 << 26;

/// An open pack and the register it starts at.
#[derive(Clone, Copy)]
struct Open {
    pack: PackId,
    base: u8,
}

impl Frame for Builder<'_, '_> {
    #[inline(always)]
    fn read(&mut self, reg: u8) {
        self.take(self.held[self.start + usize::from(reg)]);
    }

    #[inline(always)]
    fn write(&mut self, reg: u8) {
        let value = self.make(Reg(reg), self.kind);
        self.held[self.start + usize::from(reg)] = value.0;
    }
}

impl Builder<'_, '_> {
    /// The operation at hand reads a value.
    #[inline(always)]
    pub(super) fn take(&mut self, held: Held) {
        if let Some(value) = self.ir.values.get_mut(held as usize) {
            value.reads += u32::from(value.reader != self.op);
            value.reader = self.op;
        } else {
            self.want(held);
        }
        self.ir.reads.push(ValueId(held));
    }

    /// Something reads a join, or a register that holds nothing.
    fn want(&mut self, held: Held) {
        if held == UNSET {
            self.unset = true;
            return;
        }
        let at = held ^ WAITING;
        let join = &mut self.work.meetings[at as usize];
        if !join.value.known() {
            join.value = ValueId(0);
            self.work.wanted.push(at);
        }
        self.work.loose.push((self.ir.reads.len() as u32, self.op));
    }

    /// A result of the operation at hand.
    #[inline(always)]
    pub(super) fn make(&mut self, reg: Reg, kind: Kind) -> ValueId {
        let id = ValueId(self.ir.values.len() as u32);
        let range = self.work.active.get(usize::from(reg.0)).copied().filter(|range| {
            range.known() && self.pc < self.ir.ranges[range.index()].end
        });
        self.ir.values.push(Value {
            reg,
            kind,
            definition: Definition::Result(self.op),
            reads: 0,
            reader: OpId::NONE,
            joined: 0,
            range: range.unwrap_or(RangeId::NONE),
        });
        id
    }

    pub(super) fn values(&mut self) -> Result<(), Fault> {
        let width = usize::from(self.function.max_stack_size);
        let size = width * self.ir.blocks.len();
        if size > MOST_HELD {
            return Err(Pc(0).fault("a function too large to follow its registers"));
        }
        self.held = std::mem::take(&mut self.work.held);
        if self.held.len() < size {
            self.held.resize(size, UNSET);
        }
        self.work.loose.clear();
        self.work.late.clear();
        self.library = self.program.proto(self.ir.proto()).loads_library;
        self.work.meetings.clear();
        self.work.wanted.clear();
        self.work.next_pair = 0;
        self.start_ranges();
        self.start_places();
        let mut open = None;
        for at in 0..self.ir.blocks.len() {
            let block = self.ir.blocks[at];
            if !block.live {
                let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
                for op in &mut self.ir.ops[block.ops.range()] {
                    op.block = BlockId(at as u32);
                    op.reads = Span::between(reads, reads);
                    op.writes = Span::between(writes, writes);
                }
                continue;
            }
            (self.start, self.block) = (at * width, BlockId(at as u32));
            self.enter(at, width);
            for op in block.ops.range() {
                self.step(OpId(op as u32), &mut open)?;
            }
            if let Some(Open { pack, .. }) = open {
                let producer = self.ir.packs[pack.index()].producer;
                return Err(self.ir.op(producer).pc.fault("open results that nothing takes"));
            }
        }
        self.ir.joins = self.ir.values.len() as u32;
        if !self.work.wanted.is_empty() {
            self.settle(width)?;
            self.kinds();
        }
        self.work.held = std::mem::take(&mut self.held);
        Ok(())
    }

    /// What the registers hold where a block begins.
    fn enter(&mut self, at: usize, width: usize) {
        let work = &mut *self.work;
        let ir = &mut self.ir;
        let (before, now) = self.held.split_at_mut(at * width);
        let now = &mut now[..width];
        let pc = ir.ops[ir.blocks[at].ops.start as usize].pc;
        let source = |edge: &EdgeId| ir.edges[edge.index()].source.index();
        let entries = &ir.into[ir.blocks[at].into.range()];
        // The jumps back come last: they are from below.
        let known = entries.iter().rposition(|edge| source(edge) < at).map_or(0, |last| last + 1);
        let carried = if known < entries.len() { work.carried[at] } else { Registers::default() };
        let Some((first, others)) = entries[..known].split_first() else {
            now.fill(UNSET);
            for reg in 0..self.function.num_parameters {
                now[usize::from(reg)] = u32::from(reg);
                ir.values.push(Value {
                    reg: Reg(reg),
                    kind: Kind::Unknown,
                    definition: Definition::Parameter,
                    reads: 0,
                    reader: OpId::NONE,
                    joined: 0,
                    range: RangeId::NONE,
                });
            }
            return;
        };
        let first = source(first) * width;
        now.copy_from_slice(&before[first..first + width]);
        if !others.is_empty() || !carried.is_empty() {
            for (reg, now) in now.iter_mut().enumerate() {
                if carried.has(reg as u8) || others.iter().any(|edge| before[source(edge) * width + reg] != *now) {
                    *now = WAITING | work.meetings.len() as u32;
                    let range = work.active.get(reg).copied().filter(|range| {
                        range.known() && pc < ir.ranges[range.index()].end
                    });
                    work.meetings.push(Meeting {
                        block: BlockId(at as u32),
                        reg: Reg(reg as u8),
                        range: range.unwrap_or(RangeId::NONE),
                        value: ValueId::NONE,
                    });
                }
            }
        }
        // Behind a `for` its registers are free.
        if at > 0 {
            let last = ir.op(OpId(ir.blocks[at - 1].ops.end - 1));
            if last.form == Form::Step && last.code != LOP_JUMPBACK {
                let word = Word::from(ir.code[last.pc.index()]);
                let count = if word.code == LOP_FORNLOOP { 3 } else { 3 + word.aux as u8 };
                now[usize::from(word.a)..][..usize::from(count)].fill(UNSET);
            }
        }
    }

    fn step(&mut self, id: OpId, open: &mut Option<Open>) -> Result<(), Fault> {
        let op = *self.ir.op(id);
        (self.op, self.pc) = (id, op.pc);
        self.kind = USUAL[op.code as usize].kind;
        if op.pc.0 >= self.work.next_event {
            self.arrive(op);
        }
        let code = self.ir.code;
        let word = Word::from(code[op.pc.index()]);
        let base = self.start + usize::from(word.a);
        let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
        let (mut consumes, mut produces) = (PackId::NONE, PackId::NONE);
        match op.form {
            Form::Plain if open.is_none() && simple(word, self) => {}
            Form::Dead => {
                // An operand put where the plain call of a fast path wants it.
                if op.code == LOP_MOVE {
                    self.held[base] = self.held[self.start + usize::from(word.b)];
                }
            }
            Form::Restored(at) => {
                let results = self.restore(at as usize)?;
                produces = self.pack(id, results);
            }
            Form::Step if op.code == LOP_JUMPBACK => {}
            Form::Step => self.renew(id, base, word.code == LOP_FORNLOOP)?,
            Form::For { numeric, .. } => {
                operands(code, &op, 0, self);
                self.held[base..base + if numeric { 2 } else { 3 }].fill(UNSET);
            }
            Form::Plain | Form::Boolean(_) => {
                let call = if op.code == LOP_NAMECALL { Word::from(code[op.pc.index() + 2]) } else { word };
                let takes = match op.code {
                    LOP_CALL | LOP_NAMECALL | LOP_RETURN => call.b == 0,
                    LOP_SETLIST => call.c == 0,
                    _ => false,
                };
                let mut top = 0;
                if takes {
                    let taken = open.take().ok_or_else(|| op.pc.fault("all results of nothing"))?;
                    self.ir.packs[taken.pack.index()].consumer = id;
                    (consumes, top) = (taken.pack, taken.base);
                } else if open.is_some() && op.builtin.is_none() && op.code != LOP_CLOSEUPVALS {
                    // Only the function of a library call is loaded behind its
                    // arguments, and only there it cannot be told.
                    return Err(op.pc.fault("open results that something else runs before"));
                }
                operands(code, &op, top, self);
                match op.code {
                    LOP_CALL | LOP_NAMECALL => {
                        produces = self.results(id, call.a, call.c, open);
                        // What runs has its own registers there.
                        let kept = base + usize::from(call.c.saturating_sub(1));
                        self.held[kept..self.start + usize::from(self.function.max_stack_size)].fill(UNSET);
                    }
                    LOP_GETVARARGS => produces = self.results(id, word.a, word.b, open),
                    // The VM puts the parts together where they lie.
                    LOP_CONCAT => (word.b..=word.c).filter(|&reg| reg != word.a).for_each(|reg| {
                        self.held[self.start + usize::from(reg)] = UNSET;
                    }),
                    LOP_NEWCLOSURE | LOP_DUPCLOSURE => self.closure(id, word, reads),
                    LOP_RETURN if !self.ir.restored.is_empty() && !takes => consumes = self.returned(id, reads),
                    _ => {}
                }
            }
        }
        if self.unset {
            return Err(op.pc.fault("a register nothing has written"));
        }
        let ir = &mut self.ir;
        let op = &mut ir.ops[id.index()];
        op.block = self.block;
        op.reads = Span::between(reads, ir.reads.len());
        // `return f()` takes the results of the call before back.
        op.writes = Span::between(writes.min(ir.values.len()), ir.values.len());
        (op.produces, op.consumes) = (produces, consumes);
        let more = USUAL[op.code as usize].more && (self.library || op.code != LOP_GETTABLEKS);
        if (more || op.builtin.is_some()) && op.form != Form::Dead {
            self.kind(id);
        }
        Ok(())
    }

    /// The step of a `for` finds the registers of the protocol as the header
    /// left them, and makes the variables of a generic one again.
    fn renew(&mut self, step: OpId, base: usize, numeric: bool) -> Result<(), Fault> {
        while self.work.pairs[self.work.next_pair].0 < step {
            self.work.next_pair += 1;
        }
        let made = self.ir.op(self.work.pairs[self.work.next_pair].1).writes;
        let held = &mut self.held[base..];
        if held[..3] != if numeric { [UNSET, UNSET, made.start] } else { [UNSET; 3] } {
            return Err(self.pc.fault("a loop whose own registers are written"));
        }
        if !numeric {
            for (held, value) in held[3..].iter_mut().zip(made.start..made.end) {
                *held = value;
            }
        }
        Ok(())
    }

    /// The pack of an operation that gives as many values as asked for.
    fn results(&mut self, producer: OpId, base: u8, asked: u8, open: &mut Option<Open>) -> PackId {
        let demand = match asked {
            0 => Demand::Open,
            1 => Demand::Discard,
            2 => Demand::One,
            more => Demand::Fixed(more - 1),
        };
        let pack = self.pack(producer, demand);
        if demand == Demand::Open {
            *open = Some(Open { pack, base });
        }
        pack
    }

    /// `return f()` for a call put back: all it gives, and nothing else. Its
    /// results are no values then, unless they had names.
    fn returned(&mut self, id: OpId, reads: usize) -> PackId {
        let ir = &mut self.ir;
        let first = ir.block(self.block).ops.start;
        let call = (first..id.0).rev().map(OpId).find(|&op| ir.op(op).form != Form::Dead);
        let Some(call) = call else { return PackId::NONE };
        let &Op { form: Form::Restored(at), writes, produces, .. } = ir.op(call) else { return PackId::NONE };
        let all = ir.restored[at as usize].exact
            && writes.len() > 1
            && writes.end as usize == ir.values.len()
            && ir.reads[reads..].iter().map(|value| value.0).eq(writes.start..writes.end)
            && ir.values[writes.range()].iter().all(|value| !value.range.known());
        if !all {
            return PackId::NONE;
        }
        ir.reads.truncate(reads);
        ir.values.truncate(writes.start as usize);
        ir.ops[call.index()].writes.end = writes.start;
        let pack = &mut ir.packs[produces.index()];
        (pack.demand, pack.consumer) = (Demand::Open, id);
        produces
    }

    fn pack(&mut self, producer: OpId, demand: Demand) -> PackId {
        let id = PackId(self.ir.packs.len() as u32);
        self.ir.packs.push(Pack { producer, demand, consumer: OpId::NONE });
        id
    }

    /// What it captures was read just now, in the order of the words.
    fn closure(&mut self, id: OpId, word: Word, mut read: usize) {
        let ir = &mut self.ir;
        let op = *ir.op(id);
        let shared = op.code == LOP_DUPCLOSURE;
        let child = if shared {
            match self.function.constants[word.d as usize] {
                crate::deserializer::constant::Constant::Closure(child) => child,
                _ => unreachable!("the input was checked"),
            }
        } else {
            self.function.functions[word.d as usize]
        };
        let start = ir.captures.len();
        for capture in &ir.code[op.pc.index() + 1..op.end.index()] {
            let Word { a: kind, b, .. } = Word::from(*capture);
            ir.captures.push(match kind {
                2 => Capture::Parent(b),
                kind => {
                    let value = ir.reads[read];
                    read += 1;
                    if kind == 0 { Capture::Value(value) } else { Capture::Shared(value) }
                }
            });
        }
        ir.ops[id.index()].closure = SiteId(ir.closures.len() as u32);
        ir.closures.push(Site {
            op: id,
            child: ProtoId(child as u32),
            shared,
            captures: Span::between(start, ir.captures.len()),
        });
    }

    /// Everything is read: give the joins that are needed their inputs and
    /// their numbers, in the order of their blocks and registers.
    fn settle(&mut self, width: usize) -> Result<(), Fault> {
        let (ir, work) = (&mut self.ir, &mut *self.work);
        // What a needed join reads is needed too.
        let mut next = 0;
        while let Some(&at) = work.wanted.get(next) {
            next += 1;
            let Meeting { block, reg, .. } = work.meetings[at as usize];
            for &edge in &ir.into[ir.blocks[block.index()].into.range()] {
                let source = ir.edges[edge.index()].source.index();
                let held = self.held[source * width + usize::from(reg.0)];
                if held == UNSET {
                    let pc = ir.ops[ir.blocks[block.index()].ops.start as usize].pc;
                    return Err(pc.fault("a register nothing has written on one way"));
                }
                if held >= WAITING && !work.meetings[(held ^ WAITING) as usize].value.known() {
                    work.meetings[(held ^ WAITING) as usize].value = ValueId(0);
                    work.wanted.push(held ^ WAITING);
                }
            }
        }
        for join in &mut work.meetings {
            if join.value.known() {
                join.value = ValueId(ir.values.len() as u32);
                ir.values.push(Value {
                    reg: join.reg,
                    kind: Kind::Unknown,
                    definition: Definition::Join { block: join.block, inputs: 0 },
                    reads: 0,
                    reader: OpId::NONE,
                    joined: 0,
                    range: join.range,
                });
            }
        }
        let value = |id: ValueId| if id.0 >= WAITING { work.meetings[(id.0 ^ WAITING) as usize].value } else { id };
        for at in ir.joins as usize..ir.values.len() {
            let Definition::Join { block, .. } = ir.values[at].definition else { unreachable!("a join") };
            let start = ir.inputs.len() as u32;
            for &edge in &ir.into[ir.blocks[block.index()].into.range()] {
                let source = ir.edges[edge.index()].source.index();
                let input = value(ValueId(self.held[source * width + usize::from(ir.values[at].reg.0)]));
                ir.values[input.index()].joined += 1;
                ir.inputs.push(input);
            }
            ir.values[at].definition = Definition::Join { block, inputs: start };
        }
        for &(at, op) in &work.loose {
            let read = &mut ir.reads[at as usize];
            *read = value(*read);
            let join = &mut ir.values[read.index()];
            join.reads += u32::from(join.reader != op);
            join.reader = op;
        }
        for capture in &mut ir.captures {
            if let Capture::Value(captured) | Capture::Shared(captured) = capture {
                *captured = value(*captured);
            }
        }
        Ok(())
    }
}
