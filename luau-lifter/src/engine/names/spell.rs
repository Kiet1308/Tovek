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
    uses::Home,
    words,
};
use crate::engine::tree::{Expr, FnId, Id, Local, NONE};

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
    unique: bool,
    module: Option<String>,
    names: Vec<Name>,
    globals: Vec<(Word, u32)>,
    recorded: Vec<(Word, u32)>,
    open: Vec<Open>,
    spelled: Vec<Word>,
}

pub(super) fn spell(namer: &mut Namer<'_>, receivers: &[Receiver], input: &Input<'_>) -> Spelled {
    let variable = namer.pool.word("v");
    let mut speller = Speller {
        unique: input.unique,
        module: input.script.and_then(words::script_module_hint),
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
            let receiver = receivers[function.index()];
            if (receiver != Receiver::None || speller.namer.has_private(function)) && speller.free(own, local, true) {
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
            let (name, time) = self.namer.census.globals[at];
            let name = self.namer.tree.text(self.namer.strings, name);
            if words::legal(name) {
                let name = self.namer.pool.word(std::str::from_utf8(name).expect("letters"));
                globals.push((name, time));
            } else {
                missing = true;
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
        let mut recorded: Vec<_> = self.namer.census.order.iter().filter_map(|local| {
            let named = self.namer.named[local.index()];
            (named.rank >= FUNCTION).then(|| (named.name, self.namer.census.bindings[local.index()].visible))
        }).collect();
        globals.sort_unstable();
        recorded.sort_unstable();
        for (at, &(name, _)) in globals.iter().enumerate() {
            let run = &mut self.name(name).globals;
            *run = (at as u32 - run.1, run.1 + 1);
        }
        for (at, &(name, _)) in recorded.iter().enumerate() {
            let run = &mut self.name(name).recorded;
            *run = (at as u32 - run.1, run.1 + 1);
        }
        (self.globals, self.recorded) = (globals, recorded);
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
            if let Some((base, number)) = open.counted && !self.unique {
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
        if name.blocked || self.unique && name.used && !loops || within(&self.globals, name.globals) {
            return false;
        }
        if name.holder != 0 {
            let uses = self.namer.census.uses(Local(name.holder - 1));
            let hidden = uses.get(uses.partition_point(|used| used.at < binding.visible)).is_none_or(|used| used.at > binding.end);
            if !recorded || !hidden {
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
        let text = self.namer.pool.str(base).to_owned();
        let between = if text.ends_with(|c: char| c.is_ascii_digit()) { "_" } else { "" };
        let mut number = self.name(base).next;
        loop {
            let word = self.namer.pool.word(format!("{text}{between}{}", number + 2));
            if self.free(word, local, false) {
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
            Is::Call { count: 1, .. } => own::loads(self.namer, binding.only),
            Is::Method { name: b"GetService" | b"WaitForChild" | b"FindFirstChild" | b"FindFirstAncestor", .. } => {
                self.namer.arguments(binding.only).first().is_some_and(|&name| matches!(self.namer.tree.expr(name), Expr::String(_)))
            }
            Is::Field { .. } => true,
            _ => false,
        };
        let name = self.spelling(local);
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
        let mut name = self.spelling(local);
        if matches!(binding.home, Home::Counter(_) | Home::Each(..)) && name == "i" {
            for free in ["i", "j", "k"] {
                let word = self.namer.pool.word(free);
                if self.free(word, local, false) {
                    return self.take(local, word, None);
                }
            }
        }
        if name.is_empty() {
            name = if matches!(binding.home, Home::Parameter(_)) { "p" } else { "v" }.to_owned();
        }
        let base = self.namer.pool.word(name.clone());
        if !self.free(base, local, false) && binding.only != NONE {
            for other in [self.private(binding.only, &name), self.qualified(binding.only, &name)].into_iter().flatten() {
                let word = self.namer.pool.word(other);
                if self.free(word, local, false) {
                    return self.take(local, word, None);
                }
            }
        }
        self.settle(local, base, false);
    }

    /// The name of a guess before it is made to fit: empty if there is none.
    fn spelling(&mut self, local: Local) -> String {
        let named = self.namer.named[local.index()];
        if named.rank == 0 {
            return String::new();
        }
        let name = self.namer.pool.str(named.name).to_owned();
        let binding = self.namer.census.bindings[local.index()];
        if binding.home == (Home::Local { top: true }) && binding.only != NONE
            && let Some(kept) = self.member_of_handle(binding.only)
            && words::camel(&kept).as_deref() == Some(&name) && self.module.as_ref() != Some(&kept)
        {
            let word = self.namer.pool.word(kept.clone());
            if self.free(word, local, false) {
                return kept;
            }
        }
        if !words::builtin(&name) {
            return name;
        }
        // `local type = type` is called what it holds.
        if binding.only != NONE && matches!(self.namer.is(binding.only), Is::Global(global) if global == name.as_bytes()) {
            return name;
        }
        words::beside_builtin(&name).unwrap_or(name)
    }

    /// The head of a script keeps the spelling of what it takes from a module
    /// or a service: `local Children = Fusion.Children`.
    fn member_of_handle(&self, value: Id) -> Option<String> {
        let key = match self.namer.is(value) {
            Is::Field { base, key } if self.is_handle(base) => key,
            Is::Method { object, name: b"WaitForChild" | b"FindFirstChild" | b"FindFirstAncestor", .. } if self.is_handle(object) => {
                match self.namer.is(self.namer.argument(value, 0)?) {
                    Is::String(key) => key,
                    _ => return None,
                }
            }
            _ => return None,
        };
        let key = own::text(key);
        (words::type_like(key) && !words::builtin(key) && !matches!(key, "Parent" | "Value" | "Name" | "ClassName"))
            .then(|| key.to_owned())
    }

    /// Something everybody knows by its name: a service, a module, `script`.
    fn is_handle(&self, mut value: Id) -> bool {
        for _ in 0..16 {
            let name = match self.namer.is(value) {
                Is::Global(name) => {
                    let name = own::text(name);
                    return matches!(name, "game" | "workspace" | "script" | "shared" | "plugin" | "_G") || name.starts_with(words::upper);
                }
                Is::Variable => {
                    let local = self.namer.local(value).expect("a variable");
                    return self.namer.pool.str(self.spelled[local.index()]).starts_with(words::upper);
                }
                Is::Field { base, key } => {
                    value = base;
                    own::text(key)
                }
                _ => return false,
            };
            if !name.starts_with(words::upper) {
                return false;
            }
        }
        false
    }

    /// `_light` of `self._light`, where a visible variable is called `light`.
    fn private(&self, value: Id, name: &str) -> Option<String> {
        let field = match self.namer.is(value) {
            Is::Or(first, _) => first,
            _ => value,
        };
        let Is::Field { key, .. } = self.namer.is(field) else { return None };
        let key = own::text(key);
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
    name.is_empty() || super::weak(name) || words::generated(name)
        || matches!(name, "_" | "i" | "j" | "k" | "n" | "x" | "y" | "fn" | "key" | "values" | "item")
}
