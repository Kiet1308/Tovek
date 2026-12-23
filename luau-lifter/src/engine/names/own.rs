//! What a value calls itself: the key it is read from, the module it loads,
//! the class it is made of. Asked twice, by the plan of values in registers
//! (a value with a name of its own is worth a variable) and by the names of
//! the finished tree. Both answer [`Values`], so there is one set of rules.
//!
//! Nothing here looks at what is done with the value: that says what it is
//! for, and belongs to [`super::roles`].

use std::borrow::Cow;

use super::{api, words};
use crate::engine::tree::Binary;

/// What a value is, one step deep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::engine) enum Is<'a, V> {
    Nil,
    Boolean(bool),
    Number(f64),
    String(&'a str),
    /// A variable: what is in it may change.
    Variable,
    Global(&'a str),
    Field {
        base: V,
        key: &'a str,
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
        name: &'a str,
        count: usize,
    },
    /// With its name in the bytecode.
    Function(Option<&'a str>),
    Table,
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
pub(in crate::engine) trait Values<'a> {
    type Value: Copy + PartialEq;

    fn is(&self, value: Self::Value) -> Is<'a, Self::Value>;

    fn argument(&self, call: Self::Value, index: usize) -> Option<Self::Value>;

    /// A value an [`Is::Select`] can give.
    fn choice(&self, select: Self::Value, index: usize) -> Option<Self::Value>;

    /// The last value of a table without keys.
    fn last_item(&self, table: Self::Value) -> Option<Self::Value>;

    /// What a variable is called, if anything says so, and how sure that is.
    fn called(&self, variable: Self::Value) -> Option<(&str, u8)>;

    /// The one value a variable ever holds.
    fn behind(&self, variable: Self::Value) -> Option<Self::Value>;

    /// Whether two values are one variable.
    fn same(&self, one: Self::Value, other: Self::Value) -> bool;
}

/// A name a value gives itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Own {
    pub name: Cow<'static, str>,
    pub rank: u8,
    /// It says what the thing is, not what was done to it (`merged`): only a
    /// noun names what a list of them holds.
    pub noun: bool,
}

/// From here on a name says enough to give a value a variable for it alone.
pub(in crate::engine) const MEANINGFUL: u8 = 45;

/// The rank of a type that names a value only by its kind.
pub(super) const TYPE: u8 = 20;

/// That of `parent`: enough for a variable, less than any other key.
pub(super) const PARENT: u8 = 59;

const DEEPEST: usize = 16;

fn own(name: impl Into<Cow<'static, str>>, rank: u8) -> Option<Own> {
    Some(Own { name: name.into(), rank, noun: true })
}

fn made(name: Option<String>, rank: u8) -> Option<Own> {
    own(name?, rank)
}

/// The word for what an operation gives. It says nothing of what it is for.
fn computed(name: &'static str) -> Option<Own> {
    Some(Own { name: name.into(), rank: 30, noun: false })
}

/// Text of the input that is short enough to be a name.
pub(super) fn text(bytes: &[u8]) -> &str {
    if bytes.len() <= 128 { std::str::from_utf8(bytes).unwrap_or_default() } else { "" }
}

/// The name of a value.
pub(in crate::engine) fn name<'a, S: Values<'a>>(of: &S, value: S::Value) -> Option<Own> {
    at(of, value, 0)
}

fn at<'a, S: Values<'a>>(of: &S, value: S::Value, depth: usize) -> Option<Own> {
    if depth == DEEPEST {
        return None;
    }
    let inner = |value| at(of, value, depth + 1);
    match of.is(value) {
        Is::Global(name) => made(words::kept(name), 60),
        Is::Field { base, key } => {
            let key = key;
            if let Is::Binary(Binary::Sub, ..) = of.is(base) {
                match key {
                    "Magnitude" | "magnitude" => return own("distance", 60),
                    "Unit" | "unit" => return own("direction", 60),
                    _ => {}
                }
            }
            // `local createVector = vector.create`: the verb alone says nothing.
            if let (Is::Global(library), "create" | "new") = (of.is(base), key) {
                return made(words::camel(&(key.to_owned() + &words::capitalized(library))), 60);
            }
            // `stats.Coins.Value` are the coins.
            if key == "Value" {
                let holder = match of.is(base) {
                    Is::Field { key, .. } => words::camel(key),
                    Is::Method { name: "FindFirstChild" | "WaitForChild", .. } => {
                        string(of, of.argument(base, 0)).and_then(words::camel)
                    }
                    _ => None,
                };
                if let Some(holder) = holder.filter(|holder| holder != "parent") {
                    return own(holder, 60);
                }
            }
            let rank = match key {
                // The parent of a tool may be known for what it is.
                "Parent" => PARENT,
                // Whatever is done with it says more.
                _ if words::vague_key(key) => MEANINGFUL,
                _ => 60,
            };
            made(words::camel(key), rank)
        }
        Is::Index { base, key } => {
            if (of.is(base), of.is(key)) == (Is::Global("_G"), Is::Global("script")) {
                return own("TS", 75);
            }
            let collection = collection(of, base)?;
            if words::bare_collection(&collection) {
                return own("item", 26);
            }
            made(words::element(&collection), 45)
        }
        Is::Call { callee, count } => call(of, value, callee, count, depth),
        Is::Method { object, name, count } => method(of, value, object, name, count, depth),
        Is::Function(name) => made(name.and_then(|name| words::camel(name)), 60).or_else(|| own("fn", 30)),
        Is::Packed => own("args", 60),
        Is::Length(_) => own("len", 30),
        Is::Binary(op, left, right) => binary(of, op, left, right, depth),
        Is::And(last) => guarded_child(of, last).or_else(|| inner(last)),
        // `attributes[name] or attributes.Icon`: an entry looked up by a
        // computed key says nothing, what stands in for it does.
        Is::Or(first, second) => match of.is(first) {
            // `x and a or b` chooses.
            Is::And(last) if !constant(of, second) && !matches!(of.is(second), Is::Or(..)) => {
                let named = |value| {
                    inner(value).or_else(|| {
                        let (name, rank) = of.called(value)?;
                        own(name.to_owned(), rank.min(59))
                    })
                };
                let first = named(last)?;
                match named(second) {
                    Some(second) => either(first, second),
                    None => Some(first),
                }
            }
            Is::Index { .. } => inner(second).filter(|own| own.rank >= MEANINGFUL).or_else(|| inner(first)),
            // Any other default may be no child at all.
            _ => inner(first).filter(|own| own.name != "child" || of.is(second) == Is::Nil),
        },
        Is::Select => {
            let mut said = None;
            let choices = (0..).map_while(|index| of.choice(value, index));
            for choice in choices.filter(|&choice| !constant(of, choice)) {
                said = Some(match said {
                    None => inner(choice)?,
                    Some(said) => either(said, inner(choice)?)?,
                });
            }
            said
        }
        _ => None,
    }
}

fn constant<'a, S: Values<'a>>(of: &S, value: S::Value) -> bool {
    matches!(of.is(value), Is::Nil | Is::Boolean(_) | Is::Number(_) | Is::String(_))
}

/// What a variable is called that holds one thing or the other.
pub(super) fn either(one: Own, other: Own) -> Option<Own> {
    let rank = one.rank.min(other.rank);
    if one.name == other.name {
        return Some(Own { rank, ..one });
    }
    if !one.noun || !other.noun {
        return None;
    }
    Some(Own { name: words::shared_end(&one.name, &other.name)?.into(), rank: rank.min(50), noun: true })
}

/// What a collection is called: the variable or the field that holds it, or
/// what a getter hands out.
pub(super) fn collection<'a, S: Values<'a>>(of: &S, value: S::Value) -> Option<String> {
    let got = |getter: &str| {
        let name = ["GetAll", "getAll", "Get", "get"].iter().find_map(|verb| getter.strip_prefix(verb))?;
        // What an `IsA` on them says is better.
        (name.starts_with(words::upper) && !matches!(name, "Children" | "Descendants"))
            .then(|| words::uncapitalized(name))
    };
    match of.is(value) {
        Is::Variable => of.called(value).filter(|(name, _)| !words::generated(name)).map(|(name, _)| name.to_owned()),
        Is::Field { key, .. } | Is::Global(key) => Some(key.to_owned()),
        Is::Method { name: "GetTagged", .. } => match string(of, of.argument(value, 0)) {
            Some(tag) => words::of_title(tag).and_then(|one| words::many(&one)),
            None => Some("instances".into()),
        },
        Is::Method { name, .. } => got(name),
        // `gatherEmitters(model)` gives emitters.
        Is::Call { callee, .. } => {
            let called = match of.is(callee) {
                Is::Variable => of.called(callee).map(|(name, _)| name),
                _ => None,
            };
            let callee = called.or_else(|| member(of, callee).map(|(_, name)| name))?;
            got(callee).or_else(|| words::of_maker(callee))
        }
        Is::Or(first, _) => match of.is(first) {
            Is::Or(..) => None,
            _ => collection(of, first),
        },
        _ => None,
    }
}

/// A function by the names it is reached under: the global that holds it, `""`
/// for none and `"?"` for anything else, and its own. Looks through a variable
/// that only stands for it (`local floor = math.floor`).
pub(super) fn member<'a, S: Values<'a>>(of: &S, callee: S::Value) -> Option<(&'a str, &'a str)> {
    let callee = match of.is(callee) {
        Is::Variable => of.behind(callee)?,
        _ => callee,
    };
    match of.is(callee) {
        Is::Global(name) => Some(("", name)),
        Is::Field { base, key } => match of.is(base) {
            Is::Global(library) => Some((library, key)),
            _ => Some(("?", key)),
        },
        _ => None,
    }
}

fn string<'a, S: Values<'a>>(of: &S, value: Option<S::Value>) -> Option<&'a str> {
    match of.is(value?) {
        Is::String(bytes) => Some(bytes),
        _ => None,
    }
}

