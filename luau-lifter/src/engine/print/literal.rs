//! Names and literals.

use super::spelling::{Constructor, Spelled};
use super::*;
use crate::engine::program::{EACH, all_bytes, is_name};

/// Shorter strings are not worth breaking.
const LONG_BINARY: usize = 256;

/// The vectors that `Vector3` has names for. The compiler of a game folds a name
/// as it does the constructor, so the bytecode says nothing of which it was.
const NAMED: [([f64; 3], &str); 5] = [
    ([0.0, 0.0, 0.0], "Vector3.zero"),
    ([1.0, 1.0, 1.0], "Vector3.one"),
    ([1.0, 0.0, 0.0], "Vector3.xAxis"),
    ([0.0, 1.0, 0.0], "Vector3.yAxis"),
    ([0.0, 0.0, 1.0], "Vector3.zAxis"),
];

/// Adds a word that lies in `around`. Most are short: so many bytes are copied
/// always, and what stands behind the word falls off again. A copy that asks
/// for the size takes three times as long, as no two in a row are alike.
fn write(out: &mut Vec<u8>, word: &[u8], around: &[u8]) {
    const SHORT: usize = 32;
    let at = (word.as_ptr() as usize).wrapping_sub(around.as_ptr() as usize);
    if word.len() <= SHORT
        && let Some(&wide) = around.get(at..).and_then(|rest| rest.first_chunk::<SHORT>())
    {
        let end = out.len() + word.len();
        // From a copy: of a part of `around` LLVM forgets how long it is.
        out.extend_from_slice(&wide);
        out.truncate(end);
    } else {
        out.extend_from_slice(word);
    }
}

