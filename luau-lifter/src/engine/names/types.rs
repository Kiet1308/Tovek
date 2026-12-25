//! The types that are written: of a parameter what the bytecode records and
//! the source therefore said, or, where its name says nothing, the one type
//! that everything done with it takes; of a function what every `return`
//! proves. Names and recorded hints prove nothing, and an unknown value leaves
//! the function without a type: a wrong one misleads and fails strict checks.
//!
//! What says nothing is not written: `nil` as the only result, and that
//! something is an instance.
//!
//! And `any`, where Luau would take a variable for a number and turn `2 * x`
//! round, which the bytecode did not.

use std::{
    borrow::Cow,
    cell::{Cell, OnceCell},
};

use super::{
    Namer,
    host::{self, BOOLEAN, CLASSES, FALSE, INSTANCE, NIL, NUMBER, STRING, TYPES, Types},
    methods::Receiver,
    pool::Word,
    spell,
    uses::{self, Binding, Home, Kind, Place, Use},
};
use crate::{
    deserializer::{chunk::Chunk, function::*},
    engine::tree::{self, Binary, Expr, FnId, Id, List, Local, NONE, Text, Unary},
};

#[derive(Default)]
pub(super) struct Annotations {
    pub variables: Vec<(Local, Word)>,
    pub results: Vec<(FnId, Word)>,
}

pub(super) fn annotations(namer: &mut Namer<'_>, spelled: &spell::Workspace) -> Annotations {
    let mut annotations = Annotations::default();
    let environment = OnceCell::new();
    let seen = Seen::default();
    let mut text = String::new();
    for (index, function) in namer.tree.functions.iter().enumerate() {
        let place = namer.census.functions[index].place;
        let named = !matches!(place, Place::Argument(..) | Place::Unknown);
        let types = namer.types(function);
        if named || types.is_some() {
            for (at, &local) in namer.tree.bindings[function.parameters.range()].iter().enumerate() {
                let recorded = types.and_then(|types| recorded(types[at], namer.chunk, namer.game));
                let written = recorded.or_else(|| {
                    let open = named
                        && asked(namer.binding(local))
                        && silent(namer.pool.str(spelled.word(local)))
                        && !metamethod(namer, place);
                    open.then(|| Proof::of_all(namer, &environment).by_use(local, &seen))?
                });
                if let Some((name, optional)) = written {
                    let name = if optional { namer.pool.word(&format!("{name}?")) } else { namer.pool.word(name) };
                    annotations.variables.push((local, name));
                }
            }
        }
        // The script itself has no place for a type.
        text.clear();
        let id = FnId(index as u32);
        if index != 0 && Proof::of_all(namer, &environment).results(id, &mut text).is_some() {
            annotations.results.push((id, namer.pool.word(&text)));
        }
    }
    for local in Proof::of_all(namer, &environment).misjudged() {
        annotations.variables.push((local, namer.pool.word("any")));
    }
    annotations
}

/// Whether something is done with a parameter that takes few types, and nothing
/// that says no such type is written or that the code asks for the type itself.
fn asked(binding: &Binding) -> bool {
    const ASKED: uses::Kinds = uses::any(&[
        Kind::Argument,
        Kind::Operand,
        Kind::Defaulted,
        Kind::Limit,
        Kind::Receiver,
        Kind::Length,
        Kind::Update,
    ]);
    const NEVER: uses::Kinds = uses::any(&[
        Kind::Callee,
        Kind::Index,
        Kind::IndexSet,
        Kind::Iterated,
        Kind::TypeTest,
        Kind::Checked,
        Kind::Extended,
    ]);
    binding.has(ASKED) && !binding.has(NEVER)
}

/// Luau passes whatever there is to these.
fn metamethod(namer: &Namer<'_>, place: Place) -> bool {
    matches!(place, Place::Field(_, name) | Place::Entry(_, name) if namer.source.bytes(name).starts_with(b"__"))
}

/// Names that leave open what a parameter is.
fn silent(name: &str) -> bool {
    let name = name.trim_end_matches(|last: char| last.is_ascii_digit());
    matches!(name, "p" | "v" | "value" | "kind" | "key" | "object" | "item" | "arg")
}

