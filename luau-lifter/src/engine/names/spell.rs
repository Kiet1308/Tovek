//! How each name is written so that it means its variable everywhere it is
//! printed. Scopes nest, so one walk in the order of declaration decides: a
//! name is free for a variable if
//!
//! * no variable that is still in scope has it, or that one is of a function
//!   around this one, which never reads it, or it was recorded with this name
//!   and is not used until the new one ends;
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
    uses::{self, Declared, Home},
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
    /// One above the first event in [`Workspace::events`] that is not over yet:
    /// it is used as a global, a variable that was recorded with it is declared.
    globals: u32,
    recorded: u32,
    /// The text that spells it.
    text: Option<Text>,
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
    /// Beside the variables of the tree: the place of its name in `names`.
    spelled: Vec<u32>,
    /// By word.
    names: Sparse<Name>,
    /// When something happens to a name, and one above the next event of it.
    events: Vec<(u32, u32)>,
    /// Who cannot be called what.
    banned: Vec<(Word, Local)>,
    open: Vec<Open>,
}

impl Workspace {
    /// What a variable is called at last.
    pub fn word(&self, local: Local) -> Word {
        Word(self.names.number(self.spelled[local.index()]))
    }

    /// The texts of all names. `new` makes one that the script has not.
    pub fn texts(&mut self, mut new: impl FnMut(Word) -> Text) -> Vec<Text> {
        let names = &mut self.names;
        self.spelled.iter().map(|&place| text(names, place, &mut new)).collect()
    }

    pub fn text(&mut self, word: Word, mut new: impl FnMut(Word) -> Text) -> Text {
        let place = self.names.place(word.0, Name::default());
        text(&mut self.names, place, &mut new)
    }
}

fn text(names: &mut Sparse<Name>, place: u32, new: &mut impl FnMut(Word) -> Text) -> Text {
    let word = Word(names.number(place));
    *names.at(place).text.get_or_insert_with(|| new(word))
}

struct Speller<'n, 'w> {
    namer: &'n mut Namer<'w>,
    on: &'n mut Workspace,
    unique: bool,
    vector3: bool,
}

