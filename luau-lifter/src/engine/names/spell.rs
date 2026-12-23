//! How each name is written so that it means its variable everywhere it is
//! printed. Scopes nest, so one walk in the order of declaration decides: a
//! name is free for a variable if
//!
//! * no variable that is still in scope has it, or that one was recorded with
//!   this name and is not used until the new one ends;
//! * no global of that name is used while the variable is in scope, and
//!   nothing prints one that has no node ([`Speller::block`]);
//! * for a guess, no variable below it was recorded with it: the guess yields.
//!
//! A name that is taken gets its private spelling (`_light` of
//! `self._light`), the name of the thing it was taken from (`rootPartPosition`),
//! or the lowest free number.

use super::{
    FUNCTION, Namer, RECORDED,
    methods::Receiver,
    own::{self, Is, Values},
    pool::{COUNTED, GENERATED, Pool, Sparse, Word},
    uses::{Declared, Home},
    vocabulary as w, words,
};
use crate::engine::tree::{FnId, Id, Local, NONE, Text};

/// What is known of one name.
#[derive(Clone, Copy, Default)]
struct Name {
    /// One above the innermost variable in scope that has it.
    holder: u32,
    /// The first number that may be free behind it, less two.
    next: u32,
    /// Runs of [`Workspace::globals`] and [`Workspace::recorded`].
    globals: (u32, u32),
    recorded: (u32, u32),
    blocked: bool,
    /// Some variable of the file had it.
    used: bool,
}

struct Open {
    end: u32,
    /// The place of its name in [`Workspace::names`].
    name: u32,
    /// Who had the name before.
    outer: u32,
    /// The place of the name before its number, and the number less two.
    counted: Option<(u32, u32)>,
}

/// Storage that goes from script to script.
#[derive(Default)]
pub(super) struct Workspace {
    /// Beside the variables of the tree: how each is spelled.
    pub spelled: Vec<Word>,
    /// By word.
    names: Sparse<Name>,
    /// When each name is used as a global, and when a variable that was
    /// recorded with it is declared.
    globals: Vec<u32>,
    recorded: Vec<u32>,
    events: Vec<(Word, u32)>,
    /// Who cannot be called what.
    banned: Vec<(Word, Local)>,
    open: Vec<Open>,
}

struct Speller<'n, 'w> {
    namer: &'n mut Namer<'w>,
    on: &'n mut Workspace,
    unique: bool,
}

/// Spells every variable. The functions that are written as methods, or none if
/// no names are right.
pub(super) fn spell(namer: &mut Namer<'_>, work: &mut Workspace, unique: bool) -> Option<Vec<FnId>> {
    work.banned.clear();
    let census = namer.census;
    let words: Vec<_> = census.classes.iter().map(|class| class_name(namer, class)).collect();
    loop {
        let methods = spell_all(namer, work, unique);
        // Where the variable of a class is called otherwise, the class keeps its
        // name in a block of its own, and nothing else has that within.
        let before = work.banned.len();
        for (&Declared { local, start, end, .. }, &(text, word)) in census.classes.iter().zip(&words) {
            let Some(word) = word.filter(|&word| local.0 != u32::MAX && work.spelled[local.index()] != word) else { continue };
            let within = |at: u32| (start..end).contains(&at);
            let spelled = |text| namer.source.bytes(text);
            if census.globals.iter().any(|&(global, at)| within(at) && spelled(global) == spelled(text)) {
                return None;
            }
            work.banned.extend(census.order.iter().filter_map(|&local| {
                let hidden = work.spelled[local.index()] == word
                    && census.bindings[local.index()].visible < start
                    && census.uses(local).iter().any(|used| within(used.at));
                hidden.then_some((word, local))
            }));
        }
        if work.banned.len() == before {
            return Some(methods);
        }
    }
}

