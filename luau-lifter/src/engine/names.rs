//! What everything is called. Runs on the finished tree and changes no
//! meaning: it spells variables, says which functions are written as methods,
//! and writes the types that are proven.
//!
//! One walk notes all uses ([`uses`]). Then every variable takes the name its
//! strongest evidence gives, strongest first: what the bytecode recorded, what
//! its value calls itself ([`own`]), what is done with it ([`roles`],
//! [`state`]), what calls say of each other ([`links`]), what other sources
//! call such a variable ([`learned`]). Only then those of a public library that
//! are one letter ([`letters`]). In a run over a whole game the other
//! scripts of it are asked too ([`game`]). None takes one that says it is of
//! another kind than it is ([`kinds`]). At last each name is spelled so that it
//! means its variable wherever it is printed ([`spell`]); this alone could
//! make a program wrong, and [`misread`] checks it on its own.
//!
//! No rule handles text: names are numbers of words in a [`pool`], those the
//! rules know are constants ([`vocabulary`]).

mod api;
mod callee;
mod check;
pub(in crate::engine) mod game;
mod host;
mod kinds;
mod learned;
mod letters;
mod links;
mod methods;
mod own;
mod pool;
mod private;
mod registers;
mod roles;
mod spell;
mod state;
#[cfg(test)]
mod tests;
mod types;
mod uses;
mod vocabulary;
mod words;

pub(in crate::engine) use check::misread;
pub(in crate::engine) use own::{MEANINGFUL, TELLING};
pub(in crate::engine) use registers::rank;
pub(in crate::engine) use types::{recorded, type_hint};
pub use words::script_module_hint;

use self::{
    game::Game,
    own::{Is, Values},
    pool::{Own, Pool, Source, Word},
    uses::{Census, Home, Kind, Place, bare},
    vocabulary as w,
};
use super::tree::{Expr, FnId, Id, Key, Local, NONE, Stmt, Text, Tree, Unary, Variable};
use crate::deserializer::chunk::Chunk;

/// The name of every variable of a [`Tree`].
#[derive(Debug, Default)]
pub(in crate::engine) struct Names {
    /// Beside [`Tree::locals`].
    pub of: Vec<Text>,
    /// [`Input::vector3`], which these names go with.
    pub vector3: bool,
    /// [`Input::others`] told some of them.
    pub helped: bool,
    said: Vec<(Reason, u8)>,
}