/// The one literal string among the arguments.
fn only_string<'a, S: Values<'a>>(of: &S, call: S::Value, count: usize) -> Option<&'a str> {
    let mut strings = (0..count).filter_map(|index| string(of, of.argument(call, index)));
    strings.next().filter(|_| strings.next().is_none())
}

/// `roundedSpeed` beside the variable `speed`.
fn told_apart<'a, S: Values<'a>>(of: &S, change: &str, value: S::Value) -> Option<Own> {
    let (name, rank) = of.called(value).filter(|_| of.is(value) == Is::Variable)?;
    let says = rank >= 40 && !super::state::vague(name) && !name.starts_with(words::upper) && name.len() > 2;
    own(words::joined(change, name), 40).filter(|_| says)
}

/// `config` of `Config.get()`, `item` of `Items.Get(id)`.
fn kept_in<'a, S: Values<'a>>(of: &S, call: S::Value, base: S::Value, count: usize) -> Option<String> {
    if (0..count).any(|index| string(of, of.argument(call, index)).is_some()) {
        return None;
    }
    let name = match of.is(base) {
        Is::Field { key, .. } | Is::Global(key) => key,
        Is::Variable => of.called(base).filter(|&(name, rank)| rank >= 40 && !super::state::vague(name))?.0,
        _ => return None,
    };
    if words::of_tools(name) {
        None
    } else if count == 0 {
        words::camel(name).filter(|kept| kept != name).or_else(|| Some(words::joined(name, "value")))
    } else {
        words::singular(name).and_then(|one| words::camel(&one))
    }
}

