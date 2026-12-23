//! What is known of a value at one place, as far as a test asks for it: whether
//! it can be nil, `false` or `true`, and which number or text it is or is not.

use super::super::act::Value;
use crate::op_code::OpCode::{self, *};

const NIL: u8 = 1;
const FALSE: u8 = 2;
const TRUE: u8 = 4;
/// Anything else.
const OTHER: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fact<'a> {
    /// All it can be.
    may: u8,
    is: Option<Sort<'a>>,
    /// The last one it was found not to be.
    not: Option<Sort<'a>>,
}

/// A number, by its bits, or a text. There are many facts, so they are small.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort<'a> {
    Number(u64),
    Text(&'a [u8]),
}

impl<'a> Sort<'a> {
    fn of(value: Value<'a>) -> Option<Self> {
        match value {
            Value::Number(bits) => Some(Self::Number(bits)),
            Value::Text(text) => Some(Self::Text(text)),
            _ => None,
        }
    }

    fn value(self) -> Value<'a> {
        match self {
            Self::Number(bits) => Value::Number(bits),
            Self::Text(text) => Value::Text(text),
        }
    }

    fn equals(self, other: Self) -> bool {
        self.value().equals(other.value())
    }
}

impl<'a> Fact<'a> {
    pub const ANY: Self = Self { may: NIL | FALSE | TRUE | OTHER, is: None, not: None };
    /// A table, a function: no constant is equal to it.
    pub const THING: Self = Self { may: OTHER, is: None, not: None };

    pub fn of(value: Value<'a>) -> Self {
        match value {
            Value::Nil => Self { may: NIL, ..Self::ANY },
            Value::Boolean(false) => Self { may: FALSE, ..Self::ANY },
            Value::Boolean(true) => Self { may: TRUE, ..Self::ANY },
            _ => Self { is: Sort::of(value), ..Self::THING },
        }
    }

    /// The constant it is.
    pub fn known(self) -> Option<Value<'a>> {
        match self.may {
            NIL => Some(Value::Nil),
            FALSE => Some(Value::Boolean(false)),
            TRUE => Some(Value::Boolean(true)),
            _ => self.is.map(Sort::value),
        }
    }

    /// What is known if it is one of two.
    pub fn meet(self, other: Self) -> Self {
        let isnt = |fact: Self, value: Sort<'a>| fact.not == Some(value) || fact.is.is_some_and(|is| !is.equals(value));
        Self {
            may: self.may | other.may,
            is: self.is.filter(|_| self.is == other.is),
            not: self.not.filter(|&not| isnt(other, not)).or(other.not.filter(|&not| isnt(self, not))),
        }
    }

    /// Whether a test for truth holds.
    pub fn holds(self) -> Option<bool> {
        match (self.may & (TRUE | OTHER) != 0, self.may & (NIL | FALSE) != 0) {
            (holds, fails) if holds != fails => Some(holds),
            _ => None,
        }
    }

    /// What is known behind such a test.
    pub fn tested(self, holds: bool) -> Self {
        self.within(if holds { TRUE | OTHER } else { NIL | FALSE })
    }

    fn within(self, may: u8) -> Self {
        Self { may: self.may & may, ..self }
    }

    /// What `not` makes of it.
    pub fn turned(self) -> Self {
        match self.holds() {
            Some(holds) => Self::of(Value::Boolean(!holds)),
            None => Self::ANY.within(FALSE | TRUE),
        }
    }

    /// What `self and other` gives, or `self or other`.
    pub fn chosen(self, or: bool, other: Self) -> Self {
        let kept = if or { TRUE | OTHER } else { NIL | FALSE };
        match self.holds() {
            Some(holds) if holds == or => self,
            Some(_) => other,
            None => self.within(kept).meet(other),
        }
    }
}

/// What a comparison of two values says.
pub(super) fn compared<'a>(code: OpCode, a: Fact<'a>, b: Fact<'a>) -> Option<bool> {
    if let (Some(a), Some(b)) = (a.known(), b.known()) {
        return a.compared(code, b);
    }
    let differ = |a: Fact<'a>, b: Fact<'a>| a.not.is_some_and(|not| b.is.is_some_and(|is| not.equals(is)));
    // Only two tables or two objects have a say in it.
    (code == LOP_JUMPIFEQ && (a.may & b.may == 0 || differ(a, b) || differ(b, a))).then_some(false)
}

/// What is known of two values behind a comparison that says `holds`.
pub(super) fn learned<'a>(code: OpCode, holds: bool, a: Fact<'a>, b: Fact<'a>) -> [Fact<'a>; 2] {
    let one = |a: Fact<'a>, b: Fact<'a>| {
        if code != LOP_JUMPIFEQ {
            // Anything but another number or text raises.
            return if b.is.is_some() { a.within(OTHER) } else { a };
        }
        match (holds, b.known()) {
            // 0 and -0 are equal, and not the same.
            (true, Some(Value::Number(bits))) if f64::from_bits(bits) == 0.0 => a.within(OTHER),
            (true, Some(Value::Number(_) | Value::Text(_))) => b,
            (true, _) => a.within(b.may),
            (false, Some(value @ (Value::Number(_) | Value::Text(_)))) => Fact { not: Sort::of(value), ..a },
            (false, Some(_)) => a.within(!b.may),
            (false, None) => a,
        }
    };
    [one(a, b), one(b, a)]
}
