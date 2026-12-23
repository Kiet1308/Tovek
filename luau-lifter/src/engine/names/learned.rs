//! The names open source scripts give to variables used a certain way, for
//! those no rule names. A line of `learned_names.tsv` is a use (`p fn lerp 1`:
//! the second parameter of a function `lerp`), the name most repositories give
//! such a variable, and how many percent of them. Only names five or more
//! repositories agree on are listed; still each is a guess.

use super::{
    Named, Namer, Reason, Word,
    methods::Receiver,
    own::{self, Is, Values},
    uses::{DECLARED, Home, Kind, Place, RESULT},
    words,
};
use crate::engine::tree::{Binary, Expr, FnId, Id, Local, NONE};

pub(super) const TABLE: &[u8] = include_bytes!("learned_names.tsv");

#[derive(Clone, Copy)]
struct Line {
    usage: u64,
    /// The name is `TABLE[name..name + length]`.
    name: u32,
    length: u8,
    percent: u8,
}

const LINES: usize = {
    let (mut at, mut lines) = (0, 0);
    while at < TABLE.len() {
        lines += (TABLE[at] == b'\n') as usize;
        at += 1;
    }
    lines
};

const SLOTS: usize = 4096;

/// The lines, and one above the index of each by the hash of its use, with
/// more of the hash above it: most uses are in no line, and those are not
/// looked at for them.
static INDEX: ([Line; LINES], [u32; SLOTS]) = index();

#[allow(long_running_const_eval)]
const fn index() -> ([Line; LINES], [u32; SLOTS]) {
    let mut lines = [Line { usage: 0, name: 0, length: 0, percent: 0 }; LINES];
    let mut slots = [0; SLOTS];
    let (mut at, mut line) = (0, 0);
    while line < LINES {
        let mut usage = SEED;
        while TABLE[at] != b'\t' {
            usage = step(usage, TABLE[at]);
            at += 1;
        }
        at += 1;
        let name = at;
        while TABLE[at] != b'\t' {
            at += 1;
        }
        let length = at - name;
        at += 1;
        let mut percent = 0;
        while TABLE[at] != b'\n' {
            if TABLE[at] != b'\r' {
                percent = percent * 10 + (TABLE[at] - b'0');
            }
            at += 1;
        }
        at += 1;
        lines[line] = Line { usage, name: name as u32, length: length as u8, percent };
        let mut slot = usage as usize % SLOTS;
        while slots[slot] != 0 {
            slot = (slot + 1) % SLOTS;
        }
        line += 1;
        slots[slot] = line as u32 | tag(usage);
    }
    (lines, slots)
}

const fn tag(usage: u64) -> u32 {
    (usage >> 32) as u32 & 0xffff_0000
}

const SEED: u64 = 0xcbf2_9ce4_8422_2325;

const fn step(hash: u64, byte: u8) -> u64 {
    (hash ^ byte as u64).wrapping_mul(0x100_0000_01b3)
}

pub(super) fn found(Usage(usage): Usage) -> Option<(&'static str, u8)> {
    let (lines, slots) = &INDEX;
    let mut slot = usage as usize % SLOTS;
    while slots[slot] != 0 {
        let line = &lines[(slots[slot] & 0xffff) as usize - 1];
        if slots[slot] & 0xffff_0000 == tag(usage) && line.usage == usage {
            let name = &TABLE[line.name as usize..][..usize::from(line.length)];
            return Some((std::str::from_utf8(name).expect("a table of names"), line.percent));
        }
        slot = (slot + 1) % SLOTS;
    }
    None
}

/// A use as the table spells it, hashed as it is written.
#[derive(Clone, Copy)]
pub(super) struct Usage(u64);

impl Usage {
    #[cfg(test)]
    pub fn of(usage: &str) -> Self {
        Self(SEED).text(usage)
    }

    fn text(self, text: &str) -> Self {
        Self(text.bytes().fold(self.0, step))
    }

    fn lower(self, text: &str) -> Self {
        Self(text.bytes().fold(self.0, |hash, byte| step(hash, byte.to_ascii_lowercase())))
    }

    fn number(self, number: usize) -> Self {
        let shifted = if number > 9 { self.number(number / 10) } else { self };
        Self(step(shifted.0, b'0' + (number % 10) as u8))
    }

    fn next(self) -> Self {
        Self(step(self.0, b' '))
    }
}

