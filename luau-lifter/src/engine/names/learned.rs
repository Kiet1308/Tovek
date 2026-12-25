//! The names open source scripts give to variables used a certain way, for
//! those no rule names. A line of `learned_names.tsv` is a use (`p fn lerp 1`:
//! the second parameter of a function `lerp`), the name most repositories give
//! such a variable, and how many percent of them. Only names five or more
//! repositories agree on are listed; still each is a guess.

use super::{
    Agreed, Named, Namer, Reason,
    methods::Receiver,
    own::{self, Is, Values},
    pool::{self, GENERATED, Pool, Word, mixed},
    roles::MIXED,
    uses::{DECLARED, Home, Kind, Place, RESULT, THROUGH, Use, any},
    vocabulary as w, words,
};
use crate::{
    deserializer::function::{LBC_TYPE_NUMBER, LBC_TYPE_STRING},
    engine::tree::{Binary, Expr, FnId, Id, Local, NONE},
};

pub(super) const TABLE: &[u8] = include_bytes!("learned_names.tsv");

#[derive(Clone, Copy)]
struct Line {
    usage: u64,
    /// The name is `TABLE[name..name + length]`.
    name: u32,
    length: u8,
    percent: u8,
    /// Of [`NEUTRAL`], [`NUMERIC`], [`TEXTUAL`] and [`THING`].
    kinds: u8,
}

/// Names that claim little: wrong, they still mislead nobody.
const NEUTRAL: u8 = 1;
const NEUTRALS: &[&str] = &[
    "count", "data", "dt", "err", "i", "id", "index", "item", "key", "kind", "len", "length", "n", "name", "result",
    "size", "state", "success", "text", "value", "x", "y", "z", "path",
];
/// Those of numbers.
const NUMERIC: u8 = 2;
const NUMERICS: &[&str] = &[
    "alpha", "amount", "angle", "count", "currentTime", "delta", "depth", "dt", "duration", "from", "hi", "high", "i",
    "id", "index", "len", "length", "level", "lo", "low", "max", "min", "ms", "number", "offset", "position", "radius",
    "p1", "p2", "px", "s1", "s2", "scale", "seconds", "seed", "sign", "size", "speed", "start", "sx", "targetSpeed",
    "timeout", "to", "transitionTime", "value", "velocity", "weight", "width", "x", "y",
];
/// Those of texts.
/// Names of what is compared with no text.
const THING: u8 = 8;
const THINGS: &[&str] = &[
    "button", "callback", "character", "child", "config", "data", "fn", "frame", "humanoid", "instance", "items", "list",
    "model", "object", "options", "parent", "part", "player", "props", "self", "sound", "tool", "track",
];

const TEXTUAL: u8 = 4;
const TEXTUALS: &[&str] = &[
    "alias", "className", "code", "contents", "content", "key", "kind", "message", "name", "path", "pattern", "prefix",
    "separator", "str", "tag", "text", "typeName", "url", "word",
];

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
#[allow(long_running_const_eval)]
static INDEX: ([Line; LINES], [u32; SLOTS]) = index();

const fn index() -> ([Line; LINES], [u32; SLOTS]) {
    let mut lines = [Line { usage: 0, name: 0, length: 0, percent: 0, kinds: 0 }; LINES];
    let mut slots = [0; SLOTS];
    let (mut rest, mut line) = (TABLE, 0);
    while line < LINES {
        let (usage, name, percent);
        (usage, rest) = before(rest, b'\t');
        (name, rest) = before(rest, b'\t');
        (percent, rest) = before(rest, b'\n');
        let Usage(usage) = Usage::of(usage);
        let kinds = among(name, NEUTRALS) as u8 * NEUTRAL
            | among(name, NUMERICS) as u8 * NUMERIC
            | among(name, TEXTUALS) as u8 * TEXTUAL
            | among(name, THINGS) as u8 * THING;
        let (mut parts, mut at) = (0, 0);
        while at < percent.len() && percent[at] != b'\r' {
            parts = parts * 10 + (percent[at] - b'0');
            at += 1;
        }
        let start = TABLE.len() - rest.len() - percent.len() - name.len() - 2;
        lines[line] = Line { usage, name: start as u32, length: name.len() as u8, percent: parts, kinds };
        let mut slot = usage as usize % SLOTS;
        while slots[slot] != 0 {
            slot = (slot + 1) % SLOTS;
        }
        line += 1;
        slots[slot] = line as u32 | tag(usage);
    }
    (lines, slots)
}