fn class_name(namer: &mut Namer<'_>, declared: &Declared) -> (Text, Option<Word>) {
    let name = namer.tree.classes[declared.class as usize].name;
    (name, namer.pool.spelled(namer.source, name))
}

fn spell_all(namer: &mut Namer<'_>, work: &mut Workspace, unique: bool) -> Vec<FnId> {
    work.spelled.clear();
    work.spelled.resize(namer.tree.locals.len(), w::v);
    work.names.clear();
    work.open.clear();
    let mut speller = Speller { namer, on: work, unique };
    speller.gather();
    let census = speller.namer.census;
    let mut methods = Vec::new();
    let unread = *speller.name(w::UNREAD);
    let unread = !unread.blocked && unread.globals.1 == 0;
    for &local in &census.order {
        speller.close(local);
        let binding = speller.namer.binding(local);
        if binding.home == Home::Parameter(0) {
            let function = FnId(binding.function);
            let receiver = speller.namer.on.receivers[function.index()];
            if receiver != Receiver::None && speller.free(w::SELF, local, true) {
                speller.take(local, w::SELF, None);
                if receiver == Receiver::Method {
                    methods.push(function);
                }
                continue;
            }
        }
        let named = speller.namer.on.named[local.index()];
        if named.rank >= FUNCTION {
            speller.settle(local, named.name, named.rank == RECORDED);
        } else if unread && binding.unread() {
            match speller.unread(local) {
                Some(name) => speller.settle(local, name, false),
                None => speller.on.spelled[local.index()] = w::UNREAD,
            }
        } else {
            speller.guess(local);
        }
    }
    methods
}

impl Speller<'_, '_> {
    fn name(&mut self, word: Word) -> &mut Name {
        self.on.names.of(word.0, Name::default())
    }

    /// Sorts the uses of globals and the recorded names by name and time.
    fn gather(&mut self) {
        let census = self.namer.census;
        let mut missing = false;
        self.on.events.clear();
        for &(text, time) in &census.globals {
            match self.namer.pool.spelled(self.namer.source, text) {
                Some(word) => self.on.events.push((word, time)),
                None => missing = true,
            }
        }
        // `getfenv(1)["not a name"]`.
        if missing {
            self.block(w::getfenv);
        }
        // A vector constant is printed as a call of one of the two.
        if census.vectors {
            self.block(w::vector);
            self.block(w::Vector3);
        }
        self.by_name(|name| &mut name.globals, |on| &mut on.globals);
        self.on.events.clear();
        for &local in &census.order {
            let named = self.namer.on.named[local.index()];
            if named.rank >= FUNCTION {
                self.on.events.push((named.name, self.namer.binding(local).visible));
            }
        }
        self.by_name(|name| &mut name.recorded, |on| &mut on.recorded);
    }

    /// Puts the times of each name side by side, still in the order they come in.
    fn by_name(&mut self, run: fn(&mut Name) -> &mut (u32, u32), placed: fn(&mut Workspace) -> &mut Vec<u32>) {
        let events = std::mem::take(&mut self.on.events);
        for &(name, _) in &events {
            run(self.name(name)).1 += 1;
        }
        let mut times = std::mem::take(placed(self.on));
        times.clear();
        // The first place is no event: a run that starts there is not placed.
        times.resize(events.len() + 1, 0);
        let mut free = 1;
        for &(name, time) in &events {
            let run = run(self.name(name));
            if run.0 == 0 {
                (run.0, free, run.1) = (free, free + run.1, 0);
            }
            times[(run.0 + run.1) as usize] = time;
            run.1 += 1;
        }
        *placed(self.on) = times;
        self.on.events = events;
    }

    /// Keeps a global free in the whole file: it is printed without a node.
    fn block(&mut self, name: Word) {
        self.name(name).blocked = true;
    }

