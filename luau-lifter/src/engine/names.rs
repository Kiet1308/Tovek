//! What everything is called. Runs on the finished tree and changes no
//! meaning: it spells variables, says which functions are written as methods,
//! and writes the types that are proven.
//!
//! One walk notes all uses ([`uses`]). Then every variable takes the name its
//! strongest evidence gives, strongest first: what the bytecode recorded, what
//! its value calls itself ([`own`]), what is done with it ([`roles`],
//! [`state`]), what calls say of each other ([`links`]), what other sources
//! call such a variable ([`learned`]). At last each name is spelled so that it
//! means its variable wherever it is printed ([`spell`]); this alone could
//! make a program wrong, and [`misread`] checks it on its own.

mod api;
mod check;
mod learned;
mod links;
mod methods;
mod own;
mod private;
mod registers;
mod roles;
mod spell;
mod state;
#[cfg(test)]
mod tests;
mod types;
mod uses;
mod words;

use std::{borrow::Cow, cell::Cell, hash::Hasher};

use rustc_hash::FxHasher;

pub(in crate::engine) use check::misread;
pub(in crate::engine) use own::Own;
pub(in crate::engine) use registers::meaningful;
pub(in crate::engine) use types::type_hint;
pub use words::script_module_hint;

use self::{
    own::{Is, Values},
    uses::{Census, Home, Kind, Place, bare},
};
use super::tree::{Expr, FnId, Id, Key, Local, NONE, Stmt, Text, Tree, Unary, Variable};
use crate::deserializer::chunk::Chunk;

/// The name of every variable of a [`Tree`].
#[derive(Debug, Default)]
pub(in crate::engine) struct Names {
    /// Beside [`Tree::locals`].
    pub of: Vec<Text>,
    said: Vec<Named>,
}

impl Names {
    /// What the name of a variable was taken from, and how much that says.
    pub fn reason(&self, local: Local) -> (Reason, u8) {
        let named = self.said[local.index()];
        (named.why, named.rank)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Reason {
    Nothing,
    /// The bytecode names the variable, or the function it holds.
    Recorded,
    Function,
    /// The script returns it.
    Module,
    /// What it holds.
    Value,
    /// What is done with it.
    Use,
    /// The loop or the library that gives it its values.
    Giver,
    /// The other side of a call.
    Call,
    /// Other sources call such a variable that.
    Habit,
}

pub(in crate::engine) struct Input<'a> {
    pub chunk: &'a Chunk<'a>,
    /// What the script is called, for the table it returns.
    pub script: Option<&'a str>,
    /// No name comes twice in the file.
    pub unique: bool,
}

/// Names the variables of a tree, and sets [`super::tree::Function::method`]
/// and the annotations. None: a class hides what its methods read, whatever that
/// is called.
pub(in crate::engine) fn assign(tree: &mut Tree, input: &Input<'_>) -> Option<Names> {
    if !input.chunk.classes.is_empty() {
        private::spell(tree, input);
    }
    let mut namer = guessed(tree, input);
    learned::fill(&mut namer);
    // What waited for a name only other sources know.
    namer.decide(true);
    let spelled = spell::spell(&mut namer, input)?;
    let types = types::annotations(&namer);
    let first = input.chunk.string_table.len() + tree.texts.len();
    let mut texts = Texts { pool: &namer.pool, text: namer.pool.texts.clone(), first, new: Vec::new() };
    let of = spelled.names.iter().map(|&name| texts.text(name)).collect();
    // One above the index, as the tree wants it.
    let mut annotate = |text: String| {
        texts.new.push(text.into());
        texts.next()
    };
    let types = (
        types.parameters.into_iter().map(|(local, text)| (local, annotate(text))).collect::<Vec<_>>(),
        types.results.into_iter().map(|(function, text)| (function, annotate(text))).collect::<Vec<_>>(),
    );
    let new = texts.new;
    let said = namer.named;
    tree.texts.extend(new);
    for (local, text) in types.0 {
        tree.locals[local.index()].annotation = text;
    }
    for (function, text) in types.1 {
        tree.functions[function.index()].returns = text;
    }
    for function in spelled.methods {
        tree.functions[function.index()].method = true;
    }
    Some(Names { of, said })
}

/// What the evidence says of every variable.
fn guessed<'t>(tree: &'t Tree, input: &Input<'t>) -> Namer<'t> {
    let mut namer = Namer::new(tree, input.chunk);
    (namer.receivers, namer.tables) = methods::receivers(&namer);
    namer.script = input.script.and_then(script_module_hint);
    namer.facts();
    links::meet(&mut namer);
    for round in 0..3 {
        if round != 0 && !links::follow(&mut namer) && round == 2 {
            break;
        }
        namer.decide(round != 0);
    }
    namer
}

/// A name in the [`Pool`]: equal ids are equal names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Word(u32);

/// The names in play, each once.
struct Pool<'t> {
    names: Vec<Cow<'t, str>>,
    /// Beside `names`: the text a name was taken from as it stands, or
    /// [`u32::MAX`].
    texts: Vec<u32>,
    /// By [`Text`]: the word it is, [`NO_NAME`], or [`UNSEEN`].
    of_text: Vec<Word>,
    /// Open addressing over `names`, one above the index, zero for free.
    slots: Vec<u32>,
}

