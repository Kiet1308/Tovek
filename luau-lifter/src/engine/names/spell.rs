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
    FUNCTION, Input, Namer, RECORDED, Word,
    methods::Receiver,
    own::{self, Is, Values},
    uses::{Declared, Home},
    words,
};
use crate::engine::tree::{FnId, Id, Local, NONE};

pub(super) struct Spelled {
    /// Beside the variables of the tree.
    pub names: Vec<Word>,
    pub methods: Vec<FnId>,
}

/// What is known of one name.
#[derive(Clone, Copy, Default)]
struct Name {
    /// One above the innermost variable in scope that has it.
    holder: u32,
    /// The first number that may be free behind it, less two.
    next: u32,
    /// Runs of [`Speller::globals`] and [`Speller::recorded`].
    globals: (u32, u32),
    recorded: (u32, u32),
    blocked: bool,
    /// Some variable of the file had it.
    used: bool,
}

struct Open {
    end: u32,
    name: Word,
    /// Who had the name before.
    outer: u32,
    /// The name before its number, and the number less two.
    counted: Option<(Word, u32)>,
}

struct Speller<'n, 't> {
    namer: &'n mut Namer<'t>,
    banned: &'n [(Word, Local)],
    unique: bool,
    names: Vec<Name>,
    globals: Vec<(Word, u32)>,
    recorded: Vec<(Word, u32)>,
    open: Vec<Open>,
    spelled: Vec<Word>,
}

/// None: no names are right.
pub(super) fn spell(namer: &mut Namer<'_>, input: &Input<'_>) -> Option<Spelled> {
    let mut banned = Vec::new();
    let word = |namer: &mut Namer<'_>, declared: &Declared| {
        let name = namer.tree.classes[declared.class as usize].name;
        namer.pool.spelled(name, namer.tree.text(namer.strings, name))
    };
    let words: Vec<_> = (0..namer.census.classes.len()).map(|at| word(namer, &namer.census.classes[at].clone())).collect();
    loop {
        let spelled = spell_without(namer, input, &banned);
        // Where the variable of a class is called otherwise, the class keeps its
        // name in a block of its own, and nothing else has that within.
        let apart = |(&declared, &word): (&Declared, &Option<Word>)| {
            let name = namer.tree.classes[declared.class as usize].name;
            let word = word.filter(|&word| declared.local.0 != u32::MAX && spelled.names[declared.local.index()] != word)?;
            Some((declared, name, word))
        };
        let before = banned.len();
        for (Declared { start, end, .. }, name, word) in namer.census.classes.iter().zip(&words).filter_map(apart) {
            let within = |at: u32| (start..end).contains(&at);
            let text = |text| namer.tree.text(namer.strings, text);
            if namer.census.globals.iter().any(|&(global, at)| within(at) && text(global) == text(name)) {
                return None;
            }
            banned.extend(namer.census.order.iter().filter_map(|&local| {
                let hidden = spelled.names[local.index()] == word
                    && namer.census.bindings[local.index()].visible < start
                    && namer.census.uses(local).iter().any(|used| within(used.at));
                hidden.then_some((word, local))
            }));
        }
        if banned.len() == before {
            return Some(spelled);
        }
    }
}

/// `banned`: who cannot be called what.
fn spell_without(namer: &mut Namer<'_>, input: &Input<'_>, banned: &[(Word, Local)]) -> Spelled {
    let variable = namer.pool.word("v");
    let mut speller = Speller {
        banned,
        unique: input.unique,
        names: Vec::new(),
        globals: Vec::new(),
        recorded: Vec::new(),
        open: Vec::new(),
        spelled: vec![variable; namer.tree.locals.len()],
        namer,
    };
    speller.gather();
    let mut methods = Vec::new();
    let own = speller.namer.pool.word("self");
    let unread = speller.namer.pool.word("_");
    for at in 0..speller.namer.census.order.len() {
        let local = speller.namer.census.order[at];
        speller.close(local);
        let binding = speller.namer.census.bindings[local.index()];
        if binding.home == Home::Parameter(0) {
            let function = FnId(binding.function);
            let receiver = speller.namer.receivers[function.index()];
            if receiver != Receiver::None && speller.free(own, local, true) {
                speller.take(local, own, None);
                if receiver == Receiver::Method {
                    methods.push(function);
                }
                continue;
            }
        }
        let named = speller.namer.named[local.index()];
        if named.rank >= FUNCTION {
            speller.settle(local, named.name, named.rank == RECORDED);
            continue;
        }
        if speller.namer.unread(local) && !speller.name(unread).blocked && speller.name(unread).globals.1 == 0 {
            match speller.unread(local) {
                Some(name) => {
                    let name = speller.namer.pool.word(name);
                    speller.settle(local, name, false);
                }
                None => speller.spelled[local.index()] = unread,
            }
            continue;
        }
        speller.guess(local);
    }
    Spelled { names: speller.spelled, methods }
}

