//! What a call says of the names on its two sides: a parameter is what is
//! passed to it, a result what the function returns. Such a name is a guess
//! about a guess, so it names only what is still without one, and never
//! ranks above where it comes from.

use super::{
    Agreed, Named, Namer, Pool, Reason, SETTLED, Word,
    own::{self, Is, Own, TYPE, Values},
    uses::{Home, Kind, THROUGH, bare},
    words,
};
use crate::engine::tree::{Expr, FnId, Id, List, Local, NONE};

/// Notes which functions are connected to an event, and which parameters are
/// passed text.
pub(super) fn meet(namer: &mut Namer<'_>) {
    for at in 0..namer.census.calls.len() {
        let (call, within) = namer.census.calls[at];
        let node = namer.tree.expr(call);
        if let Expr::Method { name, .. } = node
            && matches!(namer.text(name), "Connect" | "Once" | "ConnectParallel" | "connect")
            && let Some(&handler) = namer.arguments(call).first()
            && let Some((function, _)) = namer.reached(handler)
        {
            namer.events[function.index()] = call;
        }
        let Some((function, guess)) = namer.target(call) else { continue };
        let kind = if namer.within(within, function) {
            RECURSIVE
        } else if matches!(node, Expr::Call { marks, .. } if marks.restored) {
            RESTORED
        } else {
            WRITTEN
        };
        namer.links.push(Link { call, function, guess, kind });
        if !guess {
            let parameters = namer.tree.functions[function.index()].parameters;
            for (parameter, &argument) in parameters.range().zip(namer.arguments(call)) {
                if matches!(namer.tree.expr(argument), Expr::String(_)) {
                    namer.told[namer.tree.bindings[parameter].index()] = true;
                }
            }
        }
    }
}

/// A call and the function it reaches.
#[derive(Clone, Copy)]
pub(super) struct Link {
    call: Id,
    function: FnId,
    /// Only known by the name of a field.
    guess: bool,
    kind: u8,
}

/// The best kind of call heard so far, and what those of that kind agree on.
#[derive(Clone, Copy)]
struct Vote {
    kind: u8,
    said: Agreed<Option<Word>>,
    rank: u8,
    noun: bool,
}

const NO_VOTE: Vote = Vote { kind: u8::MAX, said: Agreed::Unseen, rank: 0, noun: true };

impl Vote {
    /// A call of a stronger kind makes one of a weaker unheard.
    fn hear(&mut self, kind: u8, said: Option<Named>, pool: &mut Pool<'_>) {
        if kind > self.kind {
            return;
        }
        if kind < self.kind {
            *self = Self { kind, rank: u8::MAX, ..NO_VOTE };
        }
        if let (Agreed::On(Some(seen)), Some(named)) = (self.said, said)
            && seen != named.name
        {
            // Passed an `animationTrack` and a `playingAnimationTrack`, it is
            // the first.
            let end = words::shared_end(pool.str(seen), pool.str(named.name));
            let highest = if end.as_deref().is_some_and(super::weak) { SHARED_KIND } else { SHARED };
            self.rank = self.rank.min(highest);
            self.said = end.map_or(Agreed::Not, |end| Agreed::On(Some(pool.word(end))));
        } else {
            self.said.note(said.map(|named| named.name));
        }
        if let Some(named) = said {
            self.rank = self.rank.min(named.rank);
            self.noun &= named.noun;
        }
    }
}

const MOST_RETURNS: usize = 64;

/// The ranks of a name that is only the end of all that were said.
const SHARED: u8 = 45;
const SHARED_KIND: u8 = 30;

const WRITTEN: u8 = 0;
const RESTORED: u8 = 1;
/// From inside the function itself.
const RECURSIVE: u8 = 2;