const UNSEEN: Word = Word(u32::MAX);
const NO_NAME: Word = Word(u32::MAX - 1);

impl<'t> Pool<'t> {
    /// For an input with so many texts.
    fn new(texts: usize) -> Self {
        Self {
            names: Vec::with_capacity(64),
            texts: Vec::with_capacity(64),
            of_text: vec![UNSEEN; texts],
            slots: vec![0; 256],
        }
    }

    fn slot(&self, name: &str) -> usize {
        let mut hasher = FxHasher::default();
        hasher.write(name.as_bytes());
        let mask = self.slots.len() - 1;
        let mut slot = (hasher.finish() >> 32) as usize & mask;
        while self.slots[slot] != 0 && self.names[self.slots[slot] as usize - 1] != name {
            slot = (slot + 1) & mask;
        }
        slot
    }

    /// One that may well be there already.
    fn word_of(&mut self, name: &str) -> Word {
        match self.slots[self.slot(name)].checked_sub(1) {
            Some(known) => Word(known),
            None => self.word(name.to_owned()),
        }
    }

    fn word(&mut self, name: impl Into<Cow<'t, str>>) -> Word {
        let name = name.into();
        let slot = self.slot(&name);
        if let Some(known) = self.slots[slot].checked_sub(1) {
            return Word(known);
        }
        self.names.push(name);
        self.texts.push(u32::MAX);
        self.slots[slot] = self.names.len() as u32;
        let word = Word(self.names.len() as u32 - 1);
        if self.names.len() * 2 > self.slots.len() {
            self.slots = vec![0; self.slots.len() * 2];
            for index in 0..self.names.len() {
                let slot = self.slot(&self.names[index]);
                self.slots[slot] = index as u32 + 1;
            }
        }
        word
    }

    /// A legal name of the input as it stands.
    fn spelled(&mut self, text: Text, bytes: &'t [u8]) -> Option<Word> {
        // A name of a megabyte is read once, not for every variable that has it.
        if self.of_text[text.index()] == UNSEEN {
            self.of_text[text.index()] = match std::str::from_utf8(bytes) {
                Ok(name) if words::legal(bytes) => {
                    let word = self.word(name);
                    self.texts[word.0 as usize] = text.0;
                    word
                }
                _ => NO_NAME,
            };
        }
        Some(self.of_text[text.index()]).filter(|&word| word != NO_NAME)
    }

    fn str(&self, word: Word) -> &str {
        &self.names[word.0 as usize]
    }
}

