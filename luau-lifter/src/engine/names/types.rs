//! The types that are written: of a parameter what the bytecode records and
//! the source therefore said, of a function what every `return` proves. Names
//! and recorded hints prove nothing, and an unknown value leaves the function
//! without a type: a wrong one misleads and fails strict checks.
//!
//! What says nothing is not written: `nil` as the only result, and that
//! something is an instance.

use std::{
    borrow::Cow,
    cell::{Cell, OnceCell},
};

use super::{
    Namer,
    host::{self, BOOLEAN, CLASSES, FALSE, INSTANCE, NIL, NUMBER, STRING, TYPES, Types},
    methods::Receiver,
    pool::Word,
    uses::{self, Home, Place},
};
use crate::{
    deserializer::{chunk::Chunk, function::*},
    engine::tree::{self, Binary, Expr, FnId, Id, List, Local, NONE, Text, Unary},
};

#[derive(Default)]
pub(super) struct Annotations {
    pub parameters: Vec<(Local, Word)>,
    pub results: Vec<(FnId, Word)>,
}

pub(super) fn annotations(namer: &mut Namer<'_>) -> Annotations {
    let mut annotations = Annotations::default();
    let environment = OnceCell::new();
    let mut text = String::new();
    for (index, function) in namer.tree.functions.iter().enumerate() {
        if namer.types(function).is_some() {
            for &local in &namer.tree.bindings[function.parameters.range()] {
                if let Some((name, optional)) = namer.annotation(local) {
                    let name = if optional { namer.pool.word(&format!("{name}?")) } else { namer.pool.word(name) };
                    annotations.parameters.push((local, name));
                }
            }
        }
        // The script itself has no place for a type.
        text.clear();
        let id = FnId(index as u32);
        if index != 0 && (Proof { namer, environment: &environment, steps: Cell::new(0) }).results(id, &mut text).is_some() {
            annotations.results.push((id, namer.pool.word(&text)));
        }
    }
    annotations
}

/// Only types the bytecode keeps whole: of a table or a function it knows no
/// more than that.
fn parameter<'t>(tag: u8, chunk: &'t Chunk<'_>) -> Option<(&'t str, bool)> {
    let name = match tag & !LBC_TYPE_OPTIONAL_BIT {
        LBC_TYPE_NIL => return Some(("nil", false)),
        LBC_TYPE_BOOLEAN => "boolean",
        LBC_TYPE_NUMBER => "number",
        LBC_TYPE_STRING => "string",
        LBC_TYPE_VECTOR => "Vector3",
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

/// How many values are looked at before a question is given up: a variable that
/// is made of others can be asked for again and again.
const STEPS: u32 = 512;

/// What is known of values.
struct Proof<'n, 'w> {
    namer: &'n Namer<'w>,
    /// Whether the script reaches for its environment.
    environment: &'n OnceCell<bool>,
    steps: Cell<u32>,
}

impl Proof<'_, '_> {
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
            Home::Local { .. } => self.of(self.held(local)?, depth + 1),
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

    /// The value of a variable nothing is stored in after its declaration.
    fn held(&self, local: Local) -> Option<Id> {
        let binding = self.namer.binding(local);
        (binding.only != NONE && binding.home.is_local() && !binding.has(uses::LATER)).then_some(binding.only)
    }
}

impl<'w> Namer<'w> {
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
        parameter(self.tag(local)?, self.chunk)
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
