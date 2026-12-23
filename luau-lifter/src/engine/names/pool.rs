//! The words of a script, each once: two words are the same if their numbers
//! are. The words the rules know ([`super::vocabulary`]) have the first
//! numbers, in every script the same, so a rule compares a number and never
//! text. What is derived from a word (its camel case, the noun a callee is
//! named for) is worked out once and noted beside it.

use super::vocabulary::{self as w, KNOWN};
use crate::engine::tree::{Text, Tree};

/// A word of the [`Pool`]: equal numbers are equal words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::engine::names) struct Word(pub u32);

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
/// Starts with a capital.
pub(super) const CAPITALIZED: Shape = 1;
/// A name of Luau, no keyword.
pub(super) const LEGAL: Shape = 1 << 1;
/// Ends in a digit.
pub(super) const COUNTED: Shape = 1 << 2;
/// `v`, `p`, counted or not: the variables nothing is known of.
pub(super) const GENERATED: Shape = 1 << 3;
/// It has small letters, capitals, `_`, digits, anything else.
pub(super) const SMALL: Shape = 1 << 4;
pub(super) const CAPITAL: Shape = 1 << 5;
pub(super) const SCORE: Shape = 1 << 6;
/// Starts with a small letter.
pub(super) const UNCAPITALIZED: Shape = 1 << 7;
/// No longer than [`LONGEST`].
pub(super) const SHORT: Shape = 1 << 8;
const DIGIT: Shape = 1 << 9;
const OTHER: Shape = 1 << 10;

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

fn shape(text: &[u8]) -> Shape {
    let [first, rest @ ..] = text else { return 0 };
    let class = |byte: &u8| CLASSES[usize::from(*byte)];
    let has = text.iter().fold(0, |has, byte| has | class(byte));
    let mut shape = has;
    match class(first) {
        CAPITAL => shape |= CAPITALIZED,
        SMALL => shape |= UNCAPITALIZED,
        _ => {}
    }
    if text.len() <= LONGEST {
        shape |= SHORT;
    }
    if text.last().is_some_and(u8::is_ascii_digit) {
        shape |= COUNTED;
    }
    if has & OTHER == 0 && super::words::legal(text) {
        shape |= LEGAL;
    }
    if matches!(first, b'v' | b'p') && rest.iter().all(u8::is_ascii_digit) {
        shape |= GENERATED;
    }
    shape
}

/// Of a text, eight bytes at a time. The table of [`super::learned`] is hashed
/// with it when the program is built.
pub(super) const fn hash(text: &[u8]) -> u64 {
    let mut hash = text.len() as u64;
    let mut rest = text;
    while let Some((eight, after)) = rest.split_first_chunk() {
        hash = mixed(hash, u64::from_le_bytes(*eight));
        rest = after;
    }
    let mut last = 0;
    while let [byte, after @ ..] = rest {
        last = last << 8 | *byte as u64;
        rest = after;
    }
    let hash = mixed(hash, last);
    hash ^ hash >> 32
}

pub(super) const fn mixed(hash: u64, more: u64) -> u64 {
    (hash.rotate_left(5) ^ more).wrapping_mul(0x517c_c1b7_2722_0a95)
}

struct Info {
    hash: u64,
    /// Its place in [`Pool::bytes`].
    start: u32,
    length: u32,
    shape: Shape,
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
#[derive(Clone, Copy, Debug)]
pub(super) enum By {
    Kept,
    Camel,
    Key,
    Field,
    Class,
    Getter,
    Maker,
    Element,
    Many,
    Setter,
    Variable,
    Global,
    Member,
    Method,
}

const BYS: usize = By::Method as usize + 1;

/// An answer that was given before.
#[derive(Clone, Copy)]
struct Memo {
    name: Word,
    rank: u8,
    noun: bool,
    state: State,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Unasked,
    Nothing,
    Something,
}

const UNASKED: Memo = Memo { name: w::NOTHING, rank: 0, noun: false, state: State::Unasked };

pub(super) struct Pool {
    words: Vec<Info>,
    bytes: String,
    /// Open addressing over `words`, one above the index, zero for free.
    slots: Vec<u32>,
    /// By [`Text`]: the word it is, with [`WHOLE`] if that is only good as a
    /// recorded name.
    read: Vec<u32>,
    /// Beside `words`: the text that spells it, or [`u32::MAX`].
    texts: Vec<u32>,
    /// By [`By`], beside `words` as far as was asked.
    memos: [Vec<Memo>; BYS],
    /// The answers for words of the vocabulary that are words of the script.
    borrowed: Vec<(By, Word)>,
    /// Where names are put together.
    draft: String,
}

/// Set in [`Pool::read`]: a name longer than [`LONGEST`], or a text that is
/// not read yet or no word at all.
const WHOLE: u32 = 1 << 31;
const UNREAD: u32 = u32::MAX;
const NO_WORD: u32 = u32::MAX - 1;

impl Default for Pool {
    fn default() -> Self {
        let mut pool = Self {
            words: Vec::with_capacity(KNOWN.len() * 2),
            bytes: String::with_capacity(KNOWN.len() * 16),
            slots: vec![0; KNOWN.len().next_power_of_two() * 4],
            read: Vec::new(),
            texts: Vec::with_capacity(KNOWN.len() * 2),
            memos: [const { Vec::new() }; BYS],
            borrowed: Vec::new(),
            draft: String::new(),
        };
        for (index, word) in KNOWN.iter().enumerate() {
            assert_eq!(pool.word(word), Word(index as u32), "{word} is there twice");
        }
        pool
    }
}

impl Pool {
    /// Forgets the last script: only the vocabulary is left, and what is known
    /// of it.
    pub fn begin(&mut self, source: Source<'_>) {
        self.forget();
        self.texts.fill(u32::MAX);
        self.read.clear();
        self.read.resize(source.texts(), UNREAD);
    }