/// By hash: whether some line may have the word. Most words are in none.
static WORDS: [u64; 128] = {
    let (mut words, mut rest) = ([0; 128], TABLE);
    while !rest.is_empty() {
        let mut end = 1;
        if in_word(rest[0]) {
            while in_word(rest[end]) {
                end += 1;
            }
            let hash = pool::hash(rest.split_at(end).0);
            words[(hash >> 57) as usize] |= 1 << (hash >> 51 & 63);
        }
        rest = rest.split_at(end).1;
    }
    words
};

fn in_table(hash: u64) -> bool {
    WORDS[(hash >> 57) as usize] >> (hash >> 51 & 63) & 1 != 0
}

const fn in_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// What stands before a byte, and what behind it.
const fn before(text: &[u8], end: u8) -> (&[u8], &[u8]) {
    let mut at = 0;
    while text[at] != end {
        at += 1;
    }
    let (head, rest) = text.split_at(at);
    (head, rest.split_at(1).1)
}

const fn among(name: &[u8], names: &[&str]) -> bool {
    let mut at = 0;
    while at < names.len() {
        let other = names[at].as_bytes();
        let mut same = 0;
        while name.len() == other.len() && same < name.len() && name[same] == other[same] {
            same += 1;
        }
        if name.len() == other.len() && same == name.len() {
            return true;
        }
        at += 1;
    }
    false
}

const fn tag(usage: u64) -> u32 {
    (usage >> 32) as u32 & 0xffff_0000
}

fn line(Usage(usage): Usage) -> Option<&'static Line> {
    let (lines, slots) = &INDEX;
    let mut slot = usage as usize % SLOTS;
    while slots[slot] != 0 {
        let line = &lines[(slots[slot] & 0xffff) as usize - 1];
        if slots[slot] & 0xffff_0000 == tag(usage) && line.usage == usage {
            return Some(line);
        }
        slot = (slot + 1) % SLOTS;
    }
    None
}

impl Line {
    fn name(&self) -> &'static str {
        let name = &TABLE[self.name as usize..][..usize::from(self.length)];
        std::str::from_utf8(name).expect("a table of names")
    }
}

#[cfg(test)]
pub(super) fn found(usage: &str) -> Option<(&'static str, u8)> {
    line(Usage::of(usage.as_bytes())).map(|line| (line.name(), line.percent))
}

/// A use as the table spells it, hashed word by word.
#[derive(Clone, Copy)]
struct Usage(u64);

impl Usage {
    const NONE: Self = Self(0);

    const fn of(usage: &[u8]) -> Self {
        let mut hash = Self::NONE;
        let mut rest = usage;
        while let [first, after @ ..] = rest {
            if !(first.is_ascii_alphabetic() || *first == b'_') {
                hash = hash.mark(*first);
                rest = after;
                continue;
            }
            let mut end = 1;
            while end < rest.len() && in_word(rest[end]) {
                end += 1;
            }
            let (word, after) = rest.split_at(end);
            hash = hash.word(word);
            rest = after;
        }
        hash
    }

    const fn word(self, word: &[u8]) -> Self {
        Self(mixed(self.0, pool::hash(word)))
    }

    const fn mark(self, byte: u8) -> Self {
        Self(mixed(self.0, byte as u64))
    }

    /// With a word, if the table has it.
    fn with(self, hash: u64) -> Option<Self> {
        in_table(hash).then(|| Self(mixed(self.0, hash)))
    }

    fn name(self, pool: &Pool, name: Word) -> Option<Self> {
        self.with(pool.hash_of(name))
    }

    /// With a word in small letters. None in the table is longer than 32.
    fn lower(self, word: &str) -> Option<Self> {
        let mut small = [0; 32];
        let small = small.get_mut(..word.len())?;
        small.copy_from_slice(word.as_bytes());
        small.make_ascii_lowercase();
        self.with(pool::hash(small))
    }

    /// Whether what was written last is called.
    fn called(self, call: bool) -> Self {
        if call { self.mark(b'(').mark(b')') } else { self }
    }

    fn number(self, number: usize) -> Self {
        let shifted = if number > 9 { self.number(number / 10) } else { self };
        shifted.mark(b'0' + (number % 10) as u8)
    }

    fn next(self) -> Self {
        self.mark(b' ')
    }
}

