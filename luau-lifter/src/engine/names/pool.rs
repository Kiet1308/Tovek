//! The words of a script, each once: two words are the same if their numbers
//! are. The words the rules know ([`super::vocabulary`]) have the first
//! numbers, in every script the same, so a rule compares a number and never
//! text. What is derived from a word (its camel case, the noun a callee is
//! named for) is remembered for the next time.

use super::vocabulary::{self as w, KNOWN};
use crate::engine::{
    program::{HIGH, between},
    tree::{Text, Tree},
};

/// A word of the [`Pool`]: equal numbers are equal words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::engine::names) struct Word(pub u32);

impl Word {
    /// Its place in tables of the vocabulary, if it is there.
    pub fn known(self) -> Option<usize> {
        Some(self.0 as usize).filter(|&at| at < KNOWN.len())
    }
}

/// The longest text that is looked at as a word. Only a recorded name may be
/// longer, and that is not looked into.
pub(super) const LONGEST: usize = 128;

/// Where words are read from.
#[derive(Clone, Copy)]
pub(super) struct Source<'t> {
    pub tree: &'t Tree,
    pub strings: &'t [&'t [u8]],
}

impl<'t> Source<'t> {
    pub fn bytes(self, text: Text) -> &'t [u8] {
        self.tree.text(self.strings, text)
    }

    fn texts(self) -> usize {
        self.strings.len() + self.tree.texts.len()
    }
}

/// What a word looks like, as bits.
pub(super) type Shape = u16;
/// Starts with a capital, or a small letter.
pub(super) const CAPITALIZED: Shape = 1;
pub(super) const UNCAPITALIZED: Shape = 1 << 1;
/// A name of Luau, no keyword.
pub(super) const LEGAL: Shape = 1 << 2;
/// No longer than [`LONGEST`].
pub(super) const SHORT: Shape = 1 << 3;
/// Ends in a digit.
pub(super) const COUNTED: Shape = 1 << 4;
/// `v`, `p`, counted or not: the variables nothing is known of.
pub(super) const GENERATED: Shape = 1 << 5;
/// It has small letters, capitals, `_`, digits, anything else.
pub(super) const SMALL: Shape = 1 << 6;
pub(super) const CAPITAL: Shape = 1 << 7;
pub(super) const SCORE: Shape = 1 << 8;
/// A capital and then a small letter: `Position`, not `UIStroke` or `X`.
pub(super) const PLAIN: Shape = 1 << 9;
const DIGIT: Shape = 1 << 10;
const OTHER: Shape = 1 << 11;

const CLASSES: [Shape; 256] = {
    let mut classes = [OTHER; 256];
    let mut byte = 0;
    while byte < 128 {
        classes[byte] = match byte as u8 {
            b'a'..=b'z' => SMALL,
            b'A'..=b'Z' => CAPITAL,
            b'0'..=b'9' => DIGIT,
            b'_' => SCORE,
            _ => OTHER,
        };
        byte += 1;
    }
    classes
};

/// What a text looks like. A word of the vocabulary may be a keyword besides.
const fn shape(text: &[u8]) -> Shape {
    let [first, rest @ ..] = text else { return 0 };
    let starts = CLASSES[*first as usize];
    let (mut later, mut last, mut at) = (0, starts, 0);
    while at < rest.len() {
        last = CLASSES[rest[at] as usize];
        later |= last;
        at += 1;
    }
    let mut shape = starts | later;
    if starts == CAPITAL {
        shape |= CAPITALIZED;
        if !rest.is_empty() && CLASSES[rest[0] as usize] == SMALL {
            shape |= PLAIN;
        }
    } else if starts == SMALL {
        shape |= UNCAPITALIZED;
    }
    if shape & OTHER == 0 && starts != DIGIT {
        shape |= LEGAL;
    }
    if text.len() <= LONGEST {
        shape |= SHORT;
    }
    if last == DIGIT {
        shape |= COUNTED;
    }
    if matches!(*first, b'v' | b'p') && later & !DIGIT == 0 {
        shape |= GENERATED;
    }
    shape
}