impl Names {
    /// What the name of a variable was taken from, and how much that says.
    pub fn reason(&self, local: Local) -> (Reason, u8) {
        self.said[local.index()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Reason {
    Nothing,
    /// The bytecode names the variable, or the function it holds.
    Recorded,
    Function,
    /// Its function is one of a public library, whose author called it that.
    Library,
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
    /// Another script of the game has its methods.
    Elsewhere,
}

pub(in crate::engine) struct Input<'a> {
    pub chunk: &'a Chunk<'a>,
    /// What the script is called, for the table it returns.
    pub script: Option<&'a str>,
    /// No name comes twice in the file.
    pub unique: bool,
    /// Constant vectors are written `Vector3.new(...)`, not `vector.create(...)`.
    pub vector3: bool,
    /// The bytecode is one of the game's: there a vector is a `Vector3`.
    pub game: bool,
    /// The scripts it is one of, if they may tell what its objects are called.
    pub others: Option<&'a Game>,
    /// [`Names::reason`] will be asked for.
    pub reasons: bool,
}

/// Storage that goes from script to script.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    pool: Pool,
    census: Census,
    notes: Notes,
    speller: spell::Workspace,
}

/// Names the variables of a tree, and sets [`super::tree::Function::method`]
/// and the annotations. Or says why no names are right.
pub(in crate::engine) fn assign(tree: &mut Tree, input: &Input<'_>, work: &mut Workspace) -> Result<Names, &'static str> {
    let Workspace { pool, census, notes, speller } = work;
    let mut only_counted = Vec::new();
    // The names of some tell those of others.
    for _ in 0..if input.chunk.private_count() == 0 { 0 } else { 2 } {
        let names;
        (names, only_counted) = private::spell(&mut guessed(tree, input, &only_counted, pool, census, notes));
        let others: Vec<String> = (names.len()..tree.texts.len()).map(|at| tree.texts.get(at).to_owned()).collect();
        tree.texts.clear();
        names.iter().chain(&others).for_each(|text| tree.texts.push(text));
    }
    let mut namer = guessed(tree, input, &only_counted, pool, census, notes);
    if namer.census.outside {
        return Err("a variable outside its scope");
    }
    learned::fill(&mut namer);
    // What waited for a name only other sources know.
    namer.decide_again();
    namer.letters();
    let methods = spell::spell(&mut namer, speller, input.unique, input.vector3).ok_or("a class that hides what its methods read")?;
    let types = types::annotations(&mut namer, speller);
    let mut said = Vec::new();
    if input.reasons {
        said.extend(namer.on.named.iter().map(|named| (named.why, named.rank)));
    }
    let helped = input.others.is_some() && namer.on.named.iter().any(|named| named.why == Reason::Elsewhere);
    // The words of the script go along as one text.
    let base = tree.texts.append(pool.texts());
    let mut new = |word: Word| {
        match pool.part(word) {
            Some((start, length)) => tree.texts.push_part(base + start, length),
            None => tree.texts.push(pool.str(word)),
        }
        Text((input.chunk.string_table.len() + tree.texts.len()) as u32 - 1)
    };
    let of = speller.texts(&mut new);
    // One above the index, as the tree wants it.
    for (local, name) in types.variables {
        tree.locals[local.index()].annotation = speller.text(name, &mut new).0 + 1;
    }
    for (function, name) in types.results {
        tree.functions[function.index()].returns = speller.text(name, &mut new).0 + 1;
    }
    for function in methods {
        tree.functions[function.index()].method = true;
    }
    Ok(Names { of, vector3: input.vector3, helped, said })
}

/// What the evidence says of every variable. `silent`: names that say nothing.
fn guessed<'w>(
    tree: &'w Tree,
    input: &Input<'w>,
    silent: &[Text],
    pool: &'w mut Pool,
    census: &'w mut Census,
    notes: &'w mut Notes,
) -> Namer<'w> {
    let source = Source { tree, strings: &input.chunk.string_table };
    pool.begin(source);
    silent.iter().for_each(|&text| pool.hide(text));
    census.fill(source, pool);
    notes.begin(source, census);
    let mut namer = Namer {
        chunk: input.chunk,
        game: input.game,
        tree,
        source,
        census,
        file: input.script,
        script: None,
        pool,
        on: notes,
        asked: Asked::default(),
        walked: roles::Walked::NOTHING,
    };
    methods::receivers(&mut namer);
    namer.facts();
    links::meet(&mut namer);
    namer.decide();
    let before = namer.on.now;
    if let Some(others) = input.others {
        game::objects(&mut namer, others);
    }
    links::follow(&mut namer);
    namer.decide_again();
    // The calls say the same again where nothing has another name.
    if namer.on.now != before && links::follow(&mut namer) {
        namer.decide_again();
    }
    namer
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Named {
    name: Word,
    /// Zero: nothing says anything.
    rank: u8,
    noun: bool,
    why: Reason,
}

const NAMELESS: Named = Named { name: w::v, rank: 0, noun: false, why: Reason::Nothing };

/// Names that say of what kind a thing is, not which one.
fn weak(name: Word) -> bool {
    matches!(
        name,
        w::byte | w::callback | w::cos | w::data | w::flag | w::instance | w::items | w::list | w::r#match | w::number | w::object
            | w::options | w::randomValue | w::remainder | w::result | w::sin | w::string | w::table | w::value
    )
}

/// Ranks from here on are left alone by what other variables are called.
const SETTLED: u8 = 37;

/// What the bytecode recorded, and what it calls a function.
const RECORDED: u8 = 255;
const FUNCTION: u8 = 250;

/// What is known so far.
#[derive(Default)]
struct Notes {
    /// Beside [`Tree::locals`].
    named: Vec<Named>,
    /// Beside them: what the rules asked for that was not known yet.
    waits: Vec<Asked>,
    /// Beside them: when each got its name, in renamings.
    renamed: Vec<u32>,
    now: u32,
    /// Variables in the order they are declared: those the bytecode names, those
    /// a library calls by one letter, those that are still without a good name,
    /// and those that are one of the things in a collection.
    recorded: Vec<(Local, Text)>,
    letters: Vec<(Local, Text)>,
    open: Vec<Local>,
    elements: Vec<Local>,
    /// Beside them: parameters some call passes a literal string.
    told: Vec<bool>,
    /// Beside them: the clock its times are read from, if asked for.
    clocks: Vec<Option<Option<state::Clock>>>,
    /// Functions stored once in a global, and those stored once under a name.
    globals: Once,
    fields: Once,
    tables: methods::Tables,
    /// Beside [`Tree::functions`]: the call that connects each to an event.
    events: Vec<Id>,
    /// Beside [`Tree::functions`]: what the first parameter is.
    receivers: Vec<methods::Receiver>,
    links: links::Links,
}

impl Notes {
    fn begin(&mut self, source: Source<'_>, census: &Census) {
        let Source { tree, strings } = source;
        fn all<T: Clone>(notes: &mut Vec<T>, count: usize, first: T) {
            notes.clear();
            notes.resize(count, first);
        }
        all(&mut self.named, tree.locals.len(), NAMELESS);
        all(&mut self.waits, tree.locals.len(), Asked::default());
        all(&mut self.renamed, tree.locals.len(), 0);
        self.now = 0;
        all(&mut self.told, tree.locals.len(), false);
        all(&mut self.clocks, tree.locals.len(), None);
        all(&mut self.events, tree.functions.len(), NONE);
        all(&mut self.receivers, tree.functions.len(), methods::Receiver::None);
        let texts = strings.len() + tree.texts.len();
        self.globals.begin(texts);
        for &(name, value) in &census.defined {
            self.globals.store(name, match tree.expr(bare(tree, value)) {
                Expr::Function(function) => Some(function),
                _ => None,
            });
        }
        self.fields.begin(texts);
        for (index, made) in census.functions.iter().enumerate() {
            if let Place::Field(_, name) | Place::Entry(_, name) = made.place {
                self.fields.store(name, Some(FnId(index as u32)));
            }
        }
        self.links.clear();
    }
}

/// The variables whose names were asked for and may still change.
#[derive(Clone, Copy, Default)]
struct Asked {
    /// The first two; more than two are not told apart.
    of: [Option<Local>; 2],
    count: u8,
    when: u32,
}

impl Asked {
    fn note(&mut self, local: Local) {
        if self.of.contains(&Some(local)) {
            return;
        }
        if let Some(free) = self.of.get_mut(usize::from(self.count)) {
            *free = Some(local);
        }
        self.count = self.count.saturating_add(1);
    }