/// The first words behind the variable: a field that is read or written, a
/// method, a name it is stored under, the function it is passed to and what has
/// that, what it is compared with; what makes it, with which first argument, or
/// which method; what a loop goes over; the function it is a parameter of, a
/// word of that name and the last one; what the function is passed to and what
/// has that.
const READ: u64 = pool::hash(b"r");
const WRITTEN: u64 = pool::hash(b"w");
const METHOD: u64 = pool::hash(b"m");
const STORED: u64 = pool::hash(b"st");
const PASSED: u64 = pool::hash(b"a");
const PASSED_OF: u64 = pool::hash(b"ap");
const MET: u64 = pool::hash(b"opn");
const MADE: u64 = pool::hash(b"ic");
const MADE_WITH: u64 = pool::hash(b"ica");
const MADE_BY: u64 = pool::hash(b"im");
const WALKED: u64 = pool::hash(b"gfw");
const OF: u64 = pool::hash(b"fn");
const OF_WORD: u64 = pool::hash(b"fnw");
const OF_LAST: u64 = pool::hash(b"fnl");
const BACK: u64 = pool::hash(b"cb");
const BACK_OF: u64 = pool::hash(b"cbp");

/// What different fields and methods of a variable must reach together. Many
/// kinds of things have a `Position`: that alone never says `input`.
const AGREED: u16 = 40;

/// What the uses of a variable prove it to be, whatever its name.
#[derive(Clone, Copy, PartialEq)]
enum Known {
    Nothing,
    Number,
    /// Compared with one.
    Text,
    /// Recorded as one: only a name of texts will do.
    Written,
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
    /// The hash of the first word behind the variable.
    fn kind(&self, kind: u64) -> Usage {
        Usage(mixed(self.start.0, kind)).next()
    }

    fn hear(&mut self, usage: Option<Usage>) {
        if let Some(line) = usage.and_then(line) {
            self.count(line, line.percent);
        }
    }

    fn hear_unless(&mut self, name: Option<&str>, usage: Option<Usage>) {
        let other = |line: &&Line| name.is_none_or(|name| !name.eq_ignore_ascii_case(line.name()));
        if let Some(line) = usage.and_then(line).filter(other) {
            self.count(line, line.percent);
        }
    }

