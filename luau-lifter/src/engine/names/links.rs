//! What a call says of the names on its two sides: a parameter is what is
//! passed to it, a result what the function returns. Such a name is a guess
//! about a guess, so it names only what is still without one, and never
//! ranks above where it comes from.

use super::{
    Agreed, Named, Namer, Reason, SETTLED,
    methods::Receiver,
    own::{self, Is, TYPE, Values},
    pool::{Own, Pool, Word},
    uses::{CALLED, FUNCTION, Home, Kind, Place, THROUGH, any, bare},
    vocabulary as w, words,
};
use crate::engine::tree::{Binary, Expr, FnId, Id, List, Local, NONE};

/// Notes which functions are connected to an event, and which parameters are
/// passed text.
pub(super) fn meet(namer: &mut Namer<'_>) {
    for &call in &namer.census.connections {
        if let Some((function, _)) = namer.reached(namer.arguments(call)[0]) {
            namer.on.events[function.index()] = call;
        }
    }
    // Most calls reach nothing the script makes.
    let known = |namer: &Namer<'_>, callee: Id| match namer.tree.expr(callee) {
        Expr::Field { name, .. } => namer.on.fields.any(name),
        Expr::Global(name) => namer.on.globals.any(name),
        Expr::Local(local) => namer.binding(local).has(FUNCTION) || namer.is_real_class(callee),
        _ => true,
    };
    for &(call, within) in &namer.census.calls {
        let some = match namer.tree.expr(call) {
            Expr::Method { name, .. } => namer.on.fields.any(name),
            Expr::Call { callee, .. } => known(namer, callee),
            _ => false,
        };
        if !some {
            continue;
        }
        let Some((function, guess)) = namer.target(call) else { continue };
        let kind = if namer.within(within, function) {
            RECURSIVE
        } else if matches!(namer.tree.expr(call), Expr::Call { marks, .. } if marks.restored) {
            RESTORED
        } else {
            WRITTEN
        };
        namer.on.links.all.push(Link { call, function, guess, kind });
        if !guess {
            let parameters = namer.tree.functions[function.index()].parameters.range();
            let constructs = matches!(namer.tree.expr(call), Expr::Call { callee, .. } if namer.is_real_class(callee));
            for (parameter, &argument) in parameters.skip(usize::from(constructs)).zip(namer.arguments(call)) {
                if matches!(namer.tree.expr(argument), Expr::String(_)) {
                    namer.on.told[namer.tree.bindings[parameter].index()] = true;
                }
            }
        }
    }
}

/// A call and the function it reaches.
#[derive(Clone, Copy)]
struct Link {
    call: Id,
    function: FnId,
    /// Only known by the name of a field.
    guess: bool,
    kind: u8,
}

#[derive(Default)]
pub(super) struct Links {
    all: Vec<Link>,
    /// Beside [`crate::engine::tree::Tree::locals`]: one above the place of its
    /// votes, zero for none.
    voted: Vec<u32>,
    votes: Vec<[Vote; 4]>,
}

impl Links {
    pub fn clear(&mut self) {
        self.all.clear();
    }

