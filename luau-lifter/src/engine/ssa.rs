//! One function as operations over values. Registers are gone: a value is one
//! write, a join is where several reach one read. A step of the program that
//! takes several VM words is one operation: a method call, a comparison with
//! the two booleans it loads, a closure with its captures, a library call with
//! its fast path, and a call put back where the compiler had copied a function.
//!
//! Everything lies in flat arrays that a [`Workspace`] hands from one function
//! to the next. Blocks stand in bytecode order; the labels are those the
//! source had, with Luau's jump threading undone.

use crate::{instruction::Instruction, op_code::OpCode};

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(in crate::engine) struct $name(pub u32);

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
    /// Whether its place among the others can be noticed.
    pub fn ordered(self) -> bool {
        !matches!(self, Self::Pure | Self::Allocate)
    }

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
    /// How many operations read it, and the last of them.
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
    /// A run of [`Ir::into`].
    pub into: Span,
    /// Whether control gets here. A dead block has edges but no values.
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
    pub code: OpCode,
    pub effect: Effect,
    pub form: Form,
    /// Runs of [`Ir::reads`] and [`Ir::values`].
    pub reads: Span,
    pub writes: Span,
    pub produces: PackId,
    pub consumes: PackId,
    pub closure: SiteId,
    /// The builtin a fast path before the call proves it to be.
    pub builtin: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Capture {
    /// Never written after the closure is made.
    Value(ValueId),
    /// The variable itself; the value it holds when the closure is made.
    Shared(ValueId),
    /// An upvalue of this function.
    Parent(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Site {
    pub op: OpId,
    pub child: ProtoId,
    /// Luau may hand out one object every time (DUPCLOSURE).
    pub shared: bool,
    /// A run of [`Ir::captures`].
    pub captures: Span,
}

/// A value of a function named without the ids of one [`Ir`]: what the word
/// at `pc` writes to a register, or what the register holds where the block
/// at `pc` begins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::engine) enum Place {
    Made { pc: Pc, reg: Reg },
    Entered { pc: Pc, reg: Reg },
    /// A result of an earlier restored call.
    Restored { call: u32, result: u8 },
    Nil,
    Boolean(bool),
    Number(f64),
    Integer(i64),
    /// An index into the string table of the chunk.
    String(u32),
    /// An index into the constants of the function named first.
    Constant(ProtoId, u32),
}

/// A call to put back over the words `start..end`, which are a copy of
/// `helper`. Control enters the copy at `start` only and leaves it at `end`.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::engine) struct Restored {
    pub helper: ProtoId,
    pub start: Pc,
    pub end: Pc,
    pub callee: Callee,
    pub arguments: Vec<Place>,
    /// The register each result is in at `end`; [`u8::MAX`] if nothing reads it.
    pub results: Vec<Reg>,
    /// Every way out of the helper gives exactly these many.
    pub exact: bool,
}

/// Where the function of a restored call comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Callee {
    /// The closure this function makes at a word.
    Made(Pc),
    /// A variable of the function `home`, which this one lies in: the closure
    /// made there at the word. A slot it has already, if any.
    Outer { home: ProtoId, pc: Pc },
    /// The function itself.
    Own,
}

/// A checked bytecode function in the form the later stages work on.
#[derive(Debug, Default)]
pub(in crate::engine) struct Ir<'a> {
    pub proto: u32,
    pub code: &'a [Instruction],
    pub constants: &'a [crate::deserializer::constant::Constant],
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
    /// behind them.
    pub values: Vec<Value>,
    /// The first join in [`Self::values`].
    pub joins: u32,
    pub inputs: Vec<ValueId>,
    pub packs: Vec<Pack>,
    pub closures: Vec<Site>,
    pub captures: Vec<Capture>,
    pub restored: &'a [Restored],
}

impl Ir<'_> {
    pub fn op(&self, id: OpId) -> &Op {
        &self.ops[id.index()]
    }

    pub fn word(&self, id: OpId) -> Instruction {
        self.code[self.op(id).pc.index()]
    }

    pub fn operands(&self, id: OpId) -> &[ValueId] {
        &self.reads[self.op(id).reads.range()]
    }

    pub fn value(&self, id: ValueId) -> &Value {
        &self.values[id.index()]
    }

    /// The operation that makes a value, unless it is a parameter or a join.
    pub fn maker(&self, id: ValueId) -> Option<OpId> {
        match self.value(id).definition {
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

/// [`Block::lands`] of a plain `return`, and of falling off the end.
pub(in crate::engine) const END: u32 = 1 << 31;
