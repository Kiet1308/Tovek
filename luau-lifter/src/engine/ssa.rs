//! One function as operations over values. Registers are gone: a value is one
//! write, a join is where several reach one read. A step of the program that
//! takes several VM words is one operation: a method call, a comparison with
//! the two booleans it loads, a closure with its captures, a library call with
//! its fast path, and a call put back where the compiler had copied a function.
//!
//! Everything lies in flat arrays that a [`Workspace`] hands from one function
//! to the next. Blocks stand in bytecode order; the labels are those the
//! source had, with Luau's jump threading undone.

mod asks;
mod decode;
pub(in crate::engine) mod dump;
mod graph;
mod kinds;
mod labels;
pub(in crate::engine) mod oracle;
pub(in crate::engine) mod operands;
mod ranges;
mod restore;
#[cfg(test)]
mod tests;
mod values;

use super::program::{self, NOWHERE, Ops, Program, Range, Slot, comparison};
use crate::{
    deserializer::{constant::Constant, function::Function},
    op_code::OpCode::{self, *},
};
pub(in crate::engine) use crate::instruction::Word;
pub(in crate::engine) use asks::Asks;
use graph::Registers;
use labels::Jump;

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(in crate::engine) struct $name(pub u32);

        #[allow(dead_code)] // Not every kind needs all.
        impl $name {
            /// The place of one that is not there.
            pub const NONE: Self = Self(u32::MAX);

            pub fn index(self) -> usize {
                self.0 as usize
            }

            pub fn known(self) -> bool {
                self != Self::NONE
            }
        }
    )+};
}
pub(in crate::engine) use ids;
ids!(
    ProtoId,
    /// A VM word, AUX words counted.
    Pc,
    OpId,
    BlockId,
    EdgeId,
    ValueId,
    PackId,
    /// An index into [`Ir::closures`].
    SiteId,
    /// An index into the recorded ranges of the function.
    RangeId,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::engine) struct Reg(pub u8);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn between(start: usize, end: usize) -> Self {
        Self { start: start as u32, end: end as u32 }
    }

    pub fn range(self) -> std::ops::Range<usize> {
        self.start as usize..self.end as usize
    }

    pub fn len(self) -> usize {
        (self.end - self.start) as usize
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub fn contains(self, index: usize) -> bool {
        self.range().contains(&index)
    }
}

/// Makes a list anew: `count` times `value`. Lists are short and each has another
/// length, so a fill that is told the length mostly guesses wrong when it is done.
/// This writes a fixed number each time, and cuts off what is too much.
#[inline(never)]
pub(in crate::engine) fn refill<T: Copy>(list: &mut Vec<T>, count: usize, value: T) {
    list.clear();
    while list.len() < count {
        list.extend_from_slice(&[value; 16]);
    }
    list.truncate(count);
}

/// Why a function cannot be built. Only bytecode Luau never writes gets here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Fault {
    pub pc: Pc,
    pub reason: &'static str,
}

impl Pc {
    pub fn fault(self, reason: &'static str) -> Fault {
        Fault { pc: self, reason }
    }
}

/// How many results a call or `...` is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Demand {
    Discard,
    One,
    Fixed(u8),
    /// All of them, for the operation that takes the pack.
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Pack {
    pub producer: OpId,
    pub demand: Demand,
    pub consumer: OpId,
}

/// What evaluating an operation can do or notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Effect {
    /// Any point of time gives the same value and nothing raises.
    Pure,
    /// Makes a table, closure or string. Nothing can tell when.
    Allocate,
    /// Reads a global or an import that somebody may change.
    Lookup,
    /// May run a metamethod or raise.
    Dynamic,
    Store,
    Call,
    /// Reads or writes an upvalue somebody writes; the slot.
    ReadUpvalue(u8),
    WriteUpvalue(u8),
    Close(Reg),
    Control,
}

impl Effect {
    /// Whether a script can tell that the operation was left out.
    pub fn acts(self) -> bool {
        !matches!(self, Self::Pure | Self::Allocate | Self::ReadUpvalue(_))
    }
}