    /// What was said of a variable: by what the calls pass, by what is passed
    /// where only a name says it is the same function, by what the parameters
    /// a variable is passed to are called, and by what is taken out of it.
    fn of(&mut self, local: Local) -> &mut [Vote; 4] {
        let voted = &mut self.voted[local.index()];
        if *voted == 0 {
            self.votes.push([NO_VOTE; 4]);
            *voted = self.votes.len() as u32;
        }
        &mut self.votes[*voted as usize - 1]
    }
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
    fn hear(&mut self, kind: u8, said: Option<Named>, pool: &mut Pool) {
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
            let end = pool.shared_end(seen, named.name);
            let highest = if end.is_some_and(super::weak) { SHARED_KIND } else { SHARED };
            self.rank = self.rank.min(highest);
            self.said = end.map_or(Agreed::Not, |end| Agreed::On(Some(end)));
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

/// That of a value which is named by the key it is read from.
const READ: u8 = 60;

/// That of a parameter which a function gives itself changed.
const PASSED_ON: u8 = 29;

const WRITTEN: u8 = 0;
const RESTORED: u8 = 1;
/// From inside the function itself.
const RECURSIVE: u8 = 2;

/// One round over all calls. Whether anything got a name.
pub(super) fn follow(namer: &mut Namer<'_>) -> bool {
    let tree = namer.tree;
    let mut links = std::mem::take(&mut namer.on.links);
    links.voted.clear();
    links.voted.resize(tree.locals.len(), 0);
    links.votes.clear();
    // `x:name(a)` passes `x` first, and `Class(a)` the new object.
    let skipped = |namer: &Namer<'_>, call: Id| {
        usize::from(match tree.expr(call) {
            Expr::Method { .. } => true,
            Expr::Call { callee, .. } => namer.is_real_class(callee),
            _ => false,
        })
    };
    // These say what a parameter is, and the other calls what is passed there.
    for &Link { call, function, .. } in links.all.iter().filter(|link| link.kind == RECURSIVE) {
        let parameters = &tree.bindings[tree.functions[function.index()].parameters.range()];
        for (&parameter, &value) in parameters.iter().skip(skipped(namer, call)).zip(namer.arguments(call)) {
            let named = namer.on.named[parameter.index()];
            if named.rank < PASSED_ON
                && named.name != w::instance
                && let Some(name) = namer.passed_on(parameter, value, parameters.len())
            {
                namer.rename(parameter, Named { name, rank: PASSED_ON, noun: true, why: Reason::Use });
            }
        }
    }
    for at in 0..links.all.len() {
        let Link { call, function, guess, kind } = links.all[at];
        let skipped = skipped(namer, call);
        let arguments = namer.arguments(call);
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
            let named = namer.on.named[parameter.index()];
            if named.rank < SETTLED {
                let said = argument.and_then(|value| namer.argument_name(value));
                links.of(parameter)[usize::from(guess)].hear(kind, said, namer.pool);
            }
            if let Some(local) = argument.and_then(|value| namer.local(value))
                && namer.on.named[local.index()].rank < SETTLED
                && namer.binding(local).stores <= 1
                && !guess
                && named.rank > TYPE
                && named.why != Reason::Habit
                && sure(named)
            {
                links.of(local)[2].hear(WRITTEN, Some(named), namer.pool);
            }
        }
    }
    for at in 0..namer.on.elements.len() {
        if let Some((collection, named)) = namer.taken_out_of(namer.on.elements[at], 34, SETTLED) {
            links.of(collection)[3].hear(WRITTEN, Some(named), namer.pool);
        }
    }
    let mut changed = false;
    for at in 0..namer.on.open.len() {
        let local = namer.on.open[at];
        let known = namer.on.named[local.index()];
        if known.rank >= SETTLED {
            continue;
        }
        let mut best = known;
        if let Some(votes) = links.voted[local.index()].checked_sub(1) {
            let [passed, guessed, filled, held] = links.votes[votes as usize];
            for (vote, highest) in [(passed, 49), (held, 44), (filled, 30), (guessed, 24)] {
                let Agreed::On(Some(name)) = vote.said else { continue };
                // What goes over many things is not called one, whoever says
                // so; and a kind is worth no name.
                let kind = super::weak(name) || name == w::item;
                if best.rank != 0 && best.noun && kind {
                    continue;
                }
                // That two are of a kind says less than any name.
                let held = if best.noun || best.rank == 0 { best.rank } else { TYPE };
                // What the callers read under that name is called that.
                if vote.rank.min(highest) > held && (vote.rank >= READ || namer.fits(local, name)) {
                    best = Named { name, rank: vote.rank.min(highest), noun: vote.noun, why: Reason::Call };
                }
            }
        }
        if namer.binding(local).has(any(&[Kind::Returned]) | CALLED)
            && let Some(own) = namer.returned(local)
            && own.rank > best.rank
            && namer.fits(local, own.name)
        {
            best = Named { name: own.name, rank: own.rank, noun: own.noun, why: Reason::Call };
        }
        if best != known {
            namer.rename(local, best);
            changed = true;
        }
    }
    namer.on.links = links;
    changed
}