    /// Whether to ask again gives another answer.
    fn has_news(&self, own: Local, renamed: &[u32]) -> bool {
        let news = |local: Local| renamed[local.index()] > self.when;
        self.count != 0 && (self.count > 2 || news(own) || self.of.iter().flatten().any(|&local| news(local)))
    }
}

/// What is stored under names, by [`Text`]: only of a name that is stored
/// under once is it known what that is.
#[derive(Default)]
struct Once(Vec<u32>);

const MANY: u32 = u32::MAX;

impl Once {
    fn begin(&mut self, texts: usize) {
        self.0.clear();
        self.0.resize(texts, 0);
    }

    fn store(&mut self, name: Text, function: Option<FnId>) {
        let stored = &mut self.0[name.index()];
        *stored = if *stored == 0 { function.map_or(MANY, |function| function.0 + 1) } else { MANY };
    }

    fn any(&self, name: Text) -> bool {
        self.0[name.index()] != 0
    }

    fn get(&self, name: Text) -> Option<FnId> {
        Some(self.0[name.index()]).filter(|&stored| stored != 0 && stored != MANY).map(|stored| FnId(stored - 1))
    }
}

struct Namer<'w> {
    chunk: &'w Chunk<'w>,
    /// [`Input::game`].
    game: bool,
    tree: &'w Tree,
    source: Source<'w>,
    census: &'w Census,
    pool: &'w mut Pool,
    on: &'w mut Notes,
    /// What the script is called, and the module it is, once that was asked.
    file: Option<&'w str>,
    script: Option<Option<Word>>,
    /// What the rules at work asked for so far.
    asked: Asked,
    /// The loop that was looked at last.
    walked: roles::Walked,
}