/// The same of a text that is all in its head, without a branch or a loop for its
/// bytes: what is high in some words is so for all of them.
fn shape_of_head(head: [u64; 3], length: usize) -> Shape {
    let all = |first: u8, last: u8| head.map(|eight| between(eight, first, last));
    let (small, capital, digit, score) = (all(b'a', b'z'), all(b'A', b'Z'), all(b'0', b'9'), all(b'_', b'_'));
    let text: [u64; 3] = std::array::from_fn(|at| match length.saturating_sub(8 * at) {
        8.. => HIGH,
        bytes => HIGH & ((1 << (8 * bytes)) - 1),
    });
    let odd = (0..3).fold(0, |odd, at| odd | (small[at] | capital[at] | digit[at] | score[at]) ^ text[at]);
    let uncounted = (0..3).fold(0, |odd, at| odd | digit[at] ^ text[at]);
    let byte = |at: usize| (head[at / 8 % 3] >> (at % 8 * 8)) as u8;
    let class = |at: usize| CLASSES[usize::from(byte(at))];
    let when = |is: bool, shape: Shape| if is { shape } else { 0 };
    let some = |[a, b, c]: [u64; 3], shape: Shape| when(a | b | c != 0, shape);
    let (first, last) = (class(0), class(length - 1));
    // All behind the first is a digit.
    let counted = matches!(byte(0), b'v' | b'p') && uncounted == 0x80;
    SHORT
        | some(small, SMALL)
        | some(capital, CAPITAL)
        | some(digit, DIGIT)
        | some(score, SCORE)
        | when(odd != 0, OTHER)
        | when(odd == 0 && first != DIGIT, LEGAL)
        | when(first == CAPITAL, CAPITALIZED)
        | when(first == SMALL, UNCAPITALIZED)
        | when(first == CAPITAL && length > 1 && class(1) == SMALL, PLAIN)
        | when(last == DIGIT, COUNTED)
        | when(counted, GENERATED)
}

/// So many bytes of a text are compared and hashed at once.
const HEAD: usize = 24;

/// A text ready to be looked for.
#[derive(Clone, Copy)]
struct Key {
    /// Its first bytes, zero behind a shorter one.
    head: [u64; 3],
    hash: u64,
}

const fn head(text: &[u8]) -> [u64; 3] {
    let length = text.len();
    if let Some(last) = text.last_chunk() {
        let first = eight(text, 0);
        // The last eight bytes without those that stand before them already.
        let last = u64::from_le_bytes(*last);
        match length {
            0..=15 => [first, last >> 8 >> (120 - length * 8), 0],
            16 => [first, last, 0],
            17..=24 => [first, eight(text, 8), last >> (192 - length * 8)],
            _ => [first, eight(text, 8), eight(text, 16)],
        }
    } else if let (Some(first), Some(last)) = (text.first_chunk(), text.last_chunk()) {
        let last = (u32::from_le_bytes(*last) as u64) << (length * 8 - 32);
        [u32::from_le_bytes(*first) as u64 | last, 0, 0]
    } else {
        let (mut first, mut at) = (0, 0);
        while at < length {
            first |= (text[at] as u64) << (at * 8);
            at += 1;
        }
        [first, 0, 0]
    }
}

const fn eight(text: &[u8], from: usize) -> u64 {
    match text.split_at(from).1.first_chunk() {
        Some(eight) => u64::from_le_bytes(*eight),
        None => 0,
    }
}

const fn same([a, b, c]: [u64; 3], [x, y, z]: [u64; 3]) -> bool {
    (a ^ x) | (b ^ y) | (c ^ z) == 0
}

impl Key {
    /// Of a text that is all in its head.
    const fn of_head(head: [u64; 3], length: usize) -> Self {
        Self { head, hash: part(head, length) }
    }

    const fn of(text: &[u8]) -> Self {
        let first = head(text);
        let mut hash = part(first, text.len());
        let mut rest = text;
        while rest.len() > HEAD {
            rest = rest.split_at(HEAD).1;
            hash = mixed(hash, part(head(rest), rest.len()));
        }
        Self { head: first, hash }
    }
}

const fn part([a, b, c]: [u64; 3], length: usize) -> u64 {
    folded(a ^ 0x9e37_79b9_7f4a_7c15, b ^ 0xa409_3822_299f_31d0)
        ^ folded(c ^ 0x0824_8a19_5b8b_96b1, length as u64 ^ 0x517c_c1b7_2722_0a95)
}

