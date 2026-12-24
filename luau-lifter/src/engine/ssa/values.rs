//! What every register holds, followed through the blocks in order. All that
//! enters a block is known when it begins, but for the jump back of a loop, and
//! the graph told which registers that one changes. So a join is made only
//! where two values meet, and only if something reads it.

use super::{decode::*, kinds::*, *};
use crate::{
    classes::{NO_BASE, methods},
    engine::program::Captured,
};

/// A register holds the value of this number, or a join that waits for a reader
/// ([`WAITING`] and its place in [`Workspace::meetings`]), or [`UNSET`] or
/// [`SPOILT`].
pub(super) type Held = u32;

pub(super) const WAITING: u32 = 1 << 31;
/// Nothing Luau reads: never written, or private to a loop.
pub(super) const UNSET: u32 = u32::MAX;
/// It held nothing on one of the ways that met.
pub(super) const SPOILT: u32 = UNSET - 1;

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

/// So many registers are cleared or copied at a time, most often more than there
/// are: a loop of another length each time is guessed wrong.
const STRIDE: usize = 16;

/// What the registers hold now, and what they held at the end of each block that
/// is done. The registers a call ran over are free: most blocks end with few of
/// theirs in use, and only those are looked at.
pub(super) struct Registry {
    /// From `limit` on [`UNSET`], as is all behind the last register.
    now: [Held; 256 + STRIDE],
    limit: usize,
    /// By block, `width` for each, some [`STRIDE`]s, and how many of them were in use.
    held: Vec<Held>,
    used: Vec<u32>,
    width: usize,
}

impl Default for Registry {
    fn default() -> Self {
        Self { now: [UNSET; 256 + STRIDE], limit: 0, held: Vec::new(), used: Vec::new(), width: 0 }
    }
}

impl Registry {
    fn begin(&mut self, blocks: usize, width: usize) {
        self.width = width.next_multiple_of(STRIDE);
        let width = self.width;
        self.used.clear();
        self.clear_from(0);
        if self.held.len() < blocks * width {
            self.held.resize(blocks * width, UNSET);
        }
    }

    #[inline(always)]
    pub fn get(&self, reg: u8) -> Held {
        self.now[usize::from(reg)]
    }

    #[inline(always)]
    pub fn set(&mut self, reg: u8, held: Held) {
        self.now[usize::from(reg)] = held;
        self.limit = self.limit.max(usize::from(reg) + 1);
    }

    pub fn clear(&mut self, reg: u8) {
        self.now[usize::from(reg)] = UNSET;
    }

    /// The registers from one on hold nothing any more. There are few, so what
    /// is behind them is cleared again and not counted.
    #[inline(always)]
    fn clear_from(&mut self, reg: u8) {
        let first = usize::from(reg);
        self.now[first..first + STRIDE].fill(UNSET);
        if self.limit > first + STRIDE {
            self.now[first + STRIDE..self.limit].fill(UNSET);
        }
        self.limit = self.limit.min(first);
    }

    /// A block ends, and others may ask what it left.
    fn keep(&mut self) {
        let start = self.used.len() * self.width;
        for at in (0..self.limit).step_by(STRIDE) {
            self.held[start + at..][..STRIDE].copy_from_slice(&self.now[at..][..STRIDE]);
        }
        self.used.push(self.limit as u32);
    }

    /// At the end of a block that is done.
    fn at(&self, block: usize, reg: usize) -> Held {
        if reg < self.used[block] as usize { self.held[block * self.width + reg] } else { UNSET }
    }
}

impl Builder<'_, '_> {
    /// The operation at hand reads a register: the kind of what it holds.
    #[inline(always)]
    fn read(&mut self, reg: u8) -> Kind {
        self.take(self.regs.get(reg))
    }

    /// The operation at hand reads a value.
    #[inline(always)]
    pub(super) fn take(&mut self, held: Held) -> Kind {
        self.ir.reads.push(ValueId(held));
        if let Some(value) = self.ir.values.get_mut(held as usize) {
            value.reads += 1;
            value.reader = self.op;
            value.kind
        } else {
            self.want(held);
            Kind::Unknown
        }
    }