impl<'a, const SEEN: bool> Printer<'a, SEEN> {
    pub(super) fn text_of(&self, text: Text) -> &'a [u8] {
        self.tree.text(self.strings, text)
    }

    /// A name, as it is.
    pub(super) fn plain(&mut self, text: Text) {
        let around = if text.index() < self.strings.len() { self.bytes } else { self.tree.texts.bytes() };
        let word = self.text_of(text);
        write(&mut self.out, word, around);
    }

    pub(super) fn local(&mut self, local: Local, role: Role) {
        let start = self.out.len();
        self.plain(self.names.of[local.index()]);
        self.seen(What::Variable { local, role }, start);
    }

    pub(super) fn is_legal(&self, name: Text) -> bool {
        let Some(known) = self.legal.get(name.index()) else { return is_name(self.text_of(name)) };
        known.get().unwrap_or_else(|| {
            let legal = is_name(self.text_of(name));
            known.set(Some(legal));
            legal
        })
    }

    pub(super) fn global(&mut self, name: Text) -> Print {
        if self.is_legal(name) {
            self.plain(name);
            return Ok(());
        }
        self.put("getfenv(1)[");
        let text = self.text_of(name);
        self.quoted(text, std::str::from_utf8(text).is_ok())?;
        self.byte(b']');
        Ok(())
    }

    /// `["key"]`. A long string is spaced off the bracket, which would open
    /// another one.
    pub(super) fn bracketed_name(&mut self, name: Text) -> Print {
        let text = self.text_of(name);
        let long = long_brackets(text).is_some();
        self.put(if long { "[ " } else { "[" });
        self.string(text)?;
        self.put(if long { " ]" } else { "]" });
        Ok(())
    }

    /// Whether a key starts with a long string.
    pub(super) fn starts_long(&self, mut key: Id) -> bool {
        loop {
            match self.tree.expr(key) {
                Expr::String(text) => return long_brackets(self.text_of(text)).is_some(),
                Expr::Binary { left, .. } => key = left,
                Expr::And(list) | Expr::Or(list) => key = self.tree.list(list)[0],
                _ => return false,
            }
        }
    }

    // ---- strings

    pub(super) fn string(&mut self, text: &[u8]) -> Print {
        let plain = is_plain(text);
        // Most others are of another language, and stand as they are as well.
        if plain || goes_on(text) && (self.trusts || std::str::from_utf8(text).is_ok()) {
            self.has_room(text)?;
            self.byte(b'"');
            write(&mut self.out, text, self.bytes);
            self.byte(b'"');
            if !plain {
                self.widen(text.iter().filter(|&&byte| continues(byte)).count());
            }
            return Ok(());
        }
        if let Some(equals) = long_brackets(text) {
            let equals = &"================"[..equals];
            self.put("[");
            self.put(equals);
            self.put("[");
            // The first line break is not part of the string. No comment can
            // stand before it.
            self.line_ends()?;
            self.byte(b'\n');
            self.out.extend_from_slice(text);
            let last = text.iter().rposition(|&byte| byte == b'\n').map_or(0, |at| at + 1);
            self.at.line = self.out.len() - (text.len() - last);
            self.at.wide = text[last..].iter().filter(|&&byte| continues(byte)).count();
            self.put("]");
            self.put(equals);
            self.put("]");
            return Ok(());
        }
        let valid = std::str::from_utf8(text).is_ok();
        if text.len() >= LONG_BINARY && (!valid || text.contains(&0)) {
            if !self.trying() {
                self.wrapped(text);
                return Ok(());
            }
            self.steady = false;
        }
        self.quoted(text, valid)
    }

    /// Not where a try is over with a part of it: no character takes more than
    /// four bytes.
    fn has_room(&self, text: &[u8]) -> Print {
        if self.trying() && self.out.len() + text.len() / 4 > self.limit { Err(Stop::Over) } else { Ok(()) }
    }

    /// Between quotes, on one line. `valid`: it is UTF-8, so its characters are
    /// shown.
    fn quoted(&mut self, text: &[u8], valid: bool) -> Print {
        self.has_room(text)?;
        // `'<a href="'` needs no backslash.
        let quote = if text.contains(&b'"') && !text.contains(&b'\'') { b'\'' } else { b'"' };
        self.byte(quote);
        // A character of several bytes takes one column.
        let mut wide = if valid { text.iter().filter(|&&byte| continues(byte)).count() } else { 0 };
        let mut done = 0;
        let mut at = 0;
        let stops = |&byte: &u8| stops(byte) && (byte != b'"' || byte == quote) || !valid && byte >= 0x80;
        while let Some(shown) = text[at..].iter().position(stops) {
            at += shown;
            let mut end = at + 1;
            if valid && text[at] >= 0x80 {
                if !hides(&text[at..]) {
                    at = end;
                    continue;
                }
                end = at + if text[at] < 0xE0 { 2 } else { 3 };
                wide -= end - at - 1;
            }
            self.out.extend_from_slice(&text[done..at]);
            for at in at..end {
                escape(&mut self.out, text[at], text.get(at + 1).copied());
            }
            (at, done) = (end, end);
        }
        self.out.extend_from_slice(&text[done..]);
        self.byte(quote);
        self.widen(wide);
        Ok(())
    }

    /// So many bytes of the text take no column.
    fn widen(&mut self, bytes: usize) {
        self.at.wide += bytes;
        if self.trying() {
            self.limit += bytes;
        }
    }

    /// Binary data over several lines: `\z` skips the space that follows it.
    fn wrapped(&mut self, text: &[u8]) {
        let indented = 4 * (self.at.level + 1);
        // However deep it stands, or every byte would get a line and its tabs.
        let width = WIDTH.max(indented + GROUP);
        let mut column = self.column() + 1;
        self.byte(b'"');
        for (at, &byte) in text.iter().enumerate() {
            let start = self.out.len();
            match byte {
                b' '..=b'~' if byte != b'"' && byte != b'\\' => self.byte(byte),
                _ => escape(&mut self.out, byte, text.get(at + 1).copied()),
            }
            let length = self.out.len() - start;
            column += length;
            if column + 2 > width {
                self.out.truncate(start);
                self.put("\\z");
                self.newline();
                self.out.resize(self.out.len() + self.at.level + 1, b'\t');
                // It would skip a space of the string as well.
                match byte {
                    b' ' => self.put("\\032"),
                    b'!'..=b'~' if byte != b'"' && byte != b'\\' => self.byte(byte),
                    _ => escape(&mut self.out, byte, text.get(at + 1).copied()),
                }
                column = indented + if byte == b' ' { 4 } else { length };
            }
        }
        self.byte(b'"');
    }

    // ---- numbers

    pub(super) fn number(&mut self, number: f64, place: Place) {
        if place != Place::Mask && is_whole(number) {
            let amount = match self.at.amounts {
                Amounts::Each => is_round(number),
                Amounts::All => number.abs() >= 1e4,
                Amounts::None => false,
            };
            // What stands behind `assetId = ` is none either.
            let amount = amount
                && place != Place::Key
                && ![b"Id = ", b"ID = "].iter().any(|name| self.out.ends_with(*name));
            return if amount { thousands(&mut self.out, number) } else { decimal(&mut self.out, number) };
        }
        let sign = if number.is_sign_negative() { "-" } else { "" };
        match self.spelling.of(number, place) {
            Spelled::Decimal => decimal(&mut self.out, number),
            Spelled::Hexadecimal => self.put(&format!("0x{:X}", number as u64)),
            Spelled::Fraction(p, q) => {
                self.number(p, Place::Alone);
                self.put(" / ");
                self.number(q, Place::Alone);
            }
            Spelled::Pi => self.put(if sign.is_empty() { "math.pi" } else { "-math.pi" }),
            Spelled::Huge => self.put(if sign.is_empty() { "math.huge" } else { "-math.huge" }),
            Spelled::Turns(turns) => {
                decimal(&mut self.out, turns);
                self.put(" * math.pi");
            }
            Spelled::PiOver(parts) => {
                self.put("math.pi / ");
                decimal(&mut self.out, parts);
            }
            Spelled::PerPi => self.put("180 / math.pi"),
            Spelled::Degrees(degrees) => {
                self.put("math.rad(");
                decimal(&mut self.out, degrees);
                self.put(")");
            }
        }
    }

    pub(super) fn integer(&mut self, number: i64) {
        // The magnitude of the least one is no decimal token.
        if number == i64::MIN {
            return self.put("0x8000000000000000i");
        }
        self.put(itoa::Buffer::new().format(number));
        self.byte(b'i');
    }

    pub(super) fn vector(&mut self, vector: u32) {
        let mut parts = self.tree.vectors[vector as usize];
        let count = if parts[3] == 0.0 { 3 } else { 4 };
        if self.is_negated(vector) {
            self.byte(b'-');
            parts = parts.map(|part| -part);
        }
        let vector3 = self.spelling.vector == Constructor::Vector3 && count == 3;
        // Bit for bit: `-0` is no `0`.
        let same = |named: &[f64; 3]| named.iter().zip(&parts).all(|(named, part)| named.to_bits() == part.to_bits());
        if let Some((_, name)) = NAMED.iter().find(|(named, _)| vector3 && same(named)) {
            return self.put(name);
        }
        self.put(if vector3 { "Vector3.new(" } else { "vector.create(" });
        for (at, &part) in parts[..count].iter().enumerate() {
            if at != 0 {
                self.put(", ");
            }
            if part.is_infinite() || is_whole(part) {
                self.number(part, Place::Alone);
            } else {
                decimal(&mut self.out, part);
            }
        }
        self.byte(b')');
    }

    /// `(-0, -10, -0)` was `-Vector3.new(0, 10, 0)`: the compiler folds the
    /// sign into every part.
    pub(super) fn is_negated(&self, vector: u32) -> bool {
        let parts = &self.tree.vectors[vector as usize];
        self.spelling.vector == Constructor::Vector3
            && parts[3] == 0.0
            && parts[..3].iter().all(|part| part.is_sign_negative() && !part.is_nan())
            && parts[..3].contains(&0.0)
    }
}