/// What a lookup asks for: its one literal string, or the end of the path
/// `{ "Settings", "Volume" }`.
fn asked_for<'a, S: Values<'a>>(of: &S, call: S::Value, count: usize) -> Option<&'a str> {
    only_string(of, call, count).or_else(|| match count {
        1 => string(of, of.last_item(of.argument(call, 0)?)),
        _ => None,
    })
}

/// The module a path leads to, spelled as the module is.
fn module<'a, S: Values<'a>>(of: &S, path: S::Value) -> Option<String> {
    let name = match of.is(path) {
        Is::Global(name) | Is::Field { key: name, .. } => name,
        Is::String(path) => return words::of_path(path),
        Is::Method { name, .. } if name.starts_with("FindFirst") || name.starts_with("WaitFor") => {
            string(of, of.argument(path, 0))?
        }
        _ => return None,
    };
    if name.eq_ignore_ascii_case("parent") { Some("parentModule".into()) } else { words::kept(name) }
}

fn call<'a, S: Values<'a>>(of: &S, value: S::Value, callee: S::Value, count: usize, depth: usize) -> Option<Own> {
    let first = of.argument(value, 0);
    let inner = |value: Option<S::Value>| at(of, value?, depth + 1);
    let what = of.is(callee);
    let known = member(of, callee);
    if known == Some(("", "require")) && count == 1 {
        return made(module(of, first?), 70).or_else(|| own("module", 50));
    }
    // The name of the callee as the reader sees it. What `createRequire(script)`
    // makes is a `require`.
    let built = match what {
        // `require(x.GetSounds)()`.
        Is::Call { callee: inner, count } if count != 0 && loads(of, callee) => {
            module(of, of.argument(callee, 0)?).filter(|_| of.is(inner) != Is::Variable)
        }
        Is::Call { callee: inner, count } => member(of, inner).and_then(|(_, maker)| {
            let class = string(of, of.argument(callee, 0)).filter(|class| count == 1 && words::type_like(class));
            match (maker, class) {
                ("create" | "Create" | "New" | "new", Some(class)) => Some("make".to_owned() + class),
                _ => words::of_maker(maker),
            }
        }),
        _ => None,
    };
    let name = match what {
        Is::Variable => of.called(callee).map(|(name, _)| name),
        Is::Global(name) | Is::Field { key: name, .. } => Some(name),
        _ => built.as_deref(),
    };
    if count == 1 {
        if let Some(name) = name
            && words::loader(name)
        {
            let loaded = match string(of, first) {
                Some(path) if !name.eq_ignore_ascii_case("require") || path.contains(':') => words::of_loaded(path),
                _ if name.eq_ignore_ascii_case("require") => module(of, first?),
                _ => None,
            };
            if loaded.is_some() {
                return made(loaded, 70);
            }
        }
        // `local load = require(loader).load(script)`, then `load("Maid")`.
        if let Some(path) = string(of, first)
            && words::type_like(path)
            && matches!(of.is(of.behind(callee).unwrap_or(callee)), Is::Call { .. })
        {
            return own(path.to_owned(), 70);
        }
        if matches!(name, Some("peek" | "use")) {
            return inner(first).or_else(|| told_apart(of, "current", first?));
        }
    }
    // `scope:New("Frame") { ... }` makes the class all the same.
    if let Is::Method { name: "New", .. } = what {
        return made(string(of, of.argument(callee, 0)).and_then(words::camel), 60);
    }
    if let Some(name) = import(of, value, callee, count) {
        return own(name, 75);
    }
    // Changed a little, a value is still what it was; one that has a variable
    // of its own is told apart from it.
    let change = match known {
        Some(("math", "floor" | "ceil" | "round")) if count == 1 => "rounded",
        Some(("math", "abs")) => "absolute",
        Some(("math", "clamp")) => "clamped",
        Some(("string", "lower")) => "lower",
        Some(("string", "upper")) => "upper",
        Some(("table", "freeze")) => "frozen",
        _ => "",
    };
    if !change.is_empty()
        && let Some(own) = told_apart(of, change, first?)
    {
        return Some(own);
    }
    match known {
        Some(("math", "floor" | "ceil" | "round" | "abs" | "sqrt" | "rad" | "deg" | "sign"))
        | Some(("string", "lower" | "upper"))
        | Some(("table", "freeze"))
        | Some(("", "peek" | "tonumber" | "tostring"))
            if count == 1
                && let Some(own) = inner(first) =>
        {
            return Some(own);
        }
        Some(("math", "clamp")) if count == 3 => return inner(first).or_else(|| own("clamped", 30)),
        // Kept above or below something, a value is still what it was.
        Some(("math", bound @ ("max" | "min"))) if count == 2 => {
            let second = of.argument(value, 1)?;
            return match (constant(of, first?), constant(of, second)) {
                (false, true) => inner(first),
                (true, false) => inner(Some(second)),
                (false, false) => {
                    let end = words::shared_end(&inner(first)?.name, &inner(Some(second))?.name)?;
                    own(words::joined(bound, &end), 44)
                }
                _ => None,
            };
        }
        Some(("math", "sin")) => return computed("sin"),
        Some(("math", "cos")) => return computed("cos"),
        Some(("math", "random")) => return computed("randomValue"),
        Some(("buffer", "readu8" | "readi8")) => return own("byte", 30),
        Some(("buffer", member)) if member.starts_with("read") => return None,
        Some(("", "assert")) => return inner(first),
        Some(("", "next")) => return own("key", 40),
        Some(("", "typeof" | "type")) if count == 1 => return own("typeName", 60),
        Some(("", "getmetatable")) => return own("metatable", 60),
        // One letter of a text.
        Some(("string", "sub")) if count == 3 && is_one_place(of, value, 1) => return own("char", 40),
        Some(("", "pcall" | "xpcall")) => return own("success", 85),
        Some(("", "setmetatable")) => return own("object", 58),
        Some(("coroutine", "running" | "create" | "wrap")) | Some(("task", "spawn" | "defer" | "delay")) => {
            return own("thread", 60);
        }
        Some(("table", "find")) => return own("index", 60),
        Some(("table", "pack")) if count == 1 && of.is(first?) == Is::Rest => return own("args", 60),
        Some(("debug", "traceback")) => return own("traceback", 60),
        Some(("string", "split")) => return own("parts", 60),
        Some(("string", "format") | ("table", "concat")) => return own("text", 40),
        Some(("buffer", "create")) => return own("buf", 60),
        Some(("os", "clock" | "time") | ("", "tick" | "time")) if count == 0 => return own("now", 60),
        Some(("" | "?", "useRef" | "createRef")) => return own("ref", 50),
        Some((_, "useRef" | "createRef")) => return own("ref", 50),
        // What the context of a theme gives is the theme.
        Some((_, "useContext")) if count == 1 => {
            let known = of.called(first?).map(|(name, _)| name.to_owned().into());
            let context = known.or(inner(first).map(|own| own.name)).unwrap_or("context".into());
            let theme = context.strip_suffix("Context").or(Some(&*context).filter(|name| words::type_like(name)));
            let theme = theme.filter(|rest| rest.len() > 1);
            return theme.map_or_else(|| own("context", 40), |theme| made(words::camel(theme), 60));
        }
        Some((_, "scoped" | "innerScope" | "deriveScope")) => return own("scope", 60),
        // The value kept under a key: `config.get(instance, "EmitDelay", 0)`.
        Some((_, "get" | "Get"))
            if let Is::Field { base, .. } = what
                && let Some(kept) = kept_in(of, value, base, count) =>
        {
            return own(kept, 40);
        }
        Some((library, "get" | "Get"))
            if !library.is_empty()
                && let Some(name) = asked_for(of, value, count).and_then(words::of_lookup) =>
        {
            return own(name, 60);
        }
        Some(("math" | "os" | "bit32" | "utf8" | "coroutine", _)) => return None,
        _ => {}
    }
    if let Is::Field { base, key } = what {
        let key = key;
        if matches!(key, "new" | "New")
            || key.starts_with("from")
            || key.starts_with("From")
            || matches!(key, "Angles" | "lookAt" | "lookAlong")
        {
            // `Instance.new("Part")` is a part, `Color3.new(...)` a color.
            if matches!(key, "new" | "New")
                && let Some(name) = string(of, first).filter(|name| words::legal(name.as_bytes())).and_then(words::camel)
            {
                return own(name, 60);
            }
            return constructed(of, base);
        }
        // `Symbol.named("Portal")`.
        if key == "named" && count == 1 {
            return own(string(of, first).filter(|name| words::type_like(name))?.to_owned(), 60);
        }
        if is_called(of, base, "Promise") {
            return own("promise", 45);
        }
        if matches!(key, "create" | "Create") {
            let class = match of.is(base) {
                Is::Global(name) | Is::Field { key: name, .. } => Some(name),
                Is::Variable => of.called(base).map(|(name, _)| name),
                _ => None,
            };
            return made(class.and_then(words::of_factory), 53);
        }
    }
    let name = name.or(known.map(|(_, name)| name))?;
    let library = known.map_or("?", |(library, _)| library);
    if known.is_some() && (matches!(library, "string" | "table") || library.is_empty() && words::builtin(name)) {
        // Text at least, or the first of several documented results.
        return match name {
            "sub" | "gsub" | "rep" | "lower" | "upper" | "reverse" | "char" | "tostring" => own("text", 26),
            "find" => own("start", 40),
            "byte" => own("byte", 40),
            _ => described(words::result_of(name)),
        };
    }
    // `create("TextBox")` and what `create("TextBox")({ ... })` makes.
    if matches!(name, "create" | "Create" | "New" | "new")
        && count == 1
        && let Some(class) = string(of, first).filter(|class| words::type_like(class))
    {
        return made(words::camel(class), 60);
    }
    if let Some(used) = words::of_hook(name) {
        return made(words::camel(used), 44);
    }
    if let Some(asked) = words::of_predicate(words::public(name)) {
        return made(words::camel(asked), 60);
    }
    if let Some((made, sure)) = words::maker(name) {
        let rank = match made.as_str() {
            // `findChild(x, "Drop")`: what it looks for says more, if anything does.
            "child" | "descendant" => 20,
            // Everything on a screen is one: where it is put says which.
            "element" => 40,
            _ if sure => 60,
            _ => 40,
        };
        return own(made, rank);
    }
    if let Some(done) = words::of_change(name) {
        return own(done, 40);
    }
    if known.is_none() {
        // Of a variable only a verb or a type says what it makes: `callback()`
        // does not.
        return made(words::of_type_call(name), 41);
    }
    described(words::result_of(name))
        .or_else(|| if library.is_empty() { None } else { given(name) })
}