/// Every bit of both comes to all bits of the outcome.
const fn folded(a: u64, b: u64) -> u64 {
    let wide = a as u128 * b as u128;
    wide as u64 ^ (wide >> 64) as u64
}

/// Of a text. The table of [`super::learned`] is hashed with it when the
/// program is built.
pub(super) const fn hash(text: &[u8]) -> u64 {
    Key::of(text).hash
}

pub(super) const fn mixed(hash: u64, more: u64) -> u64 {
    folded(hash ^ more ^ 0x9e37_79b9_7f4a_7c15, 0x517c_c1b7_2722_0a95)
}

/// What some words start with, ready to be compared.
#[derive(Clone, Copy)]
pub(super) struct Start {
    head: [u64; 3],
    mask: [u64; 3],
}

impl Start {
    pub const fn of(text: &str) -> Self {
        assert!(text.len() <= HEAD);
        Self { head: head(text.as_bytes()), mask: head([0xff; HEAD].split_at(text.len()).0) }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    hash: u64,
    head: [u64; 3],
    /// Its place in [`Pool::bytes`].
    start: u32,
    length: u32,
    shape: Shape,
}

/// The vocabulary, and one above the place of each word by its hash.
static WORDS: [Entry; KNOWN.len()] = {
    let mut words = [Entry { hash: 0, head: [0; 3], start: 0, length: 0, shape: 0 }; KNOWN.len()];
    let mut at = 0;
    while at < KNOWN.len() {
        let text = KNOWN[at].as_bytes();
        let shape = if w::keyword(Word(at as u32)) { shape(text) & !LEGAL } else { shape(text) };
        words[at] = Entry { hash: hash(text), head: head(text), start: 0, length: text.len() as u32, shape };
        at += 1;
    }
    words
};

const PLACES: usize = 8192;

static PLACED: [u16; PLACES] = {
    let mut placed = [0; PLACES];
    let mut at = 0;
    while at < KNOWN.len() {
        let mut slot = hash(KNOWN[at].as_bytes()) as usize % PLACES;
        while placed[slot] != 0 {
            slot = (slot + 1) % PLACES;
        }
        at += 1;
        placed[slot] = at as u16;
    }
    placed
};

/// The word of the vocabulary a text is. `rest`: what of it is not in the key.
fn known(key: Key, length: usize, rest: &[u8]) -> Option<Word> {
    let mut slot = key.hash as usize % PLACES;
    while let Some(at) = PLACED[slot].checked_sub(1) {
        let entry = &WORDS[usize::from(at)];
        if same(entry.head, key.head)
            && entry.length as usize == length
            && (length <= HEAD || KNOWN[usize::from(at)].as_bytes()[HEAD..] == *rest)
        {
            return Some(Word(at.into()));
        }
        slot = (slot + 1) % PLACES;
    }
    None
}

/// A name as some rule gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Own {
    pub name: Word,
    pub rank: u8,
    /// It says what the thing is, not what was done to it (`merged`): only a
    /// noun names what a list of them holds.
    pub noun: bool,
}

impl Own {
    pub fn new(name: Word, rank: u8) -> Self {
        Self { name, rank, noun: true }
    }
}

/// What is derived from words, one answer for each word.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum By {
    Kept,
    Camel,
    Key,
    Class,
    Getter,
    Maker,
    Element,
    Many,
    Setter,
    Variable,
    Function,
    Global,
    Member,
    Method,
}

/// So many answers are remembered, each at the one place its question has.
const MEMOS: usize = 256;

#[derive(Clone, Copy)]
struct Memo {
    /// [`w::NOTHING`] of no use of its own: nothing is derived from that.
    word: Word,
    by: By,
    own: Option<Own>,
}

const NO_MEMO: Memo = Memo { word: w::NOTHING, by: By::Kept, own: None };

/// Values by number, for few of the numbers at a time: to forget them costs no
/// more than they did.
pub(super) struct Sparse<T> {
    /// One above the place in `all`, zero for none.
    places: Vec<u32>,
    all: Vec<(u32, T)>,
}

impl<T> Default for Sparse<T> {
    fn default() -> Self {
        Self { places: Vec::new(), all: Vec::new() }
    }
}