/// Only types the bytecode keeps whole: of a table or a function it knows no
/// more than that.
pub(in crate::engine) fn recorded<'t>(tag: u8, chunk: &'t Chunk<'_>, game: bool) -> Option<(&'t str, bool)> {
    let name = match tag & !LBC_TYPE_OPTIONAL_BIT {
        LBC_TYPE_NIL => return Some(("nil", false)),
        LBC_TYPE_BOOLEAN => "boolean",
        LBC_TYPE_NUMBER => "number",
        LBC_TYPE_STRING => "string",
        LBC_TYPE_VECTOR if game => "Vector3",
        LBC_TYPE_VECTOR => "vector",
        LBC_TYPE_BUFFER => "buffer",
        LBC_TYPE_THREAD => "thread",
        tag @ LBC_TYPE_TAGGED_USERDATA_BASE..LBC_TYPE_TAGGED_USERDATA_END => {
            let index = tag - LBC_TYPE_TAGGED_USERDATA_BASE;
            let (_, name) = chunk.userdata_type_names.iter().find(|(at, _)| *at == index)?;
            if !super::words::legal(name) {
                return None;
            }
            std::str::from_utf8(name).ok()?
        }
        _ => return None,
    };
    Some((name, tag & LBC_TYPE_OPTIONAL_BIT != 0))
}

/// `number`, `number | string`, `number?`, `number | string | nil`. Of classes
/// only one is written: what several have in common does not stand here.
fn write(kinds: Types, text: &mut String) -> Option<()> {
    let some = kinds & !NIL;
    if some == INSTANCE && kinds == some || some & CLASSES != 0 && some.count_ones() != 1 {
        return None;
    }
    let start = text.len();
    for name in (1..TYPES.len()).filter(|&bit| some >> bit & 1 != 0).map(|bit| TYPES[bit]) {
        if text.len() != start {
            text.push_str(" | ");
        }
        text.push_str(name);
    }
    match some.count_ones() {
        _ if kinds & NIL == 0 => {}
        0 => text.push_str("nil"),
        1 => text.push('?'),
        _ => text.push_str(" | nil"),
    }
    Some(())
}

const CONCAT: u8 = Binary::Concat as u8;
const MUL: u8 = Binary::Mul as u8;
const DIV: u8 = Binary::Div as u8;
const IDIV: u8 = Binary::IDiv as u8;

/// Something of the host: which class, the bytecode does not know.
const USERDATA: u8 = 7;

/// How many values are looked at before a question is given up: a variable that
/// is made of others can be asked for again and again.
const STEPS: u32 = 512;

/// What all expressions of the script say of its variables, looked for once.
#[derive(Default)]
struct Seen {
    behind_constants: OnceCell<Vec<Local>>,
    shown: OnceCell<Vec<Local>>,
}

/// What is known of values.
struct Proof<'n, 'w> {
    namer: &'n Namer<'w>,
    /// Whether the script reaches for its environment.
    environment: &'n OnceCell<bool>,
    steps: Cell<u32>,
    /// What this variable holds before something is stored in it.
    held_before: Cell<Option<(Local, Types)>>,
}

impl<'n, 'w> Proof<'n, 'w> {
    fn of_all(namer: &'n Namer<'w>, environment: &'n OnceCell<bool>) -> Self {
        Self { namer, environment, steps: Cell::new(0), held_before: Cell::new(None) }
    }

    /// Whether a global is what the host put there: the script stores nothing
    /// in it and does not reach for its environment.
    fn trusted(&self, name: Text) -> bool {
        let Namer { census, source, on, .. } = self.namer;
        let environment = || census.globals.iter().any(|&(name, _)| matches!(source.bytes(name), b"getfenv" | b"setfenv"));
        !on.globals.any(name) && !self.environment.get_or_init(environment)
    }