/// What is proven about a value, by the operations that make it alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) enum Kind {
    #[default]
    Unknown,
    Nil,
    Boolean,
    Number,
    String,
    Table,
    Function,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Definition {
    Parameter,
    Result(OpId),
    /// `inputs` is the start of a run in [`Ir::inputs`], one for each edge
    /// into the block, in the order of [`Block::into`].
    Join { block: BlockId, inputs: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Value {
    pub reg: Reg,
    pub kind: Kind,
    pub definition: Definition,
    /// How many operands of operations it is, and the last operation that reads
    /// it. A join has a reader, or is an input of one that has.
    pub reads: u32,
    pub reader: OpId,
    /// How many inputs of joins it is.
    pub joined: u32,
    /// The recorded range it belongs to: every value of a range is the same
    /// variable of the source.
    pub range: RangeId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum EdgeKind {
    /// Off the end of a block.
    Next,
    Jump,
    /// A conditional jump that jumps, or falls through.
    Taken,
    Fallthrough,
    /// From the step of a loop to its body.
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Edge {
    pub source: BlockId,
    /// Where the source had it go, threading undone.
    pub target: BlockId,
    pub kind: EdgeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Block {
    pub ops: Span,
    /// A run of [`Ir::edges`]; of a conditional jump first the taken one.
    pub out: Span,
    /// A run of [`Ir::into`]: the edges of live blocks alone.
    pub into: Span,
    /// A run of [`Ir::values`]: the joins at its start, by register.
    pub joins: Span,
    /// Whether control gets here. A dead block has edges but no values, and its
    /// operations read and write none.
    pub live: bool,
    /// Where control really goes on from here: a block, or a kind of `return`.
    /// Two labels are the same place iff these are equal ([`Ir::same`]).
    pub lands: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Comparison {
    pub result: Reg,
    pub negate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Form {
    Plain,
    /// A comparison and the two booleans it loads.
    Boolean(Comparison),
    /// The header of a `for`; its step stands in a block of its own.
    For { step: OpId, numeric: bool, count: u8 },
    /// `FORNLOOP`, `FORGLOOP` or the jump back of a loop. No statement.
    Step,
    /// An index into [`Ir::restored`].
    Restored(u32),
    /// A word that is part of another operation, or says nothing.
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Op {
    pub pc: Pc,
    pub end: Pc,
    pub block: BlockId,
    /// Of several codes for one thing the plain one: LOADK for LOADKX, JUMP for
    /// JUMPX, CALL for CALLFB, and those for tables where the object may be
    /// userdata. A RETURN that stood for a jump is a JUMP. [`Ir::word`] has the
    /// word as it is.
    pub code: OpCode,
    pub effect: Effect,
    pub form: Form,
    /// Runs of [`Ir::reads`] and [`Ir::values`].
    pub reads: Span,
    pub writes: Span,
    pub produces: PackId,
    pub consumes: PackId,
    pub closure: SiteId,
    /// The builtin a fast path before the call proves it to be, or [`PCALL`] or
    /// [`XPCALL`]. The operations that load the function have it too: the
    /// program loads it behind the arguments, but may say it before them.
    pub builtin: Option<u8>,
}

/// An operation of no words with nothing in it.
const EMPTY: Op = Op {
    pc: Pc(0),
    end: Pc(0),
    block: BlockId(0),
    code: LOP_NOP,
    effect: Effect::Pure,
    form: Form::Plain,
    reads: Span { start: 0, end: 0 },
    writes: Span { start: 0, end: 0 },
    produces: PackId::NONE,
    consumes: PackId::NONE,
    closure: SiteId::NONE,
    builtin: None,
};

/// The constant an operation names, as [`Ir::constant`] has it.
fn constant_of(word: Word) -> Option<usize> {
    Some(match word.code {
        LOP_LOADK | LOP_DUPTABLE => word.d() as usize,
        LOP_LOADKX | LOP_GETGLOBAL | LOP_SETGLOBAL | LOP_GETTABLEKS | LOP_SETTABLEKS | LOP_NAMECALL | LOP_NEWCLASS | LOP_CONSTRUCT => {
            word.aux as usize
        }
        // The rest is a cache of the running program.
        LOP_GETUDATAKS | LOP_SETUDATAKS | LOP_NAMECALLUDATA => word.aux as usize & 0xffff,
        LOP_JUMPXEQKN | LOP_JUMPXEQKS => word.aux as usize & 0xff_ffff,
        LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK => usize::from(word.c),
        LOP_SUBRK | LOP_DIVRK => usize::from(word.b),
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Capture {
    /// Never written after the closure is made.
    Value(ValueId),
    /// The variable itself; the value it holds when the closure is made.
    Shared(ValueId),
    /// An upvalue of this function.
    Parent(u8),
    /// See [`program::Captured::Hidden`].
    Hidden(Option<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Site {
    pub op: OpId,
    /// The NEWCLOSURE or DUPCLOSURE.
    pub pc: Pc,
    pub child: ProtoId,
    /// Luau may hand out one object every time (DUPCLOSURE).
    pub shared: bool,
    /// A run of [`Ir::captures`].
    pub captures: Span,
}

/// A value of a function named without the ids of one [`Ir`]: what the
/// operation at `pc` writes to a register, or what the register holds where the
/// block at `pc` begins. A parameter is what its register holds at the first
/// word. The word at the start of an earlier restored call writes its results.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::engine) enum Place {
    Made { pc: Pc, reg: Reg },
    Entered { pc: Pc, reg: Reg },
    /// The function never looks at it there.
    Nothing,
    /// Nil or `false`: a test for truth is all that tells. Only until all calls
    /// are found.
    Unsaid,
    /// All that is left are the extra arguments of the caller: `...`.
    Rest,
    Nil,
    Boolean(bool),
    Number(f64),
    Integer(i64),
    /// An index into the string table of the chunk, or behind it into the texts
    /// that come with the calls.
    String(u32),
    /// An index into the constants of the function named first.
    Constant(ProtoId, u32),
}

/// A function that restored calls name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::engine) struct Named {
    /// Where it is made: the function and the word.
    pub home: ProtoId,
    pub pc: Pc,
    /// All of those calls stand in `home` itself.
    pub here: bool,
}

/// A call to put back over the words `start..end`, which are a copy of
/// `helper`. Control enters the copy at `start` only and leaves it at `end`.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::engine) struct Restored {
    pub helper: ProtoId,
    pub start: Pc,
    pub end: Pc,
    pub callee: Callee,
    /// The function is this field of a table nothing else is stored into, and
    /// `callee` tells where that is made. An index as [`Place::String`] has.
    pub member: Option<u32>,
    pub arguments: Vec<Place>,
    /// The register each result is in at `end`; [`u8::MAX`] if nothing reads it.
    pub results: Vec<Reg>,
    /// Registers that hold variables closures share, which the helper stores
    /// in. As with any call, they keep the value they had here.
    pub keeps: Vec<Reg>,
    /// Upvalues of the helper that the copy took into a register of its own
    /// before it went on.
    pub held: Vec<u8>,
    /// Every way out of the helper gives exactly these many.
    pub exact: bool,
    /// The helper takes no more than these arguments, and the last is a value.
    pub filled: bool,
}

/// Where the function of a restored call comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Callee {
    /// The closure this function makes at a word.
    Made(Pc),
    /// A variable of the function `home`, which this one lies in: the closure
    /// made there at the word. A slot it has already, if any.
    Outer { home: ProtoId, pc: Pc },
}

/// A checked bytecode function in the form the later stages work on.
#[derive(Debug, Default)]
pub(in crate::engine) struct Ir<'a> {
    pub proto: u32,
    pub code: &'a [Word],
    pub constants: &'a [Constant],
    /// By word, 0 if unknown; empty if the function has no lines.
    pub lines: &'a [u32],
    /// The variables the compiler recorded, by where they start.
    pub ranges: &'a [Range],
    pub parameters: u8,
    pub vararg: bool,
    pub ops: Vec<Op>,
    /// The operation each word belongs to.
    pub by_pc: Vec<OpId>,
    pub blocks: Vec<Block>,
    /// By source block.
    pub edges: Vec<Edge>,
    /// By target block.
    pub into: Vec<EdgeId>,
    pub reads: Vec<ValueId>,
    /// Parameters, then the results in the order of the operations. Joins stand
    /// behind them, in the order of their blocks and then of their registers.
    pub values: Vec<Value>,
    /// The first join in [`Self::values`].
    pub joins: u32,
    pub inputs: Vec<ValueId>,
    pub packs: Vec<Pack>,
    pub closures: Vec<Site>,
    pub captures: Vec<Capture>,
    pub restored: &'a [Restored],
    /// The functions made here that restored calls name, here or inside, by the
    /// word that makes them, or the table they are in. Each needs a variable, read here or not.
    pub called: &'a [Named],
    /// By a function made here: the words of [`Self::called`] that calls put
    /// back in it name.
    pub asked: &'a [(ProtoId, Pc)],
    /// Asked for where a host may replace the libraries: whether a restored
    /// call names this function.
    pub copied: bool,
    /// See [`Restored::held`], for the calls of this function: Luau copies it
    /// there again, and what is an upvalue here is a register then.
    pub held: &'a [(ProtoId, u8)],
    /// The words that have a line of a function Luau copied.
    pub foreign: Vec<Foreign>,
    /// Whether a test in it has an answer.
    pub asks: Asks,
}

/// The words of a copy, and those behind it up to where the compiler set
/// another line.
#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Foreign {
    start: u32,
    end: u32,
    /// The lines the call may stand on.
    lines: (u32, u32),
}

impl Ir<'_> {
    pub fn op(&self, id: OpId) -> &Op {
        &self.ops[id.index()]
    }

    pub fn word(&self, id: OpId) -> Word {
        self.code[self.op(id).pc.index()]
    }

    pub fn operands(&self, id: OpId) -> &[ValueId] {
        &self.reads[self.op(id).reads.range()]
    }

    /// Whether an operation is a CONSTRUCT. A call put back can begin with that word.
    fn constructs(&self, id: OpId) -> bool {
        self.op(id).code == LOP_DUPTABLE && self.word(id).code == LOP_CONSTRUCT
    }

    /// The functions an operation makes: one, or the methods of a class.
    pub fn sites(&self, op: &Op) -> &[Site] {
        let Some(sites) = self.closures.get(op.closure.index()..) else { return &[] };
        let count = if op.code == LOP_NEWCLASS { sites.partition_point(|site| site.op == sites[0].op) } else { 1 };
        &sites[..count]
    }

    /// How many of its operands are evaluated: what closures take is a variable,
    /// and nobody looks what is in it.
    pub fn evaluated(&self, op: &Op) -> usize {
        match op.code {
            LOP_NEWCLASS => usize::from(self.code[op.pc.index()].b != crate::classes::NO_BASE).min(op.reads.len()),
            _ if op.closure.known() => 0,
            _ => op.reads.len(),
        }
    }

    /// What the function that is made at a word is given.
    pub fn given(&self, pc: Pc) -> &[Capture] {
        let site = self.sites(self.op(self.by_pc[pc.index()])).iter().find(|site| site.pc == pc);
        site.map_or(&[], |site| &self.captures[site.captures.range()])
    }

    /// What they are given.
    pub fn taken(&self, op: &Op) -> &[Capture] {
        match self.sites(op) {
            [] => &[],
            [first, .., last] | [first @ last] => &self.captures[first.captures.start as usize..last.captures.end as usize],
        }
    }

    pub fn value(&self, id: ValueId) -> &Value {
        &self.values[id.index()]
    }

    /// Whether the last operand of an operation can stand for several: the list
    /// of a `for`, or what fills a call put back.
    pub fn takes_rest(&self, id: OpId) -> bool {
        match self.op(id).form {
            Form::For { numeric, .. } => !numeric,
            Form::Restored(at) => self.restored[at as usize].filled,
            _ => false,
        }
    }

    /// The operation that makes a value, unless it is a parameter or a join, or
    /// none of the function.
    pub fn maker(&self, id: ValueId) -> Option<OpId> {
        match self.values.get(id.index())?.definition {
            Definition::Result(op) => Some(op),
            _ => None,
        }
    }

    pub fn block(&self, id: BlockId) -> &Block {
        &self.blocks[id.index()]
    }

    /// The last operation of a block.
    pub fn end(&self, id: BlockId) -> OpId {
        OpId(self.block(id).ops.end - 1)
    }

    pub fn successors(&self, id: BlockId) -> &[Edge] {
        &self.edges[self.block(id).out.range()]
    }

    pub fn entries(&self, id: BlockId) -> &[EdgeId] {
        &self.into[self.block(id).into.range()]
    }

    /// Whether two labels are one place of the source. The block behind the
    /// last one is the end of the function.
    pub fn same(&self, a: BlockId, b: BlockId) -> bool {
        a == b || self.lands(a) == self.lands(b)
    }

    /// Whether the word before a block gives registers back, and from which on.
    /// Then none of them has a cell in the block, however control gets there:
    /// the `continue` of a `repeat` jumps right behind the close of what was
    /// declared after another `continue`, and older versions of Luau forgot to
    /// close it in front of the jump.
    pub fn closed_above(&self, block: BlockId) -> Option<Reg> {
        let before = OpId(self.block(block).ops.start.checked_sub(1)?);
        (self.op(before).code == LOP_CLOSEUPVALS).then(|| Reg(self.word(before).a))
    }

    pub fn lands(&self, block: BlockId) -> u32 {
        self.blocks.get(block.index()).map_or(END, |block| block.lands)
    }

    /// The input a join takes over an edge into its block.
    pub fn input(&self, join: ValueId, edge: EdgeId) -> ValueId {
        let Definition::Join { block, inputs } = self.value(join).definition else {
            unreachable!("no join")
        };
        let at = self.entries(block).iter().position(|&entry| entry == edge);
        self.inputs[inputs as usize + at.expect("an edge into the block of the join")]
    }
}

/// Numbers no builtin has, for the two with a fast path of their own.
pub(in crate::engine) const PCALL: u8 = 254;
pub(in crate::engine) const XPCALL: u8 = 255;

/// Why a function is not planned yet: see [`Ir::asks`].
pub(in crate::engine) const ASKS: &str = "tests that the function answers itself";

/// [`Block::lands`] of a plain `return`, and of falling off the end.
pub(in crate::engine) const END: u32 = 1 << 31;

impl<'a> Ir<'a> {
    pub fn proto(&self) -> ProtoId {
        ProtoId(self.proto)
    }

    /// The operations that make [`Self::called`]. Code nothing leads to makes
    /// none, also where Luau put a copy there.
    pub fn named(&self) -> impl Iterator<Item = (&Named, OpId)> {
        let made = self.called.iter().map(|named| (named, self.by_pc[named.pc.index()]));
        made.filter(|&(_, made)| self.block(self.op(made).block).live)
    }

    /// The line an operation starts on, 0 if unknown.
    /// The line of an operation, 0 if nothing tells: without lines, and where a
    /// function was copied, whose lines the copy has.
    pub fn line(&self, id: OpId) -> u32 {
        if self.copied(id).is_some() { 0 } else { self.recorded(id) }
    }

    /// The lines an operation may stand on, for how things look: all that is
    /// free around a call put back, so that they tell nothing.
    pub fn about(&self, id: OpId) -> (u32, u32) {
        self.free(id).unwrap_or_else(|| (self.recorded(id), self.recorded(id)))
    }

    /// The same for one that is part of such a call alone.
    pub fn free(&self, id: OpId) -> Option<(u32, u32)> {
        self.copied(id).map(|words| words.lines)
    }

    /// The same for who asks in order. `next`: the first call that is not passed.
    pub fn free_after(&self, id: OpId, next: &mut usize) -> Option<(u32, u32)> {
        let pc = self.op(id).pc.0;
        while self.foreign.get(*next).is_some_and(|words| words.end <= pc) {
            *next += 1;
        }
        self.foreign.get(*next).filter(|words| words.start <= pc).map(|words| words.lines)
    }

    fn copied(&self, id: OpId) -> Option<&Foreign> {
        let pc = self.op(id).pc.0;
        let next = self.foreign.partition_point(|words| words.end <= pc);
        self.foreign.get(next).filter(|words| words.start <= pc)
    }

    /// A call put back stands on the line of what its arguments are made of, or
    /// below the statement before it.
    fn place_calls(&mut self, defined: u32) {
        if self.lines.is_empty() {
            return;
        }
        let mut before = 0;
        for call in self.restored {
            // What loads its constants has the line of the function already.
            let mut start = call.start.index();
            let line = self.lines[start];
            let loads = |word: Word| {
                matches!(word.code, LOP_MOVE | LOP_LOADK | LOP_LOADN | LOP_LOADB | LOP_LOADNIL)
            };
            while start > before && self.lines[start - 1] == line && loads(self.code[start - 1]) {
                start -= 1;
            }
            self.foreign.push(Foreign { start: start as u32, end: call.end.0, lines: (0, 0) });
            before = call.end.index();
        }
        for at in 0..self.foreign.len() {
            let Foreign { start, mut end, .. } = self.foreign[at];
            let last = self.lines[end as usize - 1];
            while self.lines.get(end as usize) == Some(&last) {
                end += 1;
            }
            let next = self.foreign.get(at + 1).map_or(u32::MAX, |next| next.start);
            end = end.min(next);
            let id = self.by_pc[start as usize];
            let (mut line, mut waits) = (defined + 1, false);
            if id.0 > 0 {
                let before = OpId(id.0 - 1);
                let op = self.op(before);
                waits = op.writes.len() == 1 && {
                    let Value { reads, joined, reader, .. } = *self.value(ValueId(op.writes.start));
                    reads == 1 && joined == 0 && reader >= id
                };
                line = self.about(before).0 + u32::from(!waits);
            }
            let below = self.lines.get(end as usize).copied().filter(|_| end < next).unwrap_or(0);
            let lines = match below {
                _ if below + 1 == line => (below, below),
                _ if below > line && !waits => (line, below - 1),
                _ => (line, line),
            };
            self.foreign[at] = Foreign { start, end, lines };
        }
    }

    /// The line the compiler gave an operation, whosever it is.
    pub fn recorded(&self, id: OpId) -> u32 {
        self.lines.get(self.op(id).pc.index()).copied().unwrap_or(0)
    }

    /// The joins at the start of a block, by register.
    pub fn joins(&self, block: BlockId) -> impl Iterator<Item = ValueId> + '_ {
        let joins = self.blocks.get(block.index()).map_or(Span::default(), |block| block.joins);
        joins.range().map(|at| ValueId(at as u32))
    }

    /// What a join is, by the edges into its block.
    pub fn inputs(&self, join: ValueId) -> &[ValueId] {
        match self.value(join).definition {
            Definition::Join { block, inputs } => &self.inputs[inputs as usize..][..self.block(block).into.len()],
            _ => &[],
        }
    }

    /// The function a value is, if this one makes it, through copies.
    pub fn function(&self, mut value: ValueId) -> Option<ProtoId> {
        loop {
            let op = self.op(self.maker(value)?);
            match op.code {
                LOP_MOVE => value = self.reads[op.reads.start as usize],
                LOP_NEWCLOSURE | LOP_DUPCLOSURE => return Some(self.closures[op.closure.index()].child),
                _ => return None,
            }
        }
    }

    /// The constant an operation names: what it loads, a key, the name of a
    /// global or method, the second operand of the K forms (the first of SUBRK
    /// and DIVRK), what JUMPXEQKN and JUMPXEQKS compare with, a template.
    pub fn constant(&self, id: OpId) -> Option<&'a Constant> {
        if let Form::Restored(_) = self.op(id).form {
            return None;
        }
        self.constants.get(constant_of(self.word(id))?)
    }

    /// Whether an operand is copied into the frame of the operation, where the
    /// source has it. Any other is read when the operation runs, behind all
    /// the operands around it: `r + f()` sees what `f` stores in `r`.
    pub fn copies_operand(&self, id: OpId, index: usize) -> bool {
        let op = self.op(id);
        match op.code {
            // The fast path of a library call with so few arguments reads a
            // variable in place, also where this code has a copy of it.
            LOP_CALL if op.builtin.is_some() && op.reads.len() <= 4 && !op.consumes.known() => index == 0,
            LOP_CALL | LOP_CONCAT => true,
            LOP_NAMECALL | LOP_SETLIST => index != 0,
            LOP_RETURN => op.reads.len() > 1 || op.consumes.known(),
            _ => matches!(op.form, Form::For { .. }),
        }
    }

}

/// Storage that goes from function to function.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    spare: Vec<Ir<'static>>,
    /// What a closure takes a copy of is copied right before that. Where Luau
    /// put the code of a function in place, that is a variable which the next
    /// turn of a loop may store in, and no source says so without a copy.
    pub copies: bool,
    /// What the bytecode records of variables is left out: it may say anything.
    pub unrecorded: bool,
    // ---- by word
    /// A bit for each word where a block starts.
    lead: Vec<u64>,
    /// By word of [`Self::lead`]: the blocks that start below.
    rank: Vec<u32>,
    // ---- in order
    jumps: Vec<Jump>,
    /// By jump: whether a `return` gives variables; empty unless asked.
    variable: Vec<bool>,
    loops: Vec<labels::Loop>,
    /// Headers whose step has not come yet.
    headers: Vec<u32>,
    around: Vec<labels::Loop>,
    over: Vec<labels::Over>,
    waiting: Vec<labels::Waiting>,
    touched: Vec<labels::Touched>,
    todo: Vec<u32>,
    // ---- by block
    /// The first word, and at last the end of the function.
    starts: Vec<u32>,
    /// The jump that ends it, or [`graph::NO_JUMP`].
    ends: Vec<u32>,
    /// What changes in it, or on a round of the loop it starts; if asked.
    written: Vec<Option<Registers>>,
    carried: Vec<Registers>,
    part: Vec<u32>,
    regs: Option<Box<values::Registry>>,
    /// The `for` loops around: the word behind each, and [`Builder::frame`]
    /// outside of it.
    frames: Vec<(u32, u32)>,
    // ---- values
    meetings: Vec<values::Meeting>,
    /// Those of them something reads.
    wanted: Vec<u32>,
    /// Operations whose kind may be known once those of the joins are.
    late: Vec<OpId>,
    /// By value: a closure may have stored something else where it was; empty
    /// if none can have.
    exposed: Vec<bool>,
    /// The reads of joins, and who reads.
    loose: Vec<(u32, OpId)>,
    /// By register: the recorded variable in it.
    active: Vec<RangeId>,
    /// The values of recorded variables in order: the variable, the place, the
    /// value.
    made: Vec<(RangeId, u32, ValueId)>,
    entered: Vec<restore::Entered>,
    /// The tables of CONSTRUCT that are not done, and what will be called.
    constructs: Vec<(OpId, values::Held)>,
    /// The tests that might have an answer.
    suspects: Vec<asks::Suspect>,
    sources: asks::Seen,
    /// By register, see [`asks::Tested`]. `turn` tells functions apart.
    tested: Box<[asks::Tested]>,
    turn: u32,
    next_range: usize,
    next_entered: usize,
    /// The next word where a range begins or a place is noted.
    next_event: u32,
}

/// An [`Ir`] without what it borrows, to be kept beside the calls it has back.
pub(in crate::engine) struct Built(Box<Ir<'static>>);

macro_rules! own {
    ($of:expr, $($name:ident),+) => {
        Ir { $($name: $of.$name,)+ joins: $of.joins, asks: $of.asks, ..Ir::default() }
    };
}

impl Built {
    fn of(ir: Ir<'_>) -> Self {
        Self(Box::new(own!(ir, ops, by_pc, blocks, edges, into, reads, values, inputs, packs, closures, captures, foreign)))
    }

    /// The function again. `restored`: the calls it was built with.
    pub fn with<'a>(self, program: &'a Program<'a>, proto: ProtoId, restored: &'a [Restored]) -> Box<Ir<'a>> {
        Box::new(Ir::begin(*self.0, program, proto, restored))
    }
}

impl<'a> Ir<'a> {
    pub fn kept(self) -> Built {
        Built::of(self)
    }

    /// `own`: the lists, whatever is in them.
    fn begin(own: Ir<'a>, program: &'a Program<'a>, proto: ProtoId, restored: &'a [Restored]) -> Self {
        let function = program.function(proto);
        Self {
            proto: proto.0,
            code: &function.instructions,
            constants: &function.constants,
            lines: program.lines(proto),
            ranges: program.ranges(proto),
            parameters: function.num_parameters,
            vararg: function.is_vararg,
            restored,
            ..own
        }
    }
}

/// So many functions leave their storage behind: a script may have thousands.
pub(in crate::engine) const SPARE: usize = 16;
/// Most have less words. The storage of each is made for that many, if the script
/// has a function as long, and grows once for a longer one.
const ROOM: usize = 512;

impl Workspace {
    /// Take the storage of a function nobody needs any more.
    pub fn recycle(&mut self, mut ir: Ir<'_>) {
        macro_rules! clear {
            ($($name:ident),+) => { $(ir.$name.clear();)+ };
        }
        if self.spare.len() < SPARE {
            clear!(ops, by_pc, blocks, edges, into, reads, values, inputs, packs, closures, captures, foreign);
            ir.asks = Asks::Nothing;
            self.spare.push(own!(ir, ops, by_pc, blocks, edges, into, reads, values, inputs, packs, closures, captures, foreign));
        }
    }
}

struct Builder<'x, 'a> {
    program: &'a Program<'a>,
    function: &'a Function<'a>,
    ir: Ir<'a>,
    work: &'x mut Workspace,
    /// The first block only enters the loop at the first word.
    entry: bool,
    // ---- where the walk over the values is
    block: BlockId,
    op: OpId,
    pc: Pc,
    regs: Box<values::Registry>,
    /// The registers below belong to the `for` loops around: no call has its
    /// frame there.
    frame: u32,
    /// The call whose copy comes next.
    next_copy: usize,
    /// The library call whose fast path came last.
    fast: Option<decode::Fast>,
    /// Results that wait for the operation that takes them.
    open: Option<values::Open>,
    /// An operation read a register that holds nothing.
    unset: Option<Fault>,
    /// The library function the operation at hand calls, or loads to call it.
    builtin: Option<u8>,
    slots: &'a [Slot],
    /// See [`super::program::Proto::loads_library`].
    library: bool,
}

/// Build one function, with `restored` calls in place of the code Luau copied.
/// They stand in the order of the code and do not overlap.
pub(in crate::engine) fn build<'a>(
    program: &'a Program<'a>,
    proto: ProtoId,
    restored: &'a [Restored],
    work: &mut Workspace,
) -> Result<Box<Ir<'a>>, Fault> {
    let function = program.function(proto);
    let words = function.instructions.len();
    // Without any storage the functions are kept, and each has its own.
    let (mut spare, most) = match work.spare.pop() {
        Some(spare) => (spare, words.max(program.longest.min(ROOM))),
        None => (Ir::default(), words),
    };
    make_room(&mut spare.ops, words, most);
    // One more: see `push`.
    make_room(&mut spare.by_pc, words + 1, most + 1);
    make_room(&mut spare.reads, words, most);
    make_room(&mut spare.values, words, most);
    let mut ir = Ir::begin(spare, program, proto, restored);
    if work.unrecorded {
        ir.ranges = &[];
    }
    let regs = work.regs.take().unwrap_or_default();
    work.suspects.clear();
    work.turn = work.turn.wrapping_add(1);
    if work.tested.is_empty() {
        work.tested = vec![asks::Tested::NONE; 256].into();
    }
    let mut builder = Builder {
        program,
        function,
        ir,
        work,
        block: BlockId(0),
        op: OpId::NONE,
        pc: Pc(0),
        regs,
        frame: 0,
        next_copy: 0,
        fast: None,
        open: None,
        unset: None,
        builtin: None,
        slots: program.slots(proto),
        library: program.proto(proto).loads_library,
        entry: false,
    };
    builder.jumps()?;
    builder.unthread()?;
    builder.graph()?;
    builder.values()?;
    builder.constructed()?;
    if !builder.work.suspects.is_empty() {
        builder.ir.asks = builder.answers();
    }
    builder.trim_ranges();
    builder.ir.place_calls(function.line_defined as u32);
    let Builder { ir, work, regs, .. } = builder;
    work.regs = Some(regs);
    Ok(Box::new(ir))
}

/// Room for `words` in an empty list, or for `most` if there is not.
fn make_room<T>(list: &mut Vec<T>, words: usize, most: usize) {
    if list.capacity() < words {
        // Growing would copy what was in it.
        *list = Vec::with_capacity(most);
    }
}