/// Whether a whole number is an amount of thousands. With other digits at its end
/// it is most often an id, and between these two of ten digits a time, unless it
/// is of millions.
fn is_round(number: f64) -> bool {
    let (size, whole) = (number.abs(), number.abs() as u64);
    (1e5..1e15).contains(&size) && whole % if (1.3e9..=2.2e9).contains(&size) { 1_000_000 } else { 1000 } == 0
}

/// Which numbers have their thousands grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Amounts {
    /// Those that are round by themselves.
    #[default]
    Each,
    All,
    None,
}

impl Amounts {
    /// Of a list of numbers: all if one is round, or none if one as large is not.
    pub fn of(numbers: impl Iterator<Item = f64> + Clone) -> Self {
        match () {
            _ if numbers.clone().any(|number| number.abs() >= 1e5 && !is_round(number)) => Self::None,
            _ if numbers.clone().any(is_round) => Self::All,
            _ => Self::Each,
        }
    }
}

/// `2_500_000`.
fn thousands(out: &mut Vec<u8>, number: f64) {
    if number < 0.0 {
        out.push(b'-');
    }
    let mut buffer = itoa::Buffer::new();
    let digits = buffer.format(number.abs() as u64).as_bytes();
    let (first, others) = digits.split_at((digits.len() - 1) % 3 + 1);
    out.extend_from_slice(first);
    for three in others.chunks(3) {
        out.push(b'_');
        out.extend_from_slice(three);
    }
}

