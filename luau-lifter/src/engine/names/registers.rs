//! The values of a function that is still in registers, for the rules of
//! [`own`]: a value reads as the operation that makes it. So the plan can ask
//! whether a value has a name of its own before there is any variable.

use super::own::{self, Is, MEANINGFUL, Own, Values};
use crate::{
    deserializer::constant::Constant,
    engine::{
        program::Program,
        ssa::{Form, Ir, OpId, ProtoId, ValueId},
        tree::Binary,
    },
    instruction::Instruction,
    op_code::OpCode::*,
};

/// What `value` calls itself, if that is worth a variable. `known` says what a
/// value without an operation is called: a parameter, a join, an upvalue.
pub(in crate::engine) fn meaningful(
    program: &Program<'_>,
    ir: &Ir<'_>,
    value: ValueId,
    known: &dyn Fn(ValueId) -> Option<&'static str>,
) -> Option<Own> {
    let registers = Registers { program, ir, known };
    let own = match ir.maker(value).map(|op| (op, ir.op(op).writes)) {
        // One of several results.
        Some((_, writes)) if writes.len() > 1 => {
            own::result(&registers, Part::Value(ValueId(writes.start)), (value.0 - writes.start) as usize)
        }
        _ => own::name(&registers, Part::Value(value)),
    };
    own.filter(|own| own.rank >= MEANINGFUL)
}

struct Registers<'p, 'a> {
    program: &'p Program<'a>,
    ir: &'p Ir<'a>,
    known: &'p dyn Fn(ValueId) -> Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Value(ValueId),
    /// The first names of the path an import reads, less one.
    Import(OpId, u8),
    /// The constant an operation has for an operand.
    Constant(OpId),
    Number(f64),
    Boolean(bool),
    /// The function a restored call calls.
    Helper(ProtoId),
}

