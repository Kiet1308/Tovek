//! Names of a public library that are one letter. `v`, `t` and `k` tell nobody
//! but their author what a thing is, so a word the rules have for it is easier to
//! read: `item`, `list`, `key`. The letter stays where they have none, and where
//! it is a word of its own.

use super::{
    Named, Namer, RECORDED, Reason,
    learned::HOW_MADE,
    links,
    uses::Home,
    vocabulary as w, words,
};
use crate::engine::tree::Local;

/// `a` and `b` are two of a kind: both have a word, or none has. What some call
/// passes there is no word for what a function takes two of.
const PAIR: u8 = 4 | 64 | 128;

impl Namer<'_> {
    /// Gives back the letters that say as much as what the rules have found.
    pub(super) fn letters(&mut self) {
        let letters = std::mem::take(&mut self.on.letters);
        if letters.is_empty() {
            return;
        }
        // By function: which parts of a color are in it, `a`, and whether `a` or `b` stays.
        let mut beside = vec![0u8; self.tree.functions.len()];
        for &(local, text) in &letters {
            let name = self.text(text);
            let has_own = || self.has_word(local) && self.on.named[local.index()].why != Reason::Call;
            let bit = match name {
                w::r => 1,
                w::g => 2,
                w::b if has_own() => 4,
                w::b => 4 | 128,
                w::R => 8,
                w::G => 16,
                w::B => 32,
                w::a if has_own() => 64,
                w::a => 64 | 128,
                _ => 0,
            };
            beside[self.binding(local).function as usize] |= bit;
        }
        for &(local, text) in &letters {
            let name = self.text(text);
            let beside = beside[self.binding(local).function as usize];
            let is_word = match name {
                w::x | w::y | w::z | w::X | w::Y | w::Z => true,
                // `b` of `(t, b, c, d)` is no color.
                w::r | w::g | w::b if beside & 7 == 7 => true,
                w::R | w::G | w::B => beside & 56 == 56,
                w::a | w::b => beside & PAIR == PAIR,
                _ => false,
            };
            if is_word || !self.has_word(local) {
                self.rename(local, Named { name, rank: RECORDED, noun: true, why: Reason::Library });
                self.on.recorded.push((local, text));
            }
        }
        // As they are declared.
        let bindings = &self.census.bindings;
        self.on.recorded.sort_by_key(|&(local, _)| bindings[local.index()].visible);
        // What is passed there has the same name if nothing else says one.
        let named = &self.on.named;
        self.on.open.retain(|local| named[local.index()].rank == 0 || matches!(named[local.index()].name, w::a | w::b));
        links::follow(self);
        self.on.letters = letters;
    }

    /// Whether the rules have a word for a variable that says more than a letter.
    fn has_word(&self, local: Local) -> bool {
        let binding = self.binding(local);
        let Named { name, rank, .. } = self.on.named[local.index()];
        // `_` says that nothing reads it, but for what a loop counts.
        if binding.unread() && !matches!(binding.home, Home::Counter(_)) {
            return true;
        }
        // Nor is one made of another letter: `currentH2`.
        let says = !matches!(words::uncounted(self.pool.str(name)).as_bytes(), [] | [_] | [.., b'a'..=b'z', b'A'..=b'W']);
        rank > HOW_MADE && says
    }
}