/// Makes texts of the names that are no string of the chunk.
struct Texts<'p, 't> {
    pool: &'p Pool<'t>,
    /// Beside [`Pool::names`]: the text of a name that has one.
    text: Vec<u32>,
    first: usize,
    new: Vec<Box<str>>,
}

impl Texts<'_, '_> {
    fn next(&self) -> u32 {
        (self.first + self.new.len()) as u32
    }

    fn text(&mut self, word: Word) -> Text {
        let known = self.text[word.0 as usize];
        if known != u32::MAX {
            return Text(known);
        }
        let text = self.next();
        self.new.push(self.pool.str(word).into());
        self.text[word.0 as usize] = text;
        Text(text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Named {
    name: Word,
    /// Zero: nothing says anything.
    rank: u8,
    noun: bool,
    why: Reason,
}

/// Names that say of what kind a thing is, not which one.
fn weak(name: &str) -> bool {
    matches!(
        name,
        "byte"
            | "callback"
            | "cos"
            | "data"
            | "flag"
            | "instance"
            | "items"
            | "list"
            | "match"
            | "number"
            | "object"
            | "options"
            | "randomValue"
            | "remainder"
            | "result"
            | "sin"
            | "string"
            | "table"
            | "value"
    )
}

/// Ranks from here on are left alone by what other variables are called.
const SETTLED: u8 = 37;

/// What the bytecode recorded, and what it calls a function.
const RECORDED: u8 = 255;
const FUNCTION: u8 = 250;

struct Namer<'t> {
    chunk: &'t Chunk<'t>,
    tree: &'t Tree,
    strings: &'t [&'t [u8]],
    census: Census<'t>,
    pool: Pool<'t>,
    texts: Vec<Cell<Option<&'t str>>>,
    /// Beside [`Tree::locals`].
    named: Vec<Named>,
    /// Beside them: some rule asked for a name that was not known yet.
    waits: Vec<bool>,
    asked: Cell<bool>,
    /// Functions stored once in a global, and those stored once under a name.
    globals: Vec<(Text, FnId)>,
    fields: Vec<(Text, FnId)>,
    tables: methods::Tables,
    /// Beside [`Tree::locals`]: the clock its times are read from, if asked for.
    clocks: Vec<Cell<Option<Option<state::Clock>>>>,
    /// Beside [`Tree::functions`]: the call that connects each to an event.
    events: Vec<Id>,
    /// The module the script is.
    script: Option<String>,
    /// Beside [`Tree::functions`]: what the first parameter is.
    receivers: Vec<methods::Receiver>,
    links: Vec<links::Link>,
    /// Beside [`Tree::locals`]: parameters some call passes a literal string.
    told: Vec<bool>,
}

impl<'t> Namer<'t> {
    fn new(tree: &'t Tree, chunk: &'t Chunk<'t>) -> Self {
        let strings = &chunk.string_table[..];
        let mut pool = Pool::new(strings.len() + tree.texts.len());
        let nothing = Named { name: pool.word("v"), rank: 0, noun: false, why: Reason::Nothing };
        let census = Census::of(tree, strings);
        let mut namer = Self {
            chunk,
            tree,
            strings,
            pool,
            texts: vec![Cell::new(None); strings.len() + tree.texts.len()],
            named: vec![nothing; tree.locals.len()],
            waits: vec![false; tree.locals.len()],
            asked: Cell::new(false),
            globals: Vec::new(),
            fields: Vec::new(),
            clocks: vec![Cell::new(None); tree.locals.len()],
            events: vec![NONE; tree.functions.len()],
            script: None,
            tables: methods::Tables::default(),
            receivers: Vec::new(),
            links: Vec::new(),
            told: vec![false; tree.locals.len()],
            census,
        };
        namer.stored_once();
        namer
    }