    fn count(&mut self, line: &'static Line, percent: u8) {
        let name = line.name();
        let numeric = line.kinds & NUMERIC != 0;
        let fits = match self.kind {
            Known::Nothing => true,
            Known::Number => numeric,
            Known::Text => (!numeric || line.kinds & NEUTRAL != 0) && line.kinds & THING == 0,
            Known::Written => line.kinds & TEXTUAL != 0,
            Known::Thing { named } => (!numeric || name == "value" && !named) && line.kinds & TEXTUAL == 0,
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
    fn shape(&mut self, usage: Option<Usage>) {
        let Some(usage) = usage.map(Usage::next) else { return };
        let Some(line) = line(usage) else { return };
        if line.kinds & NEUTRAL != 0 {
            self.count(line, line.percent);
        } else if !self.shapes.iter().any(|&(seen, ..)| seen == usage.0) {
            let name = line.name();
            self.shapes.push((usage.0, name, line.percent));
            let together: u16 = self.shapes.iter().filter(|shape| shape.1 == name).map(|shape| u16::from(shape.2)).sum();
            if together >= AGREED {
                self.count(line, together.min(100) as u8);
            }
        }
    }
}

/// Names what has no name yet, or one that only tells its kind.
pub(super) fn fill(namer: &mut Namer<'_>) {
    for at in 0..namer.on.open.len() {
        let local = namer.on.open[at];
        let named = namer.on.named[local.index()];
        let weak = named.rank != 0 && named.rank < own::MEANINGFUL && super::weak(named.name);
        // The word for an operation, or for any number, is no better than none.
        let free = named.rank == 0 || !named.noun && (weak || named.rank < own::TYPE);
        let binding = namer.binding(local);
        if !free && !weak || binding.unread() {
            continue;
        }
        let what = match binding.home {
            Home::Nowhere => continue,
            Home::Parameter(_) => b'p',
            Home::Local { .. } => b'l',
            Home::Counter(_) | Home::Each(..) => b'i',
        };
        let start = |what: u8| Usage::NONE.word(&[what]).next();
        let mut poll = Poll {
            start: start(if free { what } else { what.to_ascii_uppercase() }),
            kind: if named.name == w::instance || binding.has(any(&[Kind::Field])) {
                Known::Thing { named: !free }
            } else if namer.is_of(local, LBC_TYPE_STRING) {
                Known::Text
            } else if namer.is_of(local, LBC_TYPE_NUMBER)
                || namer.census.uses(local).iter().any(|&used| namer.reckons(used))
            {
                Known::Number
            } else if namer.census.uses(local).iter().any(|&used| namer.meets_a_text(used)) {
                Known::Text
            } else {
                Known::Nothing
            },
            best: None,
            shapes: Vec::new(),
        };
        namer.poll(local, &mut poll);
        // The type of one that is recorded says as much as a word for its kind.
        if poll.best.is_none() && free && binding.home.is_parameter() {
            poll.kind = match poll.kind {
                Known::Text if namer.is_of(local, LBC_TYPE_STRING) => Known::Written,
                Known::Number if namer.is_of(local, LBC_TYPE_NUMBER) => Known::Number,
                _ => Known::Nothing,
            };
            if poll.kind != Known::Nothing {
                poll.start = start(b'P');
                namer.poll(local, &mut poll);
            }
        }
        if let Some((_, name)) = poll.best {
            let name = namer.pool.word(name);
            // `step(target, dt)`: there is one time between two frames.
            let taken = name == w::dt && binding.home.is_parameter() && {
                let parameters = namer.tree.functions[binding.function as usize].parameters;
                namer.tree.bindings[parameters.range()].iter().any(|other| namer.on.named[other.index()].name == w::dt)
            };
            if name != named.name && !taken && namer.fits(local, name) {
                namer.rename(local, Named { name, rank: super::SETTLED, noun: true, why: Reason::Habit });
            }
        }
    }
    // A table nothing names is at least told apart from a number: by what a
    // loop calls the things in it, or by the kind of its keys. And what a
    // function gives is told by its name or by the text it is given.
    for at in 0..namer.on.elements.len() {
        if let Some((collection, named)) = namer.taken_out_of(namer.on.elements[at], 1, 1) {
            namer.rename(collection, Named { rank: KIND, why: Reason::Habit, ..named });
        }
    }
    for at in 0..namer.on.open.len() {
        let local = namer.on.open[at];
        let known = namer.on.named[local.index()];
        // That it was a call which gave it is no more than nothing.
        if known.rank != 0 && !(known.name == w::result && known.rank < own::TYPE) {
            continue;
        }
        let text = namer.binding(local).home.is_local() && namer.holds_texts(local);
        let name = if text { Some(w::text) } else { namer.container(local) };
        let name = name.or_else(|| namer.given_by_function(local)).map(|name| (name, KIND));
        if let Some((name, rank)) = name.or_else(|| Some((namer.kind_of(local)?, HOW_MADE)))
            && namer.fits(local, name)
        {
            namer.rename(local, Named { name, rank, noun: true, why: Reason::Habit });
        }
    }
}

/// The rank of a word for the kind of a thing.
const KIND: u8 = 10;
/// That of one that only says how a value is made: no name is made of it.
pub(super) const HOW_MADE: u8 = 5;

impl Namer<'_> {
    /// The kind of the values a variable has, by how they are made.
    fn kind_of(&mut self, local: Local) -> Option<Word> {
        let binding = self.binding(local);
        if binding.home.is_parameter() {
            // `if x then`, `x == "Sword"`
            return if !binding.has_other_than(any(&[Kind::Tested])) {
                Some(w::flag)
            } else {
                self.census.uses(local).iter().any(|&used| self.meets_a_text(used)).then_some(w::kind)
            };
        }
        if !binding.home.is_local() {
            return None;
        }
        if binding.only != NONE {
            return self.how_made(binding.only);
        }
        let (mut made, mut mixed) = (Agreed::Unseen, false);
        for &store in self.census.uses(local).iter().filter(|used| used.writes()) {
            if self.is_constant(store.node) || !store.has(RESULT) && self.step(local, store).is_some() {
                mixed = true;
            } else if store.has(RESULT) || own::name(self, store.node).is_some() {
                // What has a name is something else than the others.
                return None;
            } else if self.bare(store.node) != Expr::Nil {
                made.note(self.how_made(store.node)?);
            }
        }
        // What is worked out from a result is one as well, but zero is no product.
        made.on().filter(|word| !mixed || matches!(*word, w::result | w::response))
    }

    /// The word for how a value is made.
    fn how_made(&mut self, value: Id) -> Option<Word> {
        Some(match self.is(value) {
            Is::Binary(op, left, right) => {
                // `x + 1` and `x / 2` are still what `x` is.
                if self.number(left).is_some() || self.number(right).is_some() {
                    return None;
                }
                match op {
                    Binary::Add => w::sum,
                    Binary::Sub => w::difference,
                    Binary::Mul => w::product,
                    Binary::Div => w::ratio,
                    _ => return None,
                }
            }
            Is::Index { .. } => w::entry,
            Is::Method { name: w::InvokeServer | w::InvokeClient, .. } => w::response,
            Is::Method { .. } => w::result,
            Is::Call { .. } => match self.callee(value) {
                Some((w::bit32, _)) => w::bits,
                Some((w::NOTHING, w::tonumber)) => w::number,
                Some((w::math, w::floor | w::ceil | w::round)) => w::rounded,
                Some((w::math, bound @ (w::max | w::min))) => {
                    let limited = self.arguments(value).iter().any(|&value| self.number(value).is_some());
                    if limited { w::clamped } else { bound }
                }
                Some((w::math, w::abs))
                    if let &[of] = self.arguments(value)
                        && matches!(self.bare(of), Expr::Binary { op: Binary::Sub, .. }) =>
                {
                    w::difference
                }
                Some((w::math | w::buffer | w::table, _)) => return None,
                // Of a class nobody knows the name of.
                Some((_, w::new)) => w::object,
                _ => w::result,
            },
            _ => return None,
        })
    }

    /// `rarity` of `factor(subject, "Rarity")`, `plot` of `plotOf(player)`.
    fn given_by_function(&mut self, local: Local) -> Option<Word> {
        let call = self.binding(local).only;
        let Is::Call { callee, count } = self.is(if call == NONE { return None } else { call }) else { return None };
        let (function, rank) = self.called(callee).filter(|_| self.local(callee).is_some())?;
        if rank < super::FUNCTION {
            return None;
        }
        let given = self.pool.of_function(function);
        match given {
            // `trim("a")`
            Some(changed) if changed == w::copy || self.pool.participle(changed) => given,
            _ => own::told_by_text(self, call, count).or(given),
        }
    }

    /// The last name of a path, and whether that is called.
    fn leaf(&mut self, value: Id) -> Option<(Word, bool)> {
        match self.is(value) {
            Is::Variable => {
                let (name, rank) = self.name(self.local(value)?);
                (rank != 0 && name != w::UNREAD && !self.pool.is(name, GENERATED)).then_some((name, false))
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

    fn written(&mut self, usage: Usage, value: Id) -> Option<Usage> {
        let (name, call) = self.leaf(value)?;
        Some(usage.name(self.pool, name)?.called(call))
    }

    /// The name a use has.
    fn named(&mut self, usage: Usage, used: Use) -> Option<Usage> {
        let name = self.text(used.name);
        usage.name(self.pool, name)
    }

    fn poll(&mut self, local: Local, poll: &mut Poll) {
        let binding = self.binding(local);
        match binding.home {
            Home::Parameter(index) => self.poll_parameter(FnId(binding.function), usize::from(index), poll),
            Home::Each(statement, index) => {
                if let Some(over) = self.iterated(statement)
                    && let Some((name, called)) = self.leaf(over)
                    && let Some(last) = words::words(self.pool.str(name)).last()
                {
                    let usage = poll.kind(WALKED).lower(last);
                    poll.hear(usage.map(|usage| usage.called(called).next().number(index.into())));
                }
            }
            _ => {}
        }
        // What may be one thing or another has the fields of one of them.
        let Named { name, rank, .. } = self.on.named[local.index()];
        if (name, rank) == (w::value, MIXED) {
            return;
        }
        for &used in self.census.uses(local) {
            match (used.kind, self.done(used)) {
                (Kind::Field, _) => poll.shape(self.named(poll.kind(READ), used)),
                (Kind::FieldSet, _) => poll.shape(self.named(poll.kind(WRITTEN), used)),
                (Kind::Receiver, _) => poll.shape(self.named(poll.kind(METHOD), used)),
                (Kind::Stored, _) if !used.has(THROUGH) => {
                    let usage = self.named(poll.kind(STORED), used).map(Usage::next);
                    let entry = matches!(self.tree.expr(used.other), Expr::Table { .. });
                    poll.hear(if entry { usage.map(|usage| usage.word(b"t")) } else { usage });
                }
                (Kind::Argument, Expr::Call { callee, .. }) => {
                    if let Some(usage) = self.written(poll.kind(PASSED), callee) {
                        poll.hear(Some(usage.next().number(used.slot.into())));
                    }
                    if let Is::Field { base, .. } = self.is(callee)
                        && let Some(usage) = self.written(poll.kind(PASSED_OF), base)
                        && let Some(usage) = self.written(usage.mark(b'.'), callee)
                    {
                        poll.hear(Some(usage.next().number(used.slot.into())));
                    }
                }
                (Kind::Operand, Expr::Binary { op, left, right }) => {
                    let other = if used.slot == 0 { right } else { left };
                    let usage = spelled(op).bytes().fold(poll.kind(MET), Usage::mark).next();
                    poll.hear(self.written(usage, other));
                }
                (Kind::Set, _) if used.node != NONE => {
                    self.poll_value(used.node, used.flags & (DECLARED | RESULT), used.slot, poll, 0);
                }
                _ => {}
            }
        }
    }

    fn poll_parameter(&mut self, function: FnId, index: usize, poll: &mut Poll) {
        let parameters = &self.tree.bindings[self.tree.functions[function.index()].parameters.range()];
        // The object of a method is not counted.
        let method = parameters.first().is_some_and(|&first| {
            self.on.receivers[function.index()] != Receiver::None || self.name(first).0 == w::SELF
        });
        // `getRelativeVelocity(root, velocity)` may give what it takes.
        let returned = parameters.get(index).is_some_and(|&local| self.binding(local).has(any(&[Kind::Returned])));
        let Some(index) = index.checked_sub(method.into()) else { return };
        let count = parameters.len() - usize::from(method);
        let place = self.census.functions[function.index()].place;
        let name = self.function_name(function).or_else(|| match place {
            Place::Local(local) => {
                let (name, rank) = self.name(local);
                (rank != 0 && !self.pool.is(name, GENERATED)).then_some(name)
            }
            _ => None,
        });
        if let Some(name) = name.filter(|name| *name != w::NOTHING) {
            poll.hear(poll.kind(OF).name(self.pool, name).map(|usage| usage.next().number(index)));
            let given = self.pool.of_giver(name).filter(|_| !returned).map(|given| self.pool.str(given)).and_then(|given| words::words(given).last());
            let mut last = None;
            for word in words::words(self.pool.str(name)) {
                last = Some(word);
                poll.hear_unless(given, poll.kind(OF_WORD).lower(word).map(|usage| usage.next().number(index)));
            }
            if let Some(last) = last {
                let usage = poll.kind(OF_LAST).lower(last);
                poll.hear_unless(given, usage.map(|usage| usage.next().number(index).mark(b'/').number(count)));
            }
        }
        let Place::Argument(call, slot) = place else { return };
        let end = |usage: Usage| usage.mark(b'#').number(slot.into()).next().number(index);
        match self.tree.expr(call) {
            Expr::Call { callee, .. } => {
                poll.hear(self.written(poll.kind(BACK), callee).map(end));
                if let Is::Field { base, .. } = self.is(callee)
                    && let Some(usage) = self.written(poll.kind(BACK_OF), base)
                {
                    poll.hear(self.written(usage.mark(b'.'), callee).map(end));
                }
            }
            Expr::Method { object, name, .. } => {
                let name = self.text(name);
                poll.hear(poll.kind(BACK).name(self.pool, name).map(end));
                if let Some(usage) = self.written(poll.kind(BACK_OF), object) {
                    poll.hear(usage.mark(b':').name(self.pool, name).map(end));
                }
            }
            _ => {}
        }
    }

    /// What makes the value: `=` for a later store, `#n` for one of several results.
    fn poll_value(&mut self, value: Id, flags: u8, slot: u8, poll: &mut Poll, depth: u32) {
        let with = |usage: Usage| {
            let usage = if flags & DECLARED == 0 { usage.mark(b'=') } else { usage };
            if flags & RESULT != 0 { usage.mark(b'#').number(slot.into()) } else { usage }
        };
        match self.is(value) {
            Is::Call { callee, .. } => {
                let Some(usage) = self.written(poll.kind(MADE), callee) else { return };
                poll.hear(Some(with(usage.next())));
                if let Some(first) = self.argument(value, 0)
                    && let Some(usage) = self.written(poll.kind(MADE_WITH), callee)
                    && let Some(usage) = self.written(usage.next(), first)
                {
                    poll.hear(Some(with(usage)));
                }
            }
            Is::Method { name, .. } => poll.hear(poll.kind(MADE_BY).name(self.pool, name).map(|usage| with(usage.next()))),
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
