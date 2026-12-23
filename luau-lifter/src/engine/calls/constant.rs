//! Constants, and what the compiler works out of them: an operation on the
//! constant argument of an inlined call leaves only its result in the code.

use crate::{
    deserializer::constant::Constant,
    engine::program::Program,
    op_code::OpCode::{self, *},
};
use rustc_hash::FxHashMap;
use std::f64::consts::PI;

use super::side::Ask;

#[derive(Clone, Copy, Debug)]
pub(super) enum Const<'a> {
    Nil,
    Boolean(bool),
    /// By its bits: `-0` is not `0`.
    Number(u64),
    /// Of [`Pool`].
    String(u32),
    Integer(i64),
    /// Vectors, by what they hold.
    Other(&'a Constant),
}

impl PartialEq for Const<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Nil, Self::Nil) => true,
            (Self::Boolean(a), Self::Boolean(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Other(a), Self::Other(b)) => match (a, b) {
                (&Constant::Vector(x, y, z, w), &Constant::Vector(a, b, c, d)) => {
                    [x, y, z, w].map(f32::to_bits) == [a, b, c, d].map(f32::to_bits)
                }
                (&Constant::VectorD(x, y, z, w), &Constant::VectorD(a, b, c, d)) => {
                    [x, y, z, w].map(f64::to_bits) == [a, b, c, d].map(f64::to_bits)
                }
                _ => false,
            },
            _ => false,
        }
    }
}

impl Const<'_> {
    pub fn number(value: f64) -> Self {
        Self::Number(value.to_bits())
    }

    pub fn truth(self) -> bool {
        !matches!(self, Self::Nil | Self::Boolean(false))
    }

    pub fn as_number(self) -> Option<f64> {
        match self {
            Self::Number(bits) => Some(f64::from_bits(bits)),
            _ => None,
        }
    }

    /// How a test of two constants goes, if the compiler does it.
    pub fn compare(self, asks: Ask, other: Self) -> Option<bool> {
        match asks {
            Ask::Truth => Some(self.truth()),
            // NaN is not equal to itself, and `-0` is `0`.
            Ask::Equal => Some(match (self.as_number(), other.as_number()) {
                (Some(a), Some(b)) => a == b,
                _ => self == other,
            }),
            Ask::Less => Some(self.as_number()? < other.as_number()?),
            Ask::LessEqual => Some(self.as_number()? <= other.as_number()?),
        }
    }
}

/// An operation the compiler can do itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rule {
    /// The plain form of an arithmetic or logical operation, `..` or `#`.
    Code(OpCode),
    Library(u8),
    /// The text of an interpolated string, with `%*` for each operand.
    Text(u32),
}

/// The strings of the chunk, and behind them those only an argument has.
pub(super) struct Pool<'a> {
    program: &'a Program<'a>,
    pub texts: Vec<Box<str>>,
    known: Option<FxHashMap<&'a [u8], u32>>,
    /// The same of [`Self::texts`].
    new: FxHashMap<Box<[u8]>, u32>,
}

impl<'a> Pool<'a> {
    pub fn new(program: &'a Program<'a>) -> Self {
        Self { program, texts: vec!["".into(); program.chunk.private_count()], known: None, new: FxHashMap::default() }
    }

    /// Library functions are those the compiler folded calls of.
    pub fn standard(&self) -> bool {
        self.program.standard()
    }

    /// Whether [`Self::fold`] knows a library function.
    pub fn folds(builtin: u8) -> bool {
        matches!(builtin, 2..=13 | 16..=19 | 21..=41 | 43..=48 | 55 | 56 | 59 | 89)
    }