    /// A text that is short enough to be a name, `""` for any other. Looked at
    /// once, however often it is asked for.
    fn text(&self, text: Text) -> &'t str {
        let known = &self.texts[text.index()];
        known.get().unwrap_or_else(|| {
            let read = own::text(self.tree.text(self.strings, text));
            known.set(Some(read));
            read
        })
    }

    /// An expression without its parentheses; what is not there is `nil`.
    fn bare(&self, id: Id) -> Expr {
        if id == NONE { Expr::Nil } else { self.tree.expr(bare(self.tree, id)) }
    }

    fn local(&self, id: Id) -> Option<Local> {
        match self.bare(id) {
            Expr::Local(local) => Some(local),
            _ => None,
        }
    }

    fn arguments(&self, call: Id) -> &'t [Id] {
        match self.bare(call) {
            Expr::Call { args, count, .. } | Expr::Method { args, count, .. } => {
                &self.tree.args[args as usize..args as usize + usize::from(count)]
            }
            _ => &[],
        }
    }

    /// The library and the name of what a call calls.
    fn callee(&self, call: Id) -> Option<(&'t str, &'t str)> {
        match self.bare(call) {
            Expr::Call { callee, .. } => own::member(self, callee),
            _ => None,
        }
    }

    fn name(&self, local: Local) -> (&str, u8) {
        let named = self.named[local.index()];
        if named.rank < own::MEANINGFUL {
            self.asked.set(true);
        }
        (self.pool.str(named.name), named.rank)
    }

    fn set(&mut self, local: Local, own: Own, why: Reason) {
        let name = self.pool.word(own.name);
        self.named[local.index()] = Named { name, rank: own.rank, noun: own.noun, why };
    }

    /// The function a variable holds, which nothing else is ever stored in.
    fn function_in(&self, local: Local) -> Option<FnId> {
        let only = self.census.bindings[local.index()].only;
        match if only == NONE { return None } else { self.tree.expr(only) } {
            Expr::Function(function) => Some(function),
            _ => None,
        }
    }

    /// The function a call reaches, and whether that is only a guess by the
    /// name it is stored under: another object may have one of that name.
    fn target(&self, call: Id) -> Option<(FnId, bool)> {
        match self.bare(call) {
            Expr::Method { object, name, .. } => self.member_named(object, name),
            Expr::Call { callee, .. } => self.reached(callee),
            _ => None,
        }
    }

    fn reached(&self, callee: Id) -> Option<(FnId, bool)> {
        match self.bare(callee) {
            Expr::Function(function) => Some((function, false)),
            Expr::Local(local) => Some((self.function_in(local)?, false)),
            Expr::Global(name) => Some((by_name(&self.globals, name)?, false)),
            Expr::Field { base, name } => self.member_named(base, name),
            _ => None,
        }
    }

    /// The function a table or an object of the script has under a name, else
    /// the only one the script stores under it. A module from elsewhere has
    /// functions of its own.
    fn member_named(&self, object: Id, name: Text) -> Option<(FnId, bool)> {
        if let Some(function) = self.own_member(object, name) {
            return Some((function, false));
        }
        by_name(&self.fields, name).filter(|_| !self.is_foreign(object)).map(|function| (function, true))
    }

    /// Whether something is loaded or a service.
    fn is_foreign(&self, value: Id) -> bool {
        self.behind(value).is_some_and(|value| {
            own::loads(self, value) || matches!(self.is(value), Is::Method { name: "GetService", .. })
        })
    }

    fn stored_once(&mut self) {
        let function = |value: Id| match self.bare(value) {
            Expr::Function(function) => Some(function),
            _ => None,
        };
        let mut globals: Vec<_> = self.census.defined.iter().map(|&(name, value)| (name, function(value))).collect();
        let mut fields: Vec<_> = self
            .census
            .functions
            .iter()
            .enumerate()
            .filter_map(|(index, made)| match made.place {
                Place::Field(_, name) | Place::Entry(_, name) => Some((name, Some(FnId(index as u32)))),
                _ => None,
            })
            .collect();
        let once = |table: &mut Vec<(Text, Option<FnId>)>| {
            table.sort_unstable();
            table
                .chunk_by(|a, b| a.0 == b.0)
                .filter(|same| same.len() == 1)
                .filter_map(|same| Some((same[0].0, same[0].1?)))
                .collect::<Vec<_>>()
        };
        (self.globals, self.fields) = (once(&mut globals), once(&mut fields));
    }

    /// The name a function goes by: its own, else the one it is stored under.
    fn function_name(&self, function: FnId) -> Option<&'t str> {
        let own = self.tree.functions[function.index()].name.checked_sub(1).map(Text);
        own.or(match self.census.functions[function.index()].place {
            Place::Field(_, name) | Place::Entry(_, name) | Place::Global(name) => Some(name),
            _ => None,
        })
        .map(|name| self.text(name))
    }

    /// Names nobody has to guess, and that of the table a script returns.
    fn facts(&mut self) {
        for at in 0..self.census.order.len() {
            let local = self.census.order[at];
            let Variable { debug, class, .. } = self.tree.locals[local.index()];
            let recorded = if debug != 0 { debug } else { class };
            let (text, rank, why) = if recorded != 0 {
                (Text(recorded - 1), RECORDED, Reason::Recorded)
            } else if let Some(function) = self.function_in(local)
                && let Some(name) = self.tree.functions[function.index()].name.checked_sub(1)
            {
                (Text(name), FUNCTION, Reason::Function)
            } else {
                continue;
            };
            let name = self.tree.text(self.strings, text);
            if name != b"_"
                && let Some(name) = self.pool.spelled(text, name)
            {
                self.named[local.index()] = Named { name, rank, noun: rank == RECORDED, why };
            }
        }
        if let Some(module) = self.module() {
            let name = self.script.clone().filter(|name| {
                !self.named.iter().any(|named| named.rank == FUNCTION && self.pool.str(named.name) == name)
            });
            if self.named[module.index()].rank == 0 {
                self.set(
                    module,
                    match name {
                        Some(name) => Own { name: name.into(), rank: 100, noun: true },
                        None => Own { name: "Module".into(), rank: 35, noun: true },
                    },
                    Reason::Module,
                );
            }
        }
    }

    /// The table the script returns, if it is a variable of the script itself.
    fn module(&self) -> Option<Local> {
        let main = self.tree.functions.first()?;
        let Stmt::Return(values) = self.tree.stmts[main.body.last()?] else { return None };
        let &[mut value] = self.tree.list(values) else { return None };
        // `return table.freeze(Module)`.
        while let Some(("table", "freeze") | ("", "setmetatable")) = self.callee(value) {
            value = *self.arguments(value).first()?;
        }
        let local = self.local(value)?;
        let binding = &self.census.bindings[local.index()];
        let made = binding.only != NONE
            && match self.tree.expr(binding.only) {
                Expr::Table { .. } => true,
                Expr::Call { .. } => matches!(self.callee(binding.only), Some(("", "setmetatable" | "newproxy"))),
                _ => false,
            };
        (made && binding.home == Home::Local { top: true }).then_some(local)
    }

    /// Gives every variable, or only those still in want of a name, the best
    /// its evidence says.
    fn decide(&mut self, again: bool) {
        for at in 0..self.census.order.len() {
            let local = self.census.order[at];
            let rank = self.named[local.index()].rank;
            let done = if again { rank >= own::MEANINGFUL || !self.waits[local.index()] } else { rank >= FUNCTION };
            if done {
                continue;
            }
            self.asked.set(false);
            // The same evidence says more once other names are known.
            if let Some((mut own, why)) = self.evidence(local)
                && own.rank >= rank
            {
                if let Some(kept) = self.kept_spelling(local)
                    && words::camel(&kept).as_deref() == Some(&own.name)
                    && self.script.as_ref() != Some(&kept)
                {
                    own.name = kept.into();
                }
                self.set(local, own, why);
            }
            self.waits[local.index()] = self.asked.get();
        }
    }

    /// The name of a member of something known by its name, for a variable that
    /// is named after it.
    fn kept_spelling(&self, local: Local) -> Option<String> {
        let binding = &self.census.bindings[local.index()];
        if binding.home != (Home::Local { top: true }) || binding.only == NONE {
            return None;
        }
        self.member_of_handle(binding.only)
    }

    /// The head of a script keeps the spelling of what it takes from a module
    /// or a service: `local Children = Fusion.Children`.
    fn member_of_handle(&self, value: Id) -> Option<String> {
        let key = match self.is(value) {
            Is::Field { base, key } if self.is_handle(base) => key,
            Is::Method { object, name: "WaitForChild" | "FindFirstChild" | "FindFirstAncestor", .. }
                if self.is_handle(object) =>
            {
                match self.is(self.argument(value, 0)?) {
                    Is::String(key) => key,
                    _ => return None,
                }
            }
            _ => return None,
        };
        (words::type_like(key) && !words::builtin(key) && !matches!(key, "Parent" | "Value" | "Name" | "ClassName"))
            .then(|| key.to_owned())
    }

    /// Something everybody knows by its name: a service, a module, `script`.
    fn is_handle(&self, mut value: Id) -> bool {
        for _ in 0..16 {
            let name = match self.is(value) {
                Is::Global(name) => {
                    return matches!(name, "game" | "workspace" | "script" | "shared" | "plugin" | "_G")
                        || name.starts_with(words::upper);
                }
                Is::Variable => return self.called(value).is_some_and(|(name, _)| name.starts_with(words::upper)),
                Is::Field { base, key } => {
                    value = base;
                    key
                }
                Is::Method { name: "GetService", .. } => return true,
                Is::Method { object, name: "WaitForChild" | "FindFirstChild", .. } => {
                    let key = self.argument(value, 0).map(|key| self.is(key));
                    value = object;
                    if let Some(Is::String(key)) = key { key } else { return false }
                }
                _ => return false,
            };
            if !name.starts_with(words::upper) {
                return false;
            }
        }
        false
    }

    fn evidence(&self, local: Local) -> Option<(Own, Reason)> {
        let mut best = Best::default();
        let mut why = Reason::Giver;
        match self.census.bindings[local.index()].home {
            Home::Nowhere => return None,
            Home::Local { .. } => {
                self.stored(local, &mut best);
                why = Reason::Value;
            }
            Home::Parameter(index) => {
                self.parameter(local, usize::from(index), &mut best);
                if let Some(name) = self.class_of(local).and_then(words::camel) {
                    best.offer(name, 60);
                }
            }
            // What it counts is seldom said better by what it is used for.
            Home::Counter(_) => return Some((Own { name: "i".into(), rank: 40, noun: true }, why)),
            Home::Each(statement, index) => self.element(local, statement, index, &mut best),
        }
        if best.rank() < own::MEANINGFUL + 15 {
            let known = best.rank();
            self.used(local, &mut best);
            if best.rank() != known {
                why = Reason::Use;
            }
        }
        best.0.map(|own| (own, why))
    }

    /// Whether anything reads a variable. A second store counts: its value
    /// goes somewhere.
    fn unread(&self, local: Local) -> bool {
        self.census.uses(local).iter().all(|used| used.kind == Kind::Set && used.has(uses::DECLARED))
    }
}