    /// Ends the scopes of the variables that cannot be seen where `local` is.
    fn close(&mut self, local: Local) {
        let visible = self.namer.binding(local).visible;
        while let Some(open) = self.on.open.pop_if(|open| open.end < visible) {
            self.on.names.at(open.name).holder = open.outer;
            if let Some((base, number)) = open.counted
                && !self.unique
            {
                let next = &mut self.on.names.at(base).next;
                *next = number.min(*next);
            }
        }
    }

    fn free(&mut self, word: Word, local: Local, recorded: bool) -> bool {
        let binding = self.namer.binding(local);
        let name = *self.name(word);
        let within = |times: &[u32], run: (u32, u32)| {
            let times = &times[run.0 as usize..(run.0 + run.1) as usize];
            times.get(times.partition_point(|&at| at < binding.visible)).is_some_and(|&at| at <= binding.end)
        };
        let loops = matches!(binding.home, Home::Counter(_) | Home::Each(..));
        if name.blocked || self.on.banned.contains(&(word, local)) || self.unique && name.used && !loops || within(&self.on.globals, name.globals) {
            return false;
        }
        if name.holder != 0 {
            let uses = self.namer.census.uses(Local(name.holder - 1));
            let hidden = uses
                .get(uses.partition_point(|used| used.at < binding.visible))
                .is_none_or(|used| used.at > binding.end);
            // The object a method makes is `self` where nothing reads its own.
            let holder = self.namer.binding(Local(name.holder - 1));
            let idle = uses.is_empty()
                && holder.home == Home::Parameter(0)
                && self.namer.on.receivers[holder.function as usize] == Receiver::Method;
            if !(recorded || idle) || !hidden {
                return false;
            }
        }
        recorded || !within(&self.on.recorded, name.recorded) || self.namer.on.named[local.index()].rank >= FUNCTION
    }

    fn take(&mut self, local: Local, word: Word, counted: Option<(u32, u32)>) {
        let end = self.namer.binding(local).end;
        let place = self.on.names.place(word.0, Name::default());
        let name = self.on.names.at(place);
        name.used = true;
        let outer = std::mem::replace(&mut name.holder, local.0 + 1);
        self.on.open.push(Open { end, name: place, outer, counted });
        self.on.spelled[local.index()] = word;
    }

    /// Takes a name, or nothing if it is not free.
    fn try_take(&mut self, local: Local, word: Word) -> bool {
        let free = self.free(word, local, false);
        if free {
            self.take(local, word, None);
        }
        free
    }

    /// Takes the name, or the first free one with a number.
    fn settle(&mut self, local: Local, base: Word, recorded: bool) {
        if self.free(base, local, recorded) {
            return self.take(local, base, None);
        }
        let place = self.on.names.place(base.0, Name::default());
        let mut number = self.on.names.at(place).next;
        loop {
            let word = counted(self.namer.pool, base, number + 2);
            // `Color`, `Color2`, and not `Color3`.
            if !words::builtin(word) && self.free(word, local, false) {
                self.on.names.at(place).next = number + 1;
                return self.take(local, word, Some((place, number)));
            }
            number += 1;
        }
    }

    /// The name of a variable nothing reads, or none for `_`.
    fn unread(&mut self, local: Local) -> Option<Word> {
        let binding = self.namer.binding(local);
        let named = self.namer.on.named[local.index()];
        let Home::Local { top } = binding.home else { return None };
        if binding.only == NONE || named.rank < 50 || !named.noun {
            return None;
        }
        let name = self.beside_builtins(local, named.name);
        if vague(self.namer.pool, name) || own::only_a_type(self.namer, binding.only) {
            return None;
        }
        if top && self.heads(binding.only) {
            return Some(name);
        }
        let text = "_".to_owned() + words::public(self.namer.pool.str(name));
        Some(self.namer.pool.word(&text)).filter(|name| !matches!(*name, w::_G | w::_VERSION | w::_ENV))
    }

