//! Bounded, exact summaries for closed helpers. Describe predicates, ordered
//! dynamic operations and all returned values, including nil. Register numbers
//! disappear. An operation is never commuted, removed or evaluated twice.

use super::super::super::{analysis, ir::*};
use crate::{
    deserializer::{constant::Constant, function::Function},
    instruction::Instruction,
    op_code::OpCode::*,
};

mod reduction;

const PATH_BUDGET: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Atom {
    Argument(u8),
    Number(u64),
    /// One-based string pool index, shared by all prototypes in this chunk.
    Text(usize),
    Boolean(bool),
    Nil,
    /// The fixed scalar result of the nth eager call, in evaluation order.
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
}

impl Operator {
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
    Test(Atom),
    Return(Vec<Atom>),
    Otherwise,
    End,
}

/// A callback completed before the helper's first observable operation.
/// Only a parameter may be the callee. Its operands may not depend on
/// another callback, so the calls can be spelled as sibling arguments.
#[derive(Debug)]
pub(super) struct Snapshot {
    pub inputs: Vec<Atom>,
    pub register: u8,
    pub after: Pc,
}

#[derive(Debug)]
pub(super) struct Summary {
    parameters: u8,
    results: u8,
    pub(super) tokens: Vec<Token>,
    pub snapshots: Vec<Snapshot>,
    pub(super) open: bool,
    /// Per-result locations for a pure tuple. The matcher checks the
    /// evidence for each slice separately before borrowing any result.
    pub(super) result_pcs: Option<Vec<Pc>>,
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

pub(super) fn eligible(f: &Function) -> bool {
    !f.is_vararg
        && f.num_upvalues == 0
        && (1..=16).contains(&f.num_parameters)
        && (1..=64).contains(&f.instructions.len())
        && f.max_stack_size <= 64
        && f.function_name != 0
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
        if !eligible(f) {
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
            ir: &ir,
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
        Some(Self {
            parameters,
            results: builder.results?,
            tokens: builder.tokens,
            snapshots: builder.snapshots,
            open: builder.open,
            result_pcs: builder.result_pcs,
        })
    }

    pub fn projection(&self, caller: &Self) -> Option<Projection> {
        if self.open == caller.open && self.results == caller.results {
            Some(Projection::All)
        } else if !caller.open && caller.results == 1 && (self.open || self.results > 1) {
            Some(Projection::First)
        } else {
            None
        }
    }

    /// Infer one simultaneous substitution, shared by every path. Unused
    /// parameters are unknown even when passing nil would produce similar text.
    pub fn solve(&self, caller: &Self, erased: impl Fn(u8) -> Option<Atom>) -> Option<Vec<Atom>> {
        let projection = self.projection(caller)?;
        if !self.snapshots.is_empty() || self.tokens.len() != caller.tokens.len() {
            return None;
        }
        let mut bindings = vec![None; self.parameters as usize];
        let mut bind = |formal: Atom, actual: Atom| -> Option<()> {
            match formal {
                Atom::Argument(i) if !matches!(actual, Atom::Event(_)) => {
                    let slot = bindings.get_mut(i as usize)?;
                    (*slot.get_or_insert(actual) == actual).then_some(())
                }
                _ => (formal == actual).then_some(()),
            }
        };
        for (pattern, actual) in self.tokens.iter().zip(&caller.tokens) {
            match (pattern, actual) {
                (Token::Compute(op, a, b), Token::Compute(other, x, y)) if op == other => {
                    bind(*a, *x)?;
                    match (b, y) {
                        (Some(b), Some(y)) => bind(*b, *y)?,
                        (None, None) => {}
                        _ => return None,
                    }
                }
                (
                    Token::Reduction {
                        operator,
                        counter_first,
                        args,
                    },
                    Token::Reduction {
                        operator: other,
                        counter_first: order,
                        args: inputs,
                    },
                ) if operator == other && counter_first == order => {
                    for (&formal, &actual) in args.iter().zip(inputs.iter()) {
                        bind(formal, actual)?;
                    }
                }
                (Token::Test(a), Token::Test(x)) => bind(*a, *x)?,
                (Token::Method(a, inputs), Token::Method(b, args))
                    if a == b && inputs.len() == args.len() =>
                {
                    for (&formal, &actual) in inputs.iter().zip(args) {
                        bind(formal, actual)?;
                    }
                }
                (Token::Return(a), Token::Return(x))
                    if a.len() == x.len() || projection == Projection::First =>
                {
                    for (&a, &x) in a.iter().zip(x) {
                        bind(a, x)?;
                    }
                }
                (Token::Otherwise, Token::Otherwise) | (Token::End, Token::End) => {}
                _ => return None,
            }
        }
        bindings
            .into_iter()
            .enumerate()
            .map(|(i, value)| {
                value.or_else(|| {
                    if projection != Projection::First && caller.snapshots.is_empty() {
                        return None;
                    }
                    let arg = erased(i as u8)?;
                    (projection == Projection::First || matches!(arg, Atom::Snapshot(_)))
                        .then_some(arg)
                })
            })
            .collect()
    }

    /// Reconstruct the proposed helper expansion independently and compare
    /// the exact stream, rather than trusting the solver's partial matches.
    pub fn certifies(&self, args: &[Atom], caller: &Self) -> bool {
        if args.len() != self.parameters as usize
            || self.projection(caller).is_none()
            || !self.snapshots.is_empty()
            || !caller.replays_arguments(args)
            || self.tokens.len() != caller.tokens.len()
            || args.iter().any(|a| {
                matches!(a, Atom::Event(_))
                    || matches!(a, Atom::Argument(i) if *i >= caller.parameters)
            })
        {
            return false;
        }
        let substitute = |a: Atom| match a {
            Atom::Argument(i) => args[i as usize],
            a => a,
        };
        self.tokens
            .iter()
            .zip(&caller.tokens)
            .all(|(token, other)| match token {
                Token::Compute(op, a, b) => {
                    Token::Compute(*op, substitute(*a), b.map(substitute)) == *other
                }
                Token::Reduction { operator, counter_first, args } => matches!(other,
                    Token::Reduction { operator: actual, counter_first: order, args: inputs }
                    if operator == actual && counter_first == order
                        && args.iter().copied().map(substitute).eq(inputs.iter().copied())),
                Token::Test(a) => Token::Test(substitute(*a)) == *other,
                Token::Method(name, inputs) => matches!(other, Token::Method(target, args)
                    if name == target && inputs.iter().copied().map(substitute).eq(args.iter().copied())),
                Token::Return(values) => matches!(other, Token::Return(outputs)
                if values.iter().take(usize::from(caller.results)).copied().map(substitute).eq(outputs.iter().copied())),
                other_token => other_token == other,
            })
    }
}

impl Summary {
    /// Each eager evaluation must appear once in the argument list, in
    /// bytecode order. A helper may read its parameter more than once, in
    /// reverse order, on one path only or not at all.
    pub fn replays_arguments(&self, args: &[Atom]) -> bool {
        args.iter()
            .filter_map(|arg| match arg {
                Atom::Snapshot(i) => Some(usize::from(*i)),
                _ => None,
            })
            .eq(0..self.snapshots.len())
    }
}

struct Builder<'a, 'code> {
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
                    op_code: LOP_CALL | LOP_CALLFB,
                    b,
                    c: 2,
                    ..
                } if b != 0 && self.tokens.is_empty() && block == BlockId(0) => {
                    let pack = ir.packs[op.produces?.index()];
                    let inputs = (0..operands.len()).map(read).collect::<Option<Vec<_>>>()?;
                    if op.consumes.is_some()
                        || pack.demand != Demand::One
                        // A later call frame must leave all earlier results below it.
                        || self.snapshots.last().is_some_and(|v| v.register >= pack.base.0)
                        || !matches!(inputs.first(), Some(Atom::Argument(_)))
                        || inputs
                            .iter()
                            .any(|a| matches!(a, Atom::Snapshot(_) | Atom::Event(_)))
                    {
                        return None;
                    }
                    let ordinal = u8::try_from(self.snapshots.len()).ok()?;
                    self.snapshots.push(Snapshot {
                        inputs,
                        register: pack.base.0,
                        after: op.end,
                    });
                    Atom::Snapshot(ordinal)
                }
                Instruction::BC {
                    op_code: LOP_NAMECALL,
                    aux,
                    ..
                } if self.tokens.is_empty() && ir.blocks.len() == 1 && i + 2 == ir.ops.len() => {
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
                    self.tokens.push(Token::Method(name, args));
                    self.tokens.push(Token::Return(vec![Atom::Event(0)]));
                    self.results = Some(1);
                    return Some(());
                }
                Instruction::BC {
                    op_code: LOP_RETURN,
                    b,
                    ..
                } if (2..=9).contains(&b) => {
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
                Instruction::BC { op_code, b, c, .. } => {
                    let operator = Operator::arithmetic(op_code)?;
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
