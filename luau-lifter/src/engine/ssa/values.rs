//! What every register holds, followed through the blocks in order. All that
//! enters a block is known when it begins, but for the jump back of a loop, and
//! the graph told which registers that one changes. So a join is made only
//! where two values meet, and only if something reads it.

use super::{
    decode::*,
    graph::NO_JUMP,
    kinds::{ALWAYS, OF_LIBRARY, USUAL},
    operands::{Frame, Shape, operands},
    *,
};
use crate::{
    classes::{NO_BASE, methods},
    engine::program::Captured,
};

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
pub(super) struct Open {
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

    fn lose(&mut self, reg: u8) {
        self.held[self.start + usize::from(reg)] = UNSET;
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
            self.unset.get_or_insert(self.pc.fault("a register nothing has written"));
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
        self.telling = if self.program.proto(self.ir.proto()).loads_library { ALWAYS | OF_LIBRARY } else { ALWAYS };
        self.work.meetings.clear();
        self.work.constructs.clear();
        self.work.wanted.clear();
        self.start_ranges();
        self.start_places();
        for at in 0..self.ir.blocks.len() {
            (self.start, self.block) = (at * width, BlockId(at as u32));
            let first = self.ir.ops.len();
            // Set before the values are: the first operation asks for it.
            self.ir.blocks[at].ops = Span::between(first, first);
            let live = self.ir.blocks[at].live;
            if live {
                self.enter(at, width);
            }
            if at == 0 && self.entry {
                self.entry_op();
            }
            let (pc, end) = (self.work.starts[at], self.work.starts[at + 1]);
            let end_of = if live { self.live(at, pc, end)? } else { self.dead(at, pc, end) };
            if end_of != end {
                return Err(Pc(pc).fault("a jump into an operation"));
            }
            if let Some(fault) = self.unset {
                return Err(fault);
            }
            if let Some(Open { pack, .. }) = self.open {
                let producer = self.ir.packs[pack.index()].producer;
                return Err(self.ir.op(producer).pc.fault("open results that nothing takes"));
            }
            self.ir.blocks[at].ops.end = self.ir.ops.len() as u32;
        }
        self.ir.joins = self.ir.values.len() as u32;
        if !self.work.wanted.is_empty() {
            self.settle(width)?;
            self.kinds();
        }
        self.landings();
        self.work.held = std::mem::take(&mut self.held);
        Ok(())
    }

    /// The one before a loop at the first word, which has no word of its own.
    fn entry_op(&mut self) {
        let op = Op { form: Form::Dead, block: self.block, ..EMPTY };
        (self.op, self.pc) = (OpId(0), Pc(0));
        if self.work.next_event == 0 {
            self.arrive(&op);
        }
        let here = Span::between(0, 0);
        let writes = Span::between(self.ir.values.len(), self.ir.values.len());
        self.ir.ops.push(Op { reads: here, writes, ..op });
    }

    /// The jump that ends a block.
    fn jump_of(&self, block: usize) -> Option<Jump> {
        let at = self.work.ends[block];
        (at != NO_JUMP).then(|| self.work.jumps[at as usize])
    }

    /// The operations of a block, and the word behind them.
    fn live(&mut self, block: usize, mut pc: u32, end: u32) -> Result<u32, Fault> {
        let jump = self.jump_of(block);
        let last = jump.map_or(end, |jump| jump.pc);
        let code = self.ir.code;
        loop {
            // So far nothing but the words themselves matters.
            let copy = self.ir.restored.get(self.next_copy).map_or(u32::MAX, |copy| copy.start.0);
            let quiet = if self.open.is_some() || self.fast.is_some() { 0 } else { last.min(copy).min(self.work.next_event) };
            while pc < quiet {
                let word = Word::from(code[pc as usize]);
                let usual = &USUAL[word.code as usize];
                if usual.shape == Shape::Other {
                    break;
                }
                self.plain(pc, word, usual);
                pc += u32::from(usual.words);
            }
            if pc >= end {
                return Ok(pc);
            }
            pc = self.step(pc, jump.as_ref().filter(|jump| jump.pc == pc))?;
        }
    }