    /// Forgets all words but those of the vocabulary.
    pub fn forget(&mut self) {
        if self.words.len() == KNOWN.len() {
            return;
        }
        let mask = self.slots.len() - 1;
        for (index, info) in self.words.iter().enumerate().skip(KNOWN.len()) {
            let mut slot = info.hash as usize & mask;
            while self.slots[slot] != index as u32 + 1 {
                slot = (slot + 1) & mask;
            }
            self.slots[slot] = 0;
        }
        self.bytes.truncate(self.words[KNOWN.len()].start as usize);
        self.words.truncate(KNOWN.len());
        self.texts.truncate(KNOWN.len());
        for (by, word) in self.borrowed.drain(..) {
            self.memos[by as usize][word.0 as usize] = UNASKED;
        }
        for memos in &mut self.memos {
            memos.truncate(KNOWN.len());
        }
    }

    pub fn str(&self, word: Word) -> &str {
        let info = &self.words[word.0 as usize];
        &self.bytes[info.start as usize..(info.start + info.length) as usize]
    }

    pub fn shape(&self, word: Word) -> Shape {
        self.words[word.0 as usize].shape
    }

    /// Whether a word has all of some looks.
    pub fn is(&self, word: Word, shape: Shape) -> bool {
        self.shape(word) & shape == shape
    }

    pub fn hash_of(&self, word: Word) -> u64 {
        self.words[word.0 as usize].hash
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// Where a text is, or the free slot it would take.
    fn slot(&self, text: &str, hash: u64) -> (usize, Option<Word>) {
        let mask = self.slots.len() - 1;
        let mut slot = hash as usize & mask;
        while let Some(index) = self.slots[slot].checked_sub(1) {
            if self.words[index as usize].hash == hash && self.str(Word(index)) == text {
                return (slot, Some(Word(index)));
            }
            slot = (slot + 1) & mask;
        }
        (slot, None)
    }

    pub fn word(&mut self, text: &str) -> Word {
        let hash = hash(text.as_bytes());
        let (slot, known) = self.slot(text, hash);
        if let Some(known) = known {
            return known;
        }
        let word = Word(self.words.len() as u32);
        let start = self.bytes.len() as u32;
        self.bytes.push_str(text);
        self.words.push(Info { hash, start, length: text.len() as u32, shape: shape(text.as_bytes()) });
        self.texts.push(u32::MAX);
        self.slots[slot] = word.0 + 1;
        if self.words.len() * 2 > self.slots.len() {
            self.spread();
        }
        word
    }

    /// Doubles the slots.
    fn spread(&mut self) {
        let mask = self.slots.len() * 2 - 1;
        self.slots.clear();
        self.slots.resize(mask + 1, 0);
        for (index, info) in self.words.iter().enumerate() {
            let mut slot = info.hash as usize & mask;
            while self.slots[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            self.slots[slot] = index as u32 + 1;
        }
    }

    /// The word of the vocabulary a text is, [`w::NOTHING`] for any other.
    pub fn known(&self, text: &str) -> Word {
        let (_, word) = self.slot(text, hash(text.as_bytes()));
        word.filter(|word| (word.0 as usize) < KNOWN.len()).unwrap_or(w::NOTHING)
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
            let short = bytes.len() <= LONGEST;
            let legal = short || super::words::legal(bytes);
            self.read[text.index()] = match std::str::from_utf8(bytes) {
                Ok(name) if legal => {
                    let word = self.word(name);
                    let spelled = &mut self.texts[word.0 as usize];
                    if *spelled == u32::MAX {
                        *spelled = text.0;
                    }
                    word.0 | if short { 0 } else { WHOLE }
                }
                _ if short => w::NOTHING.0,
                _ => NO_WORD,
            };
        }
        let read = self.read[text.index()];
        if read & WHOLE == 0 { Word(read) } else { w::NOTHING }
    }

    /// A text of the input as a name, however long, if it is one.
    pub fn spelled(&mut self, source: Source<'_>, text: Text) -> Option<Word> {
        self.read(source, text);
        match self.read[text.index()] {
            NO_WORD => None,
            word => Some(Word(word & !WHOLE)).filter(|&word| self.is(word, LEGAL)),
        }
    }

    /// The text that spells a word: one of the input, or a new one.
    pub fn text(&mut self, word: Word, new: impl FnOnce(&str) -> Text) -> Text {
        match self.texts[word.0 as usize] {
            u32::MAX => {
                let text = new(self.str(word));
                self.texts[word.0 as usize] = text.0;
                text
            }
            known => Text(known),
        }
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
        let at = word.0 as usize;
        match self.memos[by as usize].get(at) {
            Some(&Memo { name, rank, noun, state: State::Something }) => return Some(Own { name, rank, noun }),
            Some(Memo { state: State::Nothing, .. }) => return None,
            _ => {}
        }
        let own = work(self, word);
        let memos = &mut self.memos[by as usize];
        if memos.len() <= at {
            memos.resize(self.words.len(), UNASKED);
        }
        memos[at] = match own {
            Some(Own { name, rank, noun }) => {
                if at < KNOWN.len() && name.0 as usize >= KNOWN.len() {
                    self.borrowed.push((by, word));
                }
                Memo { name, rank, noun, state: State::Something }
            }
            None => Memo { state: State::Nothing, ..UNASKED },
        };
        own
    }
}