fn described(result: Option<&'static str>) -> Option<Own> {
    result.map(|name| Own { name: name.into(), rank: 60, noun: !words::participle(name) })
}

/// Fields of a class that hold what an object of it starts as.
pub(super) fn starts(key: &str) -> bool {
    matches!(key, "zero" | "one" | "identity" | "huge" | "empty" | "none" | "default" | "new")
}

/// What a constructor of `class` makes. The number of a vector is its type,
/// that of a color only a version.
pub(super) fn constructed<'a, S: Values<'a>>(of: &S, class: S::Value) -> Option<Own> {
    let class = match of.is(class) {
        Is::Global(name) | Is::Field { key: name, .. } => name,
        _ => {
            let own = name(of, class);
            let name = of.called(class).map(|(name, _)| name).or(own.as_ref().map(|own| &*own.name))?;
            return made(Some(name).filter(|name| words::type_like(name)).and_then(words::camel), 53);
        }
    };
    let name = words::camel(class)?;
    if matches!(class, "Vector2" | "Vector3") {
        return own(name, 60);
    }
    let stem = words::uncounted(&name);
    own(if stem.is_empty() || words::taken(stem) { name } else { stem.to_owned() }, 60)
}

/// Whether a value is only named by the type that made it: `Vector2.new(x, y)`.
pub(super) fn only_a_type<'a, S: Values<'a>>(of: &S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Call { callee, .. } => match of.is(callee) {
            Is::Field { base, key } => {
                matches!(of.is(base), Is::Global(_))
                    && (key == "new" || key.starts_with("from"))
                    && string(of, of.argument(value, 0)).is_none()
            }
            _ => false,
        },
        _ => false,
    }
}