impl<T: Copy> Sparse<T> {
    pub fn clear(&mut self) {
        for (number, _) in self.all.drain(..) {
            self.places[number as usize] = 0;
        }
    }

    /// The value of a number, `first` if it has none yet.
    pub fn of(&mut self, number: u32, first: T) -> &mut T {
        let place = self.place(number, first);
        self.at(place)
    }

    pub fn at(&mut self, place: u32) -> &mut T {
        &mut self.all[place as usize].1
    }

    /// The number a place is of.
    pub fn number(&self, place: u32) -> u32 {
        self.all[place as usize].0
    }

    /// Where that value is.
    pub fn place(&mut self, number: u32, first: T) -> u32 {
        let at = number as usize;
        if at >= self.places.len() {
            self.places.resize((at + 1).next_power_of_two(), 0);
        }
        if self.places[at] == 0 {
            self.all.push((number, first));
            self.places[at] = self.all.len() as u32;
        }
        self.places[at] - 1
    }
}

pub(super) struct Pool {
    /// The words of the script behind those of the vocabulary.
    words: Vec<Entry>,
    bytes: String,
    /// Open addressing over `words`, one above the index, zero for free.
    slots: Vec<u32>,
    /// By [`Text`]: the word it is, with [`WHOLE`] if that is only good as a
    /// recorded name.
    read: Vec<u32>,
    memos: Vec<Memo>,
    /// Where names are put together.
    draft: String,
}

/// Set in [`Pool::read`]: a name longer than [`LONGEST`], or a text that is
/// not read yet or no word at all.
const WHOLE: u32 = 1 << 31;
const UNREAD: u32 = u32::MAX;
const NO_WORD: u32 = u32::MAX - 1;

const FEWEST_SLOTS: usize = 256;

impl Default for Pool {
    fn default() -> Self {
        Self {
            words: Vec::new(),
            bytes: String::new(),
            slots: vec![0; FEWEST_SLOTS],
            read: Vec::new(),
            memos: vec![NO_MEMO; MEMOS],
            draft: String::new(),
        }
    }
}

impl Pool {
    /// Forgets the last script.
    pub fn begin(&mut self, source: Source<'_>) {
        self.forget();
        self.read.clear();
        self.read.resize(source.texts(), UNREAD);
    }

    /// Forgets all words but those of the vocabulary.
    pub fn forget(&mut self) {
        if !self.words.is_empty() {
            self.words.clear();
            self.bytes.clear();
            self.slots.clear();
            self.slots.resize(FEWEST_SLOTS, 0);
            self.memos.fill(NO_MEMO);
        }
    }

    /// The same once there are more than a script has: what is derived from a
    /// word is the same in all of them.
    pub fn forget_many(&mut self) {
        if self.words.len() > 1024 {
            self.forget();
        }
    }

    fn entry(&self, word: Word) -> &Entry {
        match word.known() {
            Some(at) => &WORDS[at],
            None => &self.words[word.0 as usize - KNOWN.len()],
        }
    }

    pub fn str(&self, word: Word) -> &str {
        match word.known() {
            Some(at) => KNOWN[at],
            None => {
                let entry = &self.words[word.0 as usize - KNOWN.len()];
                &self.bytes[entry.start as usize..(entry.start + entry.length) as usize]
            }
        }
    }

    /// The words of the script in one text, and where one of them is in it.
    pub fn texts(&self) -> &str {
        &self.bytes
    }

    pub fn part(&self, word: Word) -> Option<(u32, u32)> {
        let entry = &self.words[(word.0 as usize).checked_sub(KNOWN.len())?];
        Some((entry.start, entry.length))
    }

    /// Whether a word has all of some looks.
    pub fn is(&self, word: Word, shape: Shape) -> bool {
        self.entry(word).shape & shape == shape
    }

    pub fn starts(&self, word: Word, Start { head, mask }: Start) -> bool {
        let word = self.entry(word).head;
        ((word[0] ^ head[0]) & mask[0]) | ((word[1] ^ head[1]) & mask[1]) | ((word[2] ^ head[2]) & mask[2]) == 0
    }

    pub fn hash_of(&self, word: Word) -> u64 {
        self.entry(word).hash
    }

