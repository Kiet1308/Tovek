//! What a value calls itself, asked before anything is written: one that says
//! what it is gets a variable where the source may have had one. The rules are
//! those the names of the finished tree come from.

use super::{variables::Variables, *};
use crate::{
    deserializer::constant::Constant,
    engine::{
        names::own::{self, Is, Values},
        tree::Binary,
    },
    instruction::Instruction,
    op_code::OpCode::*,
};

/// Something with a value, as the rules take it apart.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Part {
    Value(ValueId),
    /// By its place among the constants of the function.
    Constant(u32),
    Number(i16),
    /// The first names of an import, by its operation.
    Import(OpId, u8),
    Node(NodeId),
    /// The one value a variable has.
    Behind(ValueId),
}

pub(super) struct Named<'x, 'a> {
    pub program: &'x Program<'a>,
    pub ir: &'x Ir<'a>,
    pub plan: &'x Plan,
    pub variables: &'x Variables,
}

/// From here on the name is that of a module the value loads.
pub(super) const MODULE: u8 = 70;

impl<'a> Named<'_, 'a> {
    /// How sure the name is that a value gives itself.
    pub(super) fn rank(&self, value: ValueId) -> u8 {
        own::name(self, Part::Value(value)).map_or(0, |own| own.rank)
    }

    fn string(&self, name: usize) -> &'a [u8] {
        self.program.string(name).unwrap_or_default()
    }

    fn text(&self, constant: u32) -> &'a [u8] {
        match self.ir.constants.get(constant as usize) {
            Some(&Constant::String(name)) => self.string(name),
            _ => b"",
        }
    }

    fn named(&self, op: OpId) -> &'a [u8] {
        match self.ir.constant(op) {
            Some(&Constant::String(name)) => self.string(name),
            _ => b"",
        }
    }

    fn constant(&self, constant: Option<&Constant>) -> Is<'a, Part> {
        match constant {
            Some(Constant::Nil) => Is::Nil,
            Some(&Constant::Boolean(value)) => Is::Boolean(value),
            Some(&Constant::Number(value)) => Is::Number(value),
            Some(&Constant::String(name)) => Is::String(self.string(name)),
            _ => Is::Other,
        }
    }

    fn made(&self, value: ValueId, op: OpId) -> Is<'a, Part> {
        let ir = self.ir;
        let at = ir.op(op);
        let read = |index: usize| Part::Value(ir.operands(op)[index]);
        let (b, c) = match ir.word(op) {
            Instruction::BC { b, c, .. } => (b, c),
            _ => (0, 0),
        };
        let key = |index: u8| Part::Constant(u32::from(index));
        let binary = |op, second| Is::Binary(op, read(0), second);
        if at.form != Form::Plain {
            return match at.form {
                Form::Boolean(comparison) if at.reads.len() == 2 && matches!(at.code, LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ) => {
                    binary(if comparison.negate { Binary::NotEqual } else { Binary::Equal }, read(1))
                }
                _ => Is::Other,
            };
        }
        match at.code {
            LOP_LOADNIL => Is::Nil,
            LOP_LOADB => Is::Boolean(b != 0),
            LOP_LOADN => match ir.word(op) {
                Instruction::AD { d, .. } => Is::Number(f64::from(d)),
                _ => Is::Other,
            },
            LOP_LOADK => self.constant(ir.constant(op)),
            LOP_GETIMPORT => {
                let Instruction::AD { aux, .. } = ir.word(op) else { return Is::Other };
                self.import(op, (aux >> 30) as u8)
            }
            LOP_GETGLOBAL => Is::Global(self.named(op)),
            LOP_GETUPVAL => Is::Variable,
            LOP_GETTABLEKS => Is::Field { base: read(0), key: self.named(op) },
            LOP_GETTABLE => Is::Index { base: read(0), key: read(1) },
            LOP_GETTABLEN => Is::Index { base: read(0), key: Part::Number(i16::from(c) + 1) },
            LOP_CALL => Is::Call { callee: read(0), count: at.reads.len() - 1 },
            LOP_NAMECALL => Is::Method { object: read(0), name: self.named(op), count: at.reads.len() - 1 },
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                let child = ir.closures[at.closure.index()].child;
                Is::Function(self.program.string(self.program.function(child).function_name))
            }
            LOP_NEWTABLE | LOP_DUPTABLE => {
                let packed = match self.plan.acts[op.index()] {
                    Act::Literal(literal) => match *self.plan.literal(literal) {
                        [only] => {
                            let list = ir.op(only);
                            list.code == LOP_SETLIST
                                && list.reads.len() == 1
                                && list.consumes.known()
                                && ir.op(ir.packs[list.consumes.index()].producer).code == LOP_GETVARARGS
                        }
                        _ => false,
                    },
                    _ => false,
                };
                if packed { Is::Packed } else { Is::Table }
            }
            LOP_GETVARARGS => Is::Rest,
            LOP_LENGTH => Is::Length(read(0)),
            LOP_ADD => binary(Binary::Add, read(1)),
            LOP_SUB => binary(Binary::Sub, read(1)),
            LOP_MUL => binary(Binary::Mul, read(1)),
            LOP_DIV => binary(Binary::Div, read(1)),
            LOP_ADDK => binary(Binary::Add, key(c)),
            LOP_SUBK => binary(Binary::Sub, key(c)),
            LOP_MULK => binary(Binary::Mul, key(c)),
            LOP_DIVK => binary(Binary::Div, key(c)),
            LOP_CONCAT => binary(Binary::Concat, read(1)),
            LOP_AND => Is::And(read(1)),
            LOP_ANDK => Is::And(key(c)),
            LOP_OR => Is::Or(read(0), read(1)),
            LOP_ORK => Is::Or(read(0), key(c)),
            LOP_MOVE if ir.operands(op)[0] != value => self.is(read(0)),
            _ => Is::Other,
        }
    }

    fn import(&self, op: OpId, names: u8) -> Is<'a, Part> {
        let Instruction::AD { aux, .. } = self.ir.word(op) else { return Is::Other };
        let name = |at: u8| self.text(aux >> (20 - 10 * u32::from(at)) & 1023);
        match names {
            1 => Is::Global(name(0)),
            2 | 3 => Is::Field { base: Part::Import(op, names - 1), key: name(names - 1) },
            _ => Is::Other,
        }
    }
}