/// Names that claim little: wrong, they still mislead nobody.
fn neutral(name: &str) -> bool {
    matches!(
        name,
        "count"
            | "data"
            | "dt"
            | "err"
            | "i"
            | "id"
            | "index"
            | "item"
            | "key"
            | "kind"
            | "len"
            | "length"
            | "n"
            | "name"
            | "result"
            | "size"
            | "state"
            | "success"
            | "text"
            | "value"
            | "x"
            | "y"
            | "z"
            | "path"
    )
}

fn numeric(name: &str) -> bool {
    matches!(
        name,
        "alpha"
            | "amount"
            | "angle"
            | "count"
            | "currentTime"
            | "delta"
            | "depth"
            | "dt"
            | "duration"
            | "from"
            | "hi"
            | "high"
            | "i"
            | "id"
            | "index"
            | "len"
            | "length"
            | "level"
            | "lo"
            | "low"
            | "max"
            | "min"
            | "ms"
            | "number"
            | "offset"
            | "position"
            | "radius"
            | "p1"
            | "p2"
            | "px"
            | "s1"
            | "s2"
            | "scale"
            | "seconds"
            | "seed"
            | "sign"
            | "size"
            | "speed"
            | "start"
            | "sx"
            | "targetSpeed"
            | "timeout"
            | "to"
            | "transitionTime"
            | "value"
            | "velocity"
            | "weight"
            | "width"
            | "x"
            | "y"
    )
}

/// What different fields and methods of a variable must reach together. Many
/// kinds of things have a `Position`: that alone never says `input`.
const AGREED: u16 = 40;

fn textual(name: &str) -> bool {
    matches!(
        name,
        "alias"
            | "className"
            | "code"
            | "contents"
            | "content"
            | "key"
            | "kind"
            | "message"
            | "name"
            | "path"
            | "pattern"
            | "separator"
            | "str"
            | "tag"
            | "text"
            | "typeName"
            | "url"
            | "word"
    )
}

/// Names of what is compared with no text.
fn is_thing(name: &str) -> bool {
    matches!(
        name,
        "button"
            | "callback"
            | "character"
            | "child"
            | "config"
            | "data"
            | "fn"
            | "frame"
            | "humanoid"
            | "instance"
            | "items"
            | "list"
            | "model"
            | "object"
            | "options"
            | "parent"
            | "part"
            | "player"
            | "props"
            | "self"
            | "sound"
            | "tool"
            | "track"
    )
}

/// What the uses of a variable prove it to be, whatever its name.
#[derive(Clone, Copy, PartialEq)]
enum Known {
    Nothing,
    Number,
    /// Compared with one.
    Text,
    /// It has fields, or is an Instance. `named`: with a word for what kind of
    /// thing already.
    Thing {
        named: bool,
    },
}

