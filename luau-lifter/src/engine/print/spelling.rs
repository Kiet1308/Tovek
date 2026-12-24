//! What a number or vector constant is called. The compiler folds `8 / 11`,
//! `math.pi` and `math.rad(90)` into numbers nobody reads. Each spelling here
//! computes to the same bits, and is folded into them again, so it stands for
//! the constant wherever that stands.

use super::literal::{is_whole, millionths};
use crate::engine::tree::Binary;
use rustc_hash::FxHashMap;
use std::f64::consts::PI;

/// Which spellings a program may use, and what its numbers have in common.
/// The default writes every number as a decimal.
#[derive(Debug, Default)]
pub(in crate::engine) struct Spelling {
    /// `math` is the library: `math.pi`, `math.huge`, `math.rad(90)`.
    pub math: bool,
    pub vector: Constructor,
    /// Hexadecimal for the numbers `bit32` takes for their bits.
    pub masks: bool,
    /// The compact style: a value that tests choose is an `if` expression
    /// however long it gets.
    pub compact: bool,
    /// Numerator and denominator by the bits of the magnitude.
    fractions: FxHashMap<u64, (u64, u64)>,
    /// No number of the program is a fraction or a part of a turn.
    plain: bool,
}

/// What makes a vector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) enum Constructor {
    /// `vector.create`, the only one every host has.
    #[default]
    Create,
    /// `Vector3.new`, in a game.
    Vector3,
}

/// Where a number stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Alone,
    /// Beside another operand of arithmetic, where a part of a turn reads well.
    Operand,
    /// In the brackets of a key, which names something and counts nothing.
    Key,
    /// Taken for its bits.
    Mask,
}