    /// Whether a method can be the one Roblox has: the script has none of that
    /// name, and the object is no module and not what the methods of the script
    /// are called on, whose class may be from elsewhere.
    fn documented(&self, object: Id, method: Text) -> bool {
        !self.namer.on.fields.any(method)
            && self.namer.local(object).is_none_or(|local| {
                let binding = self.namer.binding(local);
                let loaded = || match self.namer.tree.expr(self.held(local)?) {
                    Expr::Call { callee, .. } => self.library(callee),
                    _ => None,
                };
                match binding.home {
                    Home::Parameter(0) => self.namer.on.receivers[binding.function as usize] == Receiver::None,
                    _ => loaded() != Some((b"", b"require")),
                }
            })
    }

    /// Writes the types of all a function gives, if every way out gives as many
    /// values and all are proven. Falling off the end gives none.
    fn results(&self, id: FnId, text: &mut String) -> Option<()> {
        let Namer { tree, census, .. } = *self.namer;
        let function = &census.functions[id.index()];
        // `table.sort(list, function(a, b) return a < b end)`: who reads it sees.
        let evident = matches!(function.place, Place::Argument(..)) && tree.functions[id.index()].body.len == 1;
        if function.falls || evident {
            return None;
        }
        let returns = census.returns(id);
        let count = |values: List| values.len as usize + self.further(values).len();
        let wanted = count(returns.first()?.1);
        if wanted == 0 || returns.iter().any(|&(_, values)| count(values) != wanted) {
            return None;
        }
        if wanted > 1 {
            text.push('(');
        }
        let mut every = 0;
        for slot in 0..wanted {
            let mut kinds = 0;
            for &(_, values) in returns {
                kinds |= match tree.list(values).get(slot) {
                    Some(&value) => self.known(value)?,
                    None => self.further(values)[slot - values.len as usize],
                };
            }
            if slot != 0 {
                text.push_str(", ");
            }
            write(kinds, text)?;
            every |= kinds;
        }
        if wanted > 1 {
            text.push(')');
        }
        // `nil` alone says no more than the body.
        (every != NIL).then_some(())
    }