    pub fn constant(constant: &Constant) -> Const<'_> {
        match constant {
            Constant::Nil => Const::Nil,
            &Constant::Boolean(value) => Const::Boolean(value),
            &Constant::Number(value) => Const::number(value),
            &Constant::Integer(value) => Const::Integer(value),
            &Constant::String(name) if name != 0 => Const::String(name as u32 - 1),
            other => Const::Other(other),
        }
    }

    pub fn text(&self, id: u32) -> &[u8] {
        let strings = &self.program.chunk.string_table;
        match strings.get(id as usize) {
            Some(text) => text,
            None => self.texts[id as usize - strings.len()].as_bytes(),
        }
    }

    /// The constant of a text, new or not. None for bytes that are no text.
    pub fn intern<'c>(&mut self, text: &[u8]) -> Option<Const<'c>> {
        let strings = &self.program.chunk.string_table;
        let known = self.known.get_or_insert_with(|| {
            strings.iter().enumerate().rev().map(|(at, &text)| (text, at as u32)).collect()
        });
        if let Some(&id) = known.get(text).or_else(|| self.new.get(text)) {
            return Some(Const::String(id));
        }
        let new = std::str::from_utf8(text).ok()?;
        let id = (strings.len() + self.texts.len()) as u32;
        self.texts.push(new.into());
        self.new.insert(text.into(), id);
        Some(Const::String(id))
    }

    /// What the operation gives, if the compiler does it on such operands.
    pub fn fold<'c>(&mut self, rule: Rule, operands: &[Const<'c>]) -> Option<Const<'c>> {
        let number = |at: usize| operands.get(at)?.as_number();
        let code = match rule {
            Rule::Code(code) => code,
            Rule::Library(builtin) => return self.library(builtin, operands),
            Rule::Text(text) => {
                let mut whole = Vec::new();
                let mut holes = operands.iter();
                for part in parts(self.text(text)) {
                    match part {
                        Part::Text(text) => whole.extend(unescaped(text)),
                        Part::Hole => match *holes.next()? {
                            Const::String(id) => whole.extend_from_slice(self.text(id)),
                            _ => return None,
                        },
                    }
                }
                return self.intern(&whole);
            }
        };
        let &first = operands.first()?;
        let value = match code {
            LOP_NOT => return Some(Const::Boolean(!first.truth())),
            LOP_AND => return Some(if first.truth() { *operands.get(1)? } else { first }),
            LOP_OR => return Some(if first.truth() { first } else { *operands.get(1)? }),
            LOP_LENGTH => match first {
                Const::String(id) => self.text(id).len() as f64,
                _ => return None,
            },
            LOP_CONCAT => {
                let mut whole = Vec::new();
                for operand in operands {
                    match *operand {
                        Const::String(id) => whole.extend_from_slice(self.text(id)),
                        _ => return None,
                    }
                }
                return self.intern(&whole);
            }
            LOP_GETTABLE => return self.field(first, *operands.get(1)?),
            LOP_MINUS => -number(0)?,
            LOP_ADD => number(0)? + number(1)?,
            LOP_SUB => number(0)? - number(1)?,
            LOP_MUL => number(0)? * number(1)?,
            LOP_DIV => number(0)? / number(1)?,
            LOP_IDIV => (number(0)? / number(1)?).floor(),
            LOP_MOD => modulo(number(0)?, number(1)?),
            LOP_POW => number(0)?.powf(number(1)?),
            _ => return None,
        };
        Some(Const::number(value))
    }

    /// `.X` of a constant vector.
    fn field<'c>(&self, vector: Const<'c>, key: Const<'c>) -> Option<Const<'c>> {
        let (Const::Other(vector), Const::String(key)) = (vector, key) else { return None };
        let parts = match *vector {
            Constant::Vector(x, y, z, _) => [x, y, z].map(f64::from),
            Constant::VectorD(x, y, z, _) => [x, y, z],
            _ => return None,
        };
        Some(Const::number(parts[self.axis(key)?]))
    }

    fn axis(&self, key: u32) -> Option<usize> {
        match self.text(key) {
            b"X" | b"x" => Some(0),
            b"Y" | b"y" => Some(1),
            b"Z" | b"z" => Some(2),
            _ => None,
        }
    }

    /// Whether a constant vector has a field of this name.
    pub fn is_axis(&self, key: Const<'_>) -> bool {
        matches!(key, Const::String(key) if self.axis(key).is_some())
    }

    fn library<'c>(&mut self, builtin: u8, operands: &[Const<'c>]) -> Option<Const<'c>> {
        if let 40 | 44 = builtin {
            // `typeof` of a vector depends on the host.
            let name: &[u8] = match operands.first()? {
                Const::Nil => b"nil",
                Const::Boolean(_) => b"boolean",
                Const::Number(_) => b"number",
                Const::String(_) => b"string",
                Const::Integer(_) | Const::Other(_) => return None,
            };
            return self.intern(name);
        }
        if let (41 | 43 | 45, &Const::String(id)) = (builtin, operands.first()?) {
            let number = |at: usize| operands.get(at).and_then(|value| value.as_number());
            let text = self.text(id);
            return match (builtin, operands.len()) {
                (43, 1) => Some(Const::number(text.len() as f64)),
                (41, 1) => text.first().map(|&byte| Const::number(f64::from(byte))),
                (41, 2) => {
                    let at = number(1)? as i64;
                    let byte = usize::try_from(at - 1).ok().and_then(|at| text.get(at))?;
                    Some(Const::number(f64::from(*byte)))
                }
                (45, 2 | 3) => {
                    let size = text.len() as i64;
                    let place = |at: f64| if at < 0.0 { (size + at as i64 + 1).max(0) } else { at as i64 };
                    let start = place(number(1)?).max(1);
                    let end = if operands.len() == 3 { place(number(2)?) } else { size }.min(size);
                    let part = if start <= end { text[start as usize - 1..end as usize].to_vec() } else { Vec::new() };
                    self.intern(&part)
                }
                _ => None,
            };
        }
        let mut numbers = [0.0; 8];
        let count = operands.len();
        for (number, operand) in numbers.get_mut(..count)?.iter_mut().zip(operands) {
            *number = operand.as_number()?;
        }
        let [x, y, z, ..] = numbers;
        let all = |start: u32, join: fn(u32, u32) -> u32| {
            f64::from(numbers[..count].iter().fold(start, |all, &value| join(all, whole(value))))
        };
        let small = |shift: f64| (0.0..32.0).contains(&shift).then_some(shift as u32);
        // The bits of a field, if there is one.
        let field = |start: f64, width: f64| {
            let (start, width) = (start as i32, width as i32);
            (start >= 0 && width > 0 && start.checked_add(width)? <= 32).then_some((start, u32::MAX >> (32 - width)))
        };
        const DEGREE: f64 = PI / 180.0;
        let value = match (builtin, count) {
            (33, 1..) => return Some(Const::Boolean(all(u32::MAX, |a, b| a & b) != 0.0)),
            (34 | 59, 2 | 3) => {
                let (start, mask) = field(y, if count == 2 { 1.0 } else { z })?;
                f64::from(whole(x) >> start & mask)
            }
            (37, 3 | 4) => {
                let (start, mask) = field(z, if count == 3 { 1.0 } else { numbers[3] })?;
                f64::from(whole(x) & !(mask << start) | (whole(y) & mask) << start)
            }
            (2, 1) => x.abs(),
            (7, 1) => x.ceil(),
            (12, 1) => x.floor(),
            (25, 1) => x.sqrt(),
            (10, 1) => x / DEGREE,
            (22, 1) => x * DEGREE,
            (3, 1) => x.acos(),
            (4, 1) => x.asin(),
            (5, 2) => x.atan2(y),
            (6, 1) => x.atan(),
            (8, 1) => x.cosh(),
            (9, 1) => x.cos(),
            (11, 1) => x.exp(),
            (13, 2) => x % y,
            (16, 1) => x.log10(),
            (17, 1) => x.ln(),
            (23, 1) => x.sinh(),
            (24, 1) => x.sin(),
            (26, 1) => x.tanh(),
            (27, 1) => x.tan(),
            (18, 1..) => numbers[1..count].iter().fold(x, |max, &value| if value > max { value } else { max }),
            (19, 1..) => numbers[1..count].iter().fold(x, |min, &value| if value < min { value } else { min }),
            (21, 2) => x.powf(y),
            (46, 3) if y <= z => if x < y { y } else if x > z { z } else { x },
            (47, 1) => if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 },
            (48, 1) => x.round(),
            (89, 3) => if z == 1.0 { y } else { x + (y - x) * z },
            (29, 1..) => all(u32::MAX, |a, b| a & b),
            (31, 1..) => all(0, |a, b| a | b),
            (32, 1..) => all(0, |a, b| a ^ b),
            (30, 1) => f64::from(!whole(x)),
            (36, 2) => f64::from(whole(x) << small(y)?),
            (39, 2) => f64::from(whole(x) >> small(y)?),
            (28, 2) => f64::from((whole(x) as i32 >> small(y)?) as u32),
            (35, 2) => f64::from(whole(x).rotate_left(small(y)?)),
            (38, 2) => f64::from(whole(x).rotate_right(small(y)?)),
            (55, 1) => f64::from(whole(x).leading_zeros()),
            (56, 1) => f64::from(whole(x).trailing_zeros()),
            _ => return None,
        };
        Some(Const::number(value))
    }

    /// The operand at `at` that makes the operation give `result`, the others
    /// known. Not proven: whoever asks folds it forward.
    pub fn invert<'c>(
        &mut self,
        rule: Rule,
        operands: &[Option<Const<'c>>],
        at: usize,
        result: Const<'c>,
    ) -> Option<Const<'c>> {
        if let (Rule::Text(_) | Rule::Code(LOP_CONCAT), Const::String(result)) = (rule, result) {
            let mut sides = [Vec::new(), Vec::new()];
            let mut add = |operand: usize, text: Vec<u8>| sides[usize::from(operand > at)].extend(text);
            let known = |operand: usize| match operands[operand] {
                Some(Const::String(id)) => Some(self.text(id).to_vec()),
                _ => None,
            };
            if let Rule::Text(text) = rule {
                let mut hole = 0;
                for part in parts(self.text(text)) {
                    match part {
                        // Behind the hole that is asked for.
                        Part::Text(text) => add(if hole > at { hole } else { 0 }, unescaped(text).collect()),
                        Part::Hole => {
                            if hole != at {
                                add(hole, known(hole)?);
                            }
                            hole += 1;
                        }
                    }
                }
            } else {
                for operand in (0..operands.len()).filter(|&operand| operand != at) {
                    add(operand, known(operand)?);
                }
            }
            let [before, behind] = sides;
            let rest = self.text(result).strip_prefix(&before[..])?.strip_suffix(&behind[..])?.to_vec();
            return self.intern(&rest);
        }
        let result = result.as_number()?;
        let other = |at: usize| operands.get(at).copied().flatten()?.as_number();
        let value = match (rule, at) {
            (Rule::Code(LOP_MINUS), _) => -result,
            (Rule::Code(LOP_ADD), _) => result - other(1 - at)?,
            (Rule::Code(LOP_SUB), 0) => result + other(1)?,
            (Rule::Code(LOP_SUB), _) => other(0)? - result,
            (Rule::Code(LOP_MUL), _) => result / other(1 - at)?,
            (Rule::Code(LOP_DIV), 0) => result * other(1)?,
            (Rule::Code(LOP_DIV), _) => other(0)? / result,
            (Rule::Library(22), 0) => result / (PI / 180.0),
            (Rule::Library(10), 0) => result * (PI / 180.0),
            _ => return None,
        };
        Some(Const::number(value))
    }

    /// Which bits of the operand at `at` show in these of the result, and what
    /// they are: `(which, bits)`.
    pub fn uncover(rule: Rule, operands: &[Option<Const<'_>>], at: usize, (shown, bits): (u32, u32)) -> Option<(u32, u32)> {
        let Rule::Library(builtin) = rule else { return None };
        let mut others = (operands.iter().enumerate().filter(|&(other, _)| other != at))
            .map(|(_, known)| Some(whole(known.as_ref()?.as_number()?)));
        if let 29 | 31 | 32 = builtin {
            let others: Vec<u32> = others.collect::<Option<_>>()?;
            return Some(match builtin {
                29 => (others.iter().fold(shown, |all, one| all & one), bits),
                31 => (others.iter().fold(shown, |all, one| all & !one), bits),
                _ => (shown, others.iter().fold(bits, |all, one| all ^ one)),
            });
        }
        if (builtin, at) == (30, 0) {
            return Some((shown, !bits));
        }
        let by = others.next()??;
        if at != 0 || by > 31 {
            return None;
        }
        let back: fn(u32, u32) -> u32 = match builtin {
            36 => |bits, by| bits >> by,
            28 | 39 => |bits, by| bits << by,
            35 => u32::rotate_right,
            38 => u32::rotate_left,
            34 | 59 => {
                let width = others.next().unwrap_or(Some(1))?;
                let field = u32::MAX.checked_shr(32u32.checked_sub(width)?).unwrap_or(0);
                return Some(((shown & field) << by, bits << by));
            }
            _ => return None,
        };
        Some((back(shown, by), back(bits, by)))
    }
}

/// A number as the functions of `bit32` take it.
fn whole(value: f64) -> u32 {
    (value.trunc() % 4_294_967_296.0) as i64 as u32
}

fn modulo(a: f64, b: f64) -> f64 {
    a - (a / b).floor() * b
}

/// What the text of an interpolated string is made of.
#[derive(Clone, Copy)]
pub(super) enum Part<'t> {
    /// With `%` written twice.
    Text(&'t [u8]),
    Hole,
}

pub(super) fn parts(text: &[u8]) -> impl Iterator<Item = Part<'_>> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        if let Some(behind) = rest.strip_prefix(b"%*") {
            rest = behind;
            return Some(Part::Hole);
        }
        let mut end = 0;
        while end < rest.len() && !rest[end..].starts_with(b"%*") {
            end += if rest[end..].starts_with(b"%%") { 2 } else { 1 };
        }
        let (part, behind) = rest.split_at(end.min(rest.len()));
        rest = behind;
        Some(Part::Text(part))
    })
}

pub(super) fn unescaped(text: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut after = false;
    text.iter().copied().filter(move |&byte| {
        after = byte == b'%' && !after;
        // The first of two.
        byte != b'%' || !after
    })
}