impl Speller<'_, '_> {
    fn name(&mut self, word: Word) -> &mut Name {
        let at = word.0 as usize;
        if at >= self.names.len() {
            self.names.resize((at + 1).max(self.namer.pool.names.len()), Name::default());
        }
        &mut self.names[at]
    }

    /// Sorts the uses of globals and the recorded names by name and time.
    fn gather(&mut self) {
        let mut missing = false;
        let mut globals = Vec::with_capacity(self.namer.census.globals.len());
        for at in 0..self.namer.census.globals.len() {
            let (text, time) = self.namer.census.globals[at];
            match self.namer.pool.spelled(text, self.namer.tree.text(self.namer.strings, text)) {
                Some(word) => globals.push((word, time)),
                None => missing = true,
            }
        }
        // `getfenv(1)["not a name"]`.
        if missing {
            self.block("getfenv");
        }
        // A vector constant is printed as a call of one of the two.
        if self.namer.census.vectors {
            self.block("vector");
            self.block("Vector3");
        }
        let recorded: Vec<_> = self
            .namer
            .census
            .order
            .iter()
            .filter_map(|local| {
                let named = self.namer.named[local.index()];
                (named.rank >= FUNCTION).then(|| (named.name, self.namer.census.bindings[local.index()].visible))
            })
            .collect();
        self.globals = self.by_name(&globals, |name| &mut name.globals);
        self.recorded = self.by_name(&recorded, |name| &mut name.recorded);
    }

    /// The events of each name side by side, still in the order they come in.
    fn by_name(&mut self, events: &[(Word, u32)], run: fn(&mut Name) -> &mut (u32, u32)) -> Vec<(Word, u32)> {
        for &(name, _) in events {
            run(self.name(name)).1 += 1;
        }
        // The first place is no event: a run that starts there is not placed.
        let mut placed = vec![(Word(0), 0); events.len() + 1];
        let mut free = 1;
        for &event in events {
            let run = run(self.name(event.0));
            if run.0 == 0 {
                (run.0, free, run.1) = (free, free + run.1, 0);
            }
            placed[(run.0 + run.1) as usize] = event;
            run.1 += 1;
        }
        placed
    }

    /// Keeps a global free in the whole file: it is printed without a node.
    fn block(&mut self, name: &'static str) {
        let word = self.namer.pool.word(name);
        self.name(word).blocked = true;
    }

    /// Ends the scopes of the variables that cannot be seen where `local` is.
    fn close(&mut self, local: Local) {
        let visible = self.namer.census.bindings[local.index()].visible;
        while let Some(open) = self.open.pop_if(|open| open.end < visible) {
            self.name(open.name).holder = open.outer;
            if let Some((base, number)) = open.counted
                && !self.unique
            {
                let next = &mut self.name(base).next;
                *next = number.min(*next);
            }
        }
    }

    fn free(&mut self, word: Word, local: Local, recorded: bool) -> bool {
        let binding = self.namer.census.bindings[local.index()];
        let name = *self.name(word);
        let within = |times: &[(Word, u32)], run: (u32, u32)| {
            let times = &times[run.0 as usize..(run.0 + run.1) as usize];
            times.get(times.partition_point(|&(_, at)| at < binding.visible)).is_some_and(|&(_, at)| at <= binding.end)
        };
        let loops = matches!(binding.home, Home::Counter(_) | Home::Each(..));
        if name.blocked || self.banned.contains(&(word, local)) || self.unique && name.used && !loops || within(&self.globals, name.globals) {
            return false;
        }
        if name.holder != 0 {
            let uses = self.namer.census.uses(Local(name.holder - 1));
            let hidden = uses
                .get(uses.partition_point(|used| used.at < binding.visible))
                .is_none_or(|used| used.at > binding.end);
            // The object a method makes is `self` where nothing reads its own.
            let holder = self.namer.census.bindings[name.holder as usize - 1];
            let idle = uses.is_empty()
                && holder.home == Home::Parameter(0)
                && self.namer.receivers[holder.function as usize] == Receiver::Method;
            if !(recorded || idle) || !hidden {
                return false;
            }
        }
        recorded || !within(&self.recorded, name.recorded) || self.namer.named[local.index()].rank >= FUNCTION
    }

    fn take(&mut self, local: Local, word: Word, counted: Option<(Word, u32)>) {
        let end = self.namer.census.bindings[local.index()].end;
        let name = self.name(word);
        name.used = true;
        let outer = std::mem::replace(&mut name.holder, local.0 + 1);
        self.open.push(Open { end, name: word, outer, counted });
        self.spelled[local.index()] = word;
    }