impl Place {
    /// Of the operands of an operator.
    pub fn of(op: Binary) -> Self {
        match op {
            Binary::Equal
            | Binary::NotEqual
            | Binary::Less
            | Binary::LessEqual
            | Binary::Greater
            | Binary::GreaterEqual
            | Binary::Concat => Self::Alone,
            _ => Self::Operand,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Spelled {
    Decimal,
    Hexadecimal,
    Fraction(f64, f64),
    /// These two with the sign of the number.
    Pi,
    Huge,
    /// `2 * math.pi`.
    Turns(f64),
    /// `math.pi / 2`.
    PiOver(f64),
    /// `180 / math.pi`.
    PerPi,
    /// `math.rad(30)`.
    Degrees(f64),
}

impl Spelling {
    /// `numbers`: every number constant of the program.
    pub fn new(math: bool, vector: Constructor, masks: bool, numbers: &[f64]) -> Self {
        let fractions = fractions(numbers);
        let angles = || numbers.iter().any(|&number| !is_short(number) && angle(number, true) != Spelled::Decimal);
        let plain = fractions.is_empty() && !(math && angles());
        Self { math, vector, masks, compact: false, fractions, plain }
    }

    pub(super) fn of(&self, number: f64, place: Place) -> Spelled {
        if is_whole(number) {
            let mask = self.masks && place == Place::Mask && (15.0..=4294967295.0).contains(&number);
            return if mask && ((number as u64 + 1).is_power_of_two() || number >= 65536.0) {
                Spelled::Hexadecimal
            } else {
                Spelled::Decimal
            };
        }
        if self.plain && number.is_finite() {
            return Spelled::Decimal;
        }
        if !self.fractions.is_empty()
            && let Some(&(p, q)) = self.fractions.get(&number.abs().to_bits())
        {
            return Spelled::Fraction((p as f64).copysign(number), q as f64);
        }
        if self.math && !number.is_nan() { angle(number, place == Place::Operand) } else { Spelled::Decimal }
    }
}

impl Spelled {
    /// How strongly it holds together, as `value.rs` counts it.
    pub fn strength(self, number: f64) -> u8 {
        let negative = if number.is_nan() { number.is_sign_positive() } else { number.is_sign_negative() };
        match self {
            Self::Fraction(..) | Self::Turns(_) | Self::PiOver(_) | Self::PerPi => 6,
            Self::Degrees(_) => 9,
            _ => {
                if negative {
                    7
                } else {
                    9
                }
            }
        }
    }

    /// Whether it reads as one word, as a decimal does with its sign.
    pub fn is_atomic(self, number: f64) -> bool {
        matches!(self, Self::Decimal | Self::Hexadecimal) || self.strength(number) == 9
    }

    /// Whether it ends in a name or a bracket, which a `(` behind it calls.
    pub fn may_be_called(self, number: f64) -> bool {
        match self {
            Self::Decimal => number.is_nan(),
            Self::Hexadecimal | Self::Fraction(..) | Self::PiOver(_) => false,
            Self::Pi | Self::Huge | Self::Turns(_) | Self::PerPi | Self::Degrees(_) => true,
        }
    }
}

/// Each is computed as Luau folds it and has to give the number bit for bit.
/// A number of seventeen digits that does so by chance is not found.
fn angle(number: f64, operand: bool) -> Spelled {
    if number.is_infinite() {
        return Spelled::Huge;
    }
    if number.abs() == PI {
        return Spelled::Pi;
    }
    let turns = (number / PI).round();
    if (2.0..=100.0).contains(&turns.abs()) && turns * PI == number {
        return Spelled::Turns(turns);
    }
    if operand && number == PI / 2.0 {
        return Spelled::PiOver(2.0);
    }
    if operand && number == PI / 180.0 {
        return Spelled::PiOver(180.0);
    }
    if number == 180.0 / PI {
        return Spelled::PerPi;
    }
    let degrees = (number * (180.0 / PI) * 2.0).round() / 2.0;
    if (0.5..=720.0).contains(&degrees.abs()) && degrees * (PI / 180.0) == number {
        return Spelled::Degrees(degrees);
    }
    Spelled::Decimal
}

// ---- fractions

const MAX_DENOMINATOR: u64 = 1000;
/// Where the numerator is one: `1 / 4500`. No other number is among so few by chance.
const MAX_PARTS: f64 = 1e6;
const MAX_NUMERATOR: u64 = 1 << 31;
/// A decimal of fewer digits reads as well as any fraction.
const MIN_DIGITS: usize = 10;

/// Whether a number surely has fewer digits. No part of a turn does.
fn is_short(number: f64) -> bool {
    millionths(number).is_some_and(|millionths| millionths < 1_000_000_000)
}

/// What sources divide by for a reason of their own, the likelier first:
/// frames and seconds, color channels, degrees, screen sizes.
const PREFERRED: [u64; 5] = [60, 255, 360, 1080, 1920];

struct Fraction {
    bits: u64,
    /// In lowest terms.
    p: u64,
    q: u64,
    /// The length of the decimal.
    decimal: usize,
    /// As it is written.
    written: (u64, u64),
}

impl Fraction {
    /// Over `d`, if that is another spelling of it and still a short one. One
    /// part of something (`1 / 30`) is always written so.
    fn over(&self, d: u64) -> Option<(u64, u64)> {
        let factor = d / self.q;
        let p = self.p * factor;
        (self.p > 1
            && d % self.q == 0
            && factor >= 2
            && p < MAX_NUMERATOR
            && written_length(p, d) < self.decimal
            && (p as f64 / d as f64).to_bits() == self.bits)
            .then_some((p, d))
    }
}

/// The fractions among the numbers of a program, each over the denominator
/// its source most likely had. `38 / 51` is nobody's: it was `190 / 255`.
fn fractions(numbers: &[f64]) -> FxHashMap<u64, (u64, u64)> {
    let mut found: Vec<Fraction> = numbers.iter().filter_map(|number| lowest(number.abs())).collect();
    if found.is_empty() {
        return FxHashMap::default();
    }
    found.sort_unstable_by_key(|fraction| fraction.bits);
    found.dedup_by_key(|fraction| fraction.bits);
    let odd = |q: u64| q > 60 || !five_smooth(q);
    // An odd one takes a preferred multiple if a prime of its denominator says
    // so, or if another odd one of the program divides it too.
    let support = PREFERRED.map(|d| found.iter().filter(|one| one.p > 1 && odd(one.q) && d % one.q == 0).count());
    for one in found.iter_mut().filter(|one| odd(one.q)) {
        let sure = !five_smooth(one.q);
        let best = (0..PREFERRED.len())
            .filter(|&at| sure || support[at] >= 2)
            .filter_map(|at| Some((support[at], std::cmp::Reverse(at), one.over(PREFERRED[at])?)))
            .max_by_key(|&(support, order, _)| (support, order));
        if let Some((.., written)) = best {
            one.written = written;
        }
    }
    // One alone with its denominator follows two others.
    let mut used = FxHashMap::<u64, usize>::default();
    for one in &found {
        *used.entry(one.written.1).or_default() += 1;
    }
    let mut shared: Vec<(u64, usize)> =
        used.iter().map(|(&d, &n)| (d, n)).filter(|&(d, n)| n >= 2 && (odd(d) || PREFERRED.contains(&d))).collect();
    shared.sort_unstable_by_key(|&(d, n)| (std::cmp::Reverse(n), d));
    for one in found.iter_mut().filter(|one| one.written.1 == one.q && used[&one.q] == 1) {
        if let Some(written) = shared.iter().find_map(|&(d, _)| one.over(d)) {
            one.written = written;
        }
    }
    found.into_iter().map(|one| (one.bits, one.written)).collect()
}

fn lowest(number: f64) -> Option<Fraction> {
    let range = 1.0 / MAX_PARTS..MAX_NUMERATOR as f64;
    if !range.contains(&number) || is_whole(number) || is_short(number) {
        return None;
    }
    let parts = (1.0 / number).round();
    let (p, q) = if 1.0 / parts == number { (1, parts as u64) } else { convergent(number)? };
    let mut buffer = ryu::Buffer::new();
    let decimal = buffer.format_finite(number);
    let digits =
        decimal.bytes().take_while(|&byte| byte != b'e').filter(u8::is_ascii_digit).skip_while(|&digit| digit == b'0');
    if digits.count() < MIN_DIGITS {
        return None;
    }
    (written_length(p, q) < decimal.len()).then_some(Fraction {
        bits: number.to_bits(),
        p,
        q,
        decimal: decimal.len(),
        written: (p, q),
    })
}

/// The fraction of small numbers that divides to `number`. By Legendre's theorem
/// it is a convergent of the continued fraction, and so close that the next one
/// has a larger denominator than is looked for: only the last one can be it.
fn convergent(number: f64) -> Option<(u64, u64)> {
    if number < 1.0 / MAX_DENOMINATOR as f64 {
        return None;
    }
    // number = mantissa / 2^shift, with 22 <= shift <= 62.
    let bits = number.to_bits();
    let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
    let shift = 1075 - (bits >> 52) as u32;
    let (mut a, mut b) = (mantissa, 1u64 << shift);
    let (mut p, mut q) = ((0, 1), (1, 0));
    while b != 0 {
        let whole = a / b;
        (a, b) = (b, a % b);
        let next = whole.saturating_mul(q.1).saturating_add(q.0);
        if next > MAX_DENOMINATOR {
            break;
        }
        q = (q.1, next);
        // About `number` times a small one.
        p = (p.1, whole * p.1 + p.0);
    }
    (p.1 < MAX_NUMERATOR && (p.1 as f64 / q.1 as f64).to_bits() == bits).then_some((p.1, q.1))
}

fn written_length(p: u64, q: u64) -> usize {
    let digits = |number: u64| number.checked_ilog10().map_or(1, |log| log as usize + 1);
    digits(p) + " / ".len() + digits(q)
}

/// Whether no prime above five divides it, as with the denominators people
/// write.
fn five_smooth(mut n: u64) -> bool {
    for factor in [2, 3, 5] {
        while n % factor == 0 {
            n /= factor;
        }
    }
    n == 1
}