    /// Something reads a join, or a register that holds nothing.
    fn want(&mut self, held: Held) {
        if held >= SPOILT {
            let reason = if held == UNSET { "a register nothing has written" } else { "a register nothing has written on one way" };
            self.unset.get_or_insert(self.pc.fault(reason));
            return;
        }
        let at = held ^ WAITING;
        let join = &mut self.work.meetings[at as usize];
        if !join.value.known() {
            join.value = ValueId(0);
            self.work.wanted.push(at);
        }
        self.work.loose.push((self.ir.reads.len() as u32 - 1, self.op));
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
        if width * self.ir.blocks.len() > MOST_HELD {
            return Err(Pc(0).fault("a function too large to follow its registers"));
        }
        self.regs.begin(self.ir.blocks.len(), width);
        self.work.loose.clear();
        self.work.late.clear();
        self.work.meetings.clear();
        self.work.constructs.clear();
        self.work.wanted.clear();
        self.work.frames.clear();
        self.start_ranges();
        self.start_places();
        for at in 0..self.ir.blocks.len() {
            self.block = BlockId(at as u32);
            let first = self.ir.ops.len();
            // The end is not known yet, but where it begins is asked for.
            self.ir.blocks[at].ops = Span::between(first, first);
            let jump = self.work.jumps.get(self.work.ends[at] as usize).copied();
            let (start, end) = (self.work.starts[at], self.work.starts[at + 1]);
            while let Some(&(behind, outer)) = self.work.frames.last() && behind <= start {
                self.frame = outer;
                self.work.frames.pop();
            }
            let behind = if self.ir.blocks[at].live {
                self.enter(at);
                self.live(start, end, jump.as_ref(), at == 0 && self.entry)?
            } else {
                self.dead(start, end, jump.as_ref())
            };
            if behind != end {
                return Err(Pc(start).fault("a jump into an operation"));
            }
            self.ir.blocks[at].ops.end = self.ir.ops.len() as u32;
            self.regs.keep();
        }
        self.ir.joins = self.ir.values.len() as u32;
        if !self.work.wanted.is_empty() {
            self.settle()?;
        }
        self.expose();
        if !self.work.wanted.is_empty() {
            self.kinds();
        }
        self.landings();
        Ok(())
    }