/// The shortest decimal that reads back, whatever a program calls its `math`.
fn decimal(out: &mut Vec<u8>, number: f64) {
    if is_whole(number) && number.abs() < 1e15 {
        if number.is_sign_negative() {
            out.push(b'-');
        }
        return whole(out, number.abs() as u64);
    }
    // The only decimal as short that reads as the number.
    if let Some(millionths) = millionths(number).filter(|&millionths| millionths >= 1000) {
        if number < 0.0 {
            out.push(b'-');
        }
        whole(out, millionths / 1_000_000);
        let mut digits = *b".000000";
        let mut rest = millionths % 1_000_000;
        for digit in digits[1..].iter_mut().rev() {
            *digit += (rest % 10) as u8;
            rest /= 10;
        }
        let shown = digits.iter().rposition(|&digit| digit != b'0').expect("the point is no digit");
        let end = out.len() + shown + 1;
        out.extend_from_slice(&digits);
        return out.truncate(end);
    }
    let mut buffer = ryu::Buffer::new();
    let text = if number.is_nan() {
        // `0 / 0` folds to the NaN whose sign is set. No arithmetic makes
        // another payload.
        if number.is_sign_negative() { "(0 / 0)" } else { "-(0 / 0)" }
    } else if number.is_infinite() {
        if number > 0.0 { "1e999" } else { "-1e999" }
    } else {
        let text = buffer.format_finite(number);
        text.strip_suffix(".0").unwrap_or(text)
    };
    out.extend_from_slice(text.as_bytes());
}

/// How many millionths the magnitude of a number is, if that is all there is of
/// it: most have few digits. A division gives the number next to the decimal,
/// as reading that does.
pub(super) fn millionths(number: f64) -> Option<u64> {
    let millionths = (number.abs() * 1e6 + 0.5) as u64;
    (millionths < 1_000_000_000_000 && millionths as f64 / 1e6 == number.abs()).then_some(millionths)
}

/// The digits of a number. Most are small: four digits are made always, and
/// the zeros in front moved out.
fn whole(out: &mut Vec<u8>, number: u64) {
    if number >= 10_000 {
        return out.extend_from_slice(itoa::Buffer::new().format(number).as_bytes());
    }
    let number = number as u32;
    let digits = [number / 1000, number / 100 % 10, number / 10 % 10, number % 10].map(|digit| b'0' + digit as u8);
    let zeros = u32::from(number < 10) + u32::from(number < 100) + u32::from(number < 1000);
    let end = out.len() + 4 - zeros as usize;
    out.extend_from_slice(&(u32::from_le_bytes(digits) >> (8 * zeros)).to_le_bytes());
    out.truncate(end);
}

fn escape(out: &mut Vec<u8>, byte: u8, next: Option<u8>) {
    out.extend_from_slice(match byte {
        b'\n' => b"\\n",
        b'\r' => b"\\r",
        b'\t' => b"\\t",
        0x0C => b"\\f",
        b'"' => b"\\\"",
        b'\\' => b"\\\\",
        _ => {
            out.push(b'\\');
            let mut buffer = itoa::Buffer::new();
            let digits = buffer.format(byte);
            // A digit behind it would become part of the number.
            if next.is_some_and(|next| next.is_ascii_digit()) {
                out.extend_from_slice(&b"00"[..3 - digits.len()]);
            }
            return out.extend_from_slice(digits.as_bytes());
        }
    });
}

/// Whether the character that UTF-8 text begins with is not seen where it stands.
/// The invisible ones can make two strings look alike, and those that turn the
/// direction of the text show the code behind them in another order than it runs.
pub(super) fn hides(text: &[u8]) -> bool {
    match *text {
        [..=0x1F | 0x7F, ..] | [0xC2, ..=0x9F, ..] => true,
        [0xE2, 0x80, 0x8B | 0x8E | 0x8F | 0xA8..=0xAE, ..] | [0xE2, 0x81, 0xA6..=0xA9, ..] | [0xEF, 0xBB, 0xBF, ..] => true,
        _ => false,
    }
}

/// Whether a byte of UTF-8 text may not stand for itself between quotes. Of
/// those that characters begin with only three may begin one that [`hides`].
fn stops(byte: u8) -> bool {
    (byte < b' ')
        | (byte == b'"')
        | (byte == b'\\')
        | (byte == 0x7F)
        | (byte == 0xC2)
        | (byte == 0xE2)
        | (byte == 0xEF)
}