    /// Whether the head of a script takes such a value from elsewhere.
    fn heads(&mut self, value: Id) -> bool {
        match self.namer.is(value) {
            Is::Call { callee, count: 1 } => {
                own::loads(self.namer, value)
                    || self.namer.called(callee).is_some_and(|(name, _)| self.namer.pool.requires(name))
            }
            Is::Method { name: w::GetService | w::WaitForChild | w::FindFirstChild | w::FindFirstAncestor, .. } => {
                self.namer.arguments(value).first().is_some_and(|&name| self.namer.string(name).is_some())
            }
            Is::Field { .. } => true,
            _ => false,
        }
    }

    fn guess(&mut self, local: Local) {
        let binding = self.namer.binding(local);
        let named = self.namer.on.named[local.index()];
        let mut base = if named.rank == 0 {
            if binding.home.is_parameter() { w::p } else { w::v }
        } else {
            self.beside_builtins(local, named.name)
        };
        if self.try_take(local, base) {
            return;
        }
        if base == w::i && matches!(binding.home, Home::Counter(_) | Home::Each(..)) {
            for free in [w::j, w::k] {
                if self.try_take(local, free) {
                    return;
                }
            }
        }
        let name = base;
        // `Humanoid` in the head of a script, where that is taken.
        if self.namer.kept_spelling(local).is_some()
            && let Some(other) = self.namer.pool.camel(name)
        {
            base = other;
            if self.try_take(local, base) {
                return;
            }
        }
        if binding.only != NONE && named.rank != 0 {
            let private = self.private(binding.only, name);
            let qualified = self.qualified(binding.only, name);
            for other in [private, qualified].into_iter().flatten() {
                if self.try_take(local, other) {
                    return;
                }
            }
        }
        self.settle(local, base, false);
    }

    /// A guess that is spelled like a builtin takes another word, but for
    /// `local type = type`, which is called what it holds.
    fn beside_builtins(&mut self, local: Local, name: Word) -> Word {
        if !words::builtin(name) {
            return name;
        }
        let only = self.namer.binding(local).only;
        if only != NONE && self.namer.is(only) == Is::Global(name) {
            return name;
        }
        let other = words::beside_builtin(self.namer.pool.str(name));
        let other = self.namer.pool.word(&other);
        if words::builtin(other) { name } else { other }
    }

    /// `_light` of `self._light`, where a visible variable is called `light`.
    fn private(&mut self, value: Id, name: Word) -> Option<Word> {
        let field = match self.namer.is(value) {
            Is::Or(first, _) => first,
            _ => value,
        };
        let Is::Field { key, .. } = self.namer.is(field) else { return None };
        let pool = &mut *self.namer.pool;
        let private = words::public(pool.str(key)).len() != pool.str(key).len() && pool.camel(key) == Some(name);
        private.then(|| {
            let name = "_".to_owned() + pool.str(name);
            pool.word(&name)
        })
    }

    fn qualified(&mut self, value: Id, name: Word) -> Option<Word> {
        if vague(self.namer.pool, name) {
            return None;
        }
        let source = own::source(self.namer, value)?;
        own::qualified(self.namer.pool, source, name)
    }
}

/// `part2` for `part`, `vector2_2` for `vector2`, and `vector_2` for the
/// second `vector`: `vector2` would be a type.
fn counted(pool: &mut Pool, base: Word, number: u32) -> Word {
    let digits = pool.is(base, COUNTED) || matches!(base, w::vector | w::udim);
    let word = pool.draft(|pool, name| {
        name.push_str(pool.str(base));
        if digits {
            name.push('_');
        }
        name.push_str(itoa::Buffer::new().format(number));
        true
    });
    word.expect("written at once")
}

/// Names a number is as good for as anything.
fn vague(pool: &Pool, name: Word) -> bool {
    super::weak(name)
        || pool.is(name, GENERATED)
        || matches!(name, w::UNREAD | w::i | w::j | w::k | w::n | w::x | w::y | w::r#fn | w::key | w::values | w::item)
}