impl<'w> Namer<'w> {
    /// A text that is short enough to be a name, [`w::NOTHING`] for any other.
    fn text(&mut self, text: Text) -> Word {
        self.pool.read(self.source, text)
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

    fn arguments(&self, call: Id) -> &'w [Id] {
        match self.bare(call) {
            Expr::Call { args, count, .. } | Expr::Method { args, count, .. } => {
                &self.tree.args[args as usize..args as usize + usize::from(count)]
            }
            _ => &[],
        }
    }

    /// The library and the name of what a call calls.
    fn callee(&mut self, call: Id) -> Option<(Word, Word)> {
        match self.bare(call) {
            Expr::Call { callee, .. } => own::member(self, callee),
            _ => None,
        }
    }

    fn binding(&self, local: Local) -> &'w uses::Binding {
        &self.census.bindings[local.index()]
    }

    fn name(&mut self, local: Local) -> (Word, u8) {
        let named = self.on.named[local.index()];
        if named.rank < MEANINGFUL {
            self.asked.note(local);
        }
        (named.name, named.rank)
    }

    fn set(&mut self, local: Local, own: Own, why: Reason) {
        self.rename(local, Named { name: own.name, rank: own.rank, noun: own.noun, why });
    }

    fn rename(&mut self, local: Local, named: Named) {
        self.on.named[local.index()] = named;
        self.on.now += 1;
        self.on.renamed[local.index()] = self.on.now;
    }

    /// The function a variable holds, which nothing else is ever stored in.
    fn function_in(&self, local: Local) -> Option<FnId> {
        let binding = self.binding(local);
        if binding.only == NONE || !binding.has(uses::FUNCTION) {
            return None;
        }
        match self.tree.expr(binding.only) {
            Expr::Function(function) => Some(function),
            _ => None,
        }
    }

    /// The function a call reaches, and whether that is only a guess by the
    /// name it is stored under: another object may have one of that name.
    fn target(&mut self, call: Id) -> Option<(FnId, bool)> {
        match self.bare(call) {
            Expr::Method { object, name, .. } => self.member_named(object, name),
            Expr::Call { callee, .. } => self.reached(callee),
            _ => None,
        }
    }

    fn reached(&mut self, callee: Id) -> Option<(FnId, bool)> {
        if let Some(init) = self.constructor(callee) {
            return Some((init, false));
        }
        match self.bare(callee) {
            Expr::Function(function) => Some((function, false)),
            Expr::Local(local) => Some((self.function_in(local)?, false)),
            Expr::Global(name) => Some((self.on.globals.get(name)?, false)),
            Expr::Field { base, name } => self.member_named(base, name),
            _ => None,
        }
    }

    /// The function a table or an object of the script has under a name, else
    /// the only one the script stores under it. A module from elsewhere has
    /// functions of its own.
    fn member_named(&mut self, object: Id, name: Text) -> Option<(FnId, bool)> {
        if !self.on.fields.any(name) {
            return None;
        }
        if let Some(function) = self.own_member(object, name) {
            return Some((function, false));
        }
        self.on.fields.get(name).filter(|_| !self.is_foreign(object)).map(|function| (function, true))
    }

    /// Whether something is loaded or a service.
    fn is_foreign(&mut self, value: Id) -> bool {
        self.behind(value).is_some_and(|value| {
            own::loads(self, value) || matches!(self.is(value), Is::Method { name: w::GetService, .. })
        })
    }

    /// The name a function goes by: its own, else the one it is stored under.
    fn function_name(&mut self, function: FnId) -> Option<Word> {
        let own = self.tree.functions[function.index()].name.checked_sub(1).map(Text);
        let name = own.or(match self.census.functions[function.index()].place {
            Place::Field(_, name) | Place::Entry(_, name) | Place::Global(name) => Some(name),
            _ => None,
        });
        name.map(|name| self.text(name))
    }

    /// The module the script is.
    fn script(&mut self) -> Option<Word> {
        *self.script.get_or_insert_with(|| {
            let script = self.file.and_then(script_module_hint)?;
            Some(self.pool.word(&words::capitalized(&script)))
        })
    }

    /// Names nobody has to guess, and that of the table a script returns.
    fn facts(&mut self) {
        self.on.recorded.clear();
        self.on.letters.clear();
        for &local in &self.census.order {
            let Variable { debug, class, exported, .. } = self.tree.locals[local.index()];
            let recorded = if debug != 0 && !exported { debug } else { class };
            let borrowed = self.tree.borrowed != 0 && recorded >= self.tree.borrowed;
            let (text, rank, why) = if recorded != 0 && !borrowed {
                (Text(recorded - 1), RECORDED, Reason::Recorded)
            } else if let Some(function) = self.function_in(local)
                && let Some(name) = self.tree.functions[function.index()].name.checked_sub(1)
            {
                (Text(name), FUNCTION, Reason::Function)
            } else if borrowed {
                (Text(recorded - 1), RECORDED, Reason::Library)
            } else {
                continue;
            };
            if let Some(name) = self.pool.spelled(self.source, text).filter(|name| *name != w::UNREAD) {
                // Something else may say it better.
                if why == Reason::Library && self.pool.str(name).len() == 1 {
                    self.on.letters.push((local, text));
                    continue;
                }
                self.rename(local, Named { name, rank, noun: rank == RECORDED, why });
                self.on.recorded.push((local, text));
            }
        }
        if let Some((module, made)) = self.module()
            && self.on.named[module.index()].rank == 0
        {
            // A function is spelled as its file is, `useTheme`.
            let script = match made {
                Made::Function => self.file.and_then(script_module_hint).map(|script| self.pool.word(&script)),
                _ => self.script(),
            };
            let is_function = |script: &Word| {
                self.on.named.iter().any(|named| named.rank == FUNCTION && named.name == *script)
            };
            match script.filter(|script| !is_function(script)) {
                Some(name) => self.set(module, Own::new(name, 100), Reason::Module),
                None if made == Made::Table => self.set(module, Own::new(w::Module, 35), Reason::Module),
                None => {}
            }
        }
    }

    /// The variable of the script itself that it returns, and what is in it: a
    /// table or a function the script makes, or what a call gave it and it
    /// writes its functions into.
    fn module(&mut self) -> Option<(Local, Made)> {
        let main = self.tree.functions.first()?;
        let Stmt::Return(values) = self.tree.stmts[main.body.last()?] else { return None };
        let &[mut value] = self.tree.list(values) else { return None };
        // `return table.freeze(Module)`.
        while let Some((w::table, w::freeze) | (w::NOTHING, w::setmetatable)) = self.callee(value) {
            value = *self.arguments(value).first()?;
        }
        let local = self.local(value)?;
        let binding = self.binding(local);
        if binding.stores != 1 || binding.home != (Home::Local { top: true }) {
            return None;
        }
        // `local Lamp, super = Class("Lamp", Light)`.
        let result = |used: &&uses::Use| used.kind == Kind::Set && used.has(uses::RESULT) && used.slot == 0;
        let value = match binding.only {
            NONE => self.census.uses(local).iter().find(result)?.node,
            only => only,
        };
        let made = match self.tree.expr(value) {
            Expr::Table { .. } => Made::Table,
            Expr::Function(_) => Made::Function,
            Expr::Call { .. } | Expr::Method { .. } => match self.callee(value) {
                Some((w::NOTHING, w::setmetatable | w::newproxy)) => Made::Table,
                // It has the name of what it loads.
                _ if own::loads(self, value) => return None,
                _ => {
                    let within = |place| matches!(place, Place::Field(base, _) if self.local(base) == Some(local));
                    if !self.census.functions.iter().any(|made| within(made.place)) {
                        return None;
                    }
                    Made::Filled
                }
            },
            _ => return None,
        };
        Some((local, made))
    }

    /// Gives every variable the best its evidence says.
    fn decide(&mut self) {
        self.on.open.clear();
        self.on.elements.clear();
        for &local in &self.census.order {
            if self.on.named[local.index()].rank < FUNCTION {
                self.judge(local);
            }
            if self.on.named[local.index()].rank < MEANINGFUL {
                self.on.open.push(local);
            }
            if self.binding(local).has(uses::ONE_OF) {
                self.on.elements.push(local);
            }
        }
    }

    /// The same for those that are still in want of a name.
    fn decide_again(&mut self) {
        let open = std::mem::take(&mut self.on.open);
        for &local in &open {
            if self.on.named[local.index()].rank < MEANINGFUL
                && self.on.waits[local.index()].has_news(local, &self.on.renamed)
            {
                self.judge(local);
            }
        }
        self.on.open = open;
    }

    fn judge(&mut self, local: Local) {
        self.asked = Asked::default();
        let mut found = self.evidence(local, Best::default());
        if let Some((own, _)) = found
            && !self.fits(local, own.name)
        {
            found = self.next_best(local, own.name);
        }
        // The same evidence says more once other names are known.
        if let Some((mut own, why)) = found
            && own.rank >= self.on.named[local.index()].rank
        {
            if let Some(kept) = self.kept_spelling(local)
                && self.pool.camel(kept) == Some(own.name)
                && self.script() != Some(kept)
            {
                own.name = kept;
            }
            self.set(local, own, why);
        }
        self.on.waits[local.index()] = Asked { when: self.on.now, ..self.asked };
    }

    /// What else is said of a variable that cannot have the name that is said
    /// first.
    #[cold]
    fn next_best(&mut self, local: Local, first: Word) -> Option<(Own, Reason)> {
        let mut best = Best { own: None, banned: [first, w::NOTHING, w::NOTHING] };
        loop {
            let (own, why) = self.evidence(local, best)?;
            if self.fits(local, own.name) {
                return Some((own, why));
            }
            *best.banned.iter_mut().find(|name| **name == w::NOTHING)? = own.name;
        }
    }

    /// The name of a member of something known by its name, for a variable that
    /// is named after it.
    fn kept_spelling(&mut self, local: Local) -> Option<Word> {
        let binding = self.binding(local);
        if binding.home != (Home::Local { top: true }) || binding.only == NONE {
            return None;
        }
        self.member_of_handle(binding.only)
    }

    /// The head of a script keeps the spelling of what it takes from a module
    /// or a service: `local Children = Fusion.Children`.
    fn member_of_handle(&mut self, value: Id) -> Option<Word> {
        let (object, key) = match self.is(value) {
            Is::Field { base, key } => (base, key),
            Is::Method { object, name: w::WaitForChild | w::FindFirstChild | w::FindFirstAncestor, .. } => {
                match self.is(self.argument(value, 0)?) {
                    Is::String(key) => (object, key),
                    _ => return None,
                }
            }
            _ => return None,
        };
        let kept = self.pool.type_like(key)
            && !words::builtin(key)
            && !matches!(key, w::Parent | w::Value | w::Name | w::ClassName)
            && self.is_handle(object);
        kept.then_some(key)
    }

    /// Something everybody knows by its name: a service, a module, `script`.
    fn is_handle(&mut self, mut value: Id) -> bool {
        for _ in 0..16 {
            let name = match self.is(value) {
                Is::Global(name) => {
                    return matches!(name, w::game | w::workspace | w::script | w::shared | w::plugin | w::_G)
                        || self.pool.is(name, pool::CAPITALIZED);
                }
                Is::Variable => {
                    return self.called(value).is_some_and(|(name, _)| self.pool.is(name, pool::CAPITALIZED));
                }
                Is::Field { base, key } => {
                    value = base;
                    key
                }
                Is::Method { name: w::GetService, .. } => return true,
                Is::Method { object, name: w::WaitForChild | w::FindFirstChild, .. } => {
                    let key = self.argument(value, 0).map(|key| self.is(key));
                    value = object;
                    if let Some(Is::String(key)) = key { key } else { return false }
                }
                _ => return false,
            };
            if !self.pool.is(name, pool::CAPITALIZED) {
                return false;
            }
        }
        false
    }

    fn evidence(&mut self, local: Local, mut best: Best) -> Option<(Own, Reason)> {
        let mut why = Reason::Giver;
        match self.binding(local).home {
            Home::Nowhere => return None,
            Home::Local { .. } => {
                self.stored(local, &mut best);
                why = Reason::Value;
            }
            Home::Parameter(index) => {
                self.parameter(local, usize::from(index), &mut best);
                if let Some(name) = self.class_of(local).and_then(|class| self.pool.camel(class)) {
                    best.offer(name, 60);
                }
            }
            // What it counts is seldom said better by what it is used for.
            Home::Counter(_) => return Some((Own::new(w::i, 40), why)),
            Home::Each(statement, index) => self.element(local, statement, index, &mut best),
        }
        if best.rank() < MEANINGFUL + 15 {
            let known = best.rank();
            self.used(local, &mut best);
            if best.rank() != known {
                why = Reason::Use;
            }
        }
        best.own.map(|own| (own, why))
    }
}