/// Whether a name says what a thing is in the caller too: `self` and the two
/// sides of a comparison do not.
fn sure(named: Named) -> bool {
    named.noun && !matches!(named.name, w::SELF | w::UNREAD | w::a | w::b)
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

    /// The collection a variable is one of, and what the name of that one says
    /// the collection is: `childNames` if a loop takes each `childName` out.
    /// `least`: the rank that takes, `below`: which one the collection has not
    /// reached yet.
    pub(super) fn taken_out_of(&mut self, one: Local, least: u8, below: u8) -> Option<(Local, Named)> {
        let named = self.on.named[one.index()];
        if named.rank < least {
            return None;
        }
        let binding = self.binding(one);
        let from = match binding.home {
            Home::Each(statement, 1) if sure(named) => self.iterated(statement)?,
            Home::Local { .. } if binding.only != NONE => match match self.tree.expr(binding.only) {
                Expr::Or(list) => self.tree.expr(self.tree.list(list)[0]),
                only => only,
            } {
                Expr::Index { base, key } if sure(named) && !matches!(self.bare(key), Expr::String(_)) => base,
                _ => return None,
            },
            _ => return None,
        };
        let from = self.local(from).filter(|from| self.on.named[from.index()].rank < below)?;
        // A list of instances is one of more than anything.
        let kind = named.name == w::instance || least < 34 && matches!(named.name, w::key | w::item);
        if super::state::vague(self.pool, named.name) && !kind {
            return None;
        }
        Some((from, Named { name: self.pool.many(named.name)?, ..named }))
    }

    /// What a function calls itself with in the place of its parameter: a part
    /// of the `node` it has, or one step further down.
    fn passed_on(&mut self, parameter: Local, value: Id, parameters: usize) -> Option<Word> {
        match self.bare(value) {
            // `for _, child in node.children do`
            Expr::Local(one) => match self.binding(one).home {
                Home::Each(statement, 1) => self.iterated(statement).is_some_and(|over| self.part_of(over, parameter)),
                Home::Local { .. } => self.census.uses(one).iter().any(|used| used.writes() && self.part_of(used.node, parameter)),
                _ => false,
            }
            .then_some(w::node),
            _ if self.part_of(value, parameter) => Some(w::node),
            Expr::Binary { op: Binary::Add | Binary::Sub, left, right }
                if self.local(left) == Some(parameter) && matches!(self.bare(right), Expr::Number(_)) =>
            {
                Some(if self.binding(parameter).has(any(&[Kind::Key])) {
                    w::index
                } else if parameters == 1 {
                    w::n
                } else {
                    w::depth
                })
            }
            _ => None,
        }
    }

    /// `node.left`, `node[2]`. The way to `node.Parent` leads up.
    fn part_of(&mut self, part: Id, whole: Local) -> bool {
        match self.bare(part) {
            Expr::Field { base, name } => self.local(base) == Some(whole) && self.text(name) != w::Parent,
            Expr::Index { base, key } => self.local(base) == Some(whole) && matches!(self.bare(key), Expr::Number(_)),
            _ => false,
        }
    }

    /// The name of an argument.
    fn argument_name(&mut self, value: Id) -> Option<Named> {
        if let Some(local) = self.local(value) {
            let local = self.known_as(local);
            let binding = self.binding(local);
            if binding.home == Home::Parameter(0)
                && self.on.receivers[binding.function as usize] != Receiver::None
                && let Some(class) = self.class_of(local)
            {
                // `Connection(self, ...)` in a method of `Signal`.
                return self.pool.camel(class).map(|name| Named { name, rank: 45, noun: true, why: Reason::Call });
            }
            let named = self.on.named[local.index()];
            if named.rank == 0 || !named.noun || named.why == Reason::Habit || says_nothing(named.name) {
                return None;
            }
            // Only the head of a script spells `Humanoid` like that.
            let name = if self.pool.constant(named.name) {
                self.no_constant(named.name)
            } else if self.kept_spelling(local).is_some() {
                self.pool.camel(named.name)
            } else {
                None
            };
            // Two vectors a function takes are not `vector3` and `b`.
            let rank = if matches!(named.name, w::vector3 | w::vector2 | w::vector) { TYPE } else { named.rank };
            return Some(Named { name: self.pool.uncloned(name.unwrap_or(named.name)), rank, ..named });
        }
        // A function that is passed `print` is no `Print`.
        if self.global(value).is_some_and(words::builtin) {
            return None;
        }
        let own = own::name(self, value).filter(|own| own.noun && !says_nothing(own.name))?;
        let rank = if own::only_a_type(self, value) { TYPE } else { own.rank };
        let name = if self.pool.constant(own.name) { self.no_constant(own.name) } else { None };
        Some(Named { name: self.pool.uncloned(name.unwrap_or(own.name)), rank, noun: own.noun, why: Reason::Call })
    }

    /// `MAX_SPEED` as the name of something that is not always the same.
    fn no_constant(&mut self, name: Word) -> Option<Word> {
        words::no_constant(self.pool.str(name)).map(|name| self.pool.word(&name))
    }

    /// The name a variable gets from what a function returns: as the one it
    /// returns, or as the one that takes the result.
    fn returned(&mut self, local: Local) -> Option<Own> {
        // `getScanRoots` returns `roots` on every path: they are scan roots.
        let binding = self.binding(local);
        let Home::Local { .. } = binding.home else { return None };
        if binding.has(any(&[Kind::Returned]))
            && let Some(used) = self
                .census
                .uses(local)
                .iter()
                .find(|used| used.kind == Kind::Returned && used.other == Id(1))
            && self.always_returned(FnId(used.function), local)
            && let Some(function) = self.function_name(FnId(used.function))
            && let Some(name) = self.pool.of_maker(function).or_else(|| {
                // `function Module.IsReady() return isReady end`
                let member = matches!(self.census.functions[used.function as usize].place, Place::Field(..) | Place::Entry(..));
                if member && self.pool.asks(function) { self.pool.camel(function) } else { None }
            })
        {
            let own = binding.function == used.function && !used.has(THROUGH);
            return Some(Own::new(name, if own { 40 } else { SETTLED }));
        }
        // `local track = loadTrack(...)`.
        if binding.stores != 1 || !binding.has(CALLED) {
            return None;
        }
        let store = self.census.uses(local).iter().find(|used| used.kind == Kind::Set && used.node != NONE)?;
        let call = bare(self.tree, store.node);
        let (function, false) = self.target(call)? else { return None };
        if let Some(name) = self.looked_up(function, call) {
            return Some(Own::new(name, 41));
        }
        let (name, rank) = self.result_of(function, usize::from(store.slot))?;
        Some(Own::new(name, rank.min(40)))
    }

    /// `drop` of `findChild(model, "Drop")`, a function that returns what it
    /// finds by the name it is given.
    fn looked_up(&mut self, function: FnId, call: Id) -> Option<Word> {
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
        let name = own::name(&mut Filled { namer: self, parameters, arguments }, found)?.name;
        (own::name(self, found)?.name != name).then_some(name)
    }

    fn returns(&self, function: FnId) -> impl Iterator<Item = List> + use<'_> {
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
    fn result_of(&mut self, function: FnId, slot: usize) -> Option<(Word, u8)> {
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
        match agreed.on()? {
            (Some(local), _) if !self.binding(local).home.is_parameter() => {
                let (name, rank) = self.name(self.known_as(local));
                (rank > TYPE && !matches!(name, w::SELF | w::UNREAD)).then_some((name, rank))
            }
            (_, Some(name)) => {
                let name = self.text(name);
                Some((self.pool.of_key(name).ok()?, 60))
            }
            _ => None,
        }
    }
}