/// Whether no byte of a text [`stops`].
fn goes_on(text: &[u8]) -> bool {
    all_bytes(text, |eight| {
        let is = |byte: u8| {
            let other = eight ^ EACH * u64::from(byte);
            other.wrapping_sub(EACH) & !other
        };
        let control = eight.wrapping_sub(EACH * b' ' as u64) & !eight;
        control | is(b'"') | is(b'\\') | is(0x7F) | is(0xC2) | is(0xE2) | is(0xEF)
    })
}

/// Whether every byte stands for itself between quotes, as in most strings.
fn is_plain(text: &[u8]) -> bool {
    // The high bit of some byte is set iff one is not plain: of ASCII, a byte
    // under a space or equal to what is taken away borrows from it.
    all_bytes(text, |eight| {
        let quote = eight ^ EACH * b'"' as u64;
        let backslash = eight ^ EACH * b'\\' as u64;
        eight | eight.wrapping_sub(EACH * b' ' as u64) | eight.wrapping_add(EACH) | quote.wrapping_sub(EACH) | backslash.wrapping_sub(EACH)
    })
}

/// No digit stands behind the point, as far as 64 bits go: a larger number
/// has none either, and prints the same by the longer way.
pub(super) fn is_whole(number: f64) -> bool {
    number as i64 as f64 == number
}

/// How many `=` the long brackets take a text can stand in as it is: prose of
/// three lines or more. A pattern or a format reads best quoted.
fn long_brackets(text: &[u8]) -> Option<usize> {
    if !text.contains(&b'\n') || matches!(text[0], b'\n' | b'^') || text.ends_with(b"\n") {
        return None;
    }
    let (mut lines, mut long) = (0, 0);
    for line in text.split(|&byte| byte == b'\n') {
        lines += 1;
        long += usize::from(line.iter().filter(|&&byte| !continues(byte)).nth(7).is_some());
    }
    let prose = lines >= 3
        && long >= 2
        && !text.windows(2).any(|pair| pair[0] == b'%' && pair[1].is_ascii_alphabetic())
        && !text.windows(4).any(|part| part == b"(.-)")
        && std::str::from_utf8(text).is_ok()
        && !(0..text.len()).any(|at| stops(text[at]) && !matches!(text[at], b'\n' | b'\t') && hides(&text[at..]));
    if !prose {
        return None;
    }
    // `]==` in the text, and at its end before the bracket that closes it.
    let mut taken = 0u32;
    let mut at = 0;
    while at < text.len() {
        at += 1;
        if text[at - 1] == b']' {
            let equals = text[at..].iter().take_while(|&&byte| byte == b'=').count();
            at += equals;
            if equals <= 16 && text.get(at).is_none_or(|&byte| byte == b']') {
                taken |= 1 << equals;
            }
        }
    }
    let equals = taken.trailing_ones() as usize;
    (equals <= 16).then_some(equals)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which characters are not shown, and that each begins with a byte that is
    /// looked at.
    #[test]
    fn hidden_characters_are_looked_at() {
        for c in '\0'..=char::MAX {
            let hidden = c.is_control()
                || matches!(c, '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}')
                || matches!(c, '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            let mut bytes = [0; 4];
            let text = c.encode_utf8(&mut bytes).as_bytes();
            assert_eq!(hides(text), hidden, "{c:?}");
            assert!(!hidden || stops(text[0]) && text.len() <= 3, "{c:?}");
        }
    }

    /// A byte that has to be escaped is found wherever it stands in a string.
    #[test]
    fn plain_strings_have_nothing_to_escape() {
        for length in 0..40 {
            assert!(is_plain(&vec![b'~'; length]));
            for (at, odd) in (0..length).flat_map(|at| [b'\x1f', b'"', b'\\', 0x7F, 0x80, 0xFF].map(|odd| (at, odd))) {
                let mut text = vec![b' '; length];
                text[at] = odd;
                assert!(!is_plain(&text), "{odd} at {at} of {length}");
            }
        }
        for (byte, length) in (0..=u8::MAX).flat_map(|byte| [1, 3, 5, 8, 20].map(|length| (byte, length))) {
            for at in 0..length {
                let mut text = vec![0xD0; length];
                text[at] = byte;
                assert_eq!(goes_on(&text), !stops(byte), "{byte} at {at} of {length}");
            }
        }
    }
}