    /// Nothing gets here, so nothing has a value.
    fn dead(&mut self, block: usize, mut pc: u32, end: u32) -> u32 {
        let jump = self.jump_of(block);
        while pc < end {
            let op = match self.region(pc) {
                Some(copy) => {
                    self.fast = None;
                    self.next_copy = copy as usize + 1;
                    self.call_of(copy)
                }
                None => {
                    let mut fast = self.fast.take();
                    let op = self.decode(pc, jump.as_ref().filter(|jump| jump.pc == pc), &mut fast);
                    self.fast = fast;
                    op
                }
            };
            let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
            let op = Op {
                block: self.block,
                reads: Span::between(reads, reads),
                writes: Span::between(writes, writes),
                ..op
            };
            pc = self.push(op);
        }
        pc
    }

    /// Note an operation that is done. The word behind it.
    #[inline(always)]
    fn push(&mut self, op: Op) -> u32 {
        let id = OpId(self.ir.ops.len() as u32);
        let (Pc(pc), Pc(end)) = (op.pc, op.end);
        // One word or two, mostly: what is too much goes again.
        let by_pc = &mut self.ir.by_pc;
        by_pc.extend_from_slice(&[id; 2]);
        if end - pc > 2 {
            by_pc.resize(end as usize, id);
        }
        by_pc.truncate(end as usize);
        if op.form == Form::Step && op.code != LOP_JUMPBACK {
            let header = self.header();
            if let Form::For { step, .. } = &mut self.ir.ops[header.index()].form {
                *step = id;
            }
        }
        self.ir.ops.push(op);
        end
    }

    /// The header of the loop whose step ends the block at hand.
    fn header(&self) -> OpId {
        let jumps = &self.work.jumps;
        let step = &jumps[self.work.ends[self.block.index()] as usize];
        self.ir.by_pc[jumps[step.other as usize].pc as usize]
    }

    /// An operation of up to three registers and one result.
    #[inline(always)]
    fn plain(&mut self, pc: u32, word: Word, usual: &Usual) {
        (self.op, self.pc) = (OpId(self.ir.ops.len() as u32), Pc(pc));
        let first = self.ir.reads.len();
        let writes = usual.shape.read(word, self);
        let reads = Span::between(first, self.ir.reads.len());
        let (mut effect, mut kind) = (usual.effect, usual.kind);
        if usual.more & self.telling != 0 {
            self.wait(self.op, usual.code, reads);
            (effect, kind) = self.known(word, reads);
        }
        let made = self.ir.values.len();
        if writes {
            let value = self.make(Reg(word.a), kind);
            self.held[self.start + usize::from(word.a)] = value.0;
        }
        self.push(Op {
            pc: Pc(pc),
            end: Pc(pc + u32::from(usual.words)),
            block: self.block,
            code: usual.code,
            effect,
            reads,
            writes: Span::between(made, made + usize::from(writes)),
            ..EMPTY
        });
    }

    /// What the registers hold where a block begins.
    fn enter(&mut self, at: usize, width: usize) {
        let work = &mut *self.work;
        let ir = &mut self.ir;
        let (before, now) = self.held.split_at_mut(at * width);
        let now = &mut now[..width];
        let pc = Pc(work.starts[at]);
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
        if at > 0 && let Some(last) = work.jumps.get(work.ends[at - 1] as usize) {
            if last.form == Form::Step && last.code != LOP_JUMPBACK {
                let word = Word::from(ir.code[last.pc as usize]);
                let count = if word.code == LOP_FORNLOOP { 3 } else { 3 + word.aux as u8 };
                now[usize::from(word.a)..][..usize::from(count)].fill(UNSET);
            }
        }
    }