/// The code of a function, read with the strings a call gives it.
struct Filled<'n, 'w> {
    namer: &'n mut Namer<'w>,
    parameters: &'n [Local],
    arguments: &'n [Id],
}

impl Values for Filled<'_, '_> {
    type Value = Id;

    fn pool(&mut self) -> &mut Pool {
        self.namer.pool()
    }

    fn is(&mut self, value: Id) -> Is<Id> {
        let given = self
            .namer
            .local(value)
            .and_then(|local| self.parameters.iter().position(|&parameter| parameter == local))
            .and_then(|at| self.arguments.get(at))
            .and_then(|&argument| self.namer.literal(argument));
        given.map_or_else(|| self.namer.is(value), Is::String)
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

    fn called(&mut self, variable: Id) -> Option<(Word, u8)> {
        self.namer.called(variable)
    }

    fn behind(&self, variable: Id) -> Option<Id> {
        self.namer.behind(variable)
    }

    fn same(&self, one: Id, other: Id) -> bool {
        self.namer.same(one, other)
    }
}

/// Names that say something only where they stand. `v` of `item.v` would look
/// like any other `v11`.
fn says_nothing(name: Word) -> bool {
    matches!(name, w::UNREAD | w::SELF | w::i | w::k | w::v | w::p | w::clone | w::parent)
}