    /// What the registers hold where a block begins.
    fn enter(&mut self, at: usize) {
        let (ir, work, regs) = (&mut self.ir, &mut *self.work, &mut self.regs);
        let source = |edge: &EdgeId| ir.edges[edge.index()].source.index();
        let entries = &ir.into[ir.blocks[at].into.range()];
        // The jumps back come last: they are from below.
        let known = entries.iter().rposition(|edge| source(edge) < at).map_or(0, |last| last + 1);
        let carried = if known < entries.len() { work.carried[at] } else { Registers::default() };
        let Some((first, others)) = entries[..known].split_first() else {
            for reg in 0..self.function.num_parameters {
                regs.set(reg, u32::from(reg));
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
        let first = source(first);
        let limit = others.iter().fold(regs.used[first], |least, edge| least.min(regs.used[source(edge)])) as u8;
        // They have it still if control only goes on.
        if first + 1 != at {
            // What is too much is cleared below.
            for at in (0..usize::from(limit)).step_by(STRIDE) {
                regs.now[at..][..STRIDE].copy_from_slice(&regs.held[first * regs.width + at..][..STRIDE]);
            }
            regs.limit = regs.limit.max(usize::from(limit));
        }
        regs.clear_from(limit);
        if !others.is_empty() || !carried.is_empty() {
            let pc = Pc(work.starts[at]);
            for (reg, now) in regs.now[..usize::from(limit)].iter_mut().enumerate() {
                let from = |edge: &EdgeId| regs.held[source(edge) * regs.width + reg];
                let same = others.iter().all(|edge| from(edge) == *now);
                if same && (!carried.has(reg as u8) || *now >= SPOILT) {
                    continue;
                }
                if *now >= SPOILT || others.iter().any(|edge| from(edge) >= SPOILT) {
                    *now = SPOILT;
                    continue;
                }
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
        // Behind a `for` its registers are free.
        if let Some(last) = at.checked_sub(1).and_then(|above| work.jumps.get(work.ends[above] as usize))
            && last.form == Form::Step
            && last.code != LOP_JUMPBACK
        {
            let word = ir.code[last.pc as usize];
            let count = if word.code == LOP_FORNLOOP { 3 } else { 3 + word.aux as u8 };
            (word.a..word.a + count).for_each(|reg| regs.clear(reg));
        }
    }

    /// The operations of a block, and the word behind them. `entry`: it has one
    /// more, of no words, before a loop at the first word.
    fn live(&mut self, mut pc: u32, end: u32, jump: Option<&Jump>, entry: bool) -> Result<u32, Fault> {
        if entry {
            if self.work.next_event == 0 {
                self.arrive(Pc(0), true);
            }
            let here = Span::between(self.ir.values.len(), self.ir.values.len());
            self.push(Op { form: Form::Dead, writes: here, ..EMPTY });
        }
        let last = jump.map_or(end, |jump| jump.pc);
        while pc < end {
            // So far nothing but the words themselves matters.
            let copy = self.ir.restored.get(self.next_copy).map_or(u32::MAX, |copy| copy.start.0);
            let quiet = last.min(copy).min(self.work.next_event);
            while pc < quiet && self.fast.is_none() && self.open.is_none() {
                pc = self.operation(pc)?;
            }
            if pc < end {
                pc = self.step(pc, jump.filter(|jump| jump.pc == pc))?;
            }
        }
        if let Some(fault) = self.unset {
            return Err(fault);
        }
        if let Some(Open { pack, .. }) = self.open {
            let producer = self.ir.packs[pack.index()].producer;
            return Err(self.ir.op(producer).pc.fault("open results that nothing takes"));
        }
        Ok(pc)
    }

    /// Nothing gets here, so nothing has a value.
    fn dead(&mut self, mut pc: u32, end: u32, jump: Option<&Jump>) -> u32 {
        self.regs.clear_from(0);
        let mut fast = None;
        while pc < end {
            let op = match self.region(pc) {
                Some(copy) => {
                    self.next_copy = copy as usize + 1;
                    self.call_of(copy)
                }
                None => self.decode(pc, jump.filter(|jump| jump.pc == pc), &mut fast),
            };
            pc = op.end.0;
            let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
            self.push(Op { reads: Span::between(reads, reads), writes: Span::between(writes, writes), ..op });
        }
        pc
    }

    /// Note an operation that is done.
    #[inline(always)]
    pub(super) fn push(&mut self, op: Op) {
        let id = OpId(self.ir.ops.len() as u32);
        // One word or two, mostly: what is too much goes again.
        let by_pc = &mut self.ir.by_pc;
        by_pc.extend_from_slice(&[id; 2]);
        if op.end.0 - op.pc.0 > 2 {
            by_pc.resize(op.end.index(), id);
        }
        by_pc.truncate(op.end.index());
        if op.form == Form::Step && op.code != LOP_JUMPBACK {
            let header = self.header();
            if let Form::For { step, .. } = &mut self.ir.ops[header.index()].form {
                *step = id;
            }
        }
        self.ir.ops.push(Op { block: self.block, ..op });
    }

    /// The header of the loop whose step ends the block at hand.
    fn header(&self) -> OpId {
        let jumps = &self.work.jumps;
        let step = &jumps[self.work.ends[self.block.index()] as usize];
        self.ir.by_pc[jumps[step.other as usize].pc as usize]
    }

    /// The operation at a word, where more than the word says what it is: it is
    /// a call put back, belongs to a library call, may not come between open
    /// results and what takes them, or moves control. The word behind it.
    fn step(&mut self, pc: u32, jump: Option<&Jump>) -> Result<u32, Fault> {
        let code = self.ir.code;
        self.pc = Pc(pc);
        if pc >= self.work.next_event {
            self.op = OpId(self.ir.ops.len() as u32);
            self.arrive(Pc(pc), false);
        }
        if let Some(copy) = self.ir.restored.get(self.next_copy).filter(|copy| copy.start.0 <= pc) {
            if copy.start.0 != pc || copy.end.0 <= pc || copy.end.index() >= code.len() {
                return Err(self.pc.fault("a call over words that are no copy"));
            }
            self.fast = None;
            self.next_copy += 1;
            return self.called(self.next_copy - 1);
        }
        let word = code[pc as usize];
        if let Some(call) = &self.fast {
            match call.role(pc, word) {
                Role::Operand => {
                    // Put where the plain call of the fast path wants it.
                    self.regs.set(word.a, self.regs.get(word.b));
                    self.nothing(pc, pc + 1, LOP_MOVE);
                    return Ok(pc + 1);
                }
                Role::Function => self.builtin = Some(call.builtin),
                Role::Call => {
                    self.builtin = Some(call.builtin);
                    self.fast = None;
                }
                Role::Other => {}
            }
        }
        if self.open.is_some() && self.builtin.is_none() {
            // Only the function of a library call is loaded behind its
            // arguments, and only there it cannot be told.
            let takes = match word.code {
                LOP_CALL | LOP_CALLFB => word.b == 0,
                LOP_RETURN => word.b == 0 && jump.is_some_and(|jump| jump.code == LOP_RETURN),
                LOP_NAMECALL | LOP_NAMECALLUDATA => code[pc as usize + 2].b == 0,
                LOP_SETLIST => word.c == 0,
                LOP_CLOSEUPVALS => true,
                code => is_nothing(code),
            };
            if !takes {
                return Err(self.pc.fault("open results that something else runs before"));
            }
        }
        let next = match jump {
            Some(jump) => self.jump(jump, word),
            None => self.operation(pc),
        };
        self.builtin = None;
        match self.unset {
            Some(fault) => Err(fault),
            None => next,
        }
    }

    /// Words that do nothing.
    fn nothing(&mut self, pc: u32, end: u32, code: OpCode) {
        let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
        self.push(Op {
            pc: Pc(pc),
            end: Pc(end),
            code,
            form: Form::Dead,
            reads: Span::between(reads, reads),
            writes: Span::between(writes, writes),
            ..EMPTY
        });
    }

    /// An operation that is no jump, by its words alone. The word behind it.
    #[inline(always)]
    fn operation(&mut self, pc: u32) -> Result<u32, Fault> {
        use Kind::*;
        let word = self.ir.code[pc as usize];
        let Word { code, a, b, c, aux } = word;
        (self.op, self.pc) = (OpId(self.ir.ops.len() as u32), Pc(pc));
        let reads = self.ir.reads.len();
        let constant = |at: usize| self.ir.constants.get(at);
        // What it does, what it writes to `a` and how many words it has. Said
        // here and not looked up, so that the processor knows the next word
        // before it is done with this one.
        let (effect, made, words) = match code {
            LOP_LOADNIL => (Effect::Pure, Some(Nil), 1),
            LOP_LOADB => (Effect::Pure, Some(Boolean), 1),
            LOP_LOADN => (Effect::Pure, Some(Number), 1),
            LOP_LOADK => (Effect::Pure, Some(kind_of(constant(word.d() as usize))), 1),
            LOP_LOADKX => (Effect::Pure, Some(kind_of(constant(aux as usize))), 2),
            LOP_NEWTABLE => (Effect::Allocate, Some(Table), 2),
            LOP_DUPTABLE => (Effect::Allocate, Some(Table), 1),
            LOP_GETIMPORT => {
                let fixed = self.program.fixed_import(self.function, aux);
                (if fixed { Effect::Pure } else { Effect::Lookup }, Some(Unknown), 2)
            }
            LOP_GETGLOBAL => {
                let fixed = matches!(constant(aux as usize), Some(&Constant::String(name)) if self.program.fixed_global(name));
                (if fixed { Effect::Pure } else { Effect::Lookup }, Some(Unknown), 2)
            }
            LOP_GETUPVAL => {
                let readonly = self.slots[usize::from(b)].readonly;
                if readonly && matches!(self.ir.code[pc as usize + 1].code, LOP_JUMPIF | LOP_JUMPIFNOT) {
                    self.suspect(OpId(self.op.0 + 1));
                }
                (if readonly { Effect::Pure } else { Effect::ReadUpvalue(b) }, Some(Unknown), 1)
            }
            LOP_SETUPVAL => {
                self.read(a);
                (Effect::WriteUpvalue(b), None, 1)
            }
            LOP_SETGLOBAL => {
                self.read(a);
                (Effect::Store, None, 2)
            }
            LOP_MOVE => {
                let kind = self.read(b);
                self.doubt(kind);
                (Effect::Pure, Some(kind), 1)
            }
            LOP_GETTABLEKS | LOP_GETUDATAKS => {
                // What an import of two names is, where the table of constants
                // is too long for one.
                let member = self.library && self.is_library(self.regs.get(b));
                self.read(b);
                (if member { Effect::Pure } else { Effect::Lookup }, Some(Unknown), 2)
            }
            LOP_GETTABLEN => {
                self.read(b);
                (Effect::Lookup, Some(Unknown), 1)
            }
            LOP_GETTABLE => {
                self.read(b);
                self.read(c);
                (Effect::Lookup, Some(Unknown), 1)
            }
            LOP_SETTABLEKS | LOP_SETUDATAKS => {
                self.read(b);
                self.read(a);
                (Effect::Store, None, 2)
            }
            LOP_SETTABLEN => {
                self.read(b);
                self.read(a);
                (Effect::Store, None, 1)
            }
            LOP_SETTABLE => {
                self.read(b);
                self.read(c);
                self.read(a);
                (Effect::Store, None, 1)
            }
            LOP_NOT => {
                self.read(b);
                (Effect::Pure, Some(Boolean), 1)
            }
            LOP_ANDK | LOP_ORK => {
                self.read(b);
                (Effect::Pure, Some(Unknown), 1)
            }
            LOP_MINUS | LOP_LENGTH | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK
            | LOP_SUBRK | LOP_DIVRK => {
                let kind = self.read(if matches!(code, LOP_SUBRK | LOP_DIVRK) { c } else { b });
                self.doubt(kind);
                let (effect, kind) = derived(code, kind, kind);
                (effect, Some(kind), 1)
            }
            LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_AND | LOP_OR => {
                let (left, right) = (self.read(b), self.read(c));
                self.doubt(if left == Unknown { left } else { right });
                let (effect, kind) = derived(code, left, right);
                (effect, Some(kind), 1)
            }
            LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA => return self.call(pc, word),
            _ => return self.other(pc, word),
        };
        let end = pc + words;
        let writes = self.ir.values.len();
        if let Some(kind) = made {
            let value = self.make(Reg(a), kind);
            self.regs.set(a, value.0);
        }
        self.push(Op {
            pc: Pc(pc),
            end: Pc(end),
            code: USUAL[code as usize].code,
            effect: if self.builtin.is_some() { Effect::Pure } else { effect },
            reads: Span::between(reads, self.ir.reads.len()),
            writes: Span::between(writes, self.ir.values.len()),
            builtin: self.builtin,
            ..EMPTY
        });
        Ok(end)
    }

    /// An operand has this kind, which tells what the operation gives. Of a join
    /// it is not known yet.
    #[inline(always)]
    fn doubt(&mut self, kind: Kind) {
        if kind == Kind::Unknown && !self.work.meetings.is_empty() {
            self.work.late.push(self.op);
        }
    }

    fn call(&mut self, pc: u32, word: Word) -> Result<u32, Fault> {
        let reads = self.ir.reads.len();
        let method = matches!(word.code, LOP_NAMECALL | LOP_NAMECALLUDATA);
        // The object, or the function.
        self.read(if method { word.b } else { word.a });
        let (call, first, words) = if method {
            let call = self.ir.code[pc as usize + 2];
            (call, 2, 3 + u32::from(call.code.has_aux()))
        } else {
            (word, 1, 1 + u32::from(word.code.has_aux()))
        };
        let base = u32::from(word.a);
        let (mut consumes, mut top) = (PackId::NONE, base + u32::from(call.b));
        if call.b == 0 {
            let taken = self.taken()?;
            (consumes, top) = (taken.pack, u32::from(taken.base));
        }
        for reg in base + first..top {
            self.read(reg as u8);
        }
        let writes = self.ir.values.len();
        let results = u32::from(call.c.saturating_sub(1));
        // Of two results the second is nil.
        let kind = match self.builtin {
            Some(builtin) if results == 1 && !method && self.program.standard() => builtin_kind(builtin),
            _ => Kind::Unknown,
        };
        for reg in base..base + results {
            let value = self.make(Reg(reg as u8), kind);
            self.regs.set(reg as u8, value.0);
        }
        // What runs has its own registers there.
        if base < self.frame {
            return Err(self.pc.fault("a loop whose own registers are written"));
        }
        self.regs.clear_from((base + results) as u8);
        let produces = self.results(word.a, call.c);
        self.push(Op {
            pc: Pc(pc),
            end: Pc(pc + words),
            code: if method { LOP_NAMECALL } else { LOP_CALL },
            effect: Effect::Call,
            reads: Span::between(reads, self.ir.reads.len()),
            writes: Span::between(writes, self.ir.values.len()),
            produces,
            consumes,
            builtin: self.builtin,
            ..EMPTY
        });
        Ok(pc + words)
    }

    /// The results that wait go to the operation at hand.
    fn taken(&mut self) -> Result<Open, Fault> {
        let taken = self.open.take().ok_or_else(|| self.pc.fault("all results of nothing"))?;
        self.ir.packs[taken.pack.index()].consumer = self.op;
        Ok(taken)
    }

    /// What is seldom there, and what does nothing.
    fn other(&mut self, pc: u32, word: Word) -> Result<u32, Fault> {
        let Word { code, a, b, c, aux, .. } = word;
        let next = pc + u32::from(USUAL[code as usize].words);
        let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
        let mut op = Op { pc: Pc(pc), end: Pc(next), code, builtin: self.builtin, ..EMPTY };
        match code {
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                op.effect = Effect::Allocate;
                let copies = if self.work.copies { self.copies(pc, a) } else { Vec::new() };
                let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
                (op.closure, op.end) = self.closure(pc, word, &copies);
                op.reads = Span::between(reads, self.ir.reads.len());
                op.writes = Span::between(writes, self.ir.values.len());
                self.push(op);
                return Ok(op.end.0);
            }
            LOP_CONCAT => {
                let (mut known, mut texts) = (true, true);
                for reg in b..=c {
                    let kind = self.read(reg);
                    known &= kind != Kind::Unknown;
                    texts &= matches!(kind, Kind::Number | Kind::String);
                }
                self.doubt(if known { Kind::Nil } else { Kind::Unknown });
                // The VM puts the parts together where they lie.
                (b..=c).for_each(|reg| self.regs.clear(reg));
                let (effect, kind) = concatenated(texts);
                op.effect = effect;
                self.write(a, kind);
            }
            LOP_SETLIST => {
                op.effect = Effect::Store;
                self.read(a);
                let mut top = u32::from(b) + u32::from(c.saturating_sub(1));
                if c == 0 {
                    let taken = self.taken()?;
                    (op.consumes, top) = (taken.pack, u32::from(taken.base));
                }
                (u32::from(b)..top).for_each(|reg| {
                    self.read(reg as u8);
                });
            }
            LOP_GETVARARGS => {
                (0..b.saturating_sub(1)).for_each(|at| self.write(a + at, Kind::Unknown));
                if b == 0 {
                    self.regs.clear_from(a);
                }
                op.produces = self.results(a, b);
            }
            LOP_NEWCLASS => {
                op.effect = Effect::Store;
                (op.closure, op.end) = self.class(pc, word);
            }
            LOP_CONSTRUCT => {
                self.work.constructs.push((self.op, self.regs.get(b)));
                (op.code, op.effect) = (LOP_DUPTABLE, Effect::Allocate);
                self.write(a, Kind::Table);
            }
            LOP_FINCONSTRUCT => {
                op.form = Form::Dead;
                self.construct(self.regs.get(a), self.regs.get(a - 1))?;
            }
            LOP_CLOSEUPVALS => op.effect = Effect::Close(Reg(a)),
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                op.form = Form::Dead;
                self.fast = self.fast(pc, next, word);
            }
            LOP_NOP | LOP_PREPVARARGS | LOP_COVERAGE => op.form = Form::Dead,
            // Every other one is a jump of its own.
            LOP_JUMP => (op.form, op.code, op.end) = (Form::Dead, LOP_NOP, Pc(pc + 2)),
            _ => {
                let Some(whole) = comparison(word, self.ir.code, next as usize) else {
                    return Err(self.pc.fault("an operation only a running program has"));
                };
                (op.form, op.end) = (Form::Boolean(whole), Pc(next + 2));
                op.effect = match self.compare(code, a, aux) {
                    Effect::Control => Effect::Pure,
                    effect => effect,
                };
                self.write(whole.result.0, Kind::Boolean);
            }
        }
        if op.builtin.is_some() {
            op.effect = Effect::Pure;
        }
        op.reads = Span::between(reads, self.ir.reads.len());
        op.writes = Span::between(writes, self.ir.values.len());
        let end = op.end.0;
        self.push(op);
        Ok(end)
    }

    #[inline(always)]
    fn write(&mut self, reg: u8, kind: Kind) {
        let value = self.make(Reg(reg), kind);
        self.regs.set(reg, value.0);
    }

    /// The operands of a test, and whether it can run anything.
    #[inline(always)]
    fn compare(&mut self, code: OpCode, a: u8, aux: u32) -> Effect {
        let left = self.read(a);
        if !matches!(code, LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ | LOP_JUMPIFLT | LOP_JUMPIFNOTLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLE) {
            return Effect::Control;
        }
        let right = self.read(aux as u8);
        self.doubt(if left == Kind::Unknown { left } else { right });
        derived(code, left, right).0
    }

    /// The operation that ends a block. The word behind it.
    fn jump(&mut self, jump: &Jump, word: Word) -> Result<u32, Fault> {
        self.op = OpId(self.ir.ops.len() as u32);
        let Word { a, b, aux, .. } = word;
        let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
        let mut op = Op {
            pc: Pc(jump.pc),
            end: Pc(jump.end),
            code: jump.code,
            form: jump.form,
            effect: Effect::Control,
            builtin: self.builtin,
            ..EMPTY
        };
        match jump.form {
            Form::Step => {
                if jump.code != LOP_JUMPBACK {
                    self.renew(a, jump.code == LOP_FORNLOOP)?;
                }
            }
            // The source evaluates the first value, the limit and the step.
            Form::For { numeric: true, .. } => {
                let mut numbers = true;
                for reg in [a + 2, a, a + 1] {
                    numbers &= self.read(reg) == Kind::Number;
                }
                if numbers {
                    self.suspect(self.op);
                }
                self.write(a + 2, Kind::Number);
                (a..a + 2).for_each(|reg| self.regs.clear(reg));
                self.lead_loop(jump, a);
            }
            Form::For { count, .. } => {
                (a..a + 3).for_each(|reg| {
                    self.read(reg);
                });
                (a + 3..a + 3 + count).for_each(|reg| self.write(reg, Kind::Unknown));
                (a..a + 3).for_each(|reg| self.regs.clear(reg));
                // The step calls, and what runs has its own registers there.
                self.regs.clear_from(a + 3 + count);
                self.lead_loop(jump, a);
            }
            _ => match jump.code {
                // One the compiler wrote for a jump reads nothing.
                LOP_JUMP => {}
                LOP_RETURN if b == 0 => {
                    let taken = self.taken()?;
                    op.consumes = taken.pack;
                    (a..taken.base).for_each(|reg| {
                    self.read(reg);
                });
                }
                LOP_RETURN => {
                    (0..b - 1).for_each(|at| {
                    self.read(a + at);
                });
                    if !self.ir.restored.is_empty() {
                        op.consumes = self.returned(self.op, reads);
                    }
                }
                LOP_LOADB => {
                    op.effect = Effect::Pure;
                    self.write(a, Kind::Boolean);
                }
                code => {
                    self.ask(code, a, aux);
                    op.effect = self.compare(code, a, aux);
                }
            },
        }
        op.reads = Span::between(reads, self.ir.reads.len());
        // `return f()` takes the results of the call before back.
        op.writes = Span::between(writes.min(self.ir.values.len()), self.ir.values.len());
        self.push(op);
        Ok(jump.end)
    }

    /// The registers of the body of a `for` stand above its own three.
    fn lead_loop(&mut self, header: &Jump, base: u8) {
        self.work.frames.push((self.work.jumps[header.other as usize].end, self.frame));
        self.frame = u32::from(base) + 3;
    }

    /// The step of a `for` finds the registers of the protocol as the header
    /// left them, and makes the variables of a generic one again.
    fn renew(&mut self, base: u8, numeric: bool) -> Result<(), Fault> {
        let made = self.ir.op(self.header()).writes;
        let own = [0, 1, 2].map(|at| self.regs.get(base + at));
        if own != if numeric { [UNSET, UNSET, made.start] } else { [UNSET; 3] } {
            return Err(self.pc.fault("a loop whose own registers are written"));
        }
        if !numeric {
            (base + 3..).zip(made.start..made.end).for_each(|(reg, value)| self.regs.set(reg, value));
            self.regs.clear_from(base + 3 + made.range().len() as u8);
        }
        Ok(())
    }

    /// The pack of the operation at hand, which gives as many values as asked.
    fn results(&mut self, base: u8, asked: u8) -> PackId {
        let demand = match asked {
            0 => Demand::Open,
            1 => Demand::Discard,
            2 => Demand::One,
            more => Demand::Fixed(more - 1),
        };
        let pack = self.pack(self.op, demand);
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

    pub(super) fn pack(&mut self, producer: OpId, demand: Demand) -> PackId {
        let id = PackId(self.ir.packs.len() as u32);
        self.ir.packs.push(Pack { producer, demand, consumer: OpId::NONE });
        id
    }

    /// See [`Workspace::copies`]: a MOVE that has no word for each variable but
    /// the closure's own, and what it gives.
    fn copies(&mut self, pc: u32, own: u8) -> Vec<(u8, ValueId)> {
        let mut copies = Vec::new();
        let captured = self.ir.code[pc as usize + 1..].iter().take_while(|word| word.code == LOP_CAPTURE);
        for word in captured.filter(|word| word.a == 0 && word.b != own) {
            let (reads, writes) = (self.ir.reads.len(), self.ir.values.len());
            let kind = self.read(word.b);
            copies.push((word.b, self.make(Reg(self.function.max_stack_size), kind)));
            self.push(Op {
                pc: Pc(pc),
                end: Pc(pc),
                code: LOP_MOVE,
                reads: Span::between(reads, reads + 1),
                writes: Span::between(writes, writes + 1),
                ..EMPTY
            });
            self.op.0 += 1;
        }
        copies
    }

    /// A closure with what it captures; the word behind that.
    fn closure(&mut self, pc: u32, word: Word, copies: &[(u8, ValueId)]) -> (SiteId, Pc) {
        // It has itself before it takes what it captures.
        self.write(word.a, Kind::Function);
        self.site(pc as usize, word, copies)
    }

    /// The function a word makes, and what it captures.
    fn site(&mut self, pc: usize, word: Word, copies: &[(u8, ValueId)]) -> (SiteId, Pc) {
        let code = self.ir.code;
        let shared = word.code == LOP_DUPCLOSURE;
        let child = if shared {
            match self.function.constants[word.d() as usize] {
                Constant::Closure(child) => child,
                _ => unreachable!("the input was checked"),
            }
        } else {
            self.function.functions[word.d() as usize]
        };
        let start = self.ir.captures.len();
        let mut end = pc + 1;
        while let Some(&capture) = code.get(end).filter(|word| word.code == LOP_CAPTURE) {
            end += 1;
            let mut value = |reg: Reg, own: bool| {
                let copy = copies.iter().find(|copy| own && copy.0 == reg.0).map(|copy| copy.1);
                let value = copy.unwrap_or(ValueId(self.regs.get(reg.0)));
                self.take(value.0);
                value
            };
            let capture = match Captured::of(capture) {
                Captured::Value(reg) => Capture::Value(value(reg, true)),
                Captured::Shared(reg) => Capture::Shared(value(reg, false)),
                Captured::Parent(slot) => Capture::Parent(slot),
                Captured::Hidden(slot) => Capture::Hidden(slot),
            };
            self.ir.captures.push(capture);
        }
        let site = SiteId(self.ir.closures.len() as u32);
        let captures = Span::between(start, self.ir.captures.len());
        self.ir.closures.push(Site { op: self.op, pc: Pc(pc as u32), child: ProtoId(child as u32), shared, captures });
        (site, Pc(end as u32))
    }

    /// A class: its first method, and the word behind it.
    #[cold]
    fn class(&mut self, pc: u32, word: Word) -> (SiteId, Pc) {
        if word.b != NO_BASE {
            self.read(word.b);
        }
        // Its methods can take it.
        self.write(word.a, Kind::Unknown);
        let code = self.ir.code;
        let (mut first, mut end) = (SiteId::NONE, Pc(pc + 2));
        for method in methods(code, pc as usize) {
            let word = code[method.closure];
            self.regs.clear(word.a);
            let (site, _) = self.site(method.closure, word, &[]);
            if !first.known() {
                first = site;
            }
            end = Pc(method.member as u32 + 2);
        }
        (first, end)
    }

    /// The table of `f {...}` is done. The next word calls what stands before it.
    fn construct(&mut self, table: Held, callee: Held) -> Result<(), Fault> {
        let made = self.ir.values.get(table as usize).map(|value| value.definition);
        let whole = match made {
            Some(Definition::Result(table)) if self.ir.constructs(table) => {
                self.work.constructs.pop() == Some((table, callee))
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
            let called = |index| op.code == LOP_CALL && index == 1 && ir.op(OpId(id.0 - 1)).code == LOP_FINCONSTRUCT;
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
                let made = ir.maker(value).filter(|&maker| ir.constructs(maker));
                made.is_some_and(|table| !called(index) && !filled(index, table))
            });
            let joined = ir.constructs(id) && op.writes.range().any(|value| ir.values[value].joined != 0);
            if apart || joined {
                return Err(op.pc.fault("a constructor call taken apart"));
            }
        }
        Ok(())
    }

    /// Everything is read: give the joins that are needed their inputs and
    /// their numbers, in the order of their blocks and registers.
    fn settle(&mut self) -> Result<(), Fault> {
        let (ir, work, regs) = (&mut self.ir, &mut *self.work, &self.regs);
        // What a needed join reads is needed too.
        let mut next = 0;
        while let Some(&at) = work.wanted.get(next) {
            next += 1;
            let Meeting { block, reg, .. } = work.meetings[at as usize];
            for &edge in &ir.into[ir.blocks[block.index()].into.range()] {
                let source = ir.edges[edge.index()].source.index();
                let held = regs.at(source, usize::from(reg.0));
                if held >= SPOILT {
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
                let at = ir.values.len();
                join.value = ValueId(at as u32);
                let joins = &mut ir.blocks[join.block.index()].joins;
                *joins = Span::between(if joins.is_empty() { at } else { joins.start as usize }, at + 1);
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
                let input = value(ValueId(regs.at(source, usize::from(ir.values[at].reg.0))));
                ir.values[input.index()].joined += 1;
                ir.inputs.push(input);
            }
            ir.values[at].definition = Definition::Join { block, inputs: start };
        }
        for &(at, op) in &work.loose {
            let read = &mut ir.reads[at as usize];
            *read = value(*read);
            let join = &mut ir.values[read.index()];
            join.reads += 1;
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