/// One round over all calls. Whether anything got a name.
pub(super) fn follow(namer: &mut Namer<'_>) -> bool {
    // What the calls pass, what is passed where only a name says it is the same
    // function, and what the parameters a variable is passed to are called.
    let mut votes = vec![[NO_VOTE; 4]; namer.tree.locals.len()];
    for at in 0..namer.links.len() {
        let Link { call, function, guess, kind } = namer.links[at];
        // `x:name(a)` passes `x` first.
        let skipped = usize::from(matches!(namer.tree.expr(call), Expr::Method { .. }));
        let arguments = namer.arguments(call);
        let tree = namer.tree;
        let parameters = &tree.bindings[tree.functions[function.index()].parameters.range()];
        for (index, &parameter) in parameters.iter().enumerate().skip(skipped) {
            let argument = arguments.get(index - skipped).copied();
            if kind == RESTORED
                && argument.is_some_and(|value| {
                    matches!(
                        namer.bare(value),
                        Expr::String(_) | Expr::Number(_) | Expr::True | Expr::False | Expr::Nil
                    )
                })
            {
                continue;
            }
            let wanted = namer.named[parameter.index()].rank < SETTLED;
            if wanted {
                let said = argument.and_then(|value| namer.argument_name(value));
                votes[parameter.index()][usize::from(guess)].hear(kind, said, &mut namer.pool);
            }
            if let Some(local) = argument.and_then(|value| namer.local(value))
                && namer.named[local.index()].rank < SETTLED
                && namer.census.bindings[local.index()].stores <= 1
                && !guess
                && let named = namer.named[parameter.index()]
                && named.rank > TYPE
                && namer.sure(named)
            {
                votes[local.index()][2].hear(WRITTEN, Some(named), &mut namer.pool);
            }
        }
    }
    for at in 0..namer.census.order.len() {
        if let Some((collection, named)) = namer.taken_out_of(namer.census.order[at]) {
            votes[collection.index()][3].hear(WRITTEN, Some(named), &mut namer.pool);
        }
    }
    let mut changed = false;
    for at in 0..namer.census.order.len() {
        let local = namer.census.order[at];
        let known = namer.named[local.index()];
        if known.rank >= SETTLED {
            continue;
        }
        let mut best = known;
        let [passed, guessed, filled, held] = votes[local.index()];
        for (vote, highest) in [(passed, 49), (held, 44), (filled, 30), (guessed, 24)] {
            let Agreed::On(Some(name)) = vote.said else { continue };
            // What goes over many things is not called one, whoever says so;
            // and a kind is worth no name.
            let kind = super::weak(namer.pool.str(name)) || namer.pool.str(name) == "item";
            if best.rank != 0 && best.noun && kind {
                continue;
            }
            // That two are of a kind says less than any name.
            let held = if best.noun || best.rank == 0 { best.rank } else { TYPE };
            if vote.rank.min(highest) > held {
                best = Named { name, rank: vote.rank.min(highest), noun: vote.noun, why: Reason::Call };
            }
        }
        if let Some(own) = namer.returned(local)
            && own.rank > best.rank
        {
            best = Named { name: namer.pool.word(own.name), rank: own.rank, noun: own.noun, why: Reason::Call };
        }
        if best != known {
            namer.named[local.index()] = best;
            changed = true;
        }
    }
    changed
}

