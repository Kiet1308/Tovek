//! Bounded, exact summaries for closed helpers. Describe predicates, ordered
//! dynamic operations and all returned values, including nil. Register numbers
//! disappear. An operation is never commuted, removed or evaluated twice.

use super::super::super::{analysis, ir::*};
use crate::{
    deserializer::{constant::Constant, function::Function},
    instruction::Instruction,
    op_code::OpCode::*,
};

const PATH_BUDGET: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Atom {
    Argument(u8),
    Number(u64),
    Boolean(bool),
    Nil,
    Event(u16),
}

impl Atom {
    pub fn argument(self, parameters: &[ast::RcLocal]) -> Option<ast::RValue> {
        Some(match self {
            Self::Argument(i) => parameters.get(i as usize)?.clone().into(),
            Self::Boolean(b) => ast::Literal::Boolean(b).into(),
            Self::Number(bits) => ast::Literal::Number(f64::from_bits(bits)).into(),
            Self::Nil => ast::Literal::Nil.into(),
            Self::Event(_) => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operator {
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
}

/// A pre-order decision tree. Otherwise / End delimit both subtrees. A
/// computed value refers to the ordinal of its event on this path.
#[derive(Debug, PartialEq, Eq)]
enum Token {
    Compute(Operator, Atom, Option<Atom>),
    Test(Atom),
    Return(Vec<Atom>),
    Otherwise,
    End,
}

#[derive(Debug)]
pub(super) struct Summary {
    parameters: u8,
    results: u8,
    tokens: Vec<Token>,
}

fn constant(c: &Constant) -> Option<Atom> {
    match *c {
        Constant::Number(n) if n.is_finite() => Some(Atom::Number(n.to_bits())),
        Constant::Boolean(b) => Some(Atom::Boolean(b)),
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
    pub fn read(id: ProtoId, f: &Function) -> Option<Self> {
        if !eligible(f) {
            return None;
        }
        let ir = analysis::build(id, f).ok()?;
        if !ir.packs.is_empty() || !ir.closures.is_empty() || ir.values.len() > 128 {
            return None;
        }
        let mut values = vec![None; ir.values.len()];
        let mut joins = Vec::new();
        for (slot, v) in ir.values.iter().enumerate() {
            match v.definition {
                Definition::Parameter => values[slot] = Some(Atom::Argument(v.reg.0)),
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
        };
        builder.walk(BlockId(0), None, values)?;
        Some(Self {
            parameters: f.num_parameters,
            results: builder.results?,
            tokens: builder.tokens,
        })
    }

    /// Infer one simultaneous substitution, shared by every path. Unused
    /// parameters are unknown even when passing nil would produce similar text.
    pub fn solve(&self, caller: &Self) -> Option<Vec<Atom>> {
        if self.results != caller.results || self.tokens.len() != caller.tokens.len() {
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
                (Token::Test(a), Token::Test(x)) => bind(*a, *x)?,
                (Token::Return(a), Token::Return(x)) if a.len() == x.len() => {
                    for (&a, &x) in a.iter().zip(x) {
                        bind(a, x)?;
                    }
                }
                (Token::Otherwise, Token::Otherwise) | (Token::End, Token::End) => {}
                _ => return None,
            }
        }
        bindings.into_iter().collect()
    }

    /// Reconstruct the proposed helper expansion independently and compare
    /// the exact stream, rather than trusting the solver's partial matches.
    pub fn certifies(&self, args: &[Atom], caller: &Self) -> bool {
        if args.len() != self.parameters as usize
            || self.results != caller.results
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
                Token::Test(a) => Token::Test(substitute(*a)) == *other,
                Token::Return(values) => matches!(other, Token::Return(outputs)
                if values.iter().copied().map(substitute).eq(outputs.iter().copied())),
                other_token => other_token == other,
            })
    }
}

struct Builder<'a, 'code> {
    ir: &'a FunctionIr<'code>,
    constants: &'a [Constant],
    joins: Vec<(BlockId, usize, Span)>,
    tokens: Vec<Token>,
    results: Option<u8>,
    remaining: usize,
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
                    op_code: LOP_RETURN,
                    b,
                    ..
                } if (2..=9).contains(&b) => {
                    if *self.results.get_or_insert(b - 1) != b - 1
                        || operands.len() != (b - 1) as usize
                    {
                        return None;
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
                    op_code: LOP_MINUS, ..
                } => self.compute(Operator::Minus, read(0)?, None),
                Instruction::BC {
                    op_code: LOP_NOT, ..
                } => self.compute(Operator::Not, read(0)?, None),
                Instruction::BC { op_code, b, c, .. } => {
                    let operator = match op_code {
                        LOP_ADD | LOP_ADDK => Operator::Add,
                        LOP_SUB | LOP_SUBK | LOP_SUBRK => Operator::Sub,
                        LOP_MUL | LOP_MULK => Operator::Mul,
                        LOP_DIV | LOP_DIVK | LOP_DIVRK => Operator::Div,
                        LOP_MOD | LOP_MODK => Operator::Mod,
                        LOP_POW | LOP_POWK => Operator::Pow,
                        LOP_IDIV | LOP_IDIVK => Operator::IDiv,
                        _ => return None,
                    };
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
