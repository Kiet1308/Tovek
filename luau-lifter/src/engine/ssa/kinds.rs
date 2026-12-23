//! What is proven about values and effects by the operations alone. Names and
//! recorded types of parameters are no proof.

use super::{
    decode::{Usual, Word},
    operands::Shape,
    *,
};
use crate::op_code::ALL;

/// Bits of [`Usual::more`].
pub(super) const ALWAYS: u8 = 1;
/// Only in a function that loads a library as a whole.
pub(super) const OF_LIBRARY: u8 = 2;

/// By the code of the bytecode: what is known of an operation while nothing is
/// known of its operands.
pub(super) const USUAL: [Usual; 256] = {
    use Kind::*;
    let none = Usual { code: LOP_NOP, effect: Effect::Pure, kind: Unknown, more: 0, shape: Shape::Other, words: 1 };
    let mut all = [none; 256];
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
        let (effect, kind, more) = match code {
            LOP_LOADNIL => (Effect::Pure, Nil, 0),
            LOP_LOADB | LOP_NOT => (Effect::Pure, Boolean, 0),
            LOP_LOADN => (Effect::Pure, Number, 0),
            LOP_LOADK | LOP_MOVE | LOP_AND | LOP_OR => (Effect::Pure, Unknown, ALWAYS),
            LOP_NOP | LOP_GETVARARGS | LOP_ANDK | LOP_ORK => (Effect::Pure, Unknown, 0),
            LOP_NEWTABLE | LOP_DUPTABLE => (Effect::Allocate, Table, 0),
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => (Effect::Allocate, Function, 0),
            // `__len` must give a number.
            LOP_LENGTH => (Effect::Dynamic, Number, ALWAYS),
            LOP_GETIMPORT | LOP_GETGLOBAL => (Effect::Lookup, Unknown, ALWAYS),
            LOP_GETTABLEKS => (Effect::Lookup, Unknown, OF_LIBRARY),
            LOP_GETTABLE | LOP_GETTABLEN => (Effect::Lookup, Unknown, 0),
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETGLOBAL | LOP_SETLIST | LOP_NEWCLASSMEMBER => {
                (Effect::Store, Unknown, 0)
            }
            LOP_CALL | LOP_NAMECALL => (Effect::Call, Unknown, 0),
            LOP_FORNPREP => (Effect::Control, Number, 0),
            LOP_RETURN | LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_FORNLOOP | LOP_FORGPREP
            | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORGLOOP => (Effect::Control, Unknown, 0),
            // Arithmetic, comparisons, `..` and upvalues.
            _ => (Effect::Dynamic, Unknown, ALWAYS),
        };
        all[raw as usize] = Usual { code, effect, kind, more, shape: Shape::of(raw), words: 1 + raw.has_aux() as u8 };
        at += 1;
    }
    all
};

