//! What is proven about values and effects by the operations alone. Names and
//! recorded types of parameters are no proof.

use super::{decode::Word, *};
use crate::op_code::ALL;

/// What every operation of a code is, whatever stands beside it.
#[derive(Clone, Copy)]
pub(super) struct Usual {
    /// The plain one of several names for one thing.
    pub code: OpCode,
    /// As long as nothing is known of its operands.
    pub effect: Effect,
    pub words: u8,
}

/// By the code of the bytecode.
pub(super) const USUAL: [Usual; 256] = {
    let mut all = [Usual { code: LOP_NOP, effect: Effect::Pure, words: 1 }; 256];
    let mut at = 0;
    while at < ALL.len() {
        let raw = ALL[at];
        let code = match raw {
            LOP_LOADKX => LOP_LOADK,
            LOP_GETUDATAKS => LOP_GETTABLEKS,
            LOP_SETUDATAKS => LOP_SETTABLEKS,
            LOP_NAMECALLUDATA => LOP_NAMECALL,
            LOP_CALLFB => LOP_CALL,
            LOP_JUMPX => LOP_JUMP,
            raw => raw,
        };
        let effect = match code {
            LOP_LOADNIL | LOP_LOADB | LOP_NOT | LOP_LOADN | LOP_LOADK | LOP_MOVE | LOP_AND | LOP_OR | LOP_NOP
            | LOP_GETVARARGS | LOP_ANDK | LOP_ORK => Effect::Pure,
            LOP_NEWTABLE | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE => Effect::Allocate,
            LOP_GETIMPORT | LOP_GETGLOBAL | LOP_GETTABLEKS | LOP_GETTABLE | LOP_GETTABLEN => Effect::Lookup,
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETGLOBAL | LOP_SETLIST | LOP_NEWCLASSMEMBER => {
                Effect::Store
            }
            LOP_CALL | LOP_NAMECALL => Effect::Call,
            LOP_FORNPREP | LOP_RETURN | LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_FORNLOOP
            | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORGLOOP => Effect::Control,
            _ => Effect::Dynamic,
        };
        all[raw as usize] = Usual { code, effect, words: 1 + raw.has_aux() as u8 };
        at += 1;
    }
    all
};

/// The kind of a constant an operation loads.
pub(super) fn kind_of(constant: Option<&Constant>) -> Kind {
    match constant {
        Some(Constant::Number(_)) => Kind::Number,
        Some(Constant::String(_)) => Kind::String,
        Some(Constant::Boolean(_)) => Kind::Boolean,
        Some(Constant::Nil) => Kind::Nil,
        _ => Kind::Unknown,
    }
}

/// What an operation on one or two values does and gives, by their kinds. If
/// it has one, `right` is the same as `left`: its constant is of the right kind.
#[inline(always)]
pub(super) fn derived(code: OpCode, left: Kind, right: Kind) -> (Effect, Kind) {
    use Kind::*;
    match code {
        LOP_AND | LOP_OR => (Effect::Pure, if left == right { left } else { Unknown }),
        // `__len` must give a number.
        LOP_LENGTH => (if left == String { Effect::Pure } else { Effect::Dynamic }, Number),
        // Only two tables or two userdata have an `__eq`.
        LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => {
            let plain = !matches!(left, Unknown | Table) || !matches!(right, Unknown | Table);
            (if plain { Effect::Control } else { Effect::Dynamic }, Unknown)
        }
        LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE => {
            let plain = left == right && matches!(left, Number | String);
            (if plain { Effect::Control } else { Effect::Dynamic }, Unknown)
        }
        // Arithmetic.
        _ if left == Number && right == Number => (Effect::Pure, Number),
        _ => (Effect::Dynamic, Unknown),
    }
}

/// The same for `..`. `texts`: all parts are strings or numbers.
pub(super) fn concatenated(texts: bool) -> (Effect, Kind) {
    if texts { (Effect::Allocate, Kind::String) } else { (Effect::Dynamic, Kind::Unknown) }
}