fn by_name(table: &[(Text, FnId)], name: Text) -> Option<FnId> {
    table.binary_search_by_key(&name, |&(name, _)| name).ok().map(|at| table[at].1)
}

/// The best evidence so far. What comes first wins among equals.
#[derive(Default)]
struct Best(Option<Own>);

impl Best {
    fn rank(&self) -> u8 {
        self.0.as_ref().map_or(0, |own| own.rank)
    }

    fn offer(&mut self, name: impl Into<Cow<'static, str>>, rank: u8) {
        if rank > self.rank() {
            self.0 = Some(Own { name: name.into(), rank, noun: true });
        }
    }

    fn own(&mut self, own: Option<Own>) {
        if let Some(own) = own
            && own.rank > self.rank()
        {
            self.0 = Some(own);
        }
    }
}

/// What all witnesses say, if they agree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Agreed<T> {
    #[default]
    Unseen,
    On(T),
    Not,
}

impl<T: PartialEq> Agreed<T> {
    fn note(&mut self, said: T) {
        *self = match std::mem::take(self) {
            Self::Unseen => Self::On(said),
            Self::On(seen) if seen == said => Self::On(seen),
            _ => Self::Not,
        };
    }

    fn on(self) -> Option<T> {
        match self {
            Self::On(said) => Some(said),
            _ => None,
        }
    }
}