/// `TS.import(script, script.Parent, "maid")` of roblox-ts names its module.
fn import<'a, S: Values<'a>>(of: &S, value: S::Value, callee: S::Value, count: usize) -> Option<String> {
    let Is::Field { key: "import", .. } = of.is(callee) else { return None };
    if of.is(of.argument(value, 0)?) != Is::Global("script") {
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
    words::pascal(&name.split(|c: char| !c.is_ascii_alphanumeric()).map(words::capitalized).collect::<String>())
}

/// Whether a value is a module: `require(...)`, or an import of roblox-ts.
pub(super) fn loads<'a, S: Values<'a>>(of: &S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Call { callee, count } => {
            of.is(callee) == Is::Global("require") || count > 0 && import(of, value, callee, count).is_some()
        }
        _ => false,
    }
}

fn method<'a, S: Values<'a>>(
    of: &S,
    value: S::Value,
    object: S::Value,
    method: &str,
    count: usize,
    depth: usize,
) -> Option<Own> {
    let first = of.argument(value, 0);
    let literal = string(of, first);
    let inner = |value| at(of, value, depth + 1);
    if let Some(name) = literal {
        if matches!(method, "GetService" | "extend") {
            return made(words::pascal(name), 70);
        }
        if method.starts_with("FindFirst")
            || method.starts_with("WaitFor")
            || method == "GetAttribute"
            || method == "New"
        {
            return made(words::camel(name), 60);
        }
        if method == "IsA" {
            return made(words::pascal(name).map(|class| "is".to_owned() + &class), 60);
        }
    }
    match method {
        "Connect" | "Once" | "ConnectParallel" | "connect" => return own(connection(of, object), 60),
        "LoadAnimation" => return own("track", 60),
        "Clone" => return own("clone", 60),
        "Raycast" => return own("raycastResult", 60),
        // `Create` is a common constructor: only that of TweenService makes one.
        "Create" if tweens(of, value, object) => return own("tween", 60),
        // `players:FindFirstChild(name)`.
        "FindFirstChild" | "WaitForChild" if count != 0 => {
            let one = collection(of, object).and_then(|many| words::singular(&many));
            return own(one.map_or("child".into(), Cow::from), 50);
        }
        // A container gives back what it was given: `trove:Add(Instance.new("Part"))`.
        "Add" | "add" | "Give" | "give" => return inner(first?),
        "Wait"
            if count == 0
                && let Is::Field { key, .. } = of.is(object)
                && let Some(added) = key.strip_suffix("Added").filter(|added| !added.is_empty()) =>
        {
            return made(words::camel(added), 60);
        }
        "format" => return own("text", 40),
        "PointToObjectSpace" | "pointToObjectSpace" => return own("localPoint", 47),
        "PointToWorldSpace" | "pointToWorldSpace" => return own("worldPoint", 47),
        "VectorToObjectSpace" | "vectorToObjectSpace" => return own("localVector", 47),
        "VectorToWorldSpace" | "vectorToWorldSpace" => return own("worldVector", 47),
        "ToObjectSpace" | "toObjectSpace" => return own("localCFrame", 47),
        "ToWorldSpace" | "toWorldSpace" => return own("worldCFrame", 47),
        "WorldToScreenPoint" => return own("screenPoint", 47),
        "WorldToViewportPoint" => return own("viewportPoint", 47),
        "ScreenPointToRay" | "ViewportPointToRay" => return own("ray", 47),
        "GetPartBoundsInBox" | "GetPartBoundsInRadius" | "GetPartsInPart" => return own("parts", 55),
        "GetServerTimeNow" => return own("now", 60),
        "Dot" if count == 1 => return own("dot", 47),
        "Cross" if count == 1 => return own("cross", 47),
        "sub" if count == 2 && is_one_place(of, value, 0) => return own("char", 40),
        "sub" | "gsub" | "rep" | "reverse" => return own("text", 26),
        "split" | "Split" => return own("parts", 60),
        "andThen" => return own("promise", 45),
        "GetTagged" => return own(collection(of, value)?, 60),
        "lower" | "upper" if count == 0 => return inner(object).or_else(|| own("text", 26)),
        "Get" | "get" if let Some(kept) = kept_in(of, value, object, count) => return own(kept, 40),
        "Get" | "get" if let Some(name) = asked_for(of, value, count).and_then(words::of_lookup) => {
            return own(name, 60);
        }
        _ => {}
    }
    let looks_up = ["Get", "Wait", "Find", "Load", "Fetch", "Require"].iter().any(|verb| method.starts_with(verb));
    if count == 1
        && looks_up
        && let Some(key) = asked_for(of, value, count)
    {
        if matches!(key, "Data" | "data") {
            return own("data", 60);
        }
        if let Some(name) = words::of_lookup(key) {
            return own(name, 60);
        }
    }
    if let Some(got) = method.strip_prefix("Get").filter(|rest| !rest.is_empty()) {
        return made(words::camel(words::unqualified(got)), 60);
    }
    // `state:KeyOf(t, "InputType")`.
    if method.len() > 2
        && (method.ends_with("Of") || method.ends_with("By"))
        && let Some(key) = only_string(of, value, count)
    {
        return made(words::camel(key), 60);
    }
    if let Some((made, sure)) = words::maker(method) {
        return own(made, if sure { 54 } else { 40 });
    }
    // `template:Clone():SetName("x")` hands the clone on.
    if count != 0 && ["Set", "With"].iter().any(|verb| method.strip_prefix(verb).is_some_and(|rest| rest.starts_with(words::upper))) {
        return inner(object).map(|own| Own { rank: own.rank.min(40), ..own });
    }
    if let Some(done) = words::of_change(method) {
        return own(done, 40);
    }
    given(method)
}

