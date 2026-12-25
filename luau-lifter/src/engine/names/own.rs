//! What a value calls itself: the key it is read from, the module it loads,
//! the class it is made of. Asked twice, by the plan of values in registers
//! (a value with a name of its own is worth a variable) and by the names of
//! the finished tree. Both answer [`Values`], so there is one set of rules.
//!
//! Nothing here looks at what is done with the value: that says what it is
//! for, and belongs to [`super::roles`].

use super::{
    api,
    kinds::{Kinds, NUMBER, STRING, can_be},
    pool::{By, CAPITAL, CAPITALIZED, GENERATED, LEGAL, Own, Pool, SCORE, Start, Word},
    vocabulary as w, words,
};
use crate::engine::tree::Binary;

/// What a value is, one step deep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Is<V> {
    Nil,
    Boolean(bool),
    Number(f64),
    String(Word),
    /// A variable: what is in it may change.
    Variable,
    Global(Word),
    Field {
        base: V,
        key: Word,
    },
    Index {
        base: V,
        key: V,
    },
    Call {
        callee: V,
        count: usize,
    },
    Method {
        object: V,
        name: Word,
        count: usize,
    },
    /// With its name in the bytecode.
    Function(Word),
    Table,
    /// `Vector3.new(0, 1, 0)` as a constant.
    Vector,
    /// `...`.
    Rest,
    /// `{ ... }`.
    Packed,
    Length(V),
    Binary(Binary, V, V),
    /// The last operand: what comes out when all hold.
    And(V),
    /// The first two operands.
    Or(V, V),
    /// `if ... then ... else ...`: [`Values::choice`] gives its values.
    Select,
    Other,
}

/// Where the rules read values.
pub(super) trait Values {
    type Value: Copy + PartialEq;

    fn pool(&mut self) -> &mut Pool;

    fn is(&mut self, value: Self::Value) -> Is<Self::Value>;

    // Shorter ways to ask for one thing only.

    /// The name of a global.
    fn global(&mut self, value: Self::Value) -> Option<Word> {
        match self.is(value) {
            Is::Global(name) => Some(name),
            _ => None,
        }
    }

    /// The text of a string.
    fn literal(&mut self, value: Self::Value) -> Option<Word> {
        match self.is(value) {
            Is::String(text) => Some(text),
            _ => None,
        }
    }

    fn number(&mut self, value: Self::Value) -> Option<f64> {
        match self.is(value) {
            Is::Number(number) => Some(number),
            _ => None,
        }
    }

    fn is_nil(&mut self, value: Self::Value) -> bool {
        self.is(value) == Is::Nil
    }

    fn is_variable(&mut self, value: Self::Value) -> bool {
        self.is(value) == Is::Variable
    }

    fn argument(&self, call: Self::Value, index: usize) -> Option<Self::Value>;

    /// A value an [`Is::Select`] can give.
    fn choice(&self, select: Self::Value, index: usize) -> Option<Self::Value>;

    /// The last value of a table without keys.
    fn last_item(&self, table: Self::Value) -> Option<Self::Value>;

    /// What a variable is called, if anything says so, and how sure that is.
    fn called(&mut self, variable: Self::Value) -> Option<(Word, u8)>;

    /// The one value a variable ever holds.
    fn behind(&self, variable: Self::Value) -> Option<Self::Value>;

    /// Whether calling something makes an object of a class of Luau.
    fn is_class(&self, _callee: Self::Value) -> bool {
        false
    }

    /// Whether two values are one variable.
    fn same(&self, one: Self::Value, other: Self::Value) -> bool;
}

/// From here on a name says enough to give a value a variable for it alone.
pub(in crate::engine) const MEANINGFUL: u8 = 45;

/// From here on it says more than the operation that makes the value, and is
/// worth the variable the source had for it.
pub(in crate::engine) const TELLING: u8 = 35;

/// The rank of a type that names a value only by its kind.
pub(super) const TYPE: u8 = 20;

/// That of `parent`: enough for a variable, less than any other key.
pub(super) const PARENT: u8 = 59;

const DEEPEST: usize = 16;

fn own(name: Word, rank: u8) -> Option<Own> {
    Some(Own::new(name, rank))
}

fn made(name: Option<Word>, rank: u8) -> Option<Own> {
    own(name?, rank)
}

/// The word for what an operation gives. It says nothing of what it is for.
fn computed(name: Word) -> Option<Own> {
    Some(Own { name, rank: 30, noun: false })
}

/// The name of a value.
pub(super) fn name<S: Values>(of: &mut S, value: S::Value) -> Option<Own> {
    at(of, value, 0)
}