/// The result of a library function by its id, where it has one kind only.
#[rustfmt::skip]
pub(super) fn builtin_kind(id: u8) -> Kind {
    match id {
        // math without frexp and modf, bit32 without btest, string.len, rawlen
        2..=13 | 15..=19 | 21..=32 | 34..=39 | 43 | 46..=48 | 55 | 56 | 58 | 64 | 89 => Kind::Number,
        // buffer reads, vector.magnitude and vector.dot
        65 | 66 | 68 | 69 | 71 | 72 | 74 | 76 | 78 | 81 => Kind::Number,
        // type, string.char, typeof, string.sub, tostring
        40 | 42 | 44 | 45 | 63 => Kind::String,
        // bit32.btest, rawequal, math.isnan, isinf, isfinite
        33 | 51 | 91..=93 => Kind::Boolean,
        _ => Kind::Unknown,
    }
}

impl Builder<'_, '_> {
    /// The kinds of the joins, and of what is made from them. A join takes the
    /// kind of the inputs from above; if those that come round a loop turn out
    /// to be of another, it is unknown, and all is done again.
    pub(super) fn kinds(&mut self) {
        let late = std::mem::take(&mut self.work.late);
        let mut rounds = 0;
        loop {
            let mut waiting = late.iter().copied().peekable();
            for join in self.ir.joins as usize..self.ir.values.len() {
                let Definition::Join { block, .. } = self.ir.values[join].definition else { unreachable!("a join") };
                let start = self.ir.op(OpId(self.ir.block(block).ops.start));
                // What stands below in the order is not known yet.
                let made = start.writes.start as usize;
                while let Some(op) = waiting.next_if(|&op| self.ir.op(op).block < block) {
                    self.kind(op);
                }
                if rounds == 0 || self.ir.values[join].kind != Kind::Unknown {
                    let joins = self.ir.joins as usize..join;
                    self.ir.values[join].kind = self.met(join, |input| input.index() < made || joins.contains(&input.index()));
                }
            }
            waiting.for_each(|op| self.kind(op));
            let mut wrong = false;
            for join in self.ir.joins as usize..self.ir.values.len() {
                let kind = self.ir.values[join].kind;
                if kind != Kind::Unknown && (rounds > 1 || self.met(join, |_| true) != kind) {
                    self.ir.values[join].kind = Kind::Unknown;
                    wrong = true;
                }
            }
            if !wrong {
                break;
            }
            rounds += 1;
        }
        self.work.late = late;
    }

    /// The one kind of the inputs asked about.
    fn met(&self, join: usize, ask: impl Fn(&ValueId) -> bool) -> Kind {
        let inputs = self.ir.inputs(ValueId(join as u32));
        let mut kinds = inputs.iter().filter(|input| ask(input)).map(|&input| self.ir.value(input).kind);
        let first = kinds.next().unwrap_or(Kind::Unknown);
        if kinds.all(|kind| kind == first) { first } else { Kind::Unknown }
    }

    /// What the operands of an operation tell of it, once those of joins do.
    fn kind(&mut self, id: OpId) {
        let ir = &mut self.ir;
        let op = *ir.op(id);
        let of = |ir: &Ir, index: usize| ir.value(ir.reads[op.reads.start as usize + index]).kind;
        let (mut effect, mut kind) = match op.code {
            LOP_MOVE => (Effect::Pure, of(ir, 0)),
            LOP_CONCAT => {
                concatenated((0..op.reads.len()).all(|index| matches!(of(ir, index), Kind::Number | Kind::String)))
            }
            code => derived(code, of(ir, 0), of(ir, op.reads.len() - 1)),
        };
        if let Form::Boolean(_) = op.form {
            kind = Kind::Boolean;
            if effect == Effect::Control {
                effect = Effect::Pure;
            }
        }
        if op.builtin.is_some() {
            effect = Effect::Pure;
        }
        ir.ops[id.index()].effect = effect;
        for value in op.writes.range() {
            ir.values[value].kind = kind;
        }
    }

    /// Whether a value is a library table nobody writes.
    pub(super) fn is_library(&self, held: u32) -> bool {
        let made = self.ir.values.get(held as usize).map(|value| value.definition);
        let Some(Definition::Result(maker)) = made else { return false };
        let name = |constant: u32| match self.function.constants.get(constant as usize) {
            Some(&Constant::String(name)) if name != 0 => self.program.fixed_library(name),
            _ => false,
        };
        match (self.ir.op(maker).code, Word::from(self.ir.word(maker)).aux) {
            (LOP_GETGLOBAL, name_of) => name(name_of),
            (LOP_GETIMPORT, path) => path >> 30 == 1 && name(path >> 20 & 1023),
            _ => false,
        }
    }
}