impl<'a> Values<'a> for Named<'_, 'a> {
    type Value = Part;

    fn is(&self, value: Part) -> Is<'a, Part> {
        match value {
            Part::Value(value) if self.plan.variable[value.index()].known() => Is::Variable,
            Part::Value(value) => match self.ir.value(value).definition {
                Definition::Result(op) => self.made(value, op),
                Definition::Parameter => Is::Variable,
                Definition::Join { .. } => match self.plan.chosen[value.index()] {
                    ChoiceId::NONE => Is::Variable,
                    choice => self.is(Part::Node(self.plan.choices[choice.index()].tree)),
                },
            },
            Part::Constant(constant) => self.constant(self.ir.constants.get(constant as usize)),
            Part::Number(number) => Is::Number(f64::from(number)),
            Part::Import(op, names) => self.import(op, names),
            Part::Behind(value) => self.ir.maker(value).map_or(Is::Other, |op| self.made(value, op)),
            Part::Node(node) => match self.plan.nodes[node.index()] {
                Node::Test(op) if matches!(self.ir.op(op).code, LOP_JUMPIF | LOP_JUMPIFNOT) => {
                    self.is(Part::Value(self.ir.operands(op)[0]))
                }
                Node::Value { value, .. } => self.is(Part::Value(value)),
                Node::And(_, last) => Is::And(Part::Node(last)),
                Node::Or(first, last) => Is::Or(Part::Node(first), Part::Node(last)),
                _ => Is::Other,
            },
        }
    }

    fn argument(&self, call: Part, index: usize) -> Option<Part> {
        let (Part::Value(value) | Part::Behind(value)) = call else { return None };
        let op = self.ir.maker(value)?;
        self.ir.operands(op).get(index + 1).map(|&value| Part::Value(value))
    }

    fn called(&self, _: Part) -> Option<(&str, u8)> {
        None
    }

    fn behind(&self, variable: Part) -> Option<Part> {
        let Part::Value(value) = variable else { return None };
        let var = self.plan.variable[value.index()];
        (var.known() && !self.variables.takes_several(var)).then_some(Part::Behind(value))
    }
}