/// What [`Namer::module`] is.
#[derive(Clone, Copy, PartialEq)]
enum Made {
    Table,
    Function,
    /// `Component.new(...)`, a class or an object of one.
    Filled,
}

/// The best evidence so far. What comes first wins among equals.
#[derive(Clone, Copy)]
struct Best {
    own: Option<Own>,
    /// Names the variable cannot have, [`w::NOTHING`] behind them.
    banned: [Word; 3],
}

impl Default for Best {
    fn default() -> Self {
        Self { own: None, banned: [w::NOTHING; 3] }
    }
}

impl Best {
    fn rank(&self) -> u8 {
        self.own.map_or(0, |own| own.rank)
    }

    fn offer(&mut self, name: Word, rank: u8) {
        self.own(Some(Own::new(name, rank)));
    }

    fn own(&mut self, own: Option<Own>) {
        if let Some(own) = own
            && own.rank > self.rank()
            && (self.banned[0] == w::NOTHING || !self.banned.contains(&own.name))
        {
            self.own = Some(own);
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

impl<T: PartialEq + Copy> Agreed<T> {
    fn note(&mut self, said: T) {
        *self = match *self {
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

impl Values for Namer<'_> {
    type Value = Id;

    fn pool(&mut self) -> &mut Pool {
        self.pool
    }

    fn global(&mut self, value: Id) -> Option<Word> {
        match self.bare(value) {
            Expr::Global(name) => Some(self.text(name)),
            _ => None,
        }
    }

    fn literal(&mut self, value: Id) -> Option<Word> {
        match self.bare(value) {
            Expr::String(text) => Some(self.text(text)),
            _ => None,
        }
    }

    fn number(&mut self, value: Id) -> Option<f64> {
        match self.bare(value) {
            Expr::Number(number) => Some(number),
            _ => None,
        }
    }

    fn is_nil(&mut self, value: Id) -> bool {
        self.bare(value) == Expr::Nil
    }

    fn is_variable(&mut self, value: Id) -> bool {
        self.local(value).is_some()
    }

    fn is(&mut self, mut value: Id) -> Is<Id> {
        while value != NONE
            && let Expr::One(inner) = self.tree.expr(value)
        {
            value = inner;
        }
        match if value == NONE { Expr::Nil } else { self.tree.expr(value) } {
            Expr::Nil => Is::Nil,
            Expr::True => Is::Boolean(true),
            Expr::False => Is::Boolean(false),
            Expr::Number(number) => Is::Number(number),
            Expr::String(string) => Is::String(self.text(string)),
            Expr::Local(_) => Is::Variable,
            Expr::Global(name) => Is::Global(self.text(name)),
            Expr::Field { base, name } => Is::Field { base, key: self.text(name) },
            Expr::Index { base, key } => match self.bare(key) {
                Expr::String(key) => Is::Field { base, key: self.text(key) },
                _ => Is::Index { base, key },
            },
            Expr::Call { callee, count, .. } => Is::Call { callee, count: count.into() },
            Expr::Method { object, name, count, .. } => {
                Is::Method { object, name: self.text(name), count: count.into() }
            }
            Expr::Function(function) => Is::Function(match self.tree.functions[function.index()].name {
                0 => w::NOTHING,
                name => self.text(Text(name - 1)),
            }),
            Expr::Table { items } => match &self.tree.items[items.range()] {
                [item] if self.tree.expr(item.value) == Expr::VarArg => Is::Packed,
                _ => Is::Table,
            },
            Expr::VarArg => Is::Rest,
            Expr::Vector(_) => Is::Vector,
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

    fn called(&mut self, variable: Id) -> Option<(Word, u8)> {
        self.local(variable).map(|local| self.name(local)).filter(|&(_, rank)| rank > learned::HOW_MADE)
    }

    fn is_class(&self, callee: Id) -> bool {
        self.is_real_class(callee)
    }

    fn behind(&self, variable: Id) -> Option<Id> {
        Some(self.binding(self.local(variable)?).only).filter(|only| *only != NONE)
    }

    fn same(&self, one: Id, other: Id) -> bool {
        self.local(one).is_some_and(|local| self.local(other) == Some(local))
    }
}