/// The name of a callee read as what it gives.
fn given(callee: &str) -> Option<Own> {
    let name = words::of_callee(callee)?;
    // `merged` of `mergeDeep` says what was done, `computed` of `Computed` what
    // it is.
    let noun = !words::participle(&name) || callee.to_ascii_lowercase().ends_with(&name);
    Some(Own { name: name.into(), rank: 24, noun })
}

/// `touchedConnection` of `part.Touched:Connect(...)`.
fn connection<'a, S: Values<'a>>(of: &S, signal: S::Value) -> String {
    let event = match of.is(signal) {
        Is::Field { key, .. } => Some(key.to_owned()),
        Is::Method { name: "GetPropertyChangedSignal" | "GetAttributeChangedSignal", .. } => {
            string(of, of.argument(signal, 0)).map(|key| key.to_owned() + "Changed")
        }
        _ => None,
    };
    event
        .filter(|event| {
            event.starts_with(|c: char| c.is_ascii_alphabetic()) && event.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .and_then(|event| words::camel(&(words::uncapitalized(&event) + "Connection")))
        .unwrap_or_else(|| "connection".to_owned())
}

/// Whether `object:Create(...)` makes a tween: by its service, or by the
/// information it is given.
pub(super) fn tweens<'a, S: Values<'a>>(of: &S, call: S::Value, object: S::Value) -> bool {
    let service = match of.is(object) {
        Is::Variable => is_called(of, object, "TweenService"),
        Is::Method { name: "GetService", .. } => string(of, of.argument(object, 0)) == Some("TweenService"),
        _ => false,
    };
    service
        || of.argument(call, 2).is_some()
            && of.argument(call, 1).is_some_and(|info| match of.is(info) {
                Is::Variable => is_called(of, info, "tweenInfo"),
                Is::Call { callee, .. } => member(of, callee) == Some(("TweenInfo", "new")),
                _ => false,
            })
}

fn is_called<'a, S: Values<'a>>(of: &S, value: S::Value, wanted: &str) -> bool {
    match of.is(value) {
        Is::Variable => of.called(value).is_some_and(|(name, _)| name == wanted),
        Is::Global(name) | Is::Field { key: name, .. } => name == wanted,
        _ => false,
    }
}

/// `text:sub(i, i)`: whether two arguments from `at` on are one place.
fn is_one_place<'a, S: Values<'a>>(of: &S, call: S::Value, at: usize) -> bool {
    let (Some(from), Some(to)) = (of.argument(call, at), of.argument(call, at + 1)) else { return false };
    match (of.is(from), of.is(to)) {
        (Is::Number(from), Is::Number(to)) => from == to,
        _ => of.same(from, to),
    }
}

fn binary<'a, S: Values<'a>>(of: &S, op: Binary, left: S::Value, right: S::Value, depth: usize) -> Option<Own> {
    let inner = |value| at(of, value, depth + 1);
    let place = |value| {
        let own = inner(value).map(|own| own.name).or_else(|| of.called(value).map(|(name, _)| name.to_owned().into()));
        own.is_some_and(|name| {
            let name = words::uncounted(&name).to_ascii_lowercase();
            name == "pos" || name.ends_with("position")
        })
    };
    match op {
        Binary::Sub => {
            if let (Is::Field { key: a, .. }, Is::Field { key: b, .. }) = (of.is(left), of.is(right)) {
                let axis = match a {
                    "X" | "x" => Some("dx"),
                    "Y" | "y" => Some("dy"),
                    "Z" | "z" => Some("dz"),
                    _ => None,
                };
                if a == b
                    && let Some(axis) = axis
                {
                    return own(axis, 60);
                }
            }
            if place(left) && place(right) {
                return own("offset", 60);
            }
            match (is_now(of, left), is_now(of, right)) {
                (true, false) => return own("elapsed", 44),
                (false, true) => return own("timeLeft", 44),
                _ => {}
            }
            if let Some(axis) = axis(of, left, right) {
                return own(axis, 25);
            }
            let (left, right) = (inner(left)?, inner(right)?);
            let end = words::shared_end(&left.name, &right.name).filter(|end| end.len() > 3 && !super::state::vague(end))?;
            if left.noun && right.noun { own(end + "Difference", 36) } else { None }
        }
        // `now + 3`.
        Binary::Add if is_now(of, left) => own("endTime", 44),
        Binary::Add if place(left) => own("position", 42),
        Binary::Add => own(axis(of, left, right)?, 25),
        // A CFrame times a vector is a point, times anything else a CFrame.
        Binary::Mul if is_cframe(of, left) => {
            let point = matches!(of.is(right), Is::Call { callee, .. }
                if matches!(of.is(callee), Is::Field { base, .. } if of.is(base) == Is::Global("Vector3")));
            own(if point { "position" } else { "cframe" }, 60)
        }
        Binary::Concat => own("text", 30),
        Binary::Mod => computed("remainder"),
        Binary::NotEqual if of.is(right) == Is::Nil => presence(inner(left)?),
        Binary::Greater | Binary::NotEqual | Binary::Less
            if let (Is::Length(list), Is::Number(0.0)) | (Is::Number(0.0), Is::Length(list)) =
                (of.is(left), of.is(right)) =>
        {
            presence(inner(list)?)
        }
        Binary::Div if of.is(right) == Is::Number(2.0) => halved(of, left),
        Binary::Mul if of.is(right) == Is::Number(0.5) => halved(of, left),
        Binary::Mul if of.is(left) == Is::Number(0.5) => halved(of, right),
        Binary::Div if is_elapsed(of, left) => own("progress", 42),
        // `health / maxHealth`.
        Binary::Div => {
            let (part, whole) = (inner(left)?.name, inner(right)?.name);
            let least = ["max", "total"].iter().find_map(|word| whole.strip_prefix(word))?;
            if words::shared_end(&part, least)?.eq_ignore_ascii_case(least) {
                own(words::uncapitalized(least) + "Ratio", 44)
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
                        Is::Method { name: "GetAttribute", .. } => string(of, of.argument(subject, 0))?,
                        _ => return None,
                    };
                    return if truth == (op == Binary::Equal) {
                        made(words::camel(key.trim_start_matches('_')), 58)
                    } else {
                        None
                    };
                }
            }
            if op == Binary::Equal { is_item(of, left, right) } else { None }
        }
        _ => None,
    }
}