impl<'t> Values<'t> for Namer<'t> {
    type Value = Id;

    fn is(&self, value: Id) -> Is<'t, Id> {
        let text = |text| self.text(text);
        match self.bare(value) {
            Expr::Nil => Is::Nil,
            Expr::True => Is::Boolean(true),
            Expr::False => Is::Boolean(false),
            Expr::Number(number) => Is::Number(number),
            Expr::String(string) => Is::String(text(string)),
            Expr::Local(_) => Is::Variable,
            Expr::Global(name) => Is::Global(text(name)),
            Expr::Field { base, name } => Is::Field { base, key: text(name) },
            Expr::Index { base, key } => match self.bare(key) {
                Expr::String(key) => Is::Field { base, key: text(key) },
                _ => Is::Index { base, key },
            },
            Expr::Call { callee, count, .. } => Is::Call { callee, count: count.into() },
            Expr::Method { object, name, count, .. } => Is::Method { object, name: text(name), count: count.into() },
            Expr::Function(function) => {
                Is::Function(self.tree.functions[function.index()].name.checked_sub(1).map(|name| text(Text(name))))
            }
            Expr::Table { items } => match &self.tree.items[items.range()] {
                [item] if self.tree.expr(item.value) == Expr::VarArg => Is::Packed,
                _ => Is::Table,
            },
            Expr::VarArg => Is::Rest,
            Expr::Unary { op: Unary::Length, value } => Is::Length(value),
            Expr::Binary { op, left, right } => Is::Binary(op, left, right),
            Expr::And(list) => Is::And(*self.tree.list(list).last().expect("two operands or more")),
            Expr::Or(list) => Is::Or(self.tree.list(list)[0], self.tree.list(list)[1]),
            Expr::Select { .. } => Is::Select,
            _ => Is::Other,
        }
    }

    fn argument(&self, call: Id, index: usize) -> Option<Id> {
        self.arguments(call).get(index).copied()
    }

    fn choice(&self, select: Id, index: usize) -> Option<Id> {
        let Expr::Select { arms, other } = self.bare(select) else { return None };
        let arms = self.tree.list(arms);
        if index * 2 == arms.len() { Some(other) } else { arms.get(index * 2 + 1).copied() }
    }

    fn last_item(&self, table: Id) -> Option<Id> {
        let Expr::Table { items } = self.bare(table) else { return None };
        self.tree.items[items.range()].last().filter(|item| item.key == Key::Next).map(|item| item.value)
    }

    fn called(&self, variable: Id) -> Option<(&str, u8)> {
        self.local(variable).map(|local| self.name(local)).filter(|&(_, rank)| rank != 0)
    }

    fn is_class(&self, callee: Id) -> bool {
        self.is_real_class(callee)
    }

    fn behind(&self, variable: Id) -> Option<Id> {
        let only = self.census.bindings[self.local(variable)?.index()].only;
        (only != NONE).then_some(only)
    }
}