impl Namer<'_> {
    /// Whether code of `function`, or of one in it, is in `outer`.
    fn within(&self, function: u32, outer: FnId) -> bool {
        let mut at = function;
        while at != 0 {
            if at == outer.0 {
                return true;
            }
            at = self.census.functions[at as usize].parent;
        }
        false
    }

    /// Whether a name says what a thing is in the caller too: `self` and the
    /// two sides of a comparison do not.
    fn sure(&self, named: Named) -> bool {
        !matches!(self.pool.str(named.name), "self" | "_" | "a" | "b") && named.noun
    }

    /// The collection a variable is one of, and what the name of that one says
    /// the collection is: `childNames` if a loop takes each `childName` out.
    fn taken_out_of(&mut self, one: Local) -> Option<(Local, Named)> {
        let binding = &self.census.bindings[one.index()];
        let taken = match binding.home {
            Home::Each(_, index) => index == 1,
            Home::Local { .. } => {
                binding.only != NONE && matches!(self.tree.expr(binding.only), Expr::Index { .. })
            }
            _ => false,
        };
        let named = self.named[one.index()];
        if !taken || named.rank < 34 || !self.sure(named) {
            return None;
        }
        let from = match binding.home {
            Home::Each(statement, 1) => self.iterated(statement)?,
            Home::Local { .. } if binding.only != NONE => match self.is(binding.only) {
                Is::Index { base, .. } => base,
                _ => return None,
            },
            _ => return None,
        };
        let from = self.local(from).filter(|from| self.named[from.index()].rank < SETTLED)?;
        let name = self.pool.str(named.name);
        // A list of instances is one of more than anything.
        if super::state::vague(name) && name != "instance" {
            return None;
        }
        let many = words::many(name)?;
        Some((from, Named { name: self.pool.word(many), ..named }))
    }

    /// The name of an argument.
    fn argument_name(&mut self, value: Id) -> Option<Named> {
        if let Some(local) = self.local(value) {
            let named = self.named[local.index()];
            let anywhere = says_nothing(self.pool.str(named.name));
            if named.rank == 0 || !named.noun || anywhere {
                return None;
            }
            // Only the head of a script spells `Humanoid` like that.
            let name = self.pool.str(named.name);
            let name = if words::constant(name) {
                no_constant(name)
            } else if self.kept_spelling(local).is_some() {
                words::camel(name)
            } else {
                None
            };
            return Some(Named { name: name.map_or(named.name, |name| self.pool.word(name)), ..named });
        }
        let own = own::name(self, value).filter(|own| own.noun && !says_nothing(&own.name))?;
        let rank = if own::only_a_type(self, value) { TYPE } else { own.rank };
        let name = if words::constant(&own.name) { no_constant(&own.name).map(Into::into) } else { None };
        Some(Named { name: self.pool.word(name.unwrap_or(own.name)), rank, noun: own.noun, why: Reason::Call })
    }

    /// The name a variable gets from what a function returns: as the one it
    /// returns, or as the one that takes the result.
    fn returned(&self, local: Local) -> Option<Own> {
        let own = |name: String, rank| Some(Own { name: name.into(), rank, noun: true });
        // `getScanRoots` returns `roots` on every path: they are scan roots.
        let binding = &self.census.bindings[local.index()];
        let Home::Local { .. } = binding.home else { return None };
        if let Some(used) =
            self.census.uses(local).iter().find(|used| used.kind == Kind::Returned && used.other == Id(1))
            && self.always_returned(FnId(used.function), local)
            && let Some(name) = self.function_name(FnId(used.function)).and_then(words::of_maker)
        {
            return own(name, if binding.function == used.function && !used.has(THROUGH) { 40 } else { SETTLED });
        }
        // `local track = loadTrack(...)`.
        if binding.stores != 1 {
            return None;
        }
        let store = self.census.uses(local).iter().find(|used| used.kind == Kind::Set && used.node != NONE)?;
        let call = bare(self.tree, store.node);
        let (function, false) = self.target(call)? else { return None };
        if let Some(name) = self.looked_up(function, call) {
            return own(name, 41);
        }
        let (name, rank) = self.result_of(function, usize::from(store.slot))?;
        own(name, rank.min(40))
    }

    /// `drop` of `findChild(model, "Drop")`, a function that returns what it
    /// finds by the name it is given.
    fn looked_up(&self, function: FnId, call: Id) -> Option<String> {
        let arguments = self.arguments(call);
        let object = matches!(self.tree.expr(call), Expr::Method { .. });
        if !arguments.iter().any(|&argument| matches!(self.tree.expr(argument), Expr::String(_))) {
            return None;
        }
        let parameters = self.tree.functions[function.index()].parameters.range();
        let parameters = self.tree.bindings[parameters].get(usize::from(object)..)?;
        if self.returns(function).nth(MOST_RETURNS).is_some() {
            return None;
        }
        let mut found = Agreed::Unseen;
        for values in self.returns(function) {
            let &[value] = self.tree.list(values) else { return None };
            if self.bare(value) != Expr::Nil {
                found.note(self.behind(value).unwrap_or(value));
            }
        }
        let found = found.on()?;
        let name = own::name(&Filled { namer: self, parameters, arguments }, found)?.name;
        (own::name(self, found)?.name != name).then(|| name.into_owned())
    }

    fn returns(&self, function: FnId) -> impl Iterator<Item = List> {
        self.census.returns(function).iter().map(|&(_, values)| values)
    }

    fn always_returned(&self, function: FnId, local: Local) -> bool {
        self.returns(function).all(|values| match *self.tree.list(values) {
            [value] => match self.tree.expr(value) {
                Expr::Or(list) => self.local(self.tree.list(list)[0]) == Some(local),
                _ => self.local(value) == Some(local),
            },
            _ => false,
        })
    }

    /// What every `return` of a function gives in one place, but for `nil`.
    fn result_of(&self, function: FnId, slot: usize) -> Option<(String, u8)> {
        // One with more ways out is asked for by many calls, and agrees seldom.
        if self.returns(function).nth(MOST_RETURNS).is_some() {
            return None;
        }
        let mut agreed = Agreed::Unseen;
        for values in self.returns(function) {
            let value = *self.tree.list(values).get(slot)?;
            agreed.note(match self.bare(value) {
                Expr::Nil => continue,
                Expr::Local(local) => (Some(local), None),
                Expr::Field { name, .. } => (None, Some(name)),
                _ => return None,
            });
        }
        let parameter = |local: Local| matches!(self.census.bindings[local.index()].home, Home::Parameter(_));
        match agreed.on()? {
            (Some(local), _) if !parameter(local) => {
                let (name, rank) = self.name(local);
                (rank > TYPE && !matches!(name, "self" | "_")).then(|| (name.to_owned(), rank))
            }
            (_, Some(name)) => Some((words::of_key(self.text(name)).ok()?, 60)),
            _ => None,
        }
    }
}