/// Spells every variable. The functions that are written as methods, or none if
/// no names are right.
pub(super) fn spell(namer: &mut Namer<'_>, work: &mut Workspace, unique: bool, vector3: bool) -> Option<Vec<FnId>> {
    work.banned.clear();
    let census = namer.census;
    let words: Vec<_> = census.classes.iter().map(|class| class_name(namer, class)).collect();
    loop {
        let methods = spell_all(namer, work, unique, vector3);
        // Where the variable of a class is called otherwise, the class keeps its
        // name in a block of its own, and nothing else has that within.
        let before = work.banned.len();
        for (&Declared { local, start, end, .. }, &(text, word)) in census.classes.iter().zip(&words) {
            let Some(word) = word.filter(|&word| local.0 != u32::MAX && work.word(local) != word) else { continue };
            let within = |at: u32| (start..end).contains(&at);
            let spelled = |text| namer.source.bytes(text);
            if census.globals.iter().any(|&(global, at)| within(at) && spelled(global) == spelled(text)) {
                return None;
            }
            for &local in &census.order {
                if work.word(local) == word
                    && census.bindings[local.index()].visible < start
                    && census.uses(local).iter().any(|used| within(used.at))
                {
                    work.banned.push((word, local));
                }
            }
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

fn spell_all(namer: &mut Namer<'_>, work: &mut Workspace, unique: bool, vector3: bool) -> Vec<FnId> {
    work.names.clear();
    work.open.clear();
    work.events.clear();
    let nothing = work.names.place(w::v.0, Name::default());
    work.spelled.clear();
    work.spelled.resize(namer.tree.locals.len(), nothing);
    let mut speller = Speller { namer, on: work, unique, vector3 };
    speller.gather();
    let census = speller.namer.census;
    let mut methods = Vec::new();
    let unread = *speller.name(w::UNREAD);
    let unread = !unread.blocked && unread.globals == 0;
    for &local in &census.order {
        speller.close(local);
        let binding = speller.namer.binding(local);
        if binding.home == Home::Parameter(0) {
            let function = FnId(binding.function);
            let receiver = speller.namer.on.receivers[function.index()];
            let is_self = match receiver {
                Receiver::None => false,
                Receiver::Worked => speller.namer.on.named[local.index()].rank < own::MEANINGFUL,
                Receiver::Named | Receiver::Method => true,
            };
            if is_self && speller.try_take(local, w::SELF, true) {
                if receiver == Receiver::Method {
                    methods.push(function);
                }
                continue;
            }
        }
        let named = speller.namer.on.named[local.index()];
        if speller.namer.tree.locals[local.index()].exported {
            // Nothing else has its name.
            let place = speller.place(named.name);
            speller.take(local, place, None);
        } else if named.rank >= FUNCTION {
            speller.settle(local, named.name, named.rank == RECORDED);
        } else if unread && binding.unread() {
            match speller.unread(local) {
                Some(name) => speller.settle(local, name, false),
                None => speller.on.spelled[local.index()] = speller.place(w::UNREAD),
            }
        } else {
            speller.guess(local);
        }
    }
    methods
}

impl Speller<'_, '_> {
    fn place(&mut self, word: Word) -> u32 {
        self.on.names.place(word.0, Name::default())
    }

    fn name(&mut self, word: Word) -> &mut Name {
        self.on.names.of(word.0, Name::default())
    }

    /// Notes the uses of globals and the recorded names, the last ones first.
    fn gather(&mut self) {
        let census = self.namer.census;
        let mut missing = false;
        for &(text, time) in census.globals.iter().rev() {
            let Some(word) = self.namer.pool.spelled(self.namer.source, text) else {
                missing = true;
                continue;
            };
            let name = self.on.names.of(word.0, Name::default());
            self.on.events.push((time, name.globals));
            (name.globals, name.text) = (self.on.events.len() as u32, Some(text));
        }
        // `getfenv(1)["not a name"]`.
        if missing {
            self.block(w::getfenv);
        }
        for &exported in &self.namer.tree.exported {
            if let Some(word) = self.namer.pool.spelled(self.namer.source, exported) {
                self.block(word);
            }
        }
        // A vector constant is printed as a call of one of the two: three
        // numbers make a `Vector3` in a game.
        if census.vectors {
            let wide = self.namer.tree.vectors.iter().any(|parts| parts[3] != 0.0);
            if !self.vector3 || wide {
                self.block(w::vector);
            }
            if self.vector3 {
                self.block(w::Vector3);
            }
        }
        for &(local, text) in self.namer.on.recorded.iter().rev() {
            let word = self.namer.on.named[local.index()].name;
            let name = self.on.names.of(word.0, Name::default());
            self.on.events.push((self.namer.binding(local).visible, name.recorded));
            (name.recorded, name.text) = (self.on.events.len() as u32, Some(text));
        }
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

    /// Whether a variable can have the name at a place.
    fn free(&mut self, place: u32, local: Local, recorded: bool) -> bool {
        let binding = self.namer.binding(local);
        let name = self.on.names.at(place);
        // Variables come in the order they are declared: what is over for one is
        // over for all behind it.
        let within = |next: &mut u32| {
            while let Some(at) = next.checked_sub(1) {
                let (time, later) = self.on.events[at as usize];
                if time >= binding.visible {
                    return time <= binding.end;
                }
                *next = later;
            }
            false
        };
        let used = within(&mut name.globals);
        let below = within(&mut name.recorded);
        let name = *name;
        let loops = matches!(binding.home, Home::Counter(_) | Home::Each(..));
        if name.blocked || used || self.unique && name.used && !loops || self.on.banned.contains(&(Word(self.on.names.number(place)), local)) {
            return false;
        }
        if name.holder != 0 {
            let holder = self.namer.binding(Local(name.holder - 1));
            let uses = self.namer.census.uses(Local(name.holder - 1));
            let unused = |from, to| uses.get(uses.partition_point(|used| used.at < from)).is_none_or(|used| used.at > to);
            // The object a method makes is `self` where nothing reads its own.
            let idle = uses.is_empty()
                && holder.home == Home::Parameter(0)
                && self.namer.on.receivers[holder.function as usize] == Receiver::Method;
            // A function that never reads the variable around it may have one of
            // its own. The name of a function always means that.
            let within = &self.namer.census.functions[binding.function as usize];
            let own = || {
                !self.unique
                    && holder.function != binding.function
                    && !holder.has(uses::FUNCTION)
                    && unused(within.visible, within.end)
            };
            if !((recorded || idle) && unused(binding.visible, binding.end) || own()) {
                return false;
            }
        }
        recorded || !below || self.namer.on.named[local.index()].rank >= FUNCTION
    }

    fn take(&mut self, local: Local, place: u32, counted: Option<(u32, u32)>) {
        let end = self.namer.binding(local).end;
        let name = self.on.names.at(place);
        name.used = true;
        let outer = std::mem::replace(&mut name.holder, local.0 + 1);
        self.on.open.push(Open { end, name: place, outer, counted });
        self.on.spelled[local.index()] = place;
    }

    /// Takes a name, or nothing if it is not free.
    fn try_take(&mut self, local: Local, word: Word, recorded: bool) -> bool {
        let place = self.place(word);
        let free = self.free(place, local, recorded);
        if free {
            self.take(local, place, None);
        }
        free
    }

    /// Takes the name, or the first free one with a number.
    fn settle(&mut self, local: Local, base: Word, recorded: bool) {
        if !self.try_take(local, base, recorded) {
            self.count(local, base);
        }
    }

    fn count(&mut self, local: Local, base: Word) {
        let base_place = self.place(base);
        let mut number = self.on.names.at(base_place).next;
        loop {
            let word = counted(self.namer.pool, base, number + 2);
            let place = self.place(word);
            // `Color`, `Color2`, and not `Color3`.
            if !words::builtin(word) && self.free(place, local, false) {
                self.on.names.at(base_place).next = number + 1;
                return self.take(local, place, Some((base_place, number)));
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
                self.namer.arguments(value).first().is_some_and(|&name| self.namer.literal(name).is_some())
            }
            Is::Field { .. } => true,
            _ => false,
        }
    }

    fn guess(&mut self, local: Local) {
        let binding = self.namer.binding(local);
        let named = self.namer.on.named[local.index()];
        let mut base = if named.rank == 0 || matches!(named.name, w::a | w::b) && self.stands_alone(local) {
            if binding.home.is_parameter() { w::p } else { w::v }
        } else {
            self.beside_builtins(local, named.name)
        };
        if self.try_take(local, base, false) {
            return;
        }
        if base == w::i && matches!(binding.home, Home::Counter(_) | Home::Each(..)) {
            for free in [w::j, w::k] {
                if self.try_take(local, free, false) {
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
            if self.try_take(local, base, false) {
                return;
            }
        }
        if binding.only != NONE && named.rank != 0 {
            let private = self.private(binding.only, name);
            let qualified = self.qualified(binding.only, name);
            for other in [private, qualified].into_iter().flatten() {
                if self.try_take(local, other, false) {
                    return;
                }
            }
        }
        self.count(local, base);
    }

    /// Whether `b` has no `a` beside it: something else named that one.
    fn stands_alone(&self, local: Local) -> bool {
        let tree = self.namer.tree;
        let binding = self.namer.binding(local);
        let parameters = &tree.bindings[tree.functions[binding.function as usize].parameters.range()];
        binding.home.is_parameter()
            && parameters.iter().filter(|other| matches!(self.namer.on.named[other.index()].name, w::a | w::b)).count() < 2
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
