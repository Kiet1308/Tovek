//! Bounded, exact summaries for closed helpers. Describe predicates, ordered
//! dynamic operations and all returned values, including nil. Register numbers
//! disappear. An operation is never commuted, removed or evaluated twice.

use super::super::super::{analysis, ir::*, verify};
use crate::{
    deserializer::{constant::Constant, function::Function},
    instruction::Instruction,
    op_code::OpCode::*,
};

mod compare;
mod readback;
mod reduction;
pub(super) use readback::ReadAfter;

const PATH_BUDGET: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Atom {
    Argument(u8),
    Number(u64),
    /// One-based string pool index, shared by all prototypes in this chunk.
    Text(usize),
    Boolean(bool),
    Nil,
    /// Only in a proposed substitution, referring to an argument effect.
    Snapshot(u8),
    Event(u16),
}

impl Atom {
    pub fn argument(self, parameters: &[ast::RcLocal], strings: &[&[u8]]) -> Option<ast::RValue> {
        Some(match self {
            Self::Argument(i) => parameters.get(i as usize)?.clone().into(),
            Self::Boolean(b) => ast::Literal::Boolean(b).into(),
            Self::Number(bits) => ast::Literal::Number(f64::from_bits(bits)).into(),
            Self::Text(index) => {
                ast::Literal::String(strings.get(index.checked_sub(1)?)?.to_vec()).into()
            }
            Self::Nil => ast::Literal::Nil.into(),
            Self::Event(_) | Self::Snapshot(_) => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operator {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    IDiv,
    Minus,
    Not,
    Equal,
    Less,
    LessEqual,
    Index,
    Concat,
    And,
    Or,
    Length,
}

impl Operator {
    /// AND/OR instructions select between values already in registers.
    /// A branch computing its right operand conditionally remains a Test.
    pub(super) fn binary(code: crate::op_code::OpCode) -> Option<Self> {
        match code {
            LOP_AND | LOP_ANDK => Some(Self::And),
            LOP_OR | LOP_ORK => Some(Self::Or),
            _ => Self::arithmetic(code),
        }
    }

    pub(super) fn arithmetic(code: crate::op_code::OpCode) -> Option<Self> {
        Some(match code {
            LOP_ADD | LOP_ADDK => Self::Add,
            LOP_SUB | LOP_SUBK | LOP_SUBRK => Self::Sub,
            LOP_MUL | LOP_MULK => Self::Mul,
            LOP_DIV | LOP_DIVK | LOP_DIVRK => Self::Div,
            LOP_MOD | LOP_MODK => Self::Mod,
            LOP_POW | LOP_POWK => Self::Pow,
            LOP_IDIV | LOP_IDIVK => Self::IDiv,
            _ => return None,
        })
    }
}

/// A pre-order decision tree. Otherwise / End delimit both subtrees. A
/// computed value refers to the ordinal of its event on this path.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Token {
    Compute(Operator, Atom, Option<Atom>),
    /// Loop accumulator seed and the initial, limit and stride expressions.
    Reduction {
        operator: Operator,
        counter_first: bool,
        args: Box<[Atom; 4]>,
    },
    Method(usize, Vec<Atom>),
    /// Verified fast path and the exact name read on its fallback path.
    /// Numbers here are one-based indices into the shared string table.
    Import(u8, [usize; 3]),
    Invoke(Demand, Vec<Atom>),
    Store(Atom, Atom, Atom),
    Test(Atom),
    Return(Vec<Atom>),
    Otherwise,
    End,
}

/// Coordinates for a leading event the caller can spell as an argument.
/// Its operands remain in the event stream even if the boundary changes.
#[derive(Debug)]
pub(super) struct Snapshot {
    pub register: u8,
    pub after: Pc,
}

#[derive(Debug)]
pub(super) struct Summary {
    pub(super) parameters: u8,
    results: u8,
    pub(super) tokens: Vec<Token>,
    pub snapshots: Vec<Snapshot>,
    pub(super) open: bool,
    /// Per-result locations for a pure tuple. The matcher checks the
    /// evidence for each slice separately before borrowing any result.
    pub(super) result_pcs: Option<Vec<Pc>>,
    /// An independently checked statement prefix followed by the
    /// caller's own final lookup. Reuses the original SSA graph.
    pub before_read: Option<Box<(Summary, ReadAfter)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Projection {
    All,
    First,
}

fn constant(c: &Constant) -> Option<Atom> {
    match *c {
        Constant::Number(n) if n.is_finite() => Some(Atom::Number(n.to_bits())),
        Constant::Boolean(b) => Some(Atom::Boolean(b)),
        Constant::String(index) if index != 0 => Some(Atom::Text(index)),
        Constant::Nil => Some(Atom::Nil),
        _ => None,
    }
}

fn import_path(constants: &[Constant], slot: i16, aux: u32) -> Option<[usize; 3]> {
    if !matches!(constants.get(usize::try_from(slot).ok()?), Some(Constant::Import(path)) if *path == aux as usize)
    {
        return None;
    }
    let count = (aux >> 30) as usize;
    if count == 0 {
        return None;
    }
    let mut path = [0; 3];
    for (segment, shift) in path[..count].iter_mut().zip([20, 10, 0]) {
        let Constant::String(name) = constants.get(((aux >> shift) & 1023) as usize)? else {
            return None;
        };
        if *name == 0 {
            return None;
        }
        *segment = *name;
    }
    Some(path)
}

pub(super) fn eligible(f: &Function) -> bool {
    closed(f) && f.function_name != 0
}

pub(super) fn closed(f: &Function) -> bool {
    !f.is_vararg
        && f.num_upvalues == 0
        && (1..=16).contains(&f.num_parameters)
        && (1..=64).contains(&f.instructions.len())
        && f.max_stack_size <= 64
}

impl Summary {
    pub fn width(&self) -> usize {
        usize::from(self.results)
    }

    pub fn tuple(&self) -> Option<&[Atom]> {
        if self.open || !self.snapshots.is_empty() {
            return None;
        }
        let [Token::Return(values)] = self.tokens.as_slice() else {
            return None;
        };
        Some(values)
    }

    pub fn project(&self, slots: &[Atom]) -> Self {
        Self {
            parameters: self.parameters,
            results: slots.len() as u8,
            tokens: vec![Token::Return(slots.to_vec())],
            snapshots: Vec::new(),
            open: false,
            result_pcs: None,
            before_read: None,
        }
    }

    pub fn read(id: ProtoId, f: &Function) -> Option<Self> {
        Self::read_parameters(id, f, f.num_parameters)
    }

    /// A missing trailing parameter is nil at entry. Only specialize where
    /// that fact eliminates a branch, leaving a complete checkable trace.
    pub fn omitted(id: ProtoId, f: &Function) -> Option<Self> {
        let last = f.num_parameters.checked_sub(1)?;
        if !f.instructions.iter().any(|insn| {
            matches!(insn, Instruction::AD {
            op_code: LOP_JUMPIF | LOP_JUMPIFNOT, a, .. } if *a == last)
        }) {
            return None;
        }
        Self::read_parameters(id, f, last)
    }

    fn read_parameters(id: ProtoId, f: &Function, parameters: u8) -> Option<Self> {
        if !closed(f) {
            return None;
        }
        if f.instructions
            .iter()
            .any(|&code| opcode(code) == LOP_FORNPREP)
        {
            return if parameters == f.num_parameters {
                reduction::read(id, f)
            } else {
                None
            };
        }
        let ir = analysis::build(id, f).ok()?;
        let (mut result, _) = Self::summarize(&ir, f, parameters, None)?;
        if parameters == f.num_parameters {
            result.before_read = result.split_read(&ir, f).map(Box::new);
        }
        Some(result)
    }

    fn summarize(
        ir: &FunctionIr<'_>,
        f: &Function,
        parameters: u8,
        boundary: Option<readback::Boundary>,
    ) -> Option<(Self, Option<ReadAfter>)> {
        if ir.packs.len() > 16 || !ir.closures.is_empty() || ir.values.len() > 128 {
            return None;
        }
        let mut values = vec![None; ir.values.len()];
        let mut joins = Vec::new();
        for (slot, v) in ir.values.iter().enumerate() {
            match v.definition {
                Definition::Parameter => {
                    values[slot] = Some(if v.reg.0 < parameters {
                        Atom::Argument(v.reg.0)
                    } else {
                        Atom::Nil
                    })
                }
                Definition::Join { block, inputs } => joins.push((block, slot, inputs)),
                _ => {}
            }
        }
        let mut builder = Builder {
            ir,
            boundary,
            constants: &f.constants,
            joins,
            tokens: Vec::new(),
            results: None,
            remaining: PATH_BUDGET,
            open: false,
            snapshots: Vec::new(),
            folded: false,
            result_pcs: None,
        };
        builder.walk(BlockId(0), None, values)?;
        if parameters != f.num_parameters && !builder.folded {
            return None;
        }
        Some((
            Self {
                parameters,
                results: builder.results?,
                tokens: builder.tokens,
                snapshots: builder.snapshots,
                open: builder.open,
                result_pcs: builder.result_pcs,
                before_read: None,
            },
            builder.boundary.and_then(|b| b.seen),
        ))
    }
}

struct Builder<'a, 'code> {
    boundary: Option<readback::Boundary>,
    ir: &'a FunctionIr<'code>,
    constants: &'a [Constant],
    joins: Vec<(BlockId, usize, Span)>,
    tokens: Vec<Token>,
    results: Option<u8>,
    remaining: usize,
    snapshots: Vec<Snapshot>,
    open: bool,
    folded: bool,
    result_pcs: Option<Vec<Pc>>,
}

impl Builder<'_, '_> {
    fn compute(&mut self, op: Operator, lhs: Atom, rhs: Option<Atom>) -> Atom {
        let id = self.tokens.len() as u16;
        self.tokens.push(Token::Compute(op, lhs, rhs));
        Atom::Event(id)
    }

    fn walk(
        &mut self,
        block: BlockId,
        edge: Option<EdgeId>,
        mut values: Vec<Option<Atom>>,
    ) -> Option<()> {
        let ir = self.ir;
        if let Some(incoming) = edge {
            for &(owner, slot, args) in &self.joins {
                if owner != block {
                    continue;
                }
                let source = ir.incoming[args.indices()]
                    .iter()
                    .find(|arg| arg.edge == incoming)?;
                values[slot] = Some(values[source.value.index()]?);
            }
        }
        let mut predicate = None;
        let mut builtin = None;
        for i in ir.blocks[block.index()].ops.indices() {
            self.remaining = self.remaining.checked_sub(1)?;
            let id = OpId(i as u32);
            let op = ir.op(id);
            let operands = ir.operands(id);
            let read = |index: usize| values.get(operands.get(index)?.index()).copied().flatten();
            let k = |index: usize| constant(self.constants.get(index)?);
            let value = match ir.instruction(id) {
                Instruction::BC {
                    op_code: LOP_NOP, ..
                }
                | Instruction::AD {
                    op_code: LOP_JUMP, ..
                }
                | Instruction::E {
                    op_code: LOP_JUMPX, ..
                } => continue,
                Instruction::BC {
                    op_code:
                        LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3
                        | LOP_FASTPCALL,
                    a,
                    ..
                } => {
                    let target = verify::fastcall::checked_target(ir, id).ok()?;
                    builtin = Some((target, a));
                    continue;
                }
                Instruction::AD {
                    op_code: LOP_GETIMPORT,
                    d,
                    aux,
                    ..
                } => {
                    let (target, fast) = builtin?;
                    if target.index() != i + 1 {
                        return None;
                    }
                    let load = Atom::Event(self.tokens.len() as u16);
                    self.tokens
                        .push(Token::Import(fast, import_path(self.constants, d, aux)?));
                    load
                }
                Instruction::BC {
                    op_code: LOP_CALL | LOP_CALLFB,
                    b: 1..,
                    ..
                } => {
                    let pack = ir.packs[op.produces?.index()];
                    if op.consumes.is_some() {
                        return None;
                    }
                    let inputs = (0..operands.len()).map(read).collect::<Option<Vec<_>>>()?;
                    match (builtin.take(), inputs.first()) {
                        (None, Some(Atom::Argument(_))) => {}
                        (Some((target, fast)), Some(Atom::Event(at)))
                            if target == id
                                && usize::from(*at) + 1 == self.tokens.len()
                                && matches!(self.tokens.last(),Some(Token::Import(n,_)) if *n==fast) =>
                            {}
                        _ => return None,
                    }
                    let ordinal = self.tokens.len();
                    self.tokens.push(Token::Invoke(pack.demand, inputs));
                    let result = Atom::Event(ordinal as u16);
                    match pack.demand {
                        Demand::Discard if op.writes.len() == 0 => continue,
                        Demand::One => result,
                        Demand::Open if ir.blocks.len() == 1 && i + 2 == ir.ops.len() => {
                            // No open arguments, stores or delayed consumers.
                            let ret = OpId(id.0 + 1);
                            if opcode(ir.instruction(ret)) != LOP_RETURN
                                || ir.op(ret).consumes != op.produces
                                || !ir.operands(ret).is_empty()
                            {
                                return None;
                            }
                            self.open = true;
                            self.results = Some(1);
                            self.tokens.push(Token::Return(vec![result]));
                            return Some(());
                        }
                        _ => return None,
                    }
                }
                Instruction::BC {
                    op_code: LOP_NAMECALL,
                    aux,
                    ..
                } if self.tokens.len() == self.snapshots.len()
                    && ir.blocks.len() == 1
                    && i + 2 == ir.ops.len() =>
                {
                    let Constant::String(name) = *self.constants.get(aux as usize)? else {
                        return None;
                    };
                    let args = (0..operands.len()).map(read).collect::<Option<Vec<_>>>()?;
                    let pack = ir.packs[op.produces?.index()];
                    let ret = OpId(id.0 + 1);
                    if opcode(ir.instruction(ret)) != LOP_RETURN || op.consumes.is_some() {
                        return None;
                    }
                    match pack.demand {
                        Demand::Open
                            if ir.op(ret).consumes == op.produces
                                && ir.operands(ret).is_empty() =>
                        {
                            self.open = true;
                        }
                        Demand::One if ir.operands(ret) == [ValueId(op.writes.start)] => {}
                        _ => return None,
                    }
                    let result = Atom::Event(self.tokens.len() as u16);
                    self.tokens.push(Token::Method(name, args));
                    self.tokens.push(Token::Return(vec![result]));
                    self.results = Some(1);
                    return Some(());
                }
                Instruction::BC {
                    op_code: LOP_RETURN,
                    b,
                    ..
                } if (1..=9).contains(&b) => {
                    if self.boundary.is_some() {
                        // An earlier exit bypasses the caller's retained read.
                        return None;
                    }
                    if *self.results.get_or_insert(b - 1) != b - 1
                        || operands.len() != (b - 1) as usize
                    {
                        return None;
                    }
                    if self.tokens.is_empty() && self.snapshots.is_empty() && operands.len() >= 4 {
                        self.result_pcs = operands
                            .iter()
                            .map(|&value| {
                                let Definition::Result(producer) = ir.value(value).definition
                                else {
                                    return None;
                                };
                                Some(ir.op(producer).pc)
                            })
                            .collect();
                    }
                    self.tokens.push(Token::Return(
                        (0..operands.len()).map(read).collect::<Option<_>>()?,
                    ));
                    return Some(());
                }
                Instruction::BC {
                    op_code: LOP_MOVE, ..
                } => read(0)?,
                Instruction::BC {
                    op_code: LOP_LOADNIL,
                    ..
                } => Atom::Nil,
                Instruction::BC {
                    op_code: LOP_LOADB,
                    b,
                    ..
                } => Atom::Boolean(b != 0),
                Instruction::AD {
                    op_code: LOP_LOADN,
                    d,
                    ..
                } => Atom::Number(f64::from(d).to_bits()),
                Instruction::AD {
                    op_code: LOP_LOADK,
                    d,
                    ..
                } => k(d as usize)?,
                Instruction::BC {
                    op_code: LOP_LOADKX,
                    aux,
                    ..
                } => k(aux as usize)?,
                Instruction::BC {
                    op_code: code @ (LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN),
                    c,
                    aux,
                    ..
                } => {
                    let (key, source) = match code {
                        LOP_SETTABLE => (read(1)?, read(2)?),
                        LOP_SETTABLEKS => {
                            let key @ Atom::Text(_) = k(aux as usize)? else {
                                return None;
                            };
                            (key, read(1)?)
                        }
                        LOP_SETTABLEN => (Atom::Number((f64::from(c) + 1.0).to_bits()), read(1)?),
                        _ => unreachable!(),
                    };
                    if op.writes.len() != 0 {
                        return None;
                    }
                    self.tokens.push(Token::Store(read(0)?, key, source));
                    continue;
                }
                // Every access is a distinct event, even for repeated reads of
                // one field. __index can run user code on each evaluation.
                Instruction::BC {
                    op_code: LOP_GETTABLE,
                    ..
                } => self.compute(Operator::Index, read(0)?, Some(read(1)?)),
                Instruction::BC {
                    op_code: LOP_GETTABLEKS,
                    aux,
                    ..
                } => {
                    let key @ Atom::Text(_) = k(aux as usize)? else {
                        return None;
                    };
                    self.compute(Operator::Index, read(0)?, Some(key))
                }
                Instruction::BC {
                    op_code: LOP_GETTABLEN,
                    c,
                    ..
                } => {
                    let key = Atom::Number((f64::from(c) + 1.0).to_bits());
                    self.compute(Operator::Index, read(0)?, Some(key))
                }
                // Larger CONCAT runs have a separate operand schedule.
                Instruction::BC {
                    op_code: LOP_CONCAT,
                    ..
                } if operands.len() == 2 => {
                    self.compute(Operator::Concat, read(0)?, Some(read(1)?))
                }
                Instruction::BC {
                    op_code: LOP_MINUS, ..
                } => self.compute(Operator::Minus, read(0)?, None),
                Instruction::BC {
                    op_code: LOP_NOT, ..
                } => self.compute(Operator::Not, read(0)?, None),
                Instruction::BC {
                    op_code: LOP_LENGTH,
                    ..
                } => self.compute(Operator::Length, read(0)?, None),
                Instruction::BC { op_code, b, c, .. } => {
                    let operator = Operator::binary(op_code)?;
                    let (lhs, rhs) = if matches!(op_code, LOP_SUBRK | LOP_DIVRK) {
                        (k(b.into())?, read(0)?)
                    } else if operands.len() == 1 {
                        (read(0)?, k(c.into())?)
                    } else {
                        (read(0)?, read(1)?)
                    };
                    self.compute(operator, lhs, Some(rhs))
                }
                Instruction::AD { op_code, .. } => {
                    let test = match op_code {
                        LOP_JUMPIF | LOP_JUMPIFNOT => read(0)?,
                        LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => {
                            self.compute(Operator::Equal, read(0)?, Some(read(1)?))
                        }
                        LOP_JUMPIFLT | LOP_JUMPIFNOTLT => {
                            self.compute(Operator::Less, read(0)?, Some(read(1)?))
                        }
                        LOP_JUMPIFLE | LOP_JUMPIFNOTLE => {
                            self.compute(Operator::LessEqual, read(0)?, Some(read(1)?))
                        }
                        _ => return None,
                    };
                    let inverted = matches!(
                        op_code,
                        LOP_JUMPIFNOT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE
                    );
                    predicate = Some((test, inverted));
                    continue;
                }
                _ => return None,
            };
            if op.writes.len() != 1 {
                return None;
            }
            if let Some(boundary) = &mut self.boundary
                && boundary.stop == id
            {
                boundary.finish(op.pc, self.tokens.pop()?)?;
                self.tokens.push(Token::Return(Vec::new()));
                self.results = Some(0);
                return Some(());
            }
            // Each independent leading event can belong to the caller or
            // to the helper. A MOVE of its value is never a second event.
            if block == BlockId(0)
                && let Atom::Event(ordinal) = value
                && self.snapshots.len() == ordinal as usize
                && matches!(op.effect, Effect::Call | Effect::Lookup)
                && self.tokens[ordinal as usize].argument_effect()
            {
                let register = ir.values[op.writes.start as usize].reg.0;
                if self
                    .snapshots
                    .last()
                    .is_none_or(|last| last.register < register)
                {
                    self.snapshots.push(Snapshot {
                        register,
                        after: op.end,
                    });
                }
            }
            values[op.writes.start as usize] = Some(value);
        }
        let first = ir.blocks[block.index()].outgoing.start;
        let successors = ir.successors(block);
        if successors.iter().any(|edge| edge.target <= block) {
            return None;
        }
        match (predicate, successors) {
            (None, [next]) => self.walk(next.target, Some(EdgeId(first)), values),
            (Some((test, inverted)), [_, _]) => {
                let yes = usize::from(inverted);
                let no = 1 - yes;
                if test == Atom::Nil {
                    self.folded = true;
                    return self.walk(
                        successors[no].target,
                        Some(EdgeId(first + no as u32)),
                        values,
                    );
                }
                self.tokens.push(Token::Test(test));
                self.walk(
                    successors[yes].target,
                    Some(EdgeId(first + yes as u32)),
                    values.clone(),
                )?;
                self.tokens.push(Token::Otherwise);
                self.walk(
                    successors[no].target,
                    Some(EdgeId(first + no as u32)),
                    values,
                )?;
                self.tokens.push(Token::End);
                Some(())
            }
            _ => None,
        }
    }
}