/// The code of a function, read with the strings a call gives it.
struct Filled<'n, 't> {
    namer: &'n Namer<'t>,
    parameters: &'n [Local],
    arguments: &'n [Id],
}

impl<'t> Values<'t> for Filled<'_, 't> {
    type Value = Id;

    fn is(&self, value: Id) -> Is<'t, Id> {
        let given = self
            .namer
            .local(value)
            .and_then(|local| self.parameters.iter().position(|&parameter| parameter == local))
            .and_then(|at| self.arguments.get(at))
            .map(|&argument| self.namer.is(argument));
        given.filter(|given| matches!(given, Is::String(_))).unwrap_or_else(|| self.namer.is(value))
    }

    fn argument(&self, call: Id, index: usize) -> Option<Id> {
        self.namer.argument(call, index)
    }

    fn choice(&self, select: Id, index: usize) -> Option<Id> {
        self.namer.choice(select, index)
    }

    fn last_item(&self, table: Id) -> Option<Id> {
        self.namer.last_item(table)
    }

    fn called(&self, variable: Id) -> Option<(&str, u8)> {
        self.namer.called(variable)
    }

    fn behind(&self, variable: Id) -> Option<Id> {
        self.namer.behind(variable)
    }
}

/// `MAX_SPEED` as the name of something that is not always the same.
fn no_constant(name: &str) -> Option<String> {
    words::camel(&name.to_ascii_lowercase().split('_').map(words::capitalized).collect::<String>())
}

/// Names that say something only where they stand. `v` of `item.v` would look
/// like any other `v11`.
fn says_nothing(name: &str) -> bool {
    matches!(name, "_" | "self" | "i" | "k" | "v" | "p" | "clone" | "parent")
}