    /// Any operation. The word behind it.
    fn step(&mut self, pc: u32, jump: Option<&Jump>) -> Result<u32, Fault> {
        let code = self.ir.code;
        let id = OpId(self.ir.ops.len() as u32);
        (self.op, self.pc) = (id, Pc(pc));
        let mut op = match self.ir.restored.get(self.next_copy) {
            Some(copy) if copy.start.0 <= pc => {
                if copy.start.0 != pc || copy.end.0 <= pc || copy.end.index() >= code.len() {
                    return Err(self.pc.fault("a call over words that are no copy"));
                }
                self.fast = None;
                self.next_copy += 1;
                self.call_of(self.next_copy as u32 - 1)
            }
            _ => {
                let mut fast = self.fast.take();
                let op = self.decode(pc, jump, &mut fast);
                self.fast = fast;
                op
            }
        };
        let usual = USUAL[op.code as usize];
        self.kind = usual.kind;
        if pc >= self.work.next_event {
            self.arrive(&op);
        }
        let word = Word::from(code[pc as usize]);
        let base = self.start + usize::from(word.a);
        let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
        match op.form {
            Form::Dead => {
                // An operand put where the plain call of a fast path wants it.
                if op.code == LOP_MOVE {
                    self.held[base] = self.held[self.start + usize::from(word.b)];
                } else if op.code == LOP_FINCONSTRUCT {
                    self.construct(base)?;
                }
            }
            Form::Restored(at) => {
                let results = self.restore(at as usize)?;
                op.produces = self.pack(id, results);
            }
            Form::Step if op.code == LOP_JUMPBACK => {}
            Form::Step => self.renew(base, word.code == LOP_FORNLOOP)?,
            Form::For { numeric, .. } => {
                operands(code, &op, 0, self);
                self.held[base..base + if numeric { 2 } else { 3 }].fill(UNSET);
            }
            Form::Plain | Form::Boolean(_) => {
                let call = if op.code == LOP_NAMECALL { Word::from(code[pc as usize + 2]) } else { word };
                let takes = match op.code {
                    LOP_CALL | LOP_NAMECALL | LOP_RETURN => call.b == 0,
                    LOP_SETLIST => call.c == 0,
                    LOP_NATIVECALL => return Err(op.pc.fault("an operation only a running program has")),
                    _ => false,
                };
                let mut top = 0;
                if takes {
                    let taken = self.open.take().ok_or_else(|| op.pc.fault("all results of nothing"))?;
                    self.ir.packs[taken.pack.index()].consumer = id;
                    (op.consumes, top) = (taken.pack, taken.base);
                } else if self.open.is_some() && op.builtin.is_none() && op.code != LOP_CLOSEUPVALS {
                    // Only the function of a library call is loaded behind its
                    // arguments, and only there it cannot be told.
                    return Err(op.pc.fault("open results that something else runs before"));
                }
                operands(code, &op, top, self);
                match op.code {
                    LOP_CALL | LOP_NAMECALL => {
                        op.produces = self.results(id, call.a, call.c);
                        // What runs has its own registers there.
                        let kept = base + usize::from(call.c.saturating_sub(1));
                        self.held[kept..self.start + usize::from(self.function.max_stack_size)].fill(UNSET);
                    }
                    LOP_GETVARARGS => op.produces = self.results(id, word.a, word.b),
                    // The VM puts the parts together where they lie.
                    LOP_CONCAT => (word.b..=word.c).filter(|&reg| reg != word.a).for_each(|reg| {
                        self.held[self.start + usize::from(reg)] = UNSET;
                    }),
                    LOP_NEWCLOSURE | LOP_DUPCLOSURE => op.closure = self.closure(id, op.pc.index(), op.end.index(), &mut { reads }),
                    LOP_DUPTABLE if word.code == LOP_CONSTRUCT => {
                        self.work.constructs.push((id, self.held[self.start + usize::from(word.b)]));
                    }
                    LOP_NEWCLASS => op.closure = self.class(id, pc as usize, reads + usize::from(word.b != NO_BASE)),
                    LOP_RETURN if !self.ir.restored.is_empty() && !takes => op.consumes = self.returned(id, reads),
                    _ => {}
                }
            }
        }
        if let Some(fault) = self.unset {
            return Err(fault);
        }
        op.block = self.block;
        op.reads = Span::between(reads, self.ir.reads.len());
        // `return f()` takes the results of the call before back.
        op.writes = Span::between(writes.min(self.ir.values.len()), self.ir.values.len());
        let judged = (usual.more & self.telling != 0 || op.builtin.is_some()) && op.form != Form::Dead;
        if judged {
            self.wait(id, op.code, op.reads);
        }
        let end = self.push(op);
        if judged {
            self.kind(id);
        }
        Ok(end)
    }

