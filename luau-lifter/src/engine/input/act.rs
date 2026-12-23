//! The operations of a function in one form: what each reads, writes and where
//! it goes on. For those who run two pieces of code side by side.

use crate::{
    deserializer::{chunk::Chunk, constant::Constant, function::Function},
    engine::program::is_trampoline,
    instruction::Word,
    op_code::OpCode::{self, *},
};

/// How many registers a function can have.
pub(super) const REGISTERS: usize = 256;

/// Where the jump of an operation goes, over the longer jump before it: never into
/// another operation.
pub(super) fn target(code: &[Word], pc: usize) -> Option<usize> {
    let offset = match code[pc] {
        word if word.code == LOP_LOADB => i32::from(word.c),
        word if word.d() == -2 && pc > 0 && is_trampoline(code, pc - 1) => code[pc - 1].d() - 1,
        word => word.d(),
    };
    (pc + 1).checked_add_signed(offset as isize).filter(|&to| to < code.len() && (to == 0 || !code[to - 1].code.has_aux()))
}

/// What a register holds. Two registers with equal ones hold the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Value<'a> {
    Nil,
    Boolean(bool),
    /// By its bits.
    Number(u64),
    Text(&'a [u8]),
    Vector([u64; 4]),
    /// The closure that is being made.
    Itself,
    /// Not known, but where the number is the same it is the same value. Behind
    /// the last register of an open list: all the results of the last call.
    Some(u32),
}

impl<'a> Value<'a> {
    pub fn of(chunk: &Chunk<'a>, constant: Option<&Constant>) -> Option<Self> {
        Some(match *constant? {
            Constant::Nil => Self::Nil,
            Constant::Boolean(value) => Self::Boolean(value),
            Constant::Number(value) => Self::Number(value.to_bits()),
            Constant::String(name) => Self::Text(chunk.string_table.get(name.checked_sub(1)?)?),
            Constant::Vector(x, y, z, w) => Self::Vector([x, y, z, w].map(|part| f64::from(part).to_bits())),
            Constant::VectorD(x, y, z, w) => Self::Vector([x, y, z, w].map(f64::to_bits)),
            _ => return None,
        })
    }

    pub fn is_known(self) -> bool {
        !matches!(self, Self::Some(_) | Self::Itself)
    }

    pub fn number(self) -> Option<f64> {
        if let Self::Number(bits) = self { Some(f64::from_bits(bits)) } else { None }
    }

    /// Whether two constants are equal for the VM.
    pub fn equals(self, other: Self) -> bool {
        self.number().zip(other.number()).map_or(self == other, |(a, b)| a == b)
    }

    /// What a comparison of two constants says; none if it raises.
    pub fn compared(self, code: OpCode, other: Self) -> Option<bool> {
        let compare = |numbers: fn(f64, f64) -> bool, texts: fn(&[u8], &[u8]) -> bool| match (self, other) {
            (Self::Number(a), Self::Number(b)) => Some(numbers(f64::from_bits(a), f64::from_bits(b))),
            (Self::Text(a), Self::Text(b)) => Some(texts(a, b)),
            _ => None,
        };
        match code {
            LOP_JUMPIFEQ => Some(self.equals(other)),
            LOP_JUMPIFLT => compare(|a, b| a < b, |a, b| a < b),
            LOP_JUMPIFLE => compare(|a, b| a <= b, |a, b| a <= b),
            _ => None,
        }
    }

    /// Two numbers in an arithmetic operation, as the VM does it.
    pub fn worked_out(self, code: OpCode, other: Self) -> Option<Self> {
        let (a, b) = self.number().zip(other.number())?;
        Some(Self::Number(match code {
            LOP_ADD => a + b,
            LOP_SUB => a - b,
            LOP_MUL => a * b,
            LOP_DIV => a / b,
            LOP_MOD => a - (a / b).floor() * b,
            LOP_POW => a.powf(b),
            LOP_IDIV => (a / b).floor(),
            _ => return None,
        }.to_bits()))
    }
}

/// An operand: a register, or what the operation names.
#[derive(Clone, Copy, Debug)]
pub(super) enum Operand<'a> {
    Reg(u8),
    Fixed(Value<'a>),
}

/// An operation of either side in one form.
#[derive(Debug)]
pub(super) struct Act<'a> {
    /// Of several operations that do one thing the plainest one.
    pub code: OpCode,
    /// Whatever else must be the same: counts, a function, the direction.
    pub detail: Vec<Value<'a>>,
    pub reads: Vec<Operand<'a>>,
    /// It takes an open list too.
    pub takes: bool,
    pub writes: Vec<u8>,
    /// It gives an open list from this register on.
    pub gives: Option<u8>,
    /// No register from here on keeps what it had.
    pub frees: usize,
    /// Registers a closure shares from here on.
    pub shares: Vec<u8>,
    /// Where it goes on; of a test first if it holds.
    pub ways: Vec<usize>,
}