    pub fn word(&mut self, text: &str) -> Word {
        if text.len() <= HEAD {
            return self.headed(head(text.as_bytes()), text.len()).unwrap_or(w::NOTHING);
        }
        let key = Key::of(text.as_bytes());
        let rest = &text.as_bytes()[HEAD..];
        known(key, text.len(), rest).unwrap_or_else(|| {
            let (slot, word) = self.slot(key, text.len(), rest);
            word.unwrap_or_else(|| self.add(slot, key, text, text.len(), shape(text.as_bytes())))
        })
    }

    /// The word of a text that is all in its head, if it is one.
    fn headed(&mut self, head: [u64; 3], length: usize) -> Option<Word> {
        let key = Key::of_head(head, length);
        if let Some(word) = known(key, length, &[]) {
            return Some(word);
        }
        let (slot, word) = self.slot(key, length, &[]);
        if word.is_some() {
            return word;
        }
        // All of the head is looked at and copied: its length is always the same.
        let bytes = [head[0].to_le_bytes(), head[1].to_le_bytes(), head[2].to_le_bytes()];
        let bytes: &[u8; HEAD] = bytes.as_flattened().try_into().expect("as many bytes");
        let text = std::str::from_utf8(bytes).ok()?;
        Some(self.add(slot, key, text, length, shape_of_head(head, length)))
    }

    /// Where a word of the script is, or would be.
    fn slot(&self, key: Key, length: usize, rest: &[u8]) -> (usize, Option<Word>) {
        let mask = self.slots.len() - 1;
        let mut slot = key.hash as usize & mask;
        while let Some(at) = self.slots[slot].checked_sub(1) {
            let entry = &self.words[at as usize];
            let word = Word(at + KNOWN.len() as u32);
            if same(entry.head, key.head)
                && entry.length as usize == length
                && (length <= HEAD || self.str(word).as_bytes()[HEAD..] == *rest)
            {
                return (slot, Some(word));
            }
            slot = (slot + 1) & mask;
        }
        (slot, None)
    }

    /// A new word: the first bytes of `text`.
    fn add(&mut self, slot: usize, key: Key, text: &str, length: usize, shape: Shape) -> Word {
        let start = self.bytes.len();
        self.bytes.push_str(text);
        self.bytes.truncate(start + length);
        self.words.push(Entry { hash: key.hash, head: key.head, start: start as u32, length: length as u32, shape });
        self.slots[slot] = self.words.len() as u32;
        let word = Word((KNOWN.len() + self.words.len()) as u32 - 1);
        if self.words.len() * 2 > self.slots.len() {
            self.spread();
        }
        word
    }

    /// A word with a small letter for its first.
    pub fn small(&mut self, word: Word) -> Word {
        let &Entry { head: [first, second, third], length, .. } = self.entry(word);
        if length as usize > HEAD {
            let small = super::words::uncapitalized(self.str(word));
            return self.word(&small);
        }
        self.headed([first | 0x20, second, third], length as usize).unwrap_or(w::NOTHING)
    }