/// The one axis a sum is measured on: `x` of `position.X + size.X * 0.5`. A
/// number is added to numbers only, so one term is enough to tell; what is
/// multiplied with something unknown may be a vector.
fn axis<'a, S: Values<'a>>(of: &S, left: S::Value, right: S::Value) -> Option<&'static str> {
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
                let sure = sure && (matches!(op, Binary::Add | Binary::Sub) || constant(of, left) || constant(of, right));
                (terms[open], terms[open + 1]) = ((left, sure), (right, sure));
                open += 2;
                continue;
            }
            Is::Field { key: "X" | "x", .. } => "x",
            Is::Field { key: "Y" | "y", .. } => "y",
            Is::Field { key: "Z" | "z", .. } => "z",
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
fn is_elapsed<'a, S: Values<'a>>(of: &S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Binary(Binary::Sub, now, start) => is_now(of, now) && !constant(of, start),
        Is::Variable => of.called(value).is_some_and(|(name, _)| name == "elapsed"),
        Is::Field { key, .. } => matches!(key, "elapsed" | "Elapsed"),
        _ => false,
    }
}

/// Whether a value is the time it is.
fn is_now<'a, S: Values<'a>>(of: &S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Call { callee, count: 0 } => {
            matches!(member(of, callee), Some(("os", "clock" | "time") | ("", "tick" | "time")))
        }
        Is::Method { name, .. } => name == "GetServerTimeNow",
        Is::Field { base, key: "UnixTimestamp" | "UnixTimestampMillis" } => {
            matches!(of.is(base), Is::Call { callee, .. } if member(of, callee) == Some(("DateTime", "now")))
        }
        Is::Variable => of.called(value).is_some_and(|(name, _)| name == "now"),
        _ => false,
    }
}

/// `hasOwner` of `x.Owner ~= nil` and `hasParts` of `#parts > 0`.
fn presence(thing: Own) -> Option<Own> {
    let known = thing.rank >= 40 && thing.noun && words::of_predicate(&thing.name).is_none() && thing.name.len() <= 24;
    own(words::joined("has", &thing.name), 44).filter(|_| known)
}

fn is_cframe<'a, S: Values<'a>>(of: &S, value: S::Value) -> bool {
    match of.is(value) {
        Is::Field { key, .. } => key == "CFrame",
        Is::Method { name, .. } => name == "GetPivot",
        Is::Call { callee, .. } => matches!(member(of, callee), Some(("CFrame", _))),
        _ => false,
    }
}

/// `x / 2`: `halfWidth`; `(a + b) / 2`: `midpoint`, of one axis `midpointX`.
fn halved<'a, S: Values<'a>>(of: &S, value: S::Value) -> Option<Own> {
    let name = |value| match of.is(value) {
        Is::Variable => of.called(value).map(|(name, _)| name),
        Is::Field { key, .. } => Some(key),
        _ => None,
    };
    if let Is::Binary(Binary::Add, left, right) = of.is(value) {
        let axis = |value| {
            let name = words::uncounted(name(value)?);
            matches!(name, "x" | "y" | "z" | "X" | "Y" | "Z").then(|| name.to_ascii_uppercase())
        };
        let shared = axis(left).filter(|_| axis(left) == axis(right)).unwrap_or_default();
        return own("midpoint".to_owned() + &shared, 36);
    }
    let name = words::camel(name(value)?)?;
    let vague =
        matches!(words::uncounted(&name), "vector" | "number" | "value" | "data" | "object" | "item" | "result");
    if vague || words::generated(&name) || name.len() > 32 {
        None
    } else {
        own(words::joined("half", &name), 36)
    }
}