/// The best name so far, and what the fields and methods say.
struct Poll {
    start: Usage,
    kind: Known,
    best: Option<(u8, &'static str)>,
    shapes: Vec<(u64, &'static str, u8)>,
}

impl Poll {
    fn kind(&self, kind: &str) -> Usage {
        self.start.text(kind).next()
    }

    fn hear(&mut self, usage: Usage) {
        if let Some((name, percent)) = found(usage) {
            self.count(name, percent);
        }
    }

    fn count(&mut self, name: &'static str, percent: u8) {
        let numeric = numeric(name);
        let fits = match self.kind {
            Known::Nothing => true,
            Known::Number => numeric,
            Known::Text => (!numeric || neutral(name)) && !is_thing(name),
            Known::Thing { named } => (!numeric || name == "value" && !named) && !textual(name),
        };
        if !fits {
            return;
        }
        // Of equals the first in the alphabet.
        if self.best.is_none_or(|(most, best)| percent > most || percent == most && name < best) {
            self.best = Some((percent, name));
        }
    }

    /// A field read or written, or a method called.
    fn shape(&mut self, kind: &str, name: &str) {
        let usage = self.kind(kind).text(name).next();
        if let Some((name, percent)) = found(usage) {
            if neutral(name) {
                self.count(name, percent);
            } else if !self.shapes.iter().any(|&(seen, ..)| seen == usage.0) {
                self.shapes.push((usage.0, name, percent));
                let together: u16 =
                    self.shapes.iter().filter(|shape| shape.1 == name).map(|shape| u16::from(shape.2)).sum();
                if together >= AGREED {
                    self.count(name, together.min(100) as u8);
                }
            }
        }
    }
}

/// Names what has no name yet, or one that only tells its kind.
pub(super) fn fill(namer: &mut Namer<'_>) {
    for at in 0..namer.census.order.len() {
        let local = namer.census.order[at];
        let named = namer.named[local.index()];
        let name = namer.pool.str(named.name);
        let weak = named.rank != 0 && named.rank < own::MEANINGFUL && super::weak(name);
        // The word for an operation, or for any number, is no better than none.
        let free = named.rank == 0 || !named.noun && (weak || named.rank < own::TYPE);
        if !free && !weak || namer.unread(local) {
            continue;
        }
        let what = match namer.census.bindings[local.index()].home {
            Home::Nowhere => continue,
            Home::Parameter(_) => b'p',
            Home::Local { .. } => b'l',
            Home::Counter(_) | Home::Each(..) => b'i',
        };
        let what = if free { what } else { what.to_ascii_uppercase() };
        let mut poll = Poll {
            start: Usage(SEED).text(std::str::from_utf8(&[what]).expect("a letter")).next(),
            kind: if name == "instance" || namer.census.uses(local).iter().any(|used| used.kind == Kind::Field) {
                Known::Thing { named: !free }
            } else if namer.census.uses(local).iter().any(|&used| namer.reckons(used)) {
                Known::Number
            } else if namer.census.uses(local).iter().any(|&used| used.kind == Kind::Operand && namer.meets_a_text(used)) {
                Known::Text
            } else {
                Known::Nothing
            },
            best: None,
            shapes: Vec::new(),
        };
        namer.poll(local, &mut poll);
        if let Some((_, name)) = poll.best
            && name != namer.pool.str(named.name)
        {
            let name: Word = namer.pool.word(name);
            namer.named[local.index()] = Named { name, rank: super::SETTLED, noun: true, why: Reason::Habit };
        }
    }
}

impl<'t> Namer<'t> {
    /// The last name of a path, and whether that is called.
    fn leaf(&self, value: Id) -> Option<(&str, bool)> {
        match self.is(value) {
            Is::Variable => {
                let (name, rank) = self.name(self.local(value)?);
                (rank != 0 && name != "_" && !words::generated(name)).then_some((name, false))
            }
            Is::Global(name) | Is::Field { key: name, .. } => Some((name, false)),
            Is::Call { callee, .. } if !matches!(self.is(callee), Is::Call { .. }) => {
                self.leaf(callee).filter(|leaf| !leaf.1).map(|leaf| (leaf.0, true))
            }
            Is::Method { name, count, .. } => match (count, self.argument(value, 0).map(|first| self.is(first))) {
                (1, Some(Is::String(name))) => Some((name, false)),
                _ => Some((name, true)),
            },
            _ => None,
        }
    }

    fn written(&self, usage: Usage, value: Id) -> Option<Usage> {
        let (name, call) = self.leaf(value)?;
        let usage = usage.text(name);
        Some(if call { usage.text("()") } else { usage })
    }

    fn poll(&self, local: Local, poll: &mut Poll) {
        let binding = &self.census.bindings[local.index()];
        match binding.home {
            Home::Parameter(index) => self.poll_parameter(FnId(binding.function), usize::from(index), poll),
            Home::Each(statement, index) => {
                if let Some(over) = self.iterated(statement)
                    && let Some((name, called)) = self.leaf(over)
                    && let Some(last) = words::words(name).last()
                {
                    let usage = poll.kind("gfw").lower(last).text(if called { "()" } else { "" });
                    poll.hear(usage.next().number(index.into()));
                }
            }
            _ => {}
        }
        for &used in self.census.uses(local) {
            match (used.kind, self.done(used)) {
                (Kind::Field, Expr::Field { name, .. }) => poll.shape("r", self.text(name)),
                (Kind::FieldSet, Expr::Field { name, .. }) => poll.shape("w", self.text(name)),
                (Kind::Receiver, Expr::Method { name, .. }) => poll.shape("m", self.text(name)),
                (Kind::Stored, _) if !used.has(super::uses::THROUGH) => {
                    let entry = matches!(self.tree.expr(used.other), Expr::Table { .. });
                    poll.hear(poll.kind("st").text(self.text(used.text())).next().text(if entry { "t" } else { "" }));
                }
                (Kind::Argument, Expr::Call { callee, .. }) => {
                    if let Some(usage) = self.written(poll.kind("a"), callee) {
                        poll.hear(usage.next().number(used.slot.into()));
                    }
                    if let Is::Field { base, .. } = self.is(callee)
                        && let Some(usage) = self.written(poll.kind("ap"), base)
                        && let Some(usage) = self.written(usage.text("."), callee)
                    {
                        poll.hear(usage.next().number(used.slot.into()));
                    }
                }
                (Kind::Operand, Expr::Binary { op, left, right }) => {
                    let other = if used.slot == 0 { right } else { left };
                    if let Some(usage) = self.written(poll.kind("opn").text(spelled(op)).next(), other) {
                        poll.hear(usage);
                    }
                }
                (Kind::Set, _) if used.node != NONE => {
                    self.poll_value(used.node, used.flags & (DECLARED | RESULT), used.slot, poll, 0);
                }
                _ => {}
            }
        }
    }

    fn poll_parameter(&self, function: FnId, index: usize, poll: &mut Poll) {
        let parameters = &self.tree.bindings[self.tree.functions[function.index()].parameters.range()];
        // The object of a method is not counted.
        let method = parameters
            .first()
            .is_some_and(|&first| self.receivers[function.index()] != Receiver::None || self.name(first).0 == "self");
        let Some(index) = index.checked_sub(method.into()) else { return };
        let count = parameters.len() - usize::from(method);
        let place = self.census.functions[function.index()].place;
        let name = self.function_name(function).or(match place {
            Place::Local(local) => Some(self.name(local))
                .filter(|&(name, rank)| rank != 0 && !words::generated(name))
                .map(|(name, _)| name),
            _ => None,
        });
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            poll.hear(poll.kind("fn").text(name).next().number(index));
            let mut last = None;
            for word in words::words(name) {
                last = Some(word);
                poll.hear(poll.kind("fnw").lower(word).next().number(index));
            }
            if let Some(last) = last {
                poll.hear(poll.kind("fnl").lower(last).next().number(index).text("/").number(count));
            }
        }
        let Place::Argument(call, slot) = place else { return };
        let end = |usage: Usage| usage.text("#").number(slot.into()).next().number(index);
        match self.tree.expr(call) {
            Expr::Call { callee, .. } => {
                if let Some(usage) = self.written(poll.kind("cb"), callee) {
                    poll.hear(end(usage));
                }
                if let Is::Field { base, .. } = self.is(callee)
                    && let Some(usage) = self.written(poll.kind("cbp"), base)
                    && let Some(usage) = self.written(usage.text("."), callee)
                {
                    poll.hear(end(usage));
                }
            }
            Expr::Method { object, name, .. } => {
                poll.hear(end(poll.kind("cb").text(self.text(name))));
                if let Some(usage) = self.written(poll.kind("cbp"), object) {
                    poll.hear(end(usage.text(":").text(self.text(name))));
                }
            }
            _ => {}
        }
    }

    /// What makes the value: `=` for a later store, `#n` for one of several results.
    fn poll_value(&self, value: Id, flags: u8, slot: u8, poll: &mut Poll, depth: u32) {
        let with = |usage: Usage| {
            let usage = if flags & DECLARED == 0 { usage.text("=") } else { usage };
            if flags & RESULT != 0 { usage.text("#").number(slot.into()) } else { usage }
        };
        match self.is(value) {
            Is::Call { callee, .. } => {
                let Some(usage) = self.written(poll.kind("ic"), callee) else { return };
                poll.hear(with(usage.next()));
                if let Some(first) = self.argument(value, 0)
                    && let Some(usage) =
                        self.written(poll.kind("ica"), callee).and_then(|usage| self.written(usage.next(), first))
                {
                    poll.hear(with(usage));
                }
            }
            Is::Method { name, .. } => poll.hear(with(poll.kind("im").text(name).next())),
            Is::And(last) if depth < 8 => self.poll_value(last, flags, slot, poll, depth + 1),
            Is::Or(first, second) if depth < 8 => {
                self.poll_value(first, flags, slot, poll, depth + 1);
                self.poll_value(second, flags, slot, poll, depth + 1);
            }
            _ => {}
        }
    }
}

fn spelled(op: Binary) -> &'static str {
    match op {
        Binary::Equal => "==",
        Binary::NotEqual => "~=",
        Binary::Less => "<",
        Binary::LessEqual => "<=",
        Binary::Greater => ">",
        Binary::GreaterEqual => ">=",
        Binary::Concat => "..",
        Binary::Add => "+",
        Binary::Sub => "-",
        Binary::Mul => "*",
        Binary::Div => "/",
        Binary::IDiv => "//",
        Binary::Mod => "%",
        Binary::Pow => "^",
    }
}
