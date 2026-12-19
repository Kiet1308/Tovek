//! Local, dense identities for one immutable function. A PC counts VM words,
//! including AUX. An operation can own several PCs. A register denotes a
//! location, a value one write, and a cell shared storage with a lifetime.

use crate::{instruction::Instruction, op_code::OpCode};
use std::ops::Range;

macro_rules! id {
    ($($name:ident),+) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(super) struct $name(pub u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    )+};
}
id!(
    ProtoId,
    Pc,
    OpId,
    BlockId,
    EdgeId,
    ValueId,
    CellId,
    PackId,
    ClosureSiteId,
    BindingId
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Reg(pub u8);

/// A range in a dense side table. All arena bounds are checked on admission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn between(start: usize, end: usize) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
        }
    }

    pub fn indices(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    pub fn len(self) -> usize {
        self.indices().len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Unsupported(&'static str),
    Unsafe(&'static str),
    Budget(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Issue {
    pub pc: Pc,
    pub cause: Refusal,
}

impl Pc {
    pub fn issue(self, cause: Refusal) -> Issue {
        Issue { pc: self, cause }
    }
}

/// The number of slots requested by the VM. The open tail is a single
/// dependency on the producer, independent of max_stack_size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Demand {
    Discard,
    One,
    Fixed(u8),
    Open,
}

impl Demand {
    pub fn decode(count: u8) -> Self {
        match count {
            0 => Self::Open,
            1 => Self::Discard,
            2 => Self::One,
            _ => Self::Fixed(count - 1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pack {
    pub producer: OpId,
    pub base: Reg,
    pub demand: Demand,
    pub open_consumer: Option<OpId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Capture {
    Value(ValueId),
    Reference(CellId),
    Parent(CellId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cell {
    Upvalue(u8),
    Local { reg: Reg, first_site: ClosureSiteId },
}

/// A static creation site. Multiple executions of NEWCLOSURE at the same
/// site can allocate distinct objects, including on successive iterations.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ClosureSite {
    pub op: OpId,
    pub child: ProtoId,
    pub shared_constant: bool,
    pub captures: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Definition {
    Parameter,
    Result(OpId),
    Join {
        block: BlockId,
        inputs: Span,
    },
    /// Trivial block parameters preserve their identity for diagnostics.
    Alias(ValueId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Value {
    pub reg: Reg,
    pub definition: Definition,
    pub uses: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Incoming {
    pub edge: EdgeId,
    pub value: ValueId,
}

/// Observable operations retain their original order even if they have no
/// readers. All cells may alias until a more precise fact proves otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    Pure,
    Lookup,
    Store,
    Dynamic,
    Call,
    Allocate,
    ReadCell(CellId),
    WriteCell(CellId),
    Close(Reg),
    Control,
    FastPath,
}

impl Effect {
    /// Whether a script can tell that the operation was left out.
    pub fn acts(self) -> bool {
        !matches!(self, Effect::Pure | Effect::Allocate | Effect::ReadCell(_))
    }
}

/// Facts about the surrounding program. A proven VAL capture makes the
/// reference stable, never a field, method or lookup through that reference.
#[derive(Clone, Copy, Default)]
pub(super) struct Evaluation<'a> {
    pub readonly: &'a [bool],
}

impl Evaluation<'_> {
    pub fn ordered(self, effect: Effect) -> bool {
        match effect {
            // Nothing can tell when a table or closure was made. Its fields and
            // the cells it shares are operations and storage of their own.
            Effect::Pure | Effect::Allocate => false,
            Effect::ReadCell(cell) => !self.readonly.get(cell.index()).copied().unwrap_or(false),
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EdgeKind {
    Next,
    Taken,
    Fallthrough,
    Jump,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Edge {
    pub source: BlockId,
    pub target: BlockId,
    pub kind: EdgeKind,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Block {
    pub ops: Span,
    pub outgoing: Span,
    pub incoming: Vec<EdgeId>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Op {
    pub pc: Pc,
    pub end: Pc,
    pub block: BlockId,
    pub reads: Span,
    pub writes: Span,
    pub effect: Effect,
    pub consumes: Option<PackId>,
    pub produces: Option<PackId>,
    pub closure: Option<ClosureSiteId>,
    pub form: Form,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Form {
    Plain,
    /// A comparison followed by two private, complementary LOADBs.
    Boolean(Comparison),
    /// One visible result binding per iteration variable.
    For(ForPair),
    Advance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ForPair {
    pub base: Reg,
    pub step: Pc,
    pub numeric: bool,
    pub count: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Comparison {
    pub result: Reg,
    pub negate: bool,
}

#[derive(Debug)]
pub(super) struct FunctionIr<'a> {
    pub proto: ProtoId,
    pub code: &'a [Instruction],
    pub constants: &'a [crate::deserializer::constant::Constant],
    pub ops: Vec<Op>,
    pub by_pc: Vec<OpId>,
    pub blocks: Vec<Block>,
    pub edges: Vec<Edge>,
    pub reads: Vec<ValueId>,
    pub values: Vec<Value>,
    pub incoming: Vec<Incoming>,
    pub packs: Vec<Pack>,
    pub cells: Vec<Cell>,
    pub closures: Vec<ClosureSite>,
    pub captures: Vec<Capture>,
}

impl FunctionIr<'_> {
    /// The initial parameter edge, when present, precedes all VM words.
    pub fn first_block(&self) -> usize {
        usize::from(self.blocks[0].ops.len() == 0)
    }

    /// Whether an operand has a register of its own in the frame of the
    /// operation, where a local is copied in turn. Any other reads the local
    /// in place, after all the operands around it.
    pub fn copies_operand(&self, id: OpId, index: usize) -> bool {
        use crate::op_code::OpCode::*;
        let op = self.op(id);
        match opcode(self.instruction(id)) {
            LOP_CALL | LOP_CALLFB | LOP_CONCAT => true,
            LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_SETLIST => index != 0,
            LOP_RETURN => op.reads.len() > 1 || op.consumes.is_some(),
            _ => matches!(op.form, Form::For(_)),
        }
    }

    /// No edge enters the block: code after a `break` or a `return`.
    pub fn unreachable(&self, block: BlockId) -> bool {
        block.0 != 0 && self.blocks[block.index()].incoming.is_empty()
    }

    pub fn op(&self, id: OpId) -> &Op {
        &self.ops[id.index()]
    }

    pub fn instruction(&self, id: OpId) -> Instruction {
        self.code[self.op(id).pc.index()]
    }

    pub fn operands(&self, id: OpId) -> &[ValueId] {
        &self.reads[self.op(id).reads.indices()]
    }

    pub fn successors(&self, block: BlockId) -> &[Edge] {
        &self.edges[self.blocks[block.index()].outgoing.indices()]
    }

    pub fn value(&self, id: ValueId) -> &Value {
        &self.values[id.index()]
    }
}

pub(super) fn opcode(instruction: Instruction) -> OpCode {
    match instruction {
        Instruction::BC { op_code, .. }
        | Instruction::AD { op_code, .. }
        | Instruction::E { op_code, .. } => op_code,
    }
}
