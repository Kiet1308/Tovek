//! What is proven about values and effects by the operations alone. Names and
//! recorded types of parameters are no proof.

use super::{decode::Word, *};

/// What an operation does and gives as long as nothing is known about its
/// operands, and whether more can be known.
#[derive(Clone, Copy)]
pub(super) struct Usual {
    pub effect: Effect,
    pub kind: Kind,
    more: bool,
}

pub(super) const USUAL: [Usual; 256] = {
    const fn fill(mut all: [Usual; 256], effect: Effect, kind: Kind, more: bool, codes: &[OpCode]) -> [Usual; 256] {
        let mut at = 0;
        while at < codes.len() {
            all[codes[at] as usize] = Usual { effect, kind, more };
            at += 1;
        }
        all
    }
    use Kind::*;
    // Arithmetic, comparisons and `..`.
    let all = [Usual { effect: Effect::Dynamic, kind: Unknown, more: true }; 256];
    let all = fill(all, Effect::Pure, Nil, false, &[LOP_LOADNIL]);
    let all = fill(all, Effect::Pure, Boolean, false, &[LOP_LOADB, LOP_NOT]);
    let all = fill(all, Effect::Pure, Number, false, &[LOP_LOADN]);
    let all = fill(all, Effect::Pure, Unknown, true, &[LOP_LOADK, LOP_MOVE, LOP_AND, LOP_OR]);
    let all = fill(all, Effect::Pure, Unknown, false, &[LOP_NOP, LOP_PREPVARARGS, LOP_COVERAGE, LOP_GETVARARGS, LOP_ANDK, LOP_ORK]);
    let all = fill(all, Effect::Allocate, Table, false, &[LOP_NEWTABLE, LOP_DUPTABLE]);
    let all = fill(all, Effect::Allocate, Function, false, &[LOP_NEWCLOSURE, LOP_DUPCLOSURE]);
    // `__len` must give a number.
    let all = fill(all, Effect::Dynamic, Number, true, &[LOP_LENGTH]);
    let all = fill(all, Effect::Lookup, Unknown, true, &[LOP_GETIMPORT, LOP_GETGLOBAL, LOP_GETTABLEKS]);
    let all = fill(all, Effect::Lookup, Unknown, false, &[LOP_GETTABLE, LOP_GETTABLEN]);
    let all = fill(all, Effect::Store, Unknown, false, &[
        LOP_SETTABLE, LOP_SETTABLEKS, LOP_SETTABLEN, LOP_SETGLOBAL, LOP_SETLIST, LOP_NEWCLASSMEMBER,
    ]);
    let all = fill(all, Effect::Call, Unknown, false, &[LOP_CALL, LOP_NAMECALL]);
    let all = fill(all, Effect::Control, Number, false, &[LOP_FORNPREP]);
    fill(all, Effect::Control, Unknown, false, &[
        LOP_RETURN, LOP_JUMP, LOP_JUMPBACK, LOP_JUMPIF, LOP_JUMPIFNOT, LOP_FORNLOOP, LOP_FORGPREP, LOP_FORGPREP_NEXT,
        LOP_FORGPREP_INEXT, LOP_FORGLOOP,
    ])
};