/// Those that are told by their operands.
const DERIVED: Ops = Ops::of(&[
    LOP_MOVE, LOP_AND, LOP_OR, LOP_LENGTH, LOP_MINUS, LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_MODK, LOP_POWK,
    LOP_IDIVK, LOP_SUBRK, LOP_DIVRK, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_IDIV, LOP_CONCAT,
    LOP_JUMPIFEQ, LOP_JUMPIFNOTEQ, LOP_JUMPIFLT, LOP_JUMPIFLE, LOP_JUMPIFNOTLT, LOP_JUMPIFNOTLE,
]);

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
    /// A variable that a closure stores in holds anything once that is made,
    /// and no value tells when it does: what was stored there says nothing.
    pub(super) fn expose(&mut self) {
        let ir = &self.ir;
        let exposed = &mut self.work.exposed;
        exposed.clear();
        // By register: the first operation from which on it may be so.
        let mut since: Vec<(Reg, u32)> = Vec::new();
        for site in &ir.closures {
            for (capture, slot) in ir.captures[site.captures.range()].iter().zip(self.program.slots(site.child)) {
                if let Capture::Shared(value) = *capture
                    && slot.written
                {
                    exposed.resize(ir.values.len(), false);
                    exposed[value.index()] = true;
                    let reg = ir.value(value).reg;
                    if since.iter().all(|cell| cell.0 != reg) {
                        since.push((reg, site.op.0));
                    }
                }
            }
        }
        if since.is_empty() {
            return;
        }
        let start = |block: BlockId| ir.block(block).ops.start;
        // What stands above it in a loop is behind it on the next turn.
        for edge in ir.edges.iter().filter(|edge| edge.target <= edge.source) {
            for (_, since) in since.iter_mut().filter(|(_, since)| *since < ir.block(edge.source).ops.end) {
                *since = (*since).min(start(edge.target));
            }
        }
        for (at, value) in ir.values.iter().enumerate() {
            let made = match value.definition {
                Definition::Parameter => continue,
                Definition::Result(op) => op.0,
                Definition::Join { block, .. } => start(block),
            };
            exposed[at] |= since.iter().any(|&(reg, since)| reg == value.reg && since <= made);
        }
        for (value, _) in self.ir.values.iter_mut().zip(&self.work.exposed).filter(|(_, exposed)| **exposed) {
            value.kind = Kind::Unknown;
        }
        for id in (0..self.ir.ops.len() as u32).map(OpId) {
            let op = self.ir.op(id);
            if DERIVED.has(op.code) && op.form != Form::Dead && self.ir.block(op.block).live {
                self.kind(id);
            }
        }
    }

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
                let known = rounds == 0 && self.work.exposed.get(join) != Some(&true);
                if known || self.ir.values[join].kind != Kind::Unknown {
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

    /// What the operands and the constant of an operation tell of it, once
    /// they are known.
    pub(super) fn kind(&mut self, id: OpId) {
        let op = *self.ir.op(id);
        let word = Word::from(self.ir.word(id));
        let (mut effect, mut kind) = self.known(word, op.reads);
        if let Form::Boolean(_) = op.form {
            kind = Kind::Boolean;
            if effect == Effect::Control {
                effect = Effect::Pure;
            }
        }
        if let Some(builtin) = op.builtin {
            if op.code != LOP_CALL {
                effect = Effect::Pure;
            } else if op.writes.len() == 1 && self.program.standard() {
                // Of two results the second is nil.
                kind = builtin_kind(builtin);
            }
        }
        self.ir.ops[id.index()].effect = effect;
        for value in op.writes.range() {
            let exposed = self.work.exposed.get(value) == Some(&true);
            self.ir.values[value].kind = if exposed { Kind::Unknown } else { kind };
        }
    }

    /// Whether the operands tell more of the operation at hand than they do now:
    /// joins have no kind yet while the values are made.
    #[inline(always)]
    pub(super) fn wait(&mut self, id: OpId, code: OpCode, reads: Span) {
        if !self.work.meetings.is_empty()
            && DERIVED.has(code)
            && self.ir.reads[reads.range()].iter().any(|&value| self.kind_of(value) == Kind::Unknown)
        {
            self.work.late.push(id);
        }
    }

    fn kind_of(&self, value: ValueId) -> Kind {
        self.ir.values.get(value.index()).map_or(Kind::Unknown, |value| value.kind)
    }

    /// The effect of a plain operation and the kind of its result.
    pub(super) fn known(&self, word: Word, reads: Span) -> (Effect, Kind) {
        use Kind::*;
        let ir = &self.ir;
        let Usual { effect, kind, code, .. } = USUAL[word.code as usize];
        let of = |index: u32| self.kind_of(ir.reads[(reads.start + index) as usize]);
        let all = |fits: fn(Kind) -> bool| ir.reads[reads.range()].iter().all(|&value| fits(self.kind_of(value)));
        match code {
            LOP_LOADK => {
                let kind = match constant_of(word).and_then(|at| ir.constants.get(at)) {
                    Some(Constant::Number(_)) => Number,
                    Some(Constant::String(_)) => String,
                    Some(Constant::Boolean(_)) => Boolean,
                    Some(Constant::Nil) => Nil,
                    _ => Unknown,
                };
                (effect, kind)
            }
            LOP_MOVE => (effect, of(0)),
            LOP_AND | LOP_OR if of(0) == of(1) => (effect, of(0)),
            LOP_LENGTH if of(0) == String => (Effect::Pure, kind),
            LOP_MINUS | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_SUBRK
            | LOP_DIVRK | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV
                if all(|kind| kind == Number)
                    && constant_of(word).is_none_or(|at| matches!(ir.constants.get(at), Some(Constant::Number(_)))) =>
            {
                (Effect::Pure, Number)
            }
            LOP_CONCAT if all(|kind| matches!(kind, Number | String)) => (Effect::Allocate, String),
            // Only two tables or two userdata have an `__eq`.
            LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ if (0..2).any(|index| !matches!(of(index), Unknown | Table)) => {
                (Effect::Control, kind)
            }
            LOP_JUMPIFLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE
                if of(0) == of(1) && matches!(of(0), Number | String) =>
            {
                (Effect::Control, kind)
            }
            LOP_GETIMPORT if self.program.fixed_import(self.function, word.aux) => (Effect::Pure, kind),
            LOP_GETGLOBAL => match ir.constants.get(word.aux as usize) {
                Some(&Constant::String(name)) if self.program.fixed_global(name) => (Effect::Pure, kind),
                _ => (effect, kind),
            },
            // What an import of two names is, where the table of constants is
            // too long for one.
            LOP_GETTABLEKS if self.library(ir.reads[reads.start as usize]) => (Effect::Pure, kind),
            LOP_GETUPVAL => {
                let slot = self.program.slots(ir.proto())[usize::from(word.b)];
                (if slot.readonly { Effect::Pure } else { Effect::ReadUpvalue(word.b) }, kind)
            }
            LOP_SETUPVAL => (Effect::WriteUpvalue(word.b), kind),
            LOP_CLOSEUPVALS => (Effect::Close(Reg(word.a)), kind),
            LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => (Effect::Control, kind),
            _ => (effect, kind),
        }
    }

    /// Whether a value is a library table nobody writes.
    fn library(&self, value: ValueId) -> bool {
        let made = self.ir.values.get(value.index()).map(|value| value.definition);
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