    /// The step of a `for` finds the registers of the protocol as the header
    /// left them, and makes the variables of a generic one again.
    fn renew(&mut self, base: usize, numeric: bool) -> Result<(), Fault> {
        let made = self.ir.op(self.header()).writes;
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
    fn results(&mut self, producer: OpId, base: u8, asked: u8) -> PackId {
        let demand = match asked {
            0 => Demand::Open,
            1 => Demand::Discard,
            2 => Demand::One,
            more => Demand::Fixed(more - 1),
        };
        let pack = self.pack(producer, demand);
        if demand == Demand::Open {
            self.open = Some(Open { pack, base });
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

    /// The function a word makes, with the CAPTUREs behind it up to `end`. What it
    /// takes was read just now, in the order of the words, from `read` on.
    fn closure(&mut self, id: OpId, pc: usize, end: usize, read: &mut usize) -> SiteId {
        let ir = &mut self.ir;
        let word = Word::from(ir.code[pc]);
        let shared = word.code == LOP_DUPCLOSURE;
        let child = if shared {
            match self.function.constants[word.d as usize] {
                crate::deserializer::constant::Constant::Closure(child) => child,
                _ => unreachable!("the input was checked"),
            }
        } else {
            self.function.functions[word.d as usize]
        };
        let start = ir.captures.len();
        for &capture in &ir.code[pc + 1..end] {
            let mut value = || {
                *read += 1;
                ir.reads[*read - 1]
            };
            ir.captures.push(match Captured::of(capture) {
                Captured::Value(_) => Capture::Value(value()),
                Captured::Shared(_) => Capture::Shared(value()),
                Captured::Parent(slot) => Capture::Parent(slot),
                Captured::Hidden(slot) => Capture::Hidden(slot),
            });
        }
        let site = SiteId(ir.closures.len() as u32);
        ir.closures.push(Site {
            op: id,
            pc: Pc(pc as u32),
            child: ProtoId(child as u32),
            shared,
            captures: Span::between(start, ir.captures.len()),
        });
        site
    }

    /// The methods of the class that is made at a word: the first of them.
    fn class(&mut self, id: OpId, pc: usize, mut read: usize) -> SiteId {
        let code = self.ir.code;
        let first = self.ir.closures.len();
        for method in methods(code, pc) {
            self.closure(id, method.closure, method.member, &mut read);
        }
        if self.ir.closures.len() == first { SiteId::NONE } else { SiteId(first as u32) }
    }

    /// The table of `f {...}` is done, in the register at `base`. The next word
    /// calls what stands before it.
    fn construct(&mut self, base: usize) -> Result<(), Fault> {
        let made = self.ir.values.get(self.held[base] as usize).map(|value| value.definition);
        let whole = match made {
            Some(Definition::Result(table)) if Word::from(self.ir.word(table)).code == LOP_CONSTRUCT => {
                self.work.constructs.pop() == Some((table, self.held[base - 1]))
            }
            Some(Definition::Result(table)) => matches!(self.ir.op(table).code, LOP_NEWTABLE | LOP_DUPTABLE),
            _ => false,
        };
        if whole { Ok(()) } else { Err(self.pc.fault("a constructor call taken apart")) }
    }

    /// Nothing but stores of its own names and its call sees what CONSTRUCT
    /// makes: it may be the object already.
    pub(super) fn constructed(&mut self) -> Result<(), Fault> {
        if !self.program.proto(self.ir.proto()).ops.has(LOP_CONSTRUCT) {
            return Ok(());
        }
        let ir = &self.ir;
        let code = |op: OpId| Word::from(ir.word(op)).code;
        let string = |constant: Option<&Constant>| match constant {
            Some(&Constant::String(name)) => Some(name),
            _ => None,
        };
        let names = |table: OpId, name: usize| {
            let named = |key: usize| string(ir.constants.get(key)) == Some(name);
            match ir.constant(table) {
                Some(Constant::Table(keys)) => keys.iter().any(|&key| named(key)),
                Some(Constant::TableWithConstants(pairs)) => pairs.iter().any(|pair| named(pair.0)),
                _ => false,
            }
        };
        for (at, op) in ir.ops.iter().enumerate() {
            let id = OpId(at as u32);
            let called = |index| op.code == LOP_CALL && index == 1 && code(OpId(id.0 - 1)) == LOP_FINCONSTRUCT;
            let filled = |index, table| {
                let key = match op.code {
                    LOP_SETTABLEKS => Some(id),
                    // Without optimizations a constant key has a register.
                    LOP_SETTABLE => ir.maker(ir.operands(id)[1]).filter(|&key| ir.op(key).code == LOP_LOADK),
                    _ => None,
                };
                index == 0 && key.and_then(|key| string(ir.constant(key))).is_some_and(|name| names(table, name))
            };
            let apart = ir.reads[op.reads.range()].iter().enumerate().any(|(index, &value)| {
                let made = ir.maker(value).filter(|&maker| code(maker) == LOP_CONSTRUCT);
                made.is_some_and(|table| !called(index) && !filled(index, table))
            });
            let joined = op.code == LOP_DUPTABLE && !op.writes.is_empty() && ir.values[op.writes.start as usize].joined != 0;
            if apart || joined && code(id) == LOP_CONSTRUCT {
                return Err(op.pc.fault("a constructor call taken apart"));
            }
        }
        Ok(())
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