    /// Doubles the slots.
    fn spread(&mut self) {
        let mask = self.slots.len() * 2 - 1;
        self.slots.clear();
        self.slots.resize(mask + 1, 0);
        for (at, entry) in self.words.iter().enumerate() {
            let mut slot = entry.hash as usize & mask;
            while self.slots[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            self.slots[slot] = at as u32 + 1;
        }
    }

    /// The word of the vocabulary a text is, [`w::NOTHING`] for any other.
    pub fn known(&self, text: &str) -> Word {
        let rest = text.as_bytes().get(HEAD..).unwrap_or_default();
        known(Key::of(text.as_bytes()), text.len(), rest).unwrap_or(w::NOTHING)
    }

    /// Bytes as a word: nothing if they are no text or too many.
    pub fn short(&mut self, text: &[u8]) -> Word {
        match std::str::from_utf8(text) {
            Ok(text) if text.len() <= LONGEST => self.word(text),
            _ => w::NOTHING,
        }
    }

    /// A text of the input as a word: nothing if it is too long for one.
    #[inline]
    pub fn read(&mut self, source: Source<'_>, text: Text) -> Word {
        let known = self.read[text.index()];
        if known & WHOLE == 0 { Word(known) } else { self.read_first(source, text) }
    }

    fn read_first(&mut self, source: Source<'_>, text: Text) -> Word {
        if self.read[text.index()] == UNREAD {
            let bytes = source.bytes(text);
            self.read[text.index()] = if bytes.len() <= HEAD {
                self.headed(head(bytes), bytes.len()).unwrap_or(w::NOTHING).0
            } else if bytes.len() <= LONGEST {
                self.short(bytes).0
            } else {
                match std::str::from_utf8(bytes) {
                    Ok(name) if super::words::legal(bytes) => self.word(name).0 | WHOLE,
                    _ => NO_WORD,
                }
            };
        }
        let read = self.read[text.index()];
        if read & WHOLE == 0 { Word(read) } else { w::NOTHING }
    }

    /// A text of the input that is no word: a name with nothing to say.
    pub fn hide(&mut self, text: Text) {
        self.read[text.index()] = NO_WORD;
    }

    /// A text of the input as a name, however long, if it is one.
    pub fn spelled(&mut self, source: Source<'_>, text: Text) -> Option<Word> {
        self.read(source, text);
        let word = match self.read[text.index()] {
            NO_WORD => return None,
            word => Word(word & !WHOLE),
        };
        self.is(word, LEGAL).then_some(word)
    }

    /// A name that is put together from others, if `write` says it is one.
    pub fn draft(&mut self, write: impl FnOnce(&Self, &mut String) -> bool) -> Option<Word> {
        let mut draft = std::mem::take(&mut self.draft);
        draft.clear();
        let word = if write(self, &mut draft) { Some(self.word(&draft)) } else { None };
        self.draft = draft;
        word
    }

    /// What `work` derives from a word, which depends on nothing else.
    pub fn derived(&mut self, by: By, word: Word, work: impl FnOnce(&mut Self, Word) -> Option<Own>) -> Option<Own> {
        let at = (word.0 as usize ^ by as usize * 37) % MEMOS;
        let memo = self.memos[at];
        if memo.word == word && memo.by == by {
            return memo.own;
        }
        let own = work(self, word);
        self.memos[at] = Memo { word, by, own };
        own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Texts of every length that differ in one byte are different words, and
    /// each is found again; a small first letter makes the word it spells.
    #[test]
    fn a_word_is_all_of_its_text() {
        let mut pool = Pool::default();
        let mut words = Vec::new();
        for length in 1..=60 {
            for changed in 0..length {
                let mut text = "Z".repeat(length);
                text.replace_range(changed..=changed, "Q");
                words.push((pool.word(&text), text));
            }
        }
        for (at, (word, text)) in words.iter().enumerate() {
            assert_eq!((pool.word(text), pool.str(*word)), (*word, text.as_str()));
            assert_eq!(word.0 as usize, KNOWN.len() + at);
            let small = pool.small(*word);
            assert_eq!(pool.str(small), super::super::words::uncapitalized(text));
        }
        for (at, text) in KNOWN.iter().enumerate() {
            assert_eq!(pool.word(text), Word(at as u32), "{text} is there twice");
            assert_eq!(pool.is(Word(at as u32), LEGAL), super::super::words::legal(text.as_bytes()), "{text}");
        }
    }

    #[test]
    fn what_a_word_looks_like() {
        let mut pool = Pool::default();
        for text in ["a", "A", "Position", "v12", "p", "part2", "MAX_SPEED", "x y", "2d", "_", "_x", "UIStroke", "\0", "a\0", "é", "aé"]
        {
            let word = pool.word(text);
            assert_eq!((pool.entry(word).shape, pool.str(word)), (shape(text.as_bytes()), text), "{text}");
        }
        assert_eq!(pool.short(b"\xff"), w::NOTHING);
    }

    #[test]
    fn a_word_starts_as_it_is_spelled() {
        let mut pool = Pool::default();
        for (text, start, does) in [
            ("GetPlayers", "Get", true),
            ("Get", "Get", true),
            ("Ge", "Get", false),
            ("FindFirstChild", "FindFirst", true),
            ("FindFirChild", "FindFirst", false),
        ] {
            let word = pool.word(text);
            assert_eq!(pool.starts(word, Start::of(start)), does, "{text}");
        }
    }
}