/// The result of a library function by its id, where it has one kind only.
#[rustfmt::skip]
fn builtin_kind(id: u8) -> Kind {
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
    /// One walk forwards. A join takes the kind of the inputs from above; if
    /// those that come round a loop turn out to be of another, it is unknown,
    /// and the walk is made again.
    pub(super) fn kinds(&mut self) {
        let mut rounds = 0;
        loop {
            let mut join = self.ir.joins as usize;
            for at in 0..self.ir.blocks.len() {
                let block = self.ir.blocks[at];
                if !block.live {
                    continue;
                }
                while join < self.ir.values.len()
                    && matches!(self.ir.values[join].definition, Definition::Join { block, .. } if block.index() == at)
                {
                    if rounds == 0 || self.ir.values[join].kind != Kind::Unknown {
                        // What stands below in the order is not known yet.
                        let made = self.ir.op(OpId(block.ops.start)).writes.start as usize;
                        let known = |input: &ValueId| {
                            input.index() < made || (self.ir.joins as usize..join).contains(&input.index())
                        };
                        self.ir.values[join].kind = self.met(join, known);
                    }
                    join += 1;
                }
                for at in block.ops.range() {
                    let op = &self.ir.ops[at];
                    if USUAL[op.code as usize].more || op.builtin.is_some() {
                        self.kind(OpId(at as u32));
                    }
                }
            }
            let mut wrong = false;
            for join in self.ir.joins as usize..self.ir.values.len() {
                let kind = self.ir.values[join].kind;
                if kind != Kind::Unknown && (rounds > 1 || self.met(join, |_| true) != kind) {
                    self.ir.values[join].kind = Kind::Unknown;
                    wrong = true;
                }
            }
            if !wrong {
                return;
            }
            rounds += 1;
        }
    }

    /// The one kind of the inputs asked about.
    fn met(&self, join: usize, ask: impl Fn(&ValueId) -> bool) -> Kind {
        let inputs = self.ir.inputs(ValueId(join as u32));
        let mut kinds = inputs.iter().filter(|input| ask(input)).map(|&input| self.ir.value(input).kind);
        let first = kinds.next().unwrap_or(Kind::Unknown);
        if kinds.all(|kind| kind == first) { first } else { Kind::Unknown }
    }

    fn kind(&mut self, id: OpId) {
        use Kind::*;
        let ir = &self.ir;
        let op = *ir.op(id);
        if op.form == Form::Dead {
            return;
        }
        let word = Word::from(ir.word(id));
        let of = |index: usize| ir.value(ir.operands(id)[index]).kind;
        let Usual { mut effect, mut kind, .. } = USUAL[op.code as usize];
        match op.code {
            LOP_LOADK => {
                kind = match ir.constant(id) {
                    Some(Constant::Number(_)) => Number,
                    Some(Constant::String(_)) => String,
                    Some(Constant::Boolean(_)) => Boolean,
                    Some(Constant::Nil) => Nil,
                    _ => Unknown,
                }
            }
            LOP_MOVE => kind = of(0),
            LOP_AND | LOP_OR if of(0) == of(1) => kind = of(0),
            LOP_LENGTH if of(0) == String => effect = Effect::Pure,
            LOP_MINUS | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_SUBRK
            | LOP_DIVRK | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV
                if ir.operands(id).iter().all(|&value| ir.value(value).kind == Number)
                    && ir.constant(id).is_none_or(|constant| matches!(constant, Constant::Number(_))) =>
            {
                (kind, effect) = (Number, Effect::Pure);
            }
            LOP_CONCAT if ir.operands(id).iter().all(|&value| matches!(ir.value(value).kind, Number | String)) => {
                (kind, effect) = (String, Effect::Allocate);
            }
            LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => {
                // Only two tables or two userdata have an `__eq`.
                if (0..2).any(|index| !matches!(of(index), Unknown | Table)) {
                    effect = Effect::Control;
                }
            }
            LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE => {
                if of(0) == of(1) && matches!(of(0), Number | String) {
                    effect = Effect::Control;
                }
            }
            LOP_CALL => {
                // Of two results the second is nil.
                if let Some(builtin) = op.builtin
                    && op.writes.len() == 1
                    && self.program.standard()
                {
                    kind = builtin_kind(builtin);
                }
            }
            LOP_GETIMPORT if self.program.fixed_import(self.function, word.aux) => effect = Effect::Pure,
            LOP_GETGLOBAL => {
                if let Some(&Constant::String(name)) = ir.constant(id)
                    && self.program.fixed_global(name)
                {
                    effect = Effect::Pure;
                }
            }
            // What an import of two names is, where the table of constants is
            // too long for one.
            LOP_GETTABLEKS if self.library(ir.operands(id)[0]) => effect = Effect::Pure,
            LOP_GETUPVAL => {
                let slot = self.program.slots(ir.proto())[usize::from(word.b)];
                effect = if slot.readonly { Effect::Pure } else { Effect::ReadUpvalue(word.b) };
            }
            LOP_SETUPVAL => effect = Effect::WriteUpvalue(word.b),
            LOP_CLOSEUPVALS => effect = Effect::Close(Reg(word.a)),
            LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => effect = Effect::Control,
            _ => {}
        }
        if let Form::Boolean(_) = op.form {
            kind = Boolean;
            if effect == Effect::Control {
                effect = Effect::Pure;
            }
        }
        if op.builtin.is_some() && op.code != LOP_CALL {
            effect = Effect::Pure;
        }
        self.ir.ops[id.index()].effect = effect;
        for value in op.writes.range() {
            self.ir.values[value].kind = kind;
        }
    }

    /// Whether a value is a library table nobody writes.
    fn library(&self, value: ValueId) -> bool {
        let Some(maker) = self.ir.maker(value) else { return false };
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