fn at<S: Values>(of: &mut S, value: S::Value, depth: usize) -> Option<Own> {
    if depth == DEEPEST {
        return None;
    }
    match of.is(value) {
        Is::Global(name) => made(of.pool().kept(name), 60),
        Is::Field { base, key } => field(of, base, key),
        Is::Index { base, key } => {
            if of.global(base) == Some(w::_G) && of.global(key) == Some(w::script) {
                return own(w::TS, 75);
            }
            let Some(collection) = collection(of, base) else { return under(of, key) };
            if of.pool().bare_collection(collection) {
                return own(w::item, 26);
            }
            // Named after a guess, it is one as well. And `iconsByPlayer` may
            // have an icon or the icons for each.
            let most = if of.pool().str(collection).contains("By") { 36 } else { 45 };
            let rank = of.called(base).map_or(most, |(_, rank)| rank.min(most));
            made(of.pool().element(collection), rank).or_else(|| under(of, key))
        }
        Is::Call { callee, count } => call(of, value, callee, count, depth),
        Is::Method { object, name, count } => method(of, value, object, name, count, depth),
        Is::Function(name) => made(of.pool().camel(name), 60).or(own(w::r#fn, 30)),
        Is::Packed => own(w::args, 60),
        Is::Length(_) => own(w::len, 30),
        Is::Vector => own(w::vector3, 60),
        Is::Binary(op, left, right) => binary(of, op, left, right, depth),
        Is::And(last) => guarded_child(of, last).or_else(|| at(of, last, depth + 1)),
        // `x and 1 or -1`
        Is::Or(first, second) if let Is::And(last) = of.is(first) && signs(of, last, second) => own(w::sign, 40),
        // `attributes[name] or attributes.Icon`: an entry looked up by a
        // computed key says nothing, what stands in for it does.
        Is::Or(first, second) => match of.is(first) {
            // `x and a or b` chooses.
            Is::And(last) if !constant(of, second) && !matches!(of.is(second), Is::Or(..)) => {
                let first = chosen(of, last, depth)?;
                match chosen(of, second, depth) {
                    Some(second) => either(of.pool(), first, second),
                    None => Some(first),
                }
            }
            Is::Index { .. } => {
                let second = at(of, second, depth + 1).filter(|own| own.rank >= MEANINGFUL);
                second.or_else(|| at(of, first, depth + 1))
            }
            // `options or {}`, `speed or 16`
            Is::Variable if of.is(second) == Is::Table || constant(of, second) => {
                let own = chosen(of, first, depth).filter(|own| of.is(second) == Is::Table || !super::state::vague(of.pool(), own.name))?;
                Some(Own { rank: own.rank.min(MEANINGFUL - 1), ..own })
            }
            // Any other default may be no child at all.
            _ => at(of, first, depth + 1).filter(|own| own.name != w::child || of.is_nil(second)),
        },
        Is::Select if let (Some(first), Some(second), None) = (of.choice(value, 0), of.choice(value, 1), of.choice(value, 2))
            && signs(of, first, second) =>
        {
            own(w::sign, 40)
        }
        Is::Select => {
            let mut said = None;
            let mut index = 0;
            while let Some(choice) = of.choice(value, index) {
                index += 1;
                // `if game:IsLoaded() then require(x.Hud) else {}`
                if constant(of, choice) || of.is(choice) == Is::Table {
                    continue;
                }
                // One that is only a variable may be shown as something else.
                let own = at(of, choice, depth + 1)
                    .or_else(|| chosen(of, choice, depth).map(|own| Own { rank: own.rank.min(MEANINGFUL - 1), ..own }))?;
                said = Some(match said {
                    None => own,
                    Some(said) => either(of.pool(), said, own)?,
                });
            }
            said
        }
        _ => None,
    }
}

/// Whether two values are 1 and -1.
fn signs<S: Values>(of: &mut S, one: S::Value, other: S::Value) -> bool {
    matches!((of.number(one), of.number(other)), (Some(1.0), Some(-1.0)) | (Some(-1.0), Some(1.0)))
}

/// `self[InternalData]`: a key everybody knows by its name.
fn under<S: Values>(of: &mut S, key: S::Value) -> Option<Own> {
    let (name, _) = of.called(key).filter(|&(_, rank)| rank >= 40)?;
    let pool = of.pool();
    if pool.type_like(name) { made(pool.camel(name), 47) } else { None }
}

fn field<S: Values>(of: &mut S, base: S::Value, key: Word) -> Option<Own> {
    match key {
        w::Magnitude | w::magnitude | w::Unit | w::unit => {
            if let Is::Binary(Binary::Sub, ..) = of.is(base) {
                return own(if matches!(key, w::Unit | w::unit) { w::direction } else { w::distance }, 60);
            }
        }
        w::p if is_cframe(of, base) => return own(w::position, 60),
        // `local createVector = vector.create`: the verb alone says nothing.
        w::create | w::new => {
            if let Is::Global(library) = of.is(base) {
                let pool = of.pool();
                let made_of = pool.str(key).to_owned() + &words::capitalized(pool.str(library));
                return made(words::camel(&made_of).map(|name| pool.word(&name)), 60);
            }
        }
        // `stats.Coins.Value` are the coins.
        w::Value => {
            let holder = match of.is(base) {
                Is::Field { key, .. } => Some(key),
                Is::Method { name: w::FindFirstChild | w::WaitForChild, .. } => string(of, of.argument(base, 0)),
                _ => None,
            };
            if let Some(holder) = holder
                && let Some(holder) = of.pool().camel(holder)
                && holder != w::parent
            {
                return own(holder, 60);
            }
        }
        _ => {}
    }
    keyed(of.pool(), key)
}

/// A value read under a key.
fn keyed(pool: &mut Pool, key: Word) -> Option<Own> {
    let rank = match key {
        // The parent of a tool may be known for what it is.
        w::Parent => PARENT,
        // Whatever is done with it says more.
        _ if words::vague_key(key) => MEANINGFUL,
        _ => 60,
    };
    made(pool.camel(key), rank)
}

/// One of the two things `x and a or b` gives.
fn chosen<S: Values>(of: &mut S, value: S::Value, depth: usize) -> Option<Own> {
    at(of, value, depth + 1).or_else(|| {
        let (name, rank) = of.called(value)?;
        own(name, rank.min(59))
    })
}

fn constant<S: Values>(of: &mut S, value: S::Value) -> bool {
    matches!(of.is(value), Is::Nil | Is::Boolean(_) | Is::Number(_) | Is::String(_) | Is::Vector)
}

/// What a variable is called that holds one thing or the other.
pub(super) fn either(pool: &mut Pool, one: Own, other: Own) -> Option<Own> {
    let rank = one.rank.min(other.rank);
    if one.name == other.name {
        return Some(Own { rank, ..one });
    }
    if !one.noun || !other.noun {
        return None;
    }
    // `parent:FindFirstChild(name) or Instance.new("Folder")`: any child is one.
    if one.name == w::child || other.name == w::child {
        let known = if one.name == w::child { other } else { one };
        let instance = !matches!(known.name, w::cframe | w::position | w::vector3 | w::vector2 | w::color);
        return instance.then_some(Own { rank, ..known });
    }
    let of = |name| if matches!(name, w::black | w::white | w::red | w::green | w::blue | w::yellow) { w::color } else { name };
    let end = pool.shared_end(of(one.name), of(other.name))?;
    let end = if pool.constant(end) { words::no_constant(pool.str(end)).map(|name| pool.word(&name))? } else { end };
    own(end, rank.min(50))
}

/// What a collection is called: the variable or the field that holds it, or
/// what a getter hands out.
pub(super) fn collection<S: Values>(of: &mut S, value: S::Value) -> Option<Word> {
    match of.is(value) {
        Is::Variable => {
            let (name, _) = of.called(value)?;
            Some(name).filter(|&name| !of.pool().is(name, GENERATED))
        }
        Is::Field { key, .. } | Is::Global(key) => Some(key),
        Is::Method { name: w::GetTagged, .. } => match string(of, of.argument(value, 0)) {
            Some(tag) => {
                let pool = of.pool();
                let one = words::of_title(pool.str(tag)).map(|name| pool.word(&name))?;
                pool.many(one)
            }
            None => Some(w::instances),
        },
        Is::Method { name, .. } => of.pool().of_getter(name),
        // `gatherEmitters(model)` gives emitters.
        Is::Call { callee, .. } => {
            let called = match of.is(callee) {
                Is::Variable => of.called(callee).map(|(name, _)| name),
                _ => None,
            };
            let callee = called.or_else(|| member(of, callee).map(|(_, name)| name))?;
            let pool = of.pool();
            pool.of_getter(callee).or_else(|| pool.of_maker(callee))
        }
        Is::Or(first, _) => match of.is(first) {
            Is::Or(..) => None,
            _ => collection(of, first),
        },
        _ => None,
    }
}

/// A function by the names it is reached under: the global that holds it,
/// [`w::NOTHING`] for none and [`w::UNKNOWN`] for anything else, and its own.
/// Looks through a variable that only stands for it (`local floor =
/// math.floor`).
pub(super) fn member<S: Values>(of: &mut S, callee: S::Value) -> Option<(Word, Word)> {
    let what = of.is(callee);
    member_of(of, callee, what)
}

/// The same of a callee of which it is known what it is.
fn member_of<S: Values>(of: &mut S, callee: S::Value, what: Is<S::Value>) -> Option<(Word, Word)> {
    let what = match what {
        Is::Variable => of.is(of.behind(callee)?),
        what => what,
    };
    match what {
        Is::Global(name) => Some((w::NOTHING, name)),
        Is::Field { base, key } => Some((of.global(base).unwrap_or(w::UNKNOWN), key)),
        _ => None,
    }
}

fn string<S: Values>(of: &mut S, value: Option<S::Value>) -> Option<Word> {
    of.literal(value?)
}

/// What the one text a function is given calls the thing it gives.
pub(super) fn told_by_text<S: Values>(of: &mut S, call: S::Value, count: usize) -> Option<Word> {
    let text = only_string(of, call, count)?;
    let pool = of.pool();
    words::of_lookup(pool.str(text)).map(|name| pool.word(&name))
}

/// The one literal string among the arguments.
fn only_string<S: Values>(of: &mut S, call: S::Value, count: usize) -> Option<Word> {
    let mut only = None;
    for index in 0..count {
        if let Some(text) = string(of, of.argument(call, index)) {
            if only.is_some() {
                return None;
            }
            only = Some(text);
        }
    }
    only
}

/// `roundedSpeed` beside the variable `speed`.
fn told_apart<S: Values>(of: &mut S, change: Word, value: S::Value) -> Option<Own> {
    let (name, rank) = of.called(value).filter(|_| of.is_variable(value))?;
    let pool = of.pool();
    let text = pool.str(name);
    let says = rank >= 40
        && !super::state::vague(pool, name)
        && !pool.is(name, CAPITALIZED)
        && text.len() > 2
        && !text.starts_with(pool.str(change));
    if says { own(pool.joined(change, name), 40) } else { None }
}

/// `config` of `Config.get()`, `item` of `Items.Get(id)`.
fn kept_in<S: Values>(of: &mut S, call: S::Value, base: S::Value, count: usize) -> Option<Word> {
    if (0..count).any(|index| string(of, of.argument(call, index)).is_some()) {
        return None;
    }
    let name = match of.is(base) {
        Is::Field { key, .. } | Is::Global(key) => key,
        Is::Variable => of.called(base).filter(|&(name, rank)| rank >= 40 && !super::state::vague(of.pool(), name))?.0,
        Is::Call { count: 1, .. } if loads(of, base) => module(of, of.argument(base, 0)?)?,
        _ => return None,
    };
    let pool = of.pool();
    if words::of_tools(pool.str(name)) {
        None
    } else if count == 0 {
        pool.camel(name).filter(|kept| *kept != name).or_else(|| Some(pool.joined(name, w::value)))
    } else {
        pool.singular(name).and_then(|one| pool.camel(one))
    }
}

/// What a lookup asks for: its one literal string, or the end of the path
/// `{ "Settings", "Volume" }`.
fn asked_for<S: Values>(of: &mut S, call: S::Value, count: usize) -> Option<Word> {
    only_string(of, call, count).or_else(|| match count {
        1 => string(of, of.last_item(of.argument(call, 0)?)),
        _ => None,
    })
}

/// What a text or the end of a path calls the thing it leads to.
pub(super) fn told_by_path<S: Values>(of: &mut S, path: S::Value) -> Option<Word> {
    let key = string(of, Some(path)).or_else(|| string(of, of.last_item(path)))?;
    let pool = of.pool();
    words::of_lookup(pool.str(key)).map(|name| pool.word(&name))
}

/// The same as a name.
fn looked_up<S: Values>(of: &mut S, call: S::Value, count: usize) -> Option<Word> {
    let key = asked_for(of, call, count)?;
    let pool = of.pool();
    words::of_lookup(pool.str(key)).map(|name| pool.word(&name))
}

/// The module a path leads to, spelled as the module is.
fn module<S: Values>(of: &mut S, path: S::Value) -> Option<Word> {
    let name = match of.is(path) {
        Is::Global(name) | Is::Field { key: name, .. } => name,
        Is::String(path) => {
            let pool = of.pool();
            return words::of_path(pool.str(path)).map(|name| pool.word(&name));
        }
        Is::Method { name, .. } if finds(of.pool(), name) => string(of, of.argument(path, 0))?,
        _ => return None,
    };
    let pool = of.pool();
    if pool.str(name).eq_ignore_ascii_case("parent") { Some(w::parentModule) } else { pool.kept(name) }
}

fn finds(pool: &Pool, method: Word) -> bool {
    pool.starts(method, FIND_FIRST) || pool.starts(method, WAIT_FOR)
}

const FIND_FIRST: Start = Start::of("FindFirst");
const WAIT_FOR: Start = Start::of("WaitFor");
const SMALL_FROM: Start = Start::of("from");
const FROM: Start = Start::of("From");
const READ: Start = Start::of("read");
const GET: Start = Start::of("Get");

fn call<S: Values>(of: &mut S, value: S::Value, callee: S::Value, count: usize, depth: usize) -> Option<Own> {
    let first = of.argument(value, 0);
    let literal = string(of, first);
    let what = of.is(callee);
    if of.is_class(callee) {
        return constructed(of, callee);
    }
    let known = member_of(of, callee, what);
    if known == Some((w::NOTHING, w::require)) && count == 1 {
        return made(module(of, first?), 70).or(own(w::module, 50));
    }
    // The name of the callee as the reader sees it. What `createRequire(script)`
    // makes is a `require`.
    let name = match what {
        Is::Variable => of.called(callee).map(|(name, _)| name),
        Is::Global(name) | Is::Field { key: name, .. } => Some(name),
        // `require(x.GetSounds)()`.
        Is::Call { callee: inner, count } if count != 0 && loads(of, callee) => {
            module(of, of.argument(callee, 0)?).filter(|_| !of.is_variable(inner))
        }
        Is::Call { callee: inner, count } => match member(of, inner) {
            Some((_, maker)) => {
                let class = string(of, of.argument(callee, 0)).filter(|&class| count == 1 && of.pool().type_like(class));
                let pool = of.pool();
                match (maker, class) {
                    (w::create | w::Create | w::New | w::new, Some(class)) => {
                        let name = "make".to_owned() + pool.str(class);
                        Some(pool.word(&name))
                    }
                    _ => pool.of_maker(maker),
                }
            }
            None => None,
        },
        _ => None,
    };
    if count == 1 {
        if let Some(name) = name
            && of.pool().loader(name)
        {
            let requires = of.pool().requires(name);
            let loaded = match literal {
                Some(path) if !requires || of.pool().str(path).contains(':') => {
                    let pool = of.pool();
                    words::of_loaded(pool.str(path)).map(|name| pool.word(&name))
                }
                _ if requires => module(of, first?),
                _ => None,
            };
            if loaded.is_some() {
                return made(loaded, 70);
            }
        }
        // `local load = require(loader).load(script)`, then `load("Maid")`.
        if let Some(path) = literal
            && of.pool().type_like(path)
            && matches!(of.is(of.behind(callee).unwrap_or(callee)), Is::Call { .. })
        {
            return own(path, 70);
        }
        if matches!(name, Some(w::peek | w::r#use)) {
            return at(of, first?, depth + 1).or_else(|| told_apart(of, w::current, first?));
        }
    }
    // `scope:New("Frame") { ... }` makes the class all the same.
    if let Is::Method { name: w::New, .. } = what {
        return made(string(of, of.argument(callee, 0)).and_then(|class| of.pool().camel(class)), 60);
    }
    if let Is::Field { key: w::import, .. } = what
        && let Some(name) = import(of, value, count)
    {
        return own(name, 75);
    }
    // `lerp(position, goal, t)`.
    if matches!(name, Some(w::lerp | w::Lerp))
        && let Some(own) = told_apart(of, w::lerped, first?)
    {
        return Some(Own { noun: false, ..own });
    }
    // Changed a little, a value is still what it was; one that has a variable
    // of its own is told apart from it.
    let change = match known {
        Some((w::math, w::floor | w::ceil | w::round)) if count == 1 => w::rounded,
        Some((w::math, w::abs)) => w::absolute,
        Some((w::math, w::clamp)) => w::clamped,
        Some((w::string, w::lower)) => w::lower,
        Some((w::string, w::upper)) => w::upper,
        Some((w::table, w::freeze)) => w::frozen,
        _ => w::NOTHING,
    };
    if change != w::NOTHING
        && let Some(own) = told_apart(of, change, first?)
    {
        return Some(own);
    }
    match known {
        Some((w::math, w::floor | w::ceil | w::round | w::abs | w::sqrt | w::rad | w::deg | w::sign) | (w::NOTHING, w::tonumber))
            if count == 1
                && let Some(own) = at(of, first?, depth + 1) =>
        {
            return converted(own, NUMBER, w::number);
        }
        Some((w::string, w::lower | w::upper) | (w::NOTHING, w::tostring))
            if count == 1
                && let Some(own) = at(of, first?, depth + 1) =>
        {
            return converted(own, STRING, w::text);
        }
        Some((w::table, w::freeze) | (w::NOTHING, w::peek))
            if count == 1
                && let Some(own) = at(of, first?, depth + 1) =>
        {
            return Some(own);
        }
        Some((w::math, w::sqrt)) if is_sum_of_squares(of, first?) => return own(w::length, 40),
        Some((w::math, w::clamp)) if count == 3 => return at(of, first?, depth + 1).or(own(w::clamped, 30)),
        // Kept above or below something, a value is still what it was.
        Some((w::math, bound @ (w::max | w::min))) if count == 2 => {
            let (first, second) = (first?, of.argument(value, 1)?);
            return match (constant(of, first), constant(of, second)) {
                (false, true) => at(of, first, depth + 1).or_else(|| told_apart(of, w::clamped, first)),
                (true, false) => at(of, second, depth + 1).or_else(|| told_apart(of, w::clamped, second)),
                (false, false) => {
                    let (one, other) = (chosen(of, first, depth)?.name, chosen(of, second, depth)?.name);
                    let end = of.pool().shared_end(one, other)?;
                    own(of.pool().joined(bound, end), 44)
                }
                _ => None,
            };
        }
        Some((w::math, w::sin)) => return computed(w::sin),
        Some((w::math, w::cos)) => return computed(w::cos),
        Some((w::math, w::random)) => return computed(w::randomValue),
        Some((w::buffer, w::readu8 | w::readi8)) => return own(w::byte, 30),
        Some((w::buffer, member)) if of.pool().starts(member, READ) => return None,
        Some((w::NOTHING, w::assert)) => return at(of, first?, depth + 1),
        Some((w::NOTHING, w::next)) => return own(w::key, 40),
        Some((w::NOTHING, w::r#typeof | w::r#type)) if count == 1 => return own(w::typeName, 60),
        Some((w::NOTHING, w::getmetatable)) => return own(w::metatable, 60),
        Some((w::NOTHING, w::newproxy)) => return own(w::proxy, 12),
        Some((w::NOTHING, w::UserSettings)) => return own(w::userSettings, 60),
        Some((w::NOTHING, w::select)) if string(of, first).is_some() => return own(w::count, 40),
        // One letter of a text.
        Some((w::string, w::sub)) if count == 3 && is_one_place(of, value, 1) => return own(w::char, 40),
        Some((w::NOTHING, w::pcall | w::xpcall)) => return own(w::success, 85),
        Some((w::NOTHING, w::setmetatable)) => return own(w::object, 58),
        Some((w::coroutine, w::running | w::create | w::wrap)) | Some((w::task, w::spawn | w::defer | w::delay)) => {
            return own(w::thread, 60);
        }
        Some((w::table, w::find)) => return own(w::index, 60),
        Some((w::table, w::pack)) if count == 1 && of.is(first?) == Is::Rest => return own(w::args, 60),
        Some((w::debug, w::traceback)) => return own(w::traceback, 60),
        Some((w::string, w::split)) => return own(w::parts, 60),
        Some((w::string, w::format) | (w::table, w::concat)) => return own(w::text, 40),
        Some((w::buffer, w::create)) => return own(w::buf, 60),
        Some((w::os, w::clock | w::time) | (w::NOTHING, w::tick | w::time)) if count == 0 => return own(w::now, 60),
        Some((_, w::useRef | w::createRef)) => return own(w::r#ref, 50),
        // What the context of a theme gives is the theme.
        Some((_, w::useContext)) if count == 1 => return theme(of, first?, depth),
        Some((_, w::scoped | w::innerScope | w::deriveScope)) => return own(w::scope, 60),
        // The value kept under a key: `config.get(instance, "EmitDelay", 0)`.
        Some((_, w::get | w::Get))
            if let Is::Field { base, .. } = what
                && let Some(kept) = kept_in(of, value, base, count) =>
        {
            return own(kept, 40);
        }
        Some((library, w::get | w::Get)) if library != w::NOTHING && let Some(name) = looked_up(of, value, count) => {
            return own(name, 60);
        }
        Some((w::math | w::os | w::bit32 | w::utf8 | w::coroutine, _)) => return None,
        _ => {}
    }
    if let Is::Field { base, key } = what {
        let creates = matches!(key, w::new | w::New);
        let from = || matches!(key, w::Angles | w::lookAt | w::lookAlong);
        if creates || from() || of.pool().starts(key, SMALL_FROM) || of.pool().starts(key, FROM) {
            // `Instance.new("Part")` is a part, `Color3.new(...)` a color.
            if creates
                && let Some(name) = literal
                && of.pool().is(name, LEGAL)
                && let Some(name) = of.pool().camel(name)
            {
                return own(name, 60);
            }
            return constructed(of, base);
        }
        // `Symbol.named("Portal")`.
        if key == w::named && count == 1 {
            return own(string(of, first).filter(|&name| of.pool().type_like(name))?, 60);
        }
        if is_called(of, base, w::Promise) {
            return own(w::promise, 45);
        }
        if plays(of, key, base) {
            return own(w::sound, 40);
        }
        if matches!(key, w::create | w::Create) {
            let class = match of.is(base) {
                Is::Global(name) | Is::Field { key: name, .. } => Some(name),
                Is::Variable => of.called(base).map(|(name, _)| name),
                _ => None,
            }?;
            let pool = of.pool();
            return made(words::of_factory(pool.str(class)).map(|name| pool.word(&name)), 53);
        }
    }
    let name = name.or(known.map(|(_, name)| name))?;
    let library = known.map_or(w::UNKNOWN, |(library, _)| library);
    if known.is_some() && (matches!(library, w::string | w::table) || library == w::NOTHING && words::builtin(name)) {
        // Text at least, or the first of several documented results.
        return match name {
            w::sub | w::gsub | w::rep | w::lower | w::upper | w::reverse | w::char | w::tostring => own(w::text, 26),
            w::find => own(w::start, 40),
            w::byte => own(w::byte, 40),
            _ => {
                let pool = of.pool();
                let result = pool.result_of(name);
                described(pool, result)
            }
        };
    }
    // `create("TextBox")` and what `create("TextBox")({ ... })` makes.
    if matches!(name, w::create | w::Create | w::New | w::new)
        && count == 1
        && let Some(class) = literal
        && of.pool().type_like(class)
    {
        return made(of.pool().camel(class), 60);
    }
    let by = match known {
        None => By::Variable,
        Some((w::NOTHING, _)) => By::Global,
        Some(_) => By::Member,
    };
    of.pool().gives(by, name)
}

/// `tonumber(x.Level)` is the level, `tonumber(x.Text)` is no text.
fn converted(from: Own, kind: Kinds, word: Word) -> Option<Own> {
    if can_be(from.name, kind) { Some(from) } else { own(word, 26) }
}

/// `x * x + y ^ 2`
fn is_sum_of_squares<S: Values>(of: &mut S, value: S::Value) -> bool {
    let Is::Binary(Binary::Add, left, right) = of.is(value) else { return false };
    let mut square = |side| match of.is(side) {
        Is::Binary(Binary::Mul, one, other) => equal(of, one, other),
        Is::Binary(Binary::Pow, _, power) => of.number(power) == Some(2.0),
        _ => false,
    };
    square(right) && (square(left) || is_sum_of_squares(of, left))
}

/// Whether two values are one variable, or one field of it.
fn equal<S: Values>(of: &mut S, mut one: S::Value, mut other: S::Value) -> bool {
    loop {
        match (of.is(one), of.is(other)) {
            (Is::Field { base, key }, Is::Field { base: second, key: same }) if key == same => (one, other) = (base, second),
            (Is::Global(name), Is::Global(second)) => return name == second,
            _ => return of.same(one, other),
        }
    }
}

/// The theme of a context of one.
fn theme<S: Values>(of: &mut S, context: S::Value, depth: usize) -> Option<Own> {
    let known = of.called(context).map(|(name, _)| name);
    let context = known.or_else(|| at(of, context, depth + 1).map(|own| own.name)).unwrap_or(w::context);
    let pool = of.pool();
    let whole = pool.type_like(context).then_some(pool.str(context));
    match pool.str(context).strip_suffix("Context").or(whole).filter(|rest| rest.len() > 1) {
        Some(theme) => made(words::camel(theme).map(|name| pool.word(&name)), 60),
        None => own(w::context, 40),
    }
}

fn described(pool: &Pool, result: Option<Word>) -> Option<Own> {
    result.map(|name| Own { name, rank: 60, noun: !pool.participle(name) })
}

/// Fields of a class that hold what an object of it starts as.
pub(super) fn starts(key: Word) -> bool {
    matches!(key, w::zero | w::one | w::identity | w::huge | w::empty | w::none | w::default | w::new)
}

/// What a constructor of `class` makes. The number of a vector is its type,
/// that of a color only a version.
pub(super) fn constructed<S: Values>(of: &mut S, class: S::Value) -> Option<Own> {
    let class = match of.is(class) {
        Is::Global(name) | Is::Field { key: name, .. } => name,
        _ => {
            let own = name(of, class);
            let name = of.called(class).map(|(name, _)| name).or(own.map(|own| own.name))?;
            let pool = of.pool();
            return if pool.type_like(name) { made(pool.camel(name), 53) } else { None };
        }
    };
    of.pool().derived(By::Class, class, |pool, class| {
        let name = pool.camel(class)?;
        if matches!(class, w::Vector2 | w::Vector3) {
            return own(name, 60);
        }
        let stem = pool.uncounted(name);
        own(if pool.is(stem, LEGAL) && !matches!(stem, w::UNREAD | w::SELF) { stem } else { name }, 60)
    })
}

/// Whether a value is only named by the type that made it: `Vector2.new(x, y)`.
pub(super) fn only_a_type<S: Values>(of: &mut S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Vector => true,
        Is::Call { callee, .. } => match of.is(callee) {
            Is::Field { base, key } => {
                of.global(base).is_some()
                    && (key == w::new || of.pool().starts(key, SMALL_FROM))
                    && string(of, of.argument(value, 0)).is_none()
            }
            _ => false,
        },
        _ => false,
    }
}

/// `TS.import(script, script.Parent, "maid")` of roblox-ts names its module.
fn import<S: Values>(of: &mut S, value: S::Value, count: usize) -> Option<Word> {
    if of.global(of.argument(value, 0)?) != Some(w::script) {
        return None;
    }
    let mut path = of.argument(value, count - 1)?;
    // A package is `TS.getModule(script, "@rbxts", "react").out`.
    for _ in 0..DEEPEST {
        let Is::Field { base, .. } = of.is(path) else { break };
        path = base;
    }
    let name = match of.is(path) {
        Is::Call { count, .. } => string(of, of.argument(path, count.checked_sub(1)?)),
        _ => string(of, Some(path)),
    }?;
    let pool = of.pool();
    let parts = pool.str(name).split(|c: char| !c.is_ascii_alphanumeric());
    let name = words::pascal(&parts.map(words::capitalized).collect::<String>())?;
    Some(pool.word(&name))
}

/// Whether a value is a module: `require(...)`, or an import of roblox-ts.
pub(super) fn loads<S: Values>(of: &mut S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Call { callee, count } => match of.is(callee) {
            Is::Global(function) => function == w::require,
            Is::Field { key: w::import, .. } => count > 0 && import(of, value, count).is_some(),
            _ => false,
        },
        _ => false,
    }
}

fn method<S: Values>(
    of: &mut S,
    value: S::Value,
    object: S::Value,
    method: Word,
    count: usize,
    depth: usize,
) -> Option<Own> {
    let first = of.argument(value, 0);
    let literal = string(of, first);
    if let Some(name) = literal {
        let pool = of.pool();
        if matches!(method, w::GetService | w::extend) {
            return made(pool.pascal(name), 70);
        }
        if matches!(method, w::GetAttribute | w::New) || finds(pool, method) {
            return made(pool.camel(name), 60);
        }
        if method == w::IsA {
            let class = pool.pascal(name)?;
            let name = "is".to_owned() + pool.str(class);
            return own(pool.word(&name), 60);
        }
    }
    match method {
        w::Connect | w::Once | w::ConnectParallel | w::connect => return own(connection(of, object), 60),
        w::LoadAnimation => return own(w::track, 60),
        w::Clone => return own(cloned(of, value).unwrap_or(w::clone), 60),
        w::Raycast => return own(w::raycastResult, 60),
        // `Create` is a common constructor: only that of TweenService makes one.
        w::Create if tweens(of, value, object) => return own(w::tween, 60),
        // `players:FindFirstChild(name)`.
        w::FindFirstChild | w::WaitForChild if count != 0 => {
            let one = collection(of, object).and_then(|many| of.pool().singular(many));
            return own(one.unwrap_or(w::child), 50);
        }
        // A container gives back what it was given: `trove:Add(Instance.new("Part"))`.
        w::Add | w::add | w::Give | w::give => return at(of, first?, depth + 1),
        w::Wait
            if count == 0
                && let Is::Field { key, .. } = of.is(object)
                && let Some(added) = of.pool().str(key).strip_suffix("Added").filter(|added| !added.is_empty()) =>
        {
            let name = words::camel(added);
            return made(name.map(|name| of.pool().word(&name)), 60);
        }
        // It gives what a function connected there gets. Who only waits needs no
        // variable for it.
        w::Wait
            if count == 0
                && let Is::Field { key, .. } = of.is(object)
                && let Some(&passed) = api::event_parameters(key).first().filter(|&&word| word != w::NOTHING) =>
        {
            return own(passed, MEANINGFUL - 1);
        }
        w::format => return own(w::text, 40),
        w::PointToObjectSpace | w::pointToObjectSpace => return own(w::localPoint, 47),
        w::PointToWorldSpace | w::pointToWorldSpace => return own(w::worldPoint, 47),
        w::VectorToObjectSpace | w::vectorToObjectSpace => return own(w::localVector, 47),
        w::VectorToWorldSpace | w::vectorToWorldSpace => return own(w::worldVector, 47),
        w::ToObjectSpace | w::toObjectSpace => return own(w::localCFrame, 47),
        w::ToWorldSpace | w::toWorldSpace => return own(w::worldCFrame, 47),
        w::WorldToScreenPoint => return own(w::screenPoint, 47),
        w::WorldToViewportPoint => return own(w::viewportPoint, 47),
        w::ScreenPointToRay | w::ViewportPointToRay => return own(w::ray, 47),
        w::GetPartBoundsInBox | w::GetPartBoundsInRadius | w::GetPartsInPart => return own(w::parts, 55),
        w::GetServerTimeNow => return own(w::now, 60),
        w::Dot if count == 1 => return own(w::dot, 47),
        w::Cross if count == 1 => return own(w::cross, 47),
        w::sub if count == 2 && is_one_place(of, value, 0) => return own(w::char, 40),
        w::sub | w::gsub | w::rep | w::reverse => return own(w::text, 26),
        w::andThen => return own(w::promise, 45),
        w::Lerp | w::lerp if let Some(own) = told_apart(of, w::lerped, object) => {
            return Some(Own { noun: false, ..own });
        }
        w::Play | w::play | w::PlaySound | w::playSound if plays(of, method, object) => return own(w::sound, 40),
        w::GetTagged => return own(collection(of, value)?, 60),
        w::split | w::Split => return own(w::parts, 60),
        w::lower | w::upper if count == 0 => return at(of, object, depth + 1).or(own(w::text, 26)),
        w::Get | w::get if let Some(kept) = kept_in(of, value, object, count) => return own(kept, 40),
        w::Get | w::get if let Some(name) = looked_up(of, value, count) => return own(name, 60),
        _ => {}
    }
    const ASKS: [Start; 6] =
        [GET, Start::of("Wait"), Start::of("Find"), Start::of("Load"), Start::of("Fetch"), Start::of("Require")];
    if count == 1
        && (literal.is_some() || first.is_some_and(|first| of.is(first) == Is::Table))
        && ASKS.iter().any(|verb| of.pool().starts(method, *verb))
        && let Some(key) = asked_for(of, value, count)
    {
        if matches!(key, w::Data | w::data) {
            return own(w::data, 60);
        }
        let pool = of.pool();
        if let Some(name) = words::of_lookup(pool.str(key)) {
            return own(pool.word(&name), 60);
        }
    }
    // `template:Clone():SetName("x")` hands the clone on.
    let sets = |method: &str| {
        ["Set", "With"].iter().any(|verb| method.strip_prefix(verb).is_some_and(|rest| rest.starts_with(words::upper)))
    };
    if count != 0 && sets(of.pool().str(method)) {
        return at(of, object, depth + 1).map(|own| Own { rank: own.rank.min(40), ..own });
    }
    of.pool().gives(By::Method, method)
}

/// `spinTrailClone` of `effects.SpinTrail:Clone()`; of a `part` or a `template`
/// it is just the `clone`.
fn cloned<S: Values>(of: &mut S, value: S::Value) -> Option<Word> {
    let name = source(of, value)?;
    let pool = of.pool();
    let vague = matches!(
        words::uncounted(pool.str(name)).trim_end_matches('_'),
        "child" | "part" | "model" | "template" | "item" | "clone" | "frame" | "folder" | "descendant" | "effect" | "obj"
    );
    if vague { None } else { qualified(pool, name, w::clone) }
}

/// `touchedConnection` of `part.Touched:Connect(...)`.
fn connection<S: Values>(of: &mut S, signal: S::Value) -> Word {
    let event = match of.is(signal) {
        Is::Field { key, .. } => Some(of.pool().str(key).to_owned()),
        Is::Method { name: w::GetPropertyChangedSignal | w::GetAttributeChangedSignal, .. } => {
            string(of, of.argument(signal, 0)).map(|key| of.pool().str(key).to_owned() + "Changed")
        }
        _ => None,
    };
    let plain = |event: &String| {
        event.starts_with(|c: char| c.is_ascii_alphabetic()) && event.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    let name = event.filter(plain).and_then(|event| words::camel(&(words::uncapitalized(&event) + "Connection")));
    name.map_or(w::connection, |name| of.pool().word(&name))
}

/// Whether `object:Create(...)` makes a tween: by its service, or by the
/// information it is given.
pub(super) fn tweens<S: Values>(of: &mut S, call: S::Value, object: S::Value) -> bool {
    let service = match of.is(object) {
        Is::Method { name: w::GetService, .. } => string(of, of.argument(object, 0)) == Some(w::TweenService),
        _ => is_called(of, object, w::TweenService),
    };
    if service {
        return true;
    }
    let (Some(info), Some(_)) = (of.argument(call, 1), of.argument(call, 2)) else { return false };
    match of.is(info) {
        Is::Call { callee, .. } => member(of, callee) == Some((w::TweenInfo, w::new)),
        _ => is_called(of, info, w::tweenInfo),
    }
}

pub(super) fn is_called<S: Values>(of: &mut S, value: S::Value, wanted: Word) -> bool {
    match of.is(value) {
        Is::Variable => of.called(value).is_some_and(|(name, _)| name == wanted),
        Is::Global(name) | Is::Field { key: name, .. } => name == wanted,
        _ => false,
    }
}

/// `Sound.Play("Slash")`, `Audio:PlaySound(id)`.
fn plays<S: Values>(of: &mut S, verb: Word, by: S::Value) -> bool {
    match verb {
        w::PlaySound | w::playSound => true,
        w::Play | w::play => simple(of, by).is_some_and(|name| {
            let name = of.pool().str(name);
            ["Sound", "sound", "Audio", "audio", "SFX"].iter().any(|kind| name.contains(kind))
        }),
        _ => false,
    }
}

/// `text:sub(i, i)`: whether two arguments from `at` on are one place.
fn is_one_place<S: Values>(of: &mut S, call: S::Value, at: usize) -> bool {
    let (Some(from), Some(to)) = (of.argument(call, at), of.argument(call, at + 1)) else { return false };
    match (of.is(from), of.is(to)) {
        (Is::Number(from), Is::Number(to)) => from == to,
        _ => of.same(from, to),
    }
}

fn binary<S: Values>(of: &mut S, op: Binary, left: S::Value, right: S::Value, depth: usize) -> Option<Own> {
    match op {
        // `1 - progress`
        Binary::Sub if of.number(left) == Some(1.0) => computed(w::remaining),
        Binary::Sub => difference(of, left, right, depth),
        // `now + 3`.
        Binary::Add if is_now(of, left) => own(w::endTime, 44),
        Binary::Add if is_place(of, left, depth) => own(w::position, 42),
        Binary::Add => own(axis_of(of, left, right)?, 25),
        // A CFrame times a vector is a point, times anything else a CFrame.
        Binary::Mul if is_cframe(of, left) || is_cframe(of, right) => {
            let point = match of.is(right) {
                Is::Call { callee, .. } => {
                    matches!(of.is(callee), Is::Field { base, .. } if of.global(base) == Some(w::Vector3))
                }
                _ => false,
            };
            own(if point { w::position } else { w::cframe }, 60)
        }
        Binary::Concat => own(w::text, 30),
        Binary::Mod => computed(w::remainder),
        Binary::NotEqual if of.is_nil(right) => presence(of, left, depth),
        Binary::Greater | Binary::NotEqual | Binary::Less
            if let (Is::Length(list), Is::Number(0.0)) | (Is::Number(0.0), Is::Length(list)) =
                (of.is(left), of.is(right)) =>
        {
            presence(of, list, depth)
        }
        Binary::Div if of.number(right) == Some(2.0) => halved(of, left),
        Binary::Mul if of.number(right) == Some(0.5) => halved(of, left),
        Binary::Mul if of.number(left) == Some(0.5) => halved(of, right),
        Binary::Div if is_elapsed(of, left) => own(w::progress, 42),
        Binary::Mul | Binary::Div if of.number(right).is_some() => scaled(of, left),
        Binary::Mul if of.number(left).is_some() => scaled(of, right),
        // `360 / #list`, `1 / updateRate`
        Binary::Div if of.number(left).is_some() => {
            let counted = matches!(of.is(right), Is::Length(_));
            let name = at(of, right, depth + 1).map(|own| own.name).or_else(|| of.called(right).map(|(name, _)| name));
            let name = name.map_or(String::new(), |name| of.pool().str(name).to_ascii_lowercase());
            let says = |words: &[&str]| words.iter().any(|word| words::uncounted(&name).ends_with(word));
            if says(&["rate", "fps", "frequency", "hz"]) {
                own(w::interval, 36)
            } else if counted || says(&["count", "len", "limit", "steps", "segments", "amount"]) {
                own(w::step, 36)
            } else {
                None
            }
        }
        // `health / maxHealth`.
        Binary::Div => {
            let (part, whole) = (at(of, left, depth + 1)?.name, at(of, right, depth + 1)?.name);
            let pool = of.pool();
            let whole = pool.str(whole);
            let least = ["max", "total"].iter().find_map(|word| whole.strip_prefix(word))?;
            if words::shared_end(pool.str(part), least)?.eq_ignore_ascii_case(least) {
                let name = words::uncapitalized(least) + "Ratio";
                own(pool.word(&name), 44)
            } else {
                None
            }
        }
        Binary::Equal | Binary::NotEqual => {
            // `x.Open == true` and `x.Open ~= false` are what `Open` says; the
            // opposite tests, and one against nil, are something else.
            for (subject, literal) in [(left, right), (right, left)] {
                if let Is::Boolean(truth) = of.is(literal) {
                    let key = match of.is(subject) {
                        Is::Field { key, .. } => key,
                        Is::Method { name: w::GetAttribute, .. } => string(of, of.argument(subject, 0))?,
                        _ => return None,
                    };
                    let pool = of.pool();
                    return if truth == (op == Binary::Equal) {
                        let name = words::camel(pool.str(key).trim_start_matches('_'))?;
                        own(pool.word(&name), 58)
                    } else {
                        None
                    };
                }
            }
            if op == Binary::Equal { is_item(of, left, right).or_else(|| is_one(of, left, right)) } else { None }
        }
        _ => None,
    }
}

fn difference<S: Values>(of: &mut S, left: S::Value, right: S::Value, depth: usize) -> Option<Own> {
    if let (Is::Field { key: a, .. }, Is::Field { key: b, .. }) = (of.is(left), of.is(right))
        && a == b
    {
        match a {
            w::X | w::x => return own(w::dx, 60),
            w::Y | w::y => return own(w::dy, 60),
            w::Z | w::z => return own(w::dz, 60),
            _ => {}
        }
    }
    if is_place(of, left, depth) && is_place(of, right, depth) {
        return own(w::offset, 60);
    }
    match (is_now(of, left), is_now(of, right)) {
        (true, false) => return own(w::elapsed, 44),
        (false, true) => return own(w::timeLeft, 44),
        _ => {}
    }
    if let Some(axis) = axis_of(of, left, right) {
        return own(axis, 25);
    }
    let (from, to) = (at(of, left, depth + 1)?, at(of, right, depth + 1)?);
    if !from.noun || !to.noun {
        return None;
    }
    let pool = of.pool();
    let end = pool.shared_end(from.name, to.name)?;
    if pool.str(end).len() <= 3 || super::state::vague(pool, end) {
        return None;
    }
    let name = pool.str(end).to_owned() + "Difference";
    own(pool.word(&name), 36)
}

/// `speed * 1.5` of a variable that says what it is.
fn scaled<S: Values>(of: &mut S, value: S::Value) -> Option<Own> {
    let (name, _) = of.called(value)?;
    if name == w::now || of.pool().str(name).to_ascii_lowercase().contains("scale") {
        return None;
    }
    told_apart(of, w::scaled, value).map(|own| Own { rank: 28, noun: false, ..own })
}

/// Whether a value is called a position.
fn is_place<S: Values>(of: &mut S, value: S::Value, depth: usize) -> bool {
    let name = at(of, value, depth + 1).map(|own| own.name).or_else(|| of.called(value).map(|(name, _)| name));
    name.is_some_and(|name| {
        let name = words::uncounted(of.pool().str(name));
        let end = |end: &str| name.len().checked_sub(end.len()).is_some_and(|at| name.as_bytes()[at..].eq_ignore_ascii_case(end.as_bytes()));
        name.eq_ignore_ascii_case("pos") || end("position")
    })
}

/// The one axis a sum is measured on: `x` of `position.X + size.X * 0.5`. A
/// number is added to numbers only, so one term is enough to tell; what is
/// multiplied with something unknown may be a vector.
fn axis_of<S: Values>(of: &mut S, left: S::Value, right: S::Value) -> Option<Word> {
    let (mut said, mut known) = (None, false);
    let mut terms = [(left, true); 8];
    terms[1].0 = right;
    let mut open = 2;
    while open != 0 {
        open -= 1;
        let (value, sure) = terms[open];
        let axis = match of.is(value) {
            Is::Binary(op, left, right) if op > Binary::Concat => {
                if open + 2 > terms.len() {
                    return None;
                }
                let mut number = |value| of.number(value).is_some();
                let sure = sure && (matches!(op, Binary::Add | Binary::Sub) || number(left) || number(right));
                (terms[open], terms[open + 1]) = ((left, sure), (right, sure));
                open += 2;
                continue;
            }
            Is::Field { key: w::X | w::x, .. } => w::x,
            Is::Field { key: w::Y | w::y, .. } => w::y,
            Is::Field { key: w::Z | w::z, .. } => w::z,
            _ => continue,
        };
        if said.is_some_and(|said| said != axis) {
            return None;
        }
        said = Some(axis);
        known |= sure;
    }
    said.filter(|_| known)
}

/// `elapsed`, or `os.clock() - startTime`.
fn is_elapsed<S: Values>(of: &mut S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Binary(Binary::Sub, now, start) => is_now(of, now) && !constant(of, start),
        _ => is_called(of, value, w::elapsed) || is_called(of, value, w::Elapsed),
    }
}

/// Whether a value is the time it is.
fn is_now<S: Values>(of: &mut S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Call { callee, count: 0 } => {
            matches!(member(of, callee), Some((w::os, w::clock | w::time) | (w::NOTHING, w::tick | w::time)))
        }
        Is::Method { name, .. } => name == w::GetServerTimeNow,
        Is::Field { base, key: w::UnixTimestamp | w::UnixTimestampMillis } => {
            matches!(of.is(base), Is::Call { callee, .. } if member(of, callee) == Some((w::DateTime, w::now)))
        }
        Is::Variable => of.called(value).is_some_and(|(name, _)| name == w::now),
        _ => false,
    }
}

/// `hasOwner` of `x.Owner ~= nil` and `hasParts` of `#parts > 0`.
fn presence<S: Values>(of: &mut S, thing: S::Value, depth: usize) -> Option<Own> {
    let thing = at(of, thing, depth + 1)?;
    let pool = of.pool();
    let name = pool.str(thing.name);
    let known = thing.rank >= 40 && thing.noun && words::of_predicate(name).is_none() && name.len() <= 24;
    if known { own(pool.joined(w::has, thing.name), 44) } else { None }
}

fn is_cframe<S: Values>(of: &mut S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Field { key, .. } => key == w::CFrame,
        Is::Method { name, .. } => name == w::GetPivot,
        Is::Call { callee, .. } => matches!(member(of, callee), Some((w::CFrame, _))),
        _ => false,
    }
}

/// `x / 2`: `halfWidth`; `(a + b) / 2`: `midpoint`, of one axis `midpointX`.
fn halved<S: Values>(of: &mut S, value: S::Value) -> Option<Own> {
    if let Is::Binary(Binary::Add, left, right) = of.is(value) {
        let shared = axis(of, left).filter(|&shared| axis(of, right) == Some(shared));
        return own(shared.unwrap_or(w::midpoint), 36);
    }
    let name = simple(of, value)?;
    let pool = of.pool();
    let name = pool.camel(name)?;
    let vague = matches!(
        words::uncounted(pool.str(name)),
        "vector" | "number" | "value" | "data" | "object" | "item" | "result"
    );
    if vague || pool.is(name, GENERATED) || pool.str(name).len() > 32 {
        None
    } else {
        own(pool.joined(w::half, name), 36)
    }
}

/// The name of a variable or a field.
fn simple<S: Values>(of: &mut S, value: S::Value) -> Option<Word> {
    match of.is(value) {
        Is::Variable => of.called(value).map(|(name, _)| name),
        Is::Field { key, .. } => Some(key),
        _ => None,
    }
}

/// The axis a value is named for.
fn axis<S: Values>(of: &mut S, value: S::Value) -> Option<Word> {
    let name = simple(of, value)?;
    match words::uncounted(of.pool().str(name)) {
        "x" | "X" => Some(w::midpointX),
        "y" | "Y" => Some(w::midpointY),
        "z" | "Z" => Some(w::midpointZ),
        _ => None,
    }
}

/// `direction == Enum.FillDirection.Horizontal` is `isHorizontal`, `state ==
/// "Dead"` is `isDead`. An item too short to say much takes its kind along.
fn is_item<S: Values>(of: &mut S, left: S::Value, right: S::Value) -> Option<Own> {
    let (kind, item) = match of.is(right) {
        Is::Field { base, key } => match of.is(base) {
            Is::Field { base, key: kind } if of.global(base) == Some(w::Enum) => (kind, key),
            // `state == States.Round.Over`.
            Is::Field { key: kind, .. } if of.pool().type_like(kind) && of.pool().type_like(key) => (kind, key),
            Is::Variable
                if of.pool().type_like(key)
                    && of.called(base).is_some_and(|(name, rank)| rank >= 40 && of.pool().type_like(name)) =>
            {
                (w::NOTHING, key)
            }
            _ => return None,
        },
        Is::String(item) if of.pool().str(item).len() >= 3 && !matches!(of.is(left), Is::String(_) | Is::Number(_)) => {
            (w::NOTHING, item)
        }
        _ => return None,
    };
    let pool = of.pool();
    let (kind, item) = (pool.str(kind), pool.str(item));
    if item.len() > 24
        || !item.starts_with(|c: char| c.is_ascii_alphabetic())
        || !item.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let kind = if item.len() < 3 { words::capitalized(kind) } else { String::new() };
    let name = format!("is{kind}{}", words::capitalized(item));
    own(pool.word(&name), 60)
}

/// `player == LocalPlayer` is `isLocalPlayer`, `game.GameId ==
/// Places.staging_game_id` is `isStagingGame`: one of the things on the left.
fn is_one<S: Values>(of: &mut S, left: S::Value, right: S::Value) -> Option<Own> {
    let mut named = |value| match of.is(value) {
        Is::Field { key, .. } => of.pool().of_key(key).ok(),
        Is::Variable => of.called(value).map(|(name, _)| name).filter(|&name| !super::state::vague(of.pool(), name)),
        _ => None,
    };
    let (any, one) = (named(left)?, named(right)?);
    let pool = of.pool();
    // `production_game_id` is said in the same way as `GameId`.
    let said = |name| words::of_title(pool.str(name)).map(|name| words::capitalized(&name));
    let (any, one) = (said(any)?, said(one)?);
    if one.len() == any.len() || one.len() > 24 || !one.ends_with(&any) {
        return None;
    }
    let one = one.strip_suffix("Id").unwrap_or(&one);
    let name = "is".to_owned() + one;
    own(pool.word(&name), 44)
}

/// The thing a value was taken from, by its name: `rootPart` of
/// `rootPart.Position` and of `rootPart:Clone()`, the frame of a tween.
pub(super) fn source<S: Values>(of: &mut S, value: S::Value) -> Option<Word> {
    let from = match of.is(value) {
        Is::And(last) if !matches!(of.is(last), Is::And(_)) => return source(of, last),
        Is::Or(first, _) if !matches!(of.is(first), Is::Or(..)) => return source(of, first),
        Is::Field { base, .. } => base,
        Is::Method { name: w::Create, object, .. } if tweens(of, value, object) => of.argument(value, 0)?,
        // `trove:Clone(script.Beam)`
        Is::Method { name: w::Clone, count: 1, .. } => of.argument(value, 0)?,
        Is::Method { name: w::Add | w::add | w::Give | w::give, .. } => return source(of, of.argument(value, 0)?),
        Is::Method { object, .. } => object,
        // `DirectoryEggs` and `TypesEggs`, two modules called `Eggs`.
        Is::Call { .. } if loads(of, value) => match of.is(of.argument(value, 0)?) {
            Is::Field { base, .. } => base,
            Is::Method { object, .. } => object,
            _ => return None,
        },
        _ => return None,
    };
    let (name, rank) = match of.is(from) {
        Is::Variable => of.called(from)?,
        Is::Field { key, .. } => (key, 60),
        Is::Method { name, .. } if finds(of.pool(), name) => (string(of, of.argument(from, 0))?, 60),
        _ => return None,
    };
    let pool = of.pool();
    let name = if pool.is(name, SCORE) {
        words::of_title(pool.str(name)).map(|name| pool.word(&name))
    } else {
        pool.camel(name)
    }?;
    let name = pool.uncloned(name);
    (rank >= 40
        && !super::weak(name)
        && !pool.is(name, GENERATED)
        && !matches!(name, w::SELF | w::script | w::game | w::workspace | w::parent | w::UNREAD | w::modules | w::packages
            | w::library | w::common | w::replicatedStorage | w::source | w::src))
    .then_some(name)
}

/// `source` and `name` as one name, unless that says something twice or gets
/// too long.
pub(super) fn qualified(pool: &mut Pool, source: Word, name: Word) -> Option<Word> {
    let shouts = pool.is(name, SCORE | CAPITAL) && pool.constant(name);
    pool.draft(|pool, qualified| {
        let (source, name) = (pool.str(source), pool.str(name));
        let part = words::public(name);
        if shouts || words::ends(source, part) || words::starts(source, part) || words::starts(part, source)
            || source.len() + part.len() > 24
        {
            return false;
        }
        words::write_joined(source, part, qualified);
        if name.starts_with(words::upper) {
            words::capitalize(qualified);
        }
        true
    })
}

/// `folder and folder:FindFirstChild("Client")`: children every other thing
/// has are named with their parent at once.
fn guarded_child<S: Values>(of: &mut S, value: S::Value) -> Option<Own> {
    let Is::Method { object, name, .. } = of.is(value) else { return None };
    if !of.is_variable(object) || !finds(of.pool(), name) {
        return None;
    }
    let child = string(of, of.argument(value, 0))?;
    let child = of.pool().camel(child)?;
    let vague = matches!(
        child,
        w::client | w::server | w::main | w::frame | w::container | w::holder | w::wrapper | w::object | w::model | w::folder
            | w::root | w::gui | w::ui
    );
    if !vague {
        return None;
    }
    let source = source(of, value)?;
    own(qualified(of.pool(), source, child)?, 63)
}

/// The name of one result of a call that is asked for several.
pub(super) fn result<S: Values>(of: &mut S, value: S::Value, slot: usize) -> Option<Own> {
    let names = match of.is(value) {
        Is::Method { name, .. } => api::method_results(name),
        Is::Call { callee, count } => match member(of, callee).unwrap_or((w::NOTHING, w::NOTHING)) {
            (w::NOTHING, w::pcall | w::xpcall) if slot == 0 => return own(w::success, 85),
            (w::NOTHING, protected @ (w::pcall | w::xpcall)) if slot == 1 => {
                let called = of.argument(value, 0)?;
                let name = match of.is(called) {
                    Is::Global(w::require) if count > 1 => {
                        module(of, of.argument(value, 1 + usize::from(protected == w::xpcall))?)
                    }
                    Is::Field { key, .. } => found(of.pool(), key),
                    _ => None,
                };
                return made(name, 80).or(own(w::result, 80));
            }
            (_, w::useState | w::useBinding) => &[w::state, w::setState],
            (w::string, w::byte) => return own(w::byte, 40),
            (library, name) => api::library_results(library, name),
        },
        _ => &[],
    };
    match names.get(slot) {
        // Any use says more of a part of a text.
        Some(&w::r#match) => own(w::r#match, 30),
        Some(&word) if word != w::NOTHING => own(word, 65),
        // The first is what the function is named for.
        _ if slot == 0 => name(of, value),
        _ => None,
    }
}

/// What `pcall(store.GetAsync, ...)` asks for.
fn found(pool: &mut Pool, function: Word) -> Option<Word> {
    let function = pool.str(function);
    let got = function.strip_prefix("Get").or_else(|| function.strip_prefix("Find")).filter(|rest| !rest.is_empty())?;
    words::camel(words::unqualified(got)).map(|name| pool.word(&name))
}