impl<'a> Act<'a> {
    /// The operation at a word of a function; none if it does not belong into a
    /// copy. `top`: where the open list ends that it may take.
    pub fn read(chunk: &Chunk<'a>, function: &Function<'_>, code: &[Word], pc: usize, top: Option<u8>) -> Option<Self> {
        let word = code[pc];
        let Word { a, b, c, aux, .. } = word;
        let reg = |reg: u8| Operand::Reg(reg);
        let constant = |at: usize| Value::of(chunk, function.constants.get(at)).map(Operand::Fixed);
        let count = |count: u32| Value::Number(f64::from(count).to_bits());
        let next = pc + 1 + usize::from(word.code.has_aux());
        let run = |from: u8, count: u8| -> Option<Vec<Operand<'a>>> {
            let end = from.checked_add(count)?;
            Some((from..end).map(Operand::Reg).collect())
        };
        let mut act = Act {
            code: word.code,
            detail: Vec::new(),
            reads: Vec::new(),
            takes: false,
            writes: Vec::new(),
            gives: None,
            frees: REGISTERS,
            shares: Vec::new(),
            ways: vec![next],
        };
        let into = |act: &mut Act<'a>, code: OpCode, reads: Vec<Operand<'a>>| {
            act.code = code;
            act.reads = reads;
            act.writes = vec![a];
        };
        match word.code {
            LOP_GETGLOBAL => into(&mut act, LOP_GETGLOBAL, vec![constant(aux as usize)?]),
            LOP_SETGLOBAL => act.reads = vec![constant(aux as usize)?, reg(a)],
            LOP_GETIMPORT => {
                // The VM keeps what the path led to in the constant.
                if !matches!(function.constants.get(word.d() as usize)?, Constant::Import(path) if *path == aux as usize) {
                    return None;
                }
                let names = (0..aux >> 30).map(|at| constant((aux >> (20 - 10 * at)) as usize & 1023));
                into(&mut act, LOP_GETIMPORT, names.collect::<Option<_>>()?);
            }
            LOP_GETTABLE => into(&mut act, LOP_GETTABLE, vec![reg(b), reg(c)]),
            LOP_GETTABLEKS => into(&mut act, LOP_GETTABLE, vec![reg(b), constant(aux as usize)?]),
            LOP_GETUDATAKS => into(&mut act, LOP_GETTABLE, vec![reg(b), constant(aux as usize & 0xffff)?]),
            LOP_GETTABLEN => into(&mut act, LOP_GETTABLE, vec![reg(b), Operand::Fixed(count(u32::from(c) + 1))]),
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETUDATAKS | LOP_SETTABLEN => {
                act.code = LOP_SETTABLE;
                let key = match word.code {
                    LOP_SETTABLE => reg(c),
                    LOP_SETTABLEKS => constant(aux as usize)?,
                    LOP_SETUDATAKS => constant(aux as usize & 0xffff)?,
                    _ => Operand::Fixed(count(u32::from(c) + 1)),
                };
                act.reads = vec![reg(b), key, reg(a)];
            }
            LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_AND | LOP_OR => {
                into(&mut act, word.code, vec![reg(b), reg(c)]);
            }
            LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK => {
                let plain = match word.code {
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
                into(&mut act, plain, vec![reg(b), constant(usize::from(c))?]);
            }
            LOP_SUBRK | LOP_DIVRK => {
                let plain = if word.code == LOP_SUBRK { LOP_SUB } else { LOP_DIV };
                into(&mut act, plain, vec![constant(usize::from(b))?, reg(c)]);
            }
            LOP_NOT | LOP_MINUS | LOP_LENGTH => into(&mut act, word.code, vec![reg(b)]),
            LOP_CONCAT => into(&mut act, LOP_CONCAT, run(b, c.checked_sub(b)?.checked_add(1)?)?),
            LOP_NEWTABLE => {
                into(&mut act, LOP_NEWTABLE, Vec::new());
                act.detail = vec![count(b.into()), count(aux)];
            }
            LOP_DUPTABLE => {
                into(&mut act, LOP_DUPTABLE, Vec::new());
                let value = |at: usize| Value::of(chunk, function.constants.get(at));
                match function.constants.get(word.d() as usize)? {
                    Constant::Table(keys) => {
                        for &key in keys {
                            act.detail.extend([value(key)?, Value::Itself]);
                        }
                    }
                    Constant::TableWithConstants(fields) => {
                        for &(key, held) in fields {
                            act.detail.push(value(key)?);
                            act.detail.push(if held < 0 { Value::Itself } else { value(held as usize)? });
                        }
                    }
                    _ => return None,
                }
            }
            LOP_SETLIST => {
                act.detail = vec![count(aux)];
                act.reads = vec![reg(a)];
                act.takes = c == 0;
                act.reads.extend(run(b, if c == 0 { top?.checked_sub(b)? } else { c - 1 })?);
            }
            LOP_NAMECALL | LOP_NAMECALLUDATA => {
                let key = if word.code == LOP_NAMECALL { aux } else { aux & 0xffff };
                into(&mut act, LOP_NAMECALL, vec![reg(b), constant(key as usize)?]);
                act.writes.push(a.checked_add(1)?);
            }
            LOP_CALL | LOP_CALLFB => {
                act.code = LOP_CALL;
                act.takes = b == 0;
                act.reads = vec![reg(a)];
                let first = a.checked_add(1)?;
                act.reads.extend(run(first, if b == 0 { top?.checked_sub(first)? } else { b - 1 })?);
                act.gives = (c == 0).then_some(a);
                act.writes = (a..a.checked_add(c.saturating_sub(1))?).collect();
                act.frees = a.into();
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                let child = match word.code {
                    LOP_NEWCLOSURE => *function.functions.get(word.d() as usize)?,
                    _ => match *function.constants.get(word.d() as usize)? {
                        Constant::Closure(child) => child,
                        _ => return None,
                    },
                };
                into(&mut act, word.code, Vec::new());
                act.detail = vec![count(child as u32)];
                let slots = usize::from(chunk.functions.get(child)?.num_upvalues);
                for capture in code.get(next..next + slots)? {
                    match *capture {
                        Word { code: LOP_CAPTURE, a: 0, b, .. } if b == a => act.reads.push(Operand::Fixed(Value::Itself)),
                        Word { code: LOP_CAPTURE, a: 0, b, .. } => act.reads.push(reg(b)),
                        Word { code: LOP_CAPTURE, a: 1, b, .. } => act.shares.push(b),
                        Word { code: LOP_CAPTURE, b, .. } => act.detail.push(count(b.into())),
                        _ => return None,
                    }
                }
                act.detail.push(count(act.shares.len() as u32));
                act.ways = vec![next + slots];
            }
            LOP_CLOSEUPVALS => act.frees = a.into(),
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                act.detail = vec![count(a.into())];
                act.reads = match word.code {
                    LOP_FASTCALL1 => vec![reg(b)],
                    LOP_FASTCALL2 => vec![reg(b), reg(aux as u8)],
                    LOP_FASTCALL2K => vec![reg(b), constant(aux as usize)?],
                    LOP_FASTCALL3 => vec![reg(b), reg(aux as u8), reg((aux >> 8) as u8)],
                    LOP_FASTPCALL => vec![Operand::Fixed(count(b.into()))],
                    _ => Vec::new(),
                };
                // It is another way to do the next call.
                let call = pc + 1 + usize::from(c);
                let loads = |word: &Word| {
                    matches!(word.code, LOP_NOP | LOP_MOVE | LOP_LOADK | LOP_LOADKX | LOP_LOADN | LOP_LOADB | LOP_LOADNIL
                        | LOP_GETIMPORT | LOP_GETUPVAL | LOP_GETGLOBAL | LOP_GETTABLEKS | LOP_GETVARARGS)
                };
                if !matches!(code.get(call)?.code, LOP_CALL | LOP_CALLFB) || !code[next..call].iter().all(loads) {
                    return None;
                }
            }
            LOP_FORNPREP | LOP_FORNLOOP => {
                act.reads = run(a, 3)?;
                act.writes = (a..a + 3).collect();
                act.ways = vec![target(code, pc)?, next];
            }
            LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => {
                act.reads = run(a, 3)?;
                act.writes = (a..a + 3).collect();
                act.ways = vec![target(code, pc)?];
            }
            LOP_FORGLOOP => {
                act.detail = vec![count(aux)];
                act.reads = run(a, 3)?;
                act.frees = usize::from(a) + 3;
                act.writes = (a + 2..a.checked_add(3)?.checked_add(aux as u8)?).collect();
                act.ways = vec![target(code, pc)?, next];
            }
            LOP_JUMPIF | LOP_JUMPIFNOT => {
                act.code = LOP_JUMPIF;
                act.reads = vec![reg(a)];
                act.ways = vec![target(code, pc)?, next];
                if word.code == LOP_JUMPIFNOT {
                    act.ways.reverse();
                }
            }
            LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => {
                act.code = match word.code {
                    LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => LOP_JUMPIFEQ,
                    LOP_JUMPIFLE | LOP_JUMPIFNOTLE => LOP_JUMPIFLE,
                    _ => LOP_JUMPIFLT,
                };
                act.reads = vec![reg(a), reg(aux as u8)];
                act.ways = vec![target(code, pc)?, next];
                if act.code != word.code {
                    act.ways.reverse();
                }
            }
            LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                act.code = LOP_JUMPIFEQ;
                let value = match word.code {
                    LOP_JUMPXEQKNIL => Operand::Fixed(Value::Nil),
                    LOP_JUMPXEQKB => Operand::Fixed(Value::Boolean(aux & 1 != 0)),
                    _ => constant(aux as usize & 0xff_ffff)?,
                };
                act.reads = vec![reg(a), value];
                act.ways = vec![target(code, pc)?, next];
                if aux >> 31 != 0 {
                    act.ways.reverse();
                }
            }
            _ => return None,
        }
        Some(act)
    }
}