    /// Takes the name, or the first free one with a number.
    fn settle(&mut self, local: Local, base: Word, recorded: bool) {
        if self.free(base, local, recorded) {
            return self.take(local, base, None);
        }
        let mut counted = self.namer.pool.str(base).to_owned();
        if counted.ends_with(|c: char| c.is_ascii_digit()) {
            counted.push('_');
        }
        let length = counted.len();
        let mut number = self.name(base).next;
        loop {
            counted.truncate(length);
            counted.push_str(itoa::Buffer::new().format(number + 2));
            // `Color`, `Color2`, and not `Color3`.
            let builtin = words::builtin(&counted);
            let word = self.namer.pool.word_of(&counted);
            if !builtin && self.free(word, local, false) {
                self.name(base).next = number + 1;
                return self.take(local, word, Some((base, number)));
            }
            number += 1;
        }
    }

    /// The name of a variable nothing reads, or none for `_`.
    fn unread(&mut self, local: Local) -> Option<String> {
        let binding = self.namer.census.bindings[local.index()];
        let named = self.namer.named[local.index()];
        let Home::Local { top } = binding.home else { return None };
        if binding.only == NONE || named.rank < 50 || !named.noun {
            return None;
        }
        let head = match self.namer.is(binding.only) {
            Is::Call { callee, count: 1 } => {
                own::loads(self.namer, binding.only)
                    || self.namer.called(callee).is_some_and(|(name, _)| name.eq_ignore_ascii_case("require"))
            }
            Is::Method { name: "GetService" | "WaitForChild" | "FindFirstChild" | "FindFirstAncestor", .. } => {
                self.namer.arguments(binding.only).first().is_some_and(|&name| self.namer.string(name).is_some())
            }
            Is::Field { .. } => true,
            _ => false,
        };
        let name = self.beside_builtins(local, named.name);
        let name = self.namer.pool.str(name).to_owned();
        if vague(&name) || own::only_a_type(self.namer, binding.only) {
            return None;
        }
        if top && head {
            return Some(name);
        }
        let name = "_".to_owned() + words::public(&name);
        (!matches!(name.as_str(), "_G" | "_VERSION" | "_ENV")).then_some(name)
    }

    fn guess(&mut self, local: Local) {
        let binding = self.namer.census.bindings[local.index()];
        let named = self.namer.named[local.index()];
        let mut base = if named.rank == 0 {
            self.namer.pool.word(if binding.home.is_parameter() { "p" } else { "v" })
        } else {
            self.beside_builtins(local, named.name)
        };
        if self.free(base, local, false) {
            return self.take(local, base, None);
        }
        let name = self.namer.pool.str(base).to_owned();
        if name == "i" && matches!(binding.home, Home::Counter(_) | Home::Each(..)) {
            for free in ["j", "k"] {
                let word = self.namer.pool.word(free);
                if self.free(word, local, false) {
                    return self.take(local, word, None);
                }
            }
        }
        // `Humanoid` in the head of a script, where that is taken.
        if self.namer.kept_spelling(local).is_some()
            && let Some(other) = words::camel(&name)
        {
            base = self.namer.pool.word(other);
            if self.free(base, local, false) {
                return self.take(local, base, None);
            }
        }
        if binding.only != NONE {
            for other in [self.private(binding.only, &name), self.qualified(binding.only, &name)].into_iter().flatten()
            {
                let word = self.namer.pool.word(other);
                if self.free(word, local, false) {
                    return self.take(local, word, None);
                }
            }
        }
        self.settle(local, base, false);
    }

    /// A guess that is spelled like a builtin takes another word, but for
    /// `local type = type`, which is called what it holds.
    fn beside_builtins(&mut self, local: Local, name: Word) -> Word {
        let text = self.namer.pool.str(name);
        if !words::builtin(text) {
            return name;
        }
        let only = self.namer.census.bindings[local.index()].only;
        if only != NONE && matches!(self.namer.is(only), Is::Global(global) if global == text) {
            return name;
        }
        words::beside_builtin(text).map_or(name, |other| self.namer.pool.word(other))
    }

    /// `_light` of `self._light`, where a visible variable is called `light`.
    fn private(&self, value: Id, name: &str) -> Option<String> {
        let field = match self.namer.is(value) {
            Is::Or(first, _) => first,
            _ => value,
        };
        let Is::Field { key, .. } = self.namer.is(field) else { return None };
        let key = key;
        (words::public(key) != key && words::camel(key).as_deref() == Some(name)).then(|| "_".to_owned() + name)
    }

    fn qualified(&self, value: Id, name: &str) -> Option<String> {
        if vague(name) {
            return None;
        }
        own::qualified(&own::source(self.namer, value)?, name)
    }
}

/// Names a number is as good for as anything.
fn vague(name: &str) -> bool {
    super::weak(name)
        || words::generated(name)
        || matches!(name, "_" | "i" | "j" | "k" | "n" | "x" | "y" | "fn" | "key" | "values" | "item")
}