impl<'a> Registers<'_, 'a> {
    fn constant(&self, op: OpId) -> Is<'a, Part> {
        match self.ir.constant(op) {
            Some(&Constant::String(text)) => self.program.string(text).map_or(Is::Other, |text| Is::String(own::text(text))),
            Some(&Constant::Number(number)) => Is::Number(number),
            Some(&Constant::Boolean(truth)) => Is::Boolean(truth),
            Some(Constant::Nil) => Is::Nil,
            _ => Is::Other,
        }
    }

    fn key(&self, op: OpId) -> &'a str {
        match self.constant(op) {
            Is::String(key) => key,
            _ => "",
        }
    }

    fn named(&self, function: ProtoId) -> Is<'a, Part> {
        Is::Function(self.program.string(self.program.function(function).function_name).map(own::text))
    }

    fn import(&self, op: OpId, last: u8) -> Is<'a, Part> {
        let (Instruction::AD { aux, .. } | Instruction::BC { aux, .. }) = self.ir.word(op) else { return Is::Other };
        let name = match self.ir.constants.get((aux >> (20 - 10 * u32::from(last)) & 1023) as usize) {
            Some(&Constant::String(name)) => own::text(self.program.string(name).unwrap_or_default()),
            _ => return Is::Other,
        };
        match last.checked_sub(1) {
            None => Is::Global(name),
            Some(before) => Is::Field { base: Part::Import(op, before), key: name },
        }
    }

    fn made(&self, id: OpId, value: ValueId) -> Is<'a, Part> {
        let op = self.ir.op(id);
        let read = |at: usize| Part::Value(self.ir.operands(id)[at]);
        let count = op.reads.len().saturating_sub(1);
        if value.0 != op.writes.start {
            return Is::Other;
        }
        match op.form {
            Form::Restored(call) => {
                let call = &self.ir.restored[call as usize];
                return Is::Call { callee: Part::Helper(call.helper), count: call.arguments.len() };
            }
            Form::Boolean(comparison) => {
                let op = if comparison.negate { Binary::NotEqual } else { Binary::Equal };
                return match (self.ir.op(id).code, self.ir.word(id)) {
                    (LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ, _) => Is::Binary(op, read(0), read(1)),
                    (LOP_JUMPXEQKS | LOP_JUMPXEQKN, _) => Is::Binary(op, read(0), Part::Constant(id)),
                    (LOP_JUMPXEQKB, Instruction::AD { aux, .. }) => {
                        Is::Binary(op, read(0), Part::Boolean(aux & 1 != 0))
                    }
                    _ => Is::Other,
                };
            }
            Form::Plain => {}
            _ => return Is::Variable,
        }
        let word = self.ir.word(id);
        let binary = |op, left, right| Is::Binary(op, left, right);
        match (op.code, word) {
            (LOP_LOADNIL, _) => Is::Nil,
            (LOP_LOADB, Instruction::BC { b, .. }) => Is::Boolean(b != 0),
            (LOP_LOADN, Instruction::AD { d, .. }) => Is::Number(d.into()),
            (LOP_LOADK, _) => self.constant(id),
            (LOP_MOVE, _) => self.is(read(0)),
            (LOP_GETGLOBAL, _) => Is::Global(self.key(id)),
            (LOP_GETIMPORT, Instruction::AD { aux, .. }) => self.import(id, (aux >> 30).saturating_sub(1) as u8),
            (LOP_GETUPVAL, _) => Is::Variable,
            (LOP_GETTABLEKS, _) => Is::Field { base: read(0), key: self.key(id) },
            (LOP_GETTABLE, _) => Is::Index { base: read(0), key: read(1) },
            (LOP_GETTABLEN, Instruction::BC { c, .. }) => {
                Is::Index { base: read(0), key: Part::Number(f64::from(c) + 1.0) }
            }
            (LOP_CALL, _) => Is::Call { callee: read(0), count },
            (LOP_NAMECALL, _) => Is::Method { object: read(0), name: self.key(id), count },
            (LOP_NEWCLOSURE | LOP_DUPCLOSURE, _) if op.closure.known() => {
                self.named(self.ir.closures[op.closure.index()].child)
            }
            (LOP_NEWTABLE | LOP_DUPTABLE, _) => Is::Table,
            (LOP_GETVARARGS, _) => Is::Rest,
            (LOP_LENGTH, _) => Is::Length(read(0)),
            (LOP_SUB, _) => binary(Binary::Sub, read(0), read(1)),
            (LOP_SUBK, _) => binary(Binary::Sub, read(0), Part::Constant(id)),
            (LOP_ADD, _) => binary(Binary::Add, read(0), read(1)),
            (LOP_ADDK, _) => binary(Binary::Add, read(0), Part::Constant(id)),
            (LOP_MUL, _) => binary(Binary::Mul, read(0), read(1)),
            (LOP_MULK, _) => binary(Binary::Mul, read(0), Part::Constant(id)),
            (LOP_DIV, _) => binary(Binary::Div, read(0), read(1)),
            (LOP_DIVK, _) => binary(Binary::Div, read(0), Part::Constant(id)),
            (LOP_CONCAT, _) => binary(Binary::Concat, read(0), read(1)),
            (LOP_AND, _) => Is::And(read(1)),
            (LOP_ANDK, _) => Is::And(Part::Constant(id)),
            (LOP_OR, _) => Is::Or(read(0), read(1)),
            (LOP_ORK, _) => Is::Or(read(0), Part::Constant(id)),
            _ => Is::Other,
        }
    }
}

impl<'a> Values<'a> for Registers<'_, 'a> {
    type Value = Part;

    fn is(&self, value: Part) -> Is<'a, Part> {
        match value {
            Part::Value(value) => self.ir.maker(value).map_or(Is::Variable, |op| self.made(op, value)),
            Part::Import(op, last) => self.import(op, last),
            Part::Constant(op) => self.constant(op),
            Part::Number(number) => Is::Number(number),
            Part::Boolean(truth) => Is::Boolean(truth),
            Part::Helper(_) => Is::Variable,
        }
    }

    fn argument(&self, call: Part, index: usize) -> Option<Part> {
        let Part::Value(value) = call else { return None };
        let mut op = self.ir.maker(value)?;
        while self.ir.op(op).code == LOP_MOVE {
            op = self.ir.maker(self.ir.operands(op)[0])?;
        }
        if self.ir.op(op).form != Form::Plain {
            return None;
        }
        self.ir.operands(op).get(index + 1).map(|&value| Part::Value(value))
    }

    /// A value chosen by a branch has no operation.
    fn choice(&self, _: Part, _: usize) -> Option<Part> {
        None
    }

    fn last_item(&self, _: Part) -> Option<Part> {
        None
    }

    fn called(&self, variable: Part) -> Option<(&str, u8)> {
        match variable {
            Part::Value(value) => (self.known)(value).map(|name| (name, 60)),
            Part::Helper(function) => {
                self.program.string(self.program.function(function).function_name).map(|name| (own::text(name), 250))
            }
            _ => None,
        }
    }

    fn behind(&self, _: Part) -> Option<Part> {
        None
    }

    fn same(&self, one: Part, other: Part) -> bool {
        one == other
    }
}
