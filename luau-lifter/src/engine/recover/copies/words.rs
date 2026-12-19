//! What an instruction does, whichever form the compiler chose for its
//! constants: `x + 1` reads a constant slot where it is written so, and a
//! register where `1` came in as an argument.

use crate::{
    deserializer::{chunk::Chunk, constant::Constant},
    instruction::Instruction,
    op_code::OpCode::*,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Const {
    Nil,
    Boolean(bool),
    /// By its bits: `-0` is not `0`.
    Number(u64),
    /// An index into the string table.
    Text(usize),
}

impl Const {
    pub fn truth(self) -> bool {
        !matches!(self, Const::Nil | Const::Boolean(false))
    }

    fn number(self) -> Option<f64> {
        match self {
            Const::Number(bits) => Some(f64::from_bits(bits)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Operand {
    Register(u8),
    Constant(Const),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Test {
    Truth,
    Equal,
    Less,
    LessOrEqual,
}

/// Any operation the two sides must both have.
#[derive(Clone, Copy, Debug)]
pub(super) struct Act {
    /// The opcode, in its form on registers.
    pub code: u8,
    /// Names, sizes and prototypes, compared as they are.
    pub detail: u128,
    pub reads: [Option<Operand>; 3],
    /// More registers read: the first one and how many.
    pub run: (u8, u8),
    pub takes_open: bool,
    pub writes: (u8, u8),
    pub opens: bool,
    /// A constant compared by what it holds.
    pub object: Option<usize>,
    /// The captures of a closure: the first word and how many.
    pub captures: (usize, usize),
    pub target: Option<usize>,
    pub falls: bool,
    /// Everything from this register up is gone afterwards.
    pub frame: Option<u8>,
    /// The call that a faster path of a builtin stands for.
    pub call: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Word {
    Nothing,
    Constant { to: u8, value: Const },
    Move { to: u8, from: u8 },
    Jump,
    ReadUpvalue { to: u8, slot: u8 },
    WriteUpvalue { slot: u8, from: u8 },
    Test { test: Test, when: bool, left: Operand, right: Operand, target: usize },
    Act(Act),
    Return { first: u8, count: Option<u8> },
}

/// The word at `pc` and where control goes on without a branch.
pub(super) fn read(chunk: &Chunk<'_>, function: usize, pc: usize) -> Option<(Word, usize)> {
    let f = &chunk.functions[function];
    let code = &f.instructions;
    let instruction = *code.get(pc)?;
    let scalar = |index: usize| f.constants.get(index).and_then(scalar);
    let text = |index: usize| match f.constants.get(index)? {
        Constant::String(index) => Some(*index as u128),
        _ => None,
    };
    let jump = |from: usize, offset: i32| {
        let target = from as i64 + 1 + i64::from(offset);
        usize::try_from(target).ok().filter(|&target| target < code.len())
    };
    let plain = Act {
        code: 0,
        detail: 0,
        reads: [None; 3],
        run: (0, 0),
        takes_open: false,
        writes: (0, 0),
        opens: false,
        object: None,
        captures: (0, 0),
        target: None,
        falls: true,
        frame: None,
        call: None,
    };
    let register = |register: u8| Some(Operand::Register(register));
    let known = |value: Option<Const>| value.map(|value| Some(Operand::Constant(value)));
    let mut next = pc + 1;
    let word = match instruction {
        Instruction::BC { op_code, a, b, c, aux } => {
            next += usize::from(op_code.has_aux());
            let act = |reads: [Option<Operand>; 3], writes: u8| Act {
                code: op_code as u8,
                reads,
                writes: (a, writes),
                ..plain
            };
            match op_code {
                LOP_NOP | LOP_COVERAGE | LOP_CLOSEUPVALS => Word::Nothing,
                LOP_LOADNIL => Word::Constant { to: a, value: Const::Nil },
                LOP_LOADB => {
                    next += usize::from(c);
                    Word::Constant { to: a, value: Const::Boolean(b != 0) }
                }
                LOP_LOADKX => match scalar(aux as usize) {
                    Some(value) => Word::Constant { to: a, value },
                    None => Word::Act(Act { code: LOP_LOADK as u8, object: Some(aux as usize), ..act([None; 3], 1) }),
                },
                LOP_MOVE => Word::Move { to: a, from: b },
                LOP_GETUPVAL => Word::ReadUpvalue { to: a, slot: b },
                LOP_SETUPVAL => Word::WriteUpvalue { slot: b, from: a },
                LOP_GETGLOBAL => Word::Act(Act { detail: text(aux as usize)?, ..act([None; 3], 1) }),
                LOP_SETGLOBAL => Word::Act(Act { detail: text(aux as usize)?, ..act([register(a), None, None], 0) }),
                LOP_GETTABLE => Word::Act(act([register(b), register(c), None], 1)),
                LOP_GETTABLEKS => Word::Act(Act {
                    code: LOP_GETTABLE as u8,
                    ..act([register(b), known(scalar(aux as usize))?, None], 1)
                }),
                LOP_GETTABLEN => Word::Act(Act {
                    code: LOP_GETTABLE as u8,
                    ..act([register(b), known(Some(Const::Number((f64::from(c) + 1.0).to_bits())))?, None], 1)
                }),
                LOP_SETTABLE => Word::Act(act([register(b), register(c), register(a)], 0)),
                LOP_SETTABLEKS => Word::Act(Act {
                    code: LOP_SETTABLE as u8,
                    ..act([register(b), known(scalar(aux as usize))?, register(a)], 0)
                }),
                LOP_SETTABLEN => Word::Act(Act {
                    code: LOP_SETTABLE as u8,
                    ..act([register(b), known(Some(Const::Number((f64::from(c) + 1.0).to_bits())))?, register(a)], 0)
                }),
                LOP_GETUDATAKS => Word::Act(Act { detail: text((aux & 0xffff) as usize)?, ..act([register(b), None, None], 1) }),
                LOP_SETUDATAKS => {
                    Word::Act(Act { detail: text((aux & 0xffff) as usize)?, ..act([register(b), register(a), None], 0) })
                }
                LOP_NAMECALL => Word::Act(Act { detail: text(aux as usize)?, ..act([register(b), None, None], 2) }),
                LOP_NAMECALLUDATA => Word::Act(Act { detail: text((aux & 0xffff) as usize)?, ..act([register(b), None, None], 2) }),
                LOP_CALL | LOP_CALLFB => Word::Act(Act {
                    code: LOP_CALL as u8,
                    run: (a, b),
                    takes_open: b == 0,
                    writes: (a, c.saturating_sub(1)),
                    opens: c == 0,
                    frame: Some(a),
                    ..plain
                }),
                LOP_RETURN => Word::Return { first: a, count: b.checked_sub(1) },
                LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_AND | LOP_OR => {
                    Word::Act(act([register(b), register(c), None], 1))
                }
                LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK => {
                    let code = match op_code {
                        LOP_ADDK => LOP_ADD,
                        LOP_SUBK => LOP_SUB,
                        LOP_MULK => LOP_MUL,
                        LOP_DIVK => LOP_DIV,
                        LOP_MODK => LOP_MOD,
                        LOP_POWK => LOP_POW,
                        LOP_IDIVK => LOP_IDIV,
                        LOP_ANDK => LOP_AND,
                        _ => LOP_OR,
                    };
                    let act = Act { code: code as u8, ..act([register(b), None, None], 1) };
                    Word::Act(match scalar(usize::from(c)) {
                        Some(value) => Act { reads: [register(b), Some(Operand::Constant(value)), None], ..act },
                        // `offset or Vector3.zero`.
                        None => Act { object: Some(usize::from(c)), ..act },
                    })
                }
                LOP_SUBRK | LOP_DIVRK => {
                    let code = if op_code == LOP_SUBRK { LOP_SUB } else { LOP_DIV };
                    Word::Act(Act { code: code as u8, ..act([known(scalar(usize::from(b)))?, register(c), None], 1) })
                }
                LOP_CONCAT => Word::Act(Act { run: (b, c.checked_sub(b)? + 1), ..act([None; 3], 1) }),
                LOP_NOT | LOP_MINUS | LOP_LENGTH => Word::Act(act([register(b), None, None], 1)),
                LOP_NEWTABLE => Word::Act(Act { detail: u128::from(b) << 32 | u128::from(aux), ..act([None; 3], 1) }),
                LOP_SETLIST => Word::Act(Act {
                    detail: u128::from(aux),
                    run: (b, c.saturating_sub(1)),
                    takes_open: c == 0,
                    ..act([register(a), None, None], 0)
                }),
                // Which path a builtin takes, with the arguments of its call.
                LOP_FASTCALL => Word::Act(Act { detail: u128::from(a), writes: (0, 0), ..plain }.named(op_code as u8)),
                LOP_FASTPCALL => Word::Act(Act { detail: u128::from(a) | u128::from(b) << 8, ..plain }.named(op_code as u8)),
                LOP_FASTCALL1 => {
                    Word::Act(Act { detail: u128::from(a), reads: [register(b), None, None], call: Some(pc + 1 + usize::from(c)), ..plain }.named(LOP_FASTCALL1 as u8))
                }
                LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 => {
                    let constant = op_code == LOP_FASTCALL2K;
                    let second = if constant {
                        scalar(aux as usize).map(Operand::Constant)
                    } else {
                        register((aux & 0xff) as u8)
                    };
                    let object = (constant && second.is_none()).then_some(aux as usize);
                    let third = (op_code == LOP_FASTCALL3).then_some(Operand::Register((aux >> 8 & 0xff) as u8));
                    let code = if op_code == LOP_FASTCALL3 { LOP_FASTCALL3 } else { LOP_FASTCALL2 };
                    Word::Act(Act { detail: u128::from(a), reads: [register(b), second, third], object, call: Some(pc + 1 + usize::from(c)), ..plain }.named(code as u8))
                }
                _ => return None,
            }
        }
        Instruction::AD { op_code, a, d, aux } => {
            next += usize::from(op_code.has_aux());
            let act = Act { code: op_code as u8, writes: (a, 1), ..plain };
            let test = |test, when, right| -> Option<Word> {
                Some(Word::Test { test, when, left: Operand::Register(a), right, target: jump(pc, d.into())? })
            };
            let other = || u8::try_from(aux).ok().map(Operand::Register);
            let fixed = |value: Const| Operand::Constant(value);
            let slot = || scalar((aux & 0xff_ffff) as usize).map(Operand::Constant);
            let equals = aux >> 31 == 0;
            match op_code {
                LOP_LOADN => Word::Constant { to: a, value: Const::Number(f64::from(d).to_bits()) },
                LOP_LOADK => {
                    let index = usize::try_from(d).ok()?;
                    match scalar(index) {
                        Some(value) => Word::Constant { to: a, value },
                        None => Word::Act(Act { object: Some(index), ..act }),
                    }
                }
                LOP_GETIMPORT => {
                    let count = aux >> 30;
                    let mut detail = u128::from(count);
                    for part in 0..count {
                        detail = detail << 40 | text((aux >> (20 - part * 10) & 1023) as usize)?;
                    }
                    Word::Act(Act { detail, ..act })
                }
                LOP_DUPTABLE => Word::Act(Act { object: Some(usize::try_from(d).ok()?), ..act }),
                LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                    let index = usize::try_from(d).ok()?;
                    let child = if op_code == LOP_NEWCLOSURE {
                        *f.functions.get(index)?
                    } else if let Constant::Closure(child) = f.constants.get(index)? {
                        *child
                    } else {
                        return None;
                    };
                    let first = next;
                    while matches!(code.get(next), Some(Instruction::BC { op_code: LOP_CAPTURE, .. })) {
                        next += 1;
                    }
                    Word::Act(Act { detail: child as u128, captures: (first, next - first), ..act })
                }
                LOP_JUMP | LOP_JUMPBACK => {
                    next = jump(pc, d.into())?;
                    Word::Jump
                }
                LOP_JUMPIF | LOP_JUMPIFNOT => test(Test::Truth, op_code == LOP_JUMPIF, fixed(Const::Nil))?,
                LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => test(Test::Equal, op_code == LOP_JUMPIFEQ, other()?)?,
                LOP_JUMPIFLT | LOP_JUMPIFNOTLT => test(Test::Less, op_code == LOP_JUMPIFLT, other()?)?,
                LOP_JUMPIFLE | LOP_JUMPIFNOTLE => test(Test::LessOrEqual, op_code == LOP_JUMPIFLE, other()?)?,
                LOP_JUMPXEQKNIL => test(Test::Equal, equals, fixed(Const::Nil))?,
                LOP_JUMPXEQKB => test(Test::Equal, equals, fixed(Const::Boolean(aux & 1 != 0)))?,
                LOP_JUMPXEQKN | LOP_JUMPXEQKS => test(Test::Equal, equals, slot()?)?,
                LOP_FORNPREP | LOP_FORNLOOP => Word::Act(Act {
                    run: (a, 3),
                    writes: (a, 3),
                    target: Some(jump(pc, d.into())?),
                    ..act
                }),
                LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT => Word::Act(Act {
                    run: (a, 3),
                    writes: (a, 3),
                    target: Some(jump(pc, d.into())?),
                    falls: false,
                    ..act
                }),
                LOP_FORGLOOP => Word::Act(Act {
                    detail: u128::from(aux),
                    run: (a, 3),
                    writes: (a, 3 + (aux & 0xff) as u8),
                    target: Some(jump(pc, d.into())?),
                    ..act
                }),
                _ => return None,
            }
        }
        Instruction::E { op_code: LOP_JUMPX, e } => {
            next = jump(pc, e)?;
            Word::Jump
        }
        _ => return None,
    };
    Some((word, next))
}

impl Act {
    fn named(self, code: u8) -> Self {
        Act { code, ..self }
    }

    /// Whether the compiler does this by itself where it knows the operands.
    pub fn folds(&self) -> bool {
        self.reads[2].is_none()
            && [
                LOP_NOT, LOP_MINUS, LOP_AND, LOP_OR, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_IDIV, LOP_MOD,
                LOP_POW, LOP_CONCAT, LOP_FASTCALL1, LOP_FASTCALL2,
            ]
            .iter()
            .any(|&code| self.code == code as u8)
    }

    /// The value of an operation on constants, as the compiler folds it.
    pub fn fold(&self, left: Const, right: Option<Const>) -> Option<Const> {
        let code = self.code;
        let is = |op: crate::op_code::OpCode| code == op as u8;
        if is(LOP_NOT) {
            return Some(Const::Boolean(!left.truth()));
        }
        if is(LOP_MINUS) {
            return Some(Const::Number((-left.number()?).to_bits()));
        }
        if is(LOP_FASTCALL1) || is(LOP_FASTCALL2) {
            return builtin(self.detail, left.number()?, match right {
                Some(right) => Some(right.number()?),
                None => None,
            });
        }
        let (a, b) = (left.number()?, right?.number()?);
        let value = if is(LOP_ADD) {
            a + b
        } else if is(LOP_SUB) {
            a - b
        } else if is(LOP_MUL) {
            a * b
        } else if is(LOP_DIV) {
            a / b
        } else if is(LOP_IDIV) {
            (a / b).floor()
        } else if is(LOP_MOD) {
            a - (a / b).floor() * b
        } else if is(LOP_POW) {
            a.powf(b)
        } else {
            return None;
        };
        Some(Const::Number(value.to_bits()))
    }
}

/// What a builtin gives for numbers the compiler knows.
fn builtin(id: u128, a: f64, b: Option<f64>) -> Option<Const> {
    let bits = |value: f64| value as i64 as u32;
    let shift = || b.map(|b| b as i32).filter(|shift| (0..32).contains(shift));
    let value = match (id, b) {
        (2, None) => a.abs(),
        (7, None) => a.ceil(),
        (12, None) => a.floor(),
        (18, Some(b)) => if b > a { b } else { a },
        (19, Some(b)) => if b < a { b } else { a },
        (29, Some(b)) => f64::from(bits(a) & bits(b)),
        (30, None) => f64::from(!bits(a)),
        (31, Some(b)) => f64::from(bits(a) | bits(b)),
        (32, Some(b)) => f64::from(bits(a) ^ bits(b)),
        (36, Some(_)) => f64::from(bits(a) << shift()?),
        (39, Some(_)) => f64::from(bits(a) >> shift()?),
        _ => return None,
    };
    Some(Const::Number(value.to_bits()))
}

/// The truth of a comparison between constants.
pub(super) fn compare(test: Test, left: Const, right: Const) -> Option<bool> {
    Some(match test {
        Test::Truth => left.truth(),
        Test::Equal => match (left.number(), right.number()) {
            (Some(a), Some(b)) => a == b,
            _ => left == right,
        },
        Test::Less => left.number()? < right.number()?,
        Test::LessOrEqual => left.number()? <= right.number()?,
    })
}

/// The fields of a table template that only `b` has values for, where the two
/// constants, of two functions, hold the same otherwise.
pub(super) fn same_object(
    chunk: &Chunk<'_>,
    a: (usize, usize),
    b: (usize, usize),
) -> Option<Vec<(Const, Const)>> {
    let get = |(function, index): (usize, usize)| chunk.functions[function].constants.get(index);
    // The keys of a template, each with its value if it has one.
    let fields = |(function, index)| -> Option<Vec<(Const, Option<Const>)>> {
        let scalar = |index: usize| get((function, index)).and_then(scalar);
        match get((function, index))? {
            Constant::Table(keys) => keys.iter().map(|&key| Some((scalar(key)?, None))).collect(),
            Constant::TableWithConstants(pairs) => pairs
                .iter()
                .map(|&(key, value)| {
                    let value = match usize::try_from(value) {
                        Ok(value) => Some(scalar(value)?),
                        Err(_) => None,
                    };
                    Some((scalar(key)?, value))
                })
                .collect(),
            _ => None,
        }
    };
    if let (Some(a), Some(b)) = (fields(a), fields(b)) {
        if a.len() != b.len() {
            return None;
        }
        let mut given = Vec::new();
        for ((key, value), (other, theirs)) in a.into_iter().zip(b) {
            match (value, theirs) {
                _ if key != other => return None,
                (None, Some(theirs)) => given.push((key, theirs)),
                _ if value != theirs => return None,
                _ => {}
            }
        }
        return Some(given);
    }
    match (get(a)?, get(b)?) {
        (
            x @ (Constant::Vector(..) | Constant::VectorD(..) | Constant::Integer(_)),
            y @ (Constant::Vector(..) | Constant::VectorD(..) | Constant::Integer(_)),
        ) => (format!("{x:?}") == format!("{y:?}")).then(Vec::new),
        _ => None,
    }
}

fn scalar(constant: &Constant) -> Option<Const> {
    match *constant {
        Constant::Nil => Some(Const::Nil),
        Constant::Boolean(value) => Some(Const::Boolean(value)),
        Constant::Number(value) => Some(Const::Number(value.to_bits())),
        Constant::String(index) => Some(Const::Text(index)),
        _ => None,
    }
}