    /// What the last value of a list gives behind its first result.
    fn further(&self, values: List) -> &'static [Types] {
        match self.namer.tree.list(values).last().map(|&last| self.namer.tree.expr(last)) {
            Some(Expr::Method { object, name, .. }) if self.documented(object, name) => host::further(self.namer.source.bytes(name)),
            _ => &[],
        }
    }

    /// The types a value can have, if all of them are known.
    fn known(&self, id: Id) -> Option<Types> {
        self.steps.set(0);
        let kinds = self.of(id, 0)?;
        Some(if kinds & FALSE != 0 { kinds & !FALSE | BOOLEAN } else { kinds })
    }

    fn of(&self, id: Id, depth: u32) -> Option<Types> {
        self.steps.set(self.steps.get() + 1);
        if depth == 64 || self.steps.get() > STEPS {
            return None;
        }
        let Namer { tree, source, .. } = *self.namer;
        let inner = |id| self.of(id, depth + 1);
        match tree.expr(id) {
            Expr::Nil => Some(NIL),
            Expr::True => Some(BOOLEAN),
            Expr::False => Some(FALSE),
            Expr::Number(_) => Some(NUMBER),
            Expr::String(_) => Some(STRING),
            Expr::Local(local) => self.variable(local, depth),
            Expr::One(value) => inner(value),
            Expr::Unary { op, value } => match op {
                Unary::Not => Some(BOOLEAN),
                Unary::Minus => inner(value).filter(|&kind| host::arithmetic(Binary::Mul, NUMBER, kind) == Some(kind)),
                Unary::Length if matches!(tree.expr(value), Expr::Table { .. }) || inner(value) == Some(STRING) => {
                    Some(NUMBER)
                }
                Unary::Length => None,
            },
            Expr::Binary { op, left, right } => match op {
                Binary::Equal
                | Binary::NotEqual
                | Binary::Less
                | Binary::LessEqual
                | Binary::Greater
                | Binary::GreaterEqual => Some(BOOLEAN),
                // With `nil` it would have raised.
                Binary::Concat => ((inner(left)? | inner(right)?) & !(STRING | NUMBER | NIL) == 0).then_some(STRING),
                _ => host::arithmetic(op, inner(left)? & !NIL, inner(right)? & !NIL),
            },
            // All but the last are given only if they are false, or only if not.
            Expr::And(list) => self.last_or(tree.list(list), depth, |kinds| {
                kinds & (NIL | FALSE) | if kinds & BOOLEAN != 0 { FALSE } else { 0 }
            }),
            Expr::Or(list) => self.last_or(tree.list(list), depth, |kinds| kinds & !(NIL | FALSE)),
            Expr::Select { arms, other } => tree
                .list(arms)
                .iter()
                .skip(1)
                .step_by(2)
                .try_fold(inner(other)?, |kinds, &value| Some(kinds | inner(value)?)),
            Expr::Field { base, name } => {
                let library = match tree.expr(base) {
                    Expr::Global(table) if self.trusted(table) => source.bytes(table),
                    _ => b"",
                };
                host::field(library, source.bytes(name), || inner(base).unwrap_or(0))
            }
            Expr::Call { callee, args, count, .. } => {
                let (library, name) = self.library(callee)?;
                let counts = || match tree.expr(tree.args[args as usize]) {
                    Expr::String(text) => source.bytes(text) == b"#",
                    _ => false,
                };
                host::library(library, name, count, count != 0 && counts())
            }
            Expr::Method { object, name, count, .. } => {
                let on = || inner(object).unwrap_or(0);
                if self.documented(object, name) {
                    return host::method(source.bytes(name), count, on);
                }
                // Of a string the script cannot have its own.
                (on() == STRING).then(|| host::library(b"string", source.bytes(name), count, false))?
            }
            _ => None,
        }
    }

    fn last_or(&self, list: &[Id], depth: u32, given: fn(Types) -> Types) -> Option<Types> {
        let (&last, first) = list.split_last()?;
        let kinds = self.of(last, depth + 1)?;
        first.iter().try_fold(kinds, |kinds, &value| Some(kinds | given(self.of(value, depth + 1)?)))
    }

    fn variable(&self, local: Local, depth: u32) -> Option<Types> {
        let binding = self.namer.binding(local);
        match binding.home {
            Home::Local { .. } => match self.held_before.get().filter(|held| held.0 == local) {
                Some((_, kind)) => Some(kind),
                None => self.of(self.held(local)?, depth + 1),
            },
            _ if binding.has(uses::LATER) => None,
            Home::Parameter(_) => {
                let (name, optional) = self.namer.annotation(local)?;
                Some(host::named(name)? | if optional { NIL } else { 0 })
            }
            Home::Counter(_) => Some(NUMBER),
            _ => None,
        }
    }

    /// The library and the name of the function a call calls, also where a
    /// variable only stands for it; `""` is no library.
    fn library(&self, callee: Id) -> Option<(&[u8], &[u8])> {
        let Namer { tree, source, .. } = *self.namer;
        let mut callee = tree.expr(callee);
        if let Expr::Local(local) = callee {
            callee = tree.expr(self.held(local)?);
        }
        match callee {
            Expr::Global(name) if self.trusted(name) => Some((b"", source.bytes(name))),
            Expr::Field { base, name } => match tree.expr(base) {
                Expr::Global(library) if self.trusted(library) => Some((source.bytes(library), source.bytes(name))),
                _ => None,
            },
            _ => None,
        }
    }

    /// The one type that all uses of a parameter take, and whether it may be
    /// `nil`. Anything else would raise there, but for what a script gives a
    /// metatable. Of a parameter the bytecode knows to be some object only its
    /// class can still be told; of one it has another word for, or `any`,
    /// nothing: the author wrote something wider.
    fn by_use(&self, local: Local, seen: &Seen) -> Option<(&'static str, bool)> {
        let tag = self.namer.tag(local);
        let mut kinds = match tag.map(|tag| tag & !LBC_TYPE_OPTIONAL_BIT) {
            None => !NIL,
            // A `Sound` or a `Tween` is one of those that have no word here.
            Some(USERDATA) => CLASSES | host::TABLE,
            Some(_) => return None,
        };
        let (mut empty, mut tested) = (false, false);
        // What else is stored in it. From then on its uses say nothing of what
        // the function was given.
        let mut stored = 0;
        // Before that, somebody was asked what it is.
        let mut checked = false;
        for used in self.namer.census.uses(local) {
            kinds &= match used.kind {
                Kind::Set => {
                    match self.namer.bare(used.node) {
                        // `x = x or 5`
                        Expr::Or(list) if self.namer.local(self.namer.tree.list(list)[0]) == Some(local) => {}
                        _ => stored |= self.known(used.node)?,
                    }
                    continue;
                }
                _ if stored != 0 => continue,
                Kind::Tested => {
                    tested = true;
                    continue;
                }
                Kind::Defaulted => {
                    empty = true;
                    match self.known(used.node) {
                        // `tostring(x or "")` takes anything.
                        Some(STRING) if seen.shown.get_or_init(|| self.shown()).binary_search(&local).is_ok() => continue,
                        Some(kinds) if kinds & (NIL | BOOLEAN | CLASSES) == 0 && kinds.count_ones() == 1 => kinds,
                        _ => continue,
                    }
                }
                Kind::Field | Kind::FieldSet => !host::PLAIN,
                Kind::Receiver if self.namer.on.fields.any(used.name) => return None,
                Kind::Receiver => host::receiver(self.namer.source.bytes(used.name))?,
                Kind::Length => STRING | host::TABLE,
                Kind::Limit => NUMBER,
                Kind::Argument => match self.argument(used) {
                    Some(0) => return None,
                    Some(kinds) => kinds,
                    None => {
                        checked |= kinds == !NIL && self.hands_over(used.node);
                        continue;
                    }
                },
                Kind::Operand => match self.operand(used) {
                    Some(NIL) => {
                        empty = true;
                        continue;
                    }
                    Some(kinds) => kinds,
                    None => continue,
                },
                Kind::Update => match (self.known(used.node) == Some(NUMBER), used.slot) {
                    // It may be something else afterwards.
                    (_, CONCAT) | (false, MUL | DIV | IDIV) => return None,
                    (true, MUL | DIV | IDIV) => host::SCALED,
                    (true, _) => NUMBER,
                    (false, _) => continue,
                },
                _ => continue,
            };
        }
        if checked || stored & !kinds != 0 {
            return None;
        }
        if kinds.count_ones() != 1 || kinds & (host::TABLE | INSTANCE) != 0 {
            return None;
        }
        let fields = uses::any(&[Kind::Field, Kind::FieldSet]);
        let has = |used: &Use| fields >> used.kind as u32 & 1 == 0 || host::has(kinds, self.namer.source.bytes(used.name));
        if self.namer.binding(local).has(fields) && !self.namer.census.uses(local).iter().all(has) {
            return None;
        }
        let optional = tag.map_or(empty || tested && kinds != BOOLEAN, |tag| tag & LBC_TYPE_OPTIONAL_BIT != 0);
        // Of `number?` the compiler concludes nothing.
        if !optional && kinds & host::SCALED != 0 {
            let behind = seen.behind_constants.get_or_init(|| self.behind_constants());
            if behind.binary_search(&local).is_ok() {
                return None;
            }
        }
        TYPES.get(kinds.trailing_zeros() as usize).map(|&name| (name, optional))
    }

    /// The types an argument can have; none if the call asks for its type.
    fn argument(&self, used: &Use) -> Option<Types> {
        match self.namer.bare(used.node) {
            Expr::Call { callee, count, .. } => match self.library(callee)? {
                (b"", b"type" | b"typeof") => Some(0),
                (library, name) => host::library_argument(library, name, used.slot, count),
            },
            Expr::Method { object, name, count, .. } if self.documented(object, name) => {
                host::method_argument(self.namer.source.bytes(name), used.slot, count)
            }
            _ => None,
        }
    }

    /// Whether a call gives one value, and nothing else, to somebody who may
    /// judge it.
    fn hands_over(&self, call: Id) -> bool {
        self.namer.arguments(call).len() == 1
            && match self.namer.bare(call) {
                Expr::Call { callee, .. } => {
                    !matches!(self.library(callee), Some((b"", b"print" | b"warn" | b"error" | b"assert" | b"tostring" | b"tonumber")))
                }
                _ => true,
            }
    }

    /// The types an operand can have; `NIL` if it is compared with that.
    fn operand(&self, used: &Use) -> Option<Types> {
        let Expr::Binary { op, left, right } = self.namer.tree.expr(used.node) else { return Some(host::SCALED) };
        let other = if used.slot == 0 { right } else { left };
        match op {
            Binary::Concat => Some(STRING | NUMBER),
            Binary::Mul | Binary::Div | Binary::IDiv => Some(host::SCALED),
            Binary::Equal | Binary::NotEqual => match self.namer.bare(other) {
                Expr::Nil => Some(NIL),
                Expr::String(_) => Some(STRING),
                // `x == "all" or x == 1 or x == true`: it is not of one type.
                _ => self.known(other).filter(|kinds| kinds & !(BOOLEAN | NUMBER) == 0).map(|kinds| kinds | !host::PLAIN),
            },
            _ => (self.known(other)? == NUMBER).then_some(NUMBER),
        }
    }

    /// The variables that are text for a reader, or a default is: a number does
    /// as well in `"Level " .. (x or "?")`, and anything in `tostring(x or "")`.
    fn shown(&self) -> Vec<Local> {
        let tree = self.namer.tree;
        let mut locals = Vec::new();
        for &expr in &tree.exprs {
            let shown = match expr {
                Expr::Binary { op: Binary::Concat, left, right } => [left, right],
                Expr::Call { callee, args, count: 1, .. } if self.library(callee) == Some((b"", b"tostring")) => [tree.args[args as usize]; 2],
                _ => continue,
            };
            locals.extend(shown.into_iter().filter_map(|value| match tree.expr(value) {
                Expr::Or(list) => self.namer.local(tree.list(list)[0]),
                _ => None,
            }));
        }
        locals.sort_unstable();
        locals
    }

    /// The variables that stand to the right of a constant in `2 * x` or
    /// `2 + x`, or that something there is made of. If the type of one says
    /// that it is a number, Luau turns the operands round at `-O2`, and an
    /// object with a `__mul` of its own would see that.
    fn behind_constants(&self) -> Vec<Local> {
        let tree = self.namer.tree;
        let constant = |id| match tree.expr(id) {
            Expr::Number(_) => true,
            Expr::Local(local) => self.held(local).is_some_and(|value| matches!(tree.expr(value), Expr::Number(_))),
            _ => false,
        };
        let mut locals = Vec::new();
        let mut within = vec![false; tree.exprs.len()];
        // Operands stand before what is made of them.
        for at in (0..tree.exprs.len()).rev() {
            let expr = tree.exprs[at];
            if let Expr::Binary { op: Binary::Add | Binary::Mul, left, right } = expr {
                within[right.index()] |= constant(left);
            }
            if within[at] {
                match expr {
                    Expr::Local(local) => {
                        locals.push(local);
                        self.held(local).into_iter().for_each(|value| within[value.index()] = true);
                    }
                    Expr::Unary { .. } | Expr::Binary { .. } | Expr::Select { .. } | Expr::Field { .. } | Expr::One(_) => {
                        tree.operands(Id(at as u32), &mut |operand| within[operand.index()] = true);
                    }
                    _ => {}
                }
            }
        }
        locals.sort_unstable();
        locals
    }

    /// The variables that begin as a number or a vector and may hold something else
    /// later, where a number stands in front of one: `local x = 1 x = f() y = 2 * x`.
    /// Luau goes by how it begins, and turns that round at `-O2`. As the bytecode has it
    /// the other way, the source did not say so, and what `x` holds then may see the
    /// difference, as does who reads the error.
    fn misjudged(&self) -> Vec<Local> {
        let Namer { tree, census, .. } = *self.namer;
        let mut locals = Vec::new();
        for &id in &census.first {
            let Expr::Binary { op, right, .. } = tree.expr(id) else { continue };
            let mut found = Vec::new();
            // Nobody adds a number to a vector.
            if self.guessed(right, &mut found, 0).is_some_and(|kind| kind == NUMBER || op == Binary::Mul) {
                locals.extend(found);
            }
        }
        locals.sort_unstable();
        locals.dedup();
        locals
    }

    /// What Luau takes a value for, if that is a number or a vector: a variable is
    /// what it is declared with (`Compiler/src/Types.cpp`). `found`: those it is wrong
    /// about, as far as anybody knows.
    fn guessed(&self, id: Id, found: &mut Vec<Local>, depth: u32) -> Option<Types> {
        let Namer { tree, census, .. } = *self.namer;
        if depth == 64 {
            return None;
        }
        let mut guessed = |id: Id| self.guessed(id, found, depth + 1);
        match tree.expr(id) {
            Expr::Number(_) | Expr::Unary { op: Unary::Length, .. } => Some(NUMBER),
            Expr::Vector(_) => Some(host::VECTOR),
            Expr::One(value) | Expr::Unary { op: Unary::Minus, value } => guessed(value),
            Expr::Binary { op, left, right } => {
                use Binary::*;
                matches!(op, Add | Sub | Mul | Div | IDiv | Mod | Pow).then_some(())?;
                let (left, right) = (guessed(left)?, guessed(right)?);
                Some(if left == right { left } else { host::VECTOR })
            }
            Expr::Select { arms, other } => {
                let kind = guessed(other)?;
                tree.list(arms).iter().skip(1).step_by(2).all(|&value| guessed(value) == Some(kind)).then_some(kind)
            }
            Expr::Call { callee, .. } => self.library(callee).and_then(|(library, name)| guess(library, name)),
            Expr::Local(local) => match (self.namer.binding(local).home, census.uses(local).first()) {
                // The type that is written tells.
                _ if tree.locals[local.index()].annotation != 0 => None,
                (Home::Counter(_), _) => Some(NUMBER),
                (Home::Parameter(_), _) => match self.namer.annotation(local)? {
                    ("number", false) => Some(NUMBER),
                    ("vector" | "Vector3", false) => Some(host::VECTOR),
                    _ => None,
                },
                (Home::Local { .. }, Some(&Use { kind: Kind::Set, node, flags, .. }))
                    if node != NONE && flags & (uses::DECLARED | uses::RESULT) == uses::DECLARED =>
                {
                    let kind = guessed(node)?;
                    // Without a later store it is wrong only about what this is made of,
                    // or about what a function gives.
                    let open = self.namer.binding(local).has(uses::LATER) || matches!(tree.expr(node), Expr::Call { .. });
                    if open && !self.always_holds(local, kind) {
                        found.push(local);
                    }
                    Some(kind)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether all that is ever stored in a variable is of one kind, if what it held
    /// before was.
    fn always_holds(&self, local: Local, kind: Types) -> bool {
        self.held_before.set(Some((local, kind)));
        // Both libraries make the same.
        let is = |value: Id| self.known(value).is_some_and(|known| known & !(kind | if kind == NUMBER { 0 } else { host::VECTOR3 }) == 0);
        let always = self.namer.census.uses(local).iter().all(|used| match used.kind {
            Kind::Set => used.node != NONE && used.flags & uses::RESULT == 0 && is(used.node),
            // A vector may be scaled, and a number has only numbers put to it.
            Kind::Update => used.slot != CONCAT && (is(used.node) || kind != NUMBER && self.known(used.node) == Some(NUMBER)),
            _ => true,
        });
        self.held_before.set(None);
        always
    }

    /// The value of a variable nothing is stored in after its declaration.
    fn held(&self, local: Local) -> Option<Id> {
        let binding = self.namer.binding(local);
        (binding.only != NONE && binding.home.is_local() && !binding.has(uses::LATER)).then_some(binding.only)
    }
}

/// What Luau takes the result of a library function for, whatever it is.
fn guess(library: &[u8], name: &[u8]) -> Option<Types> {
    match (library, name) {
        // Not `random` or `noise`.
        (
            b"math",
            b"abs" | b"acos" | b"asin" | b"atan" | b"atan2" | b"ceil" | b"clamp" | b"cos" | b"cosh" | b"deg" | b"exp" | b"floor"
            | b"fmod" | b"frexp" | b"ldexp" | b"lerp" | b"log" | b"log10" | b"max" | b"min" | b"modf" | b"pow" | b"rad" | b"round"
            | b"sign" | b"sin" | b"sinh" | b"sqrt" | b"tan" | b"tanh",
        )
        | (b"bit32", _)
        | (b"string", b"byte" | b"len")
        | (b"vector", b"magnitude" | b"dot")
        | (b"", b"rawlen" | b"tonumber") => Some(NUMBER),
        // `readi8` and `readf64`, not `readbits`.
        (b"buffer", [b'r', b'e', b'a', b'd', b'i' | b'u' | b'f', b'0'..=b'9', ..]) => Some(NUMBER),
        (b"vector", b"create" | b"normalize" | b"cross" | b"floor" | b"ceil" | b"abs" | b"sign" | b"clamp" | b"min" | b"max" | b"lerp")
        | (b"Vector3", b"new") => Some(host::VECTOR),
        _ => None,
    }
}

impl<'w> Namer<'w> {
    /// The types a value can have, if all are known. For a name: that a script
    /// may reach for its environment does not count.
    pub(super) fn proven(&self, value: Id) -> Option<Types> {
        Proof::of_all(self, &false.into()).known(value)
    }

    /// The recorded type of a parameter.
    pub(super) fn tag(&self, local: Local) -> Option<u8> {
        let binding = &self.census.bindings[local.index()];
        let Home::Parameter(index) = binding.home else { return None };
        self.types(&self.tree.functions[binding.function as usize]).map(|types| types[usize::from(index)])
    }

    /// The recorded types of all parameters of a function.
    fn types(&self, function: &tree::Function) -> Option<&'w [u8]> {
        let types = &self.chunk.functions.get(function.proto as usize)?.type_info.as_ref()?.parameter_types;
        (types.len() == function.parameters.len as usize).then_some(types)
    }

    /// The type that is written behind a parameter.
    pub(super) fn annotation(&self, local: Local) -> Option<(&'w str, bool)> {
        recorded(self.tag(local)?, self.chunk, self.game)
    }

    /// Whether the bytecode says what a variable is.
    pub(super) fn is_typed(&mut self, local: Local) -> bool {
        self.type_word(local).is_some() || self.annotation(local).is_some()
    }

    /// Whether the bytecode records a parameter as one of a type.
    pub(super) fn is_of(&self, local: Local, tag: u8) -> bool {
        self.tag(local).is_some_and(|known| known & !LBC_TYPE_OPTIONAL_BIT == tag)
    }

    /// What its recorded type calls a variable nothing else names.
    pub(super) fn type_word(&mut self, local: Local) -> Option<Word> {
        if let Some(hint) = self.tree.locals[local.index()].hint.checked_sub(1) {
            return Some(self.text(Text(hint)));
        }
        let name = type_hint(self.tag(local)?, &self.chunk.userdata_type_names)?;
        Some(self.pool.word(&name))
    }
}

/// What a recorded type calls a variable nothing else names.
pub(in crate::engine) fn type_hint(tag: u8, names: &[(u8, &[u8])]) -> Option<Cow<'static, str>> {
    Some(match tag & !LBC_TYPE_OPTIONAL_BIT {
        LBC_TYPE_BOOLEAN => "flag".into(),
        LBC_TYPE_VECTOR => "vector3".into(),
        LBC_TYPE_BUFFER => "buf".into(),
        LBC_TYPE_THREAD => "thread".into(),
        LBC_TYPE_FUNCTION => "callback".into(),
        tag @ LBC_TYPE_TAGGED_USERDATA_BASE..LBC_TYPE_TAGGED_USERDATA_END => {
            let (_, name) = names.iter().find(|(at, _)| *at == tag - LBC_TYPE_TAGGED_USERDATA_BASE)?;
            match std::str::from_utf8(name).ok()? {
                "Color3" => "color".into(),
                "UDim2" | "UDim" => "udim".into(),
                "NumberRange" => "range".into(),
                name => super::words::camel(name)?.into(),
            }
        }
        _ => return None,
    })
}