/// `direction == Enum.FillDirection.Horizontal` is `isHorizontal`, `state ==
/// "Dead"` is `isDead`. An item too short to say much takes its kind along.
fn is_item<'a, S: Values<'a>>(of: &S, left: S::Value, right: S::Value) -> Option<Own> {
    let (kind, item) = match of.is(right) {
        Is::Field { base, key } => match of.is(base) {
            Is::Field { base, key: kind } if of.is(base) == Is::Global("Enum") => (kind, key),
            // `state == States.Round.Over`.
            Is::Field { key: kind, .. } if words::type_like(kind) && words::type_like(key) => {
                (kind, key)
            }
            Is::Variable
                if words::type_like(key)
                    && of.called(base).is_some_and(|(name, rank)| rank >= 40 && words::type_like(name)) =>
            {
                ("", key)
            }
            _ => return None,
        },
        Is::String(item) if item.len() >= 3 && !matches!(of.is(left), Is::String(_) | Is::Number(_)) => {
            ("", item)
        }
        _ => return None,
    };
    if item.len() > 24
        || !item.starts_with(|c: char| c.is_ascii_alphabetic())
        || !item.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let kind = if item.len() < 3 { words::capitalized(kind) } else { String::new() };
    own(format!("is{kind}{}", words::capitalized(item)), 60)
}

/// The thing a value was taken from, by its name: `rootPart` of
/// `rootPart.Position` and of `rootPart:Clone()`, the frame of a tween.
pub(super) fn source<'a, S: Values<'a>>(of: &S, value: S::Value) -> Option<String> {
    let from = match of.is(value) {
        Is::And(last) if !matches!(of.is(last), Is::And(_)) => return source(of, last),
        Is::Or(first, _) if !matches!(of.is(first), Is::Or(..)) => return source(of, first),
        Is::Field { base, .. } => base,
        Is::Method { name: "Create", object, .. } if tweens(of, value, object) => of.argument(value, 0)?,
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
        _ => return None,
    };
    let name = if name.contains('_') { words::of_title(name) } else { words::camel(name) }?;
    (rank >= 40
        && !super::weak(&name)
        && !words::generated(&name)
        && !matches!(name.as_str(), "self" | "script" | "game" | "workspace" | "parent" | "_" | "modules" | "packages"
            | "library" | "common" | "replicatedStorage" | "source" | "src"))
    .then_some(name)
}

/// `source` and `name` as one name, unless that says something twice or gets
/// too long.
pub(super) fn qualified(source: &str, name: &str) -> Option<String> {
    let (whole, part) = (source.to_ascii_lowercase(), words::public(name).to_ascii_lowercase());
    let shouts = words::constant(name) && name.contains('_');
    (!shouts && !whole.ends_with(&part) && !whole.starts_with(&part) && !part.starts_with(&whole) && whole.len() + part.len() <= 24)
        .then(|| {
            let source = if name.starts_with(words::upper) { words::capitalized(source) } else { source.to_owned() };
            words::joined(&source, words::public(name))
        })
}

/// `folder and folder:FindFirstChild("Client")`: children every other thing
/// has are named with their parent at once.
fn guarded_child<'a, S: Values<'a>>(of: &S, value: S::Value) -> Option<Own> {
    let Is::Method { object, name, .. } = of.is(value) else { return None };
    if of.is(object) != Is::Variable || !(name.starts_with("FindFirst") || name.starts_with("WaitFor")) {
        return None;
    }
    let child = words::camel(string(of, of.argument(value, 0))?)?;
    let vague = matches!(
        child.as_str(),
        "client"
            | "server"
            | "main"
            | "frame"
            | "container"
            | "holder"
            | "wrapper"
            | "object"
            | "model"
            | "folder"
            | "root"
            | "gui"
            | "ui"
    );
    if vague { own(qualified(&source(of, value)?, &child)?, 63) } else { None }
}

/// The name of one result of a call that is asked for several.
pub(in crate::engine) fn result<'a, S: Values<'a>>(of: &S, value: S::Value, slot: usize) -> Option<Own> {
    let names = match of.is(value) {
        Is::Method { name, .. } if !api::method_results(name).is_empty() => api::method_results(name),
        Is::Call { callee, count } => match member(of, callee).unwrap_or_default() {
            ("", "pcall" | "xpcall") if slot == 0 => return own("success", 85),
            ("", protected @ ("pcall" | "xpcall")) if slot == 1 => {
                let called = of.argument(value, 0)?;
                let name = match of.is(called) {
                    Is::Global("require") if count > 1 => {
                        module(of, of.argument(value, 1 + usize::from(protected == "xpcall"))?)
                    }
                    Is::Field { key, .. } => {
                        let key = key;
                        key.strip_prefix("Get")
                            .or_else(|| key.strip_prefix("Find"))
                            .filter(|rest| !rest.is_empty())
                            .and_then(|got| words::camel(words::unqualified(got)))
                    }
                    _ => None,
                };
                return made(name, 80).or_else(|| own("result", 80));
            }
            (_, "useState" | "useBinding") => &["state", "setState"],
            ("string", "byte") => return own("byte", 40),
            (library, name) => api::library_results(library, name),
        },
        _ => &[],
    };
    match names.get(slot) {
        // Any use says more of a part of a text.
        Some(&"match") => own("match", 30),
        Some(&word) if !word.is_empty() => own(word, 65),
        // The first is what the function is named for.
        _ if slot == 0 => name(of, value),
        _ => None,
    }
}
