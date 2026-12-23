//! The types that are written: of a parameter what the bytecode records and
//! the source therefore said, of a function what every `return` proves. Names
//! and recorded hints prove nothing, and an unknown value leaves the function
//! without a type: a wrong one misleads and fails strict checks.

use std::borrow::Cow;

use super::{
    Namer,
    pool::Word,
    uses::{Home, Place},
    vocabulary as w,
};
use crate::{
    deserializer::{chunk::Chunk, function::*},
    engine::tree::{self, Binary, Expr, FnId, Id, Local, Text, Tree, Unary},
};

const NIL: u32 = 1;
const BOOLEAN: u32 = 2;
const NUMBER: u32 = 4;
const STRING: u32 = 8;
/// By bit, in the order they are written.
const TYPES: [&str; 20] = [
    "nil",
    "boolean",
    "number",
    "string",
    "vector",
    "Vector3",
    "Vector2",
    "Color3",
    "UDim2",
    "UDim",
    "CFrame",
    "ColorSequence",
    "ColorSequenceKeypoint",
    "NumberSequence",
    "NumberSequenceKeypoint",
    "NumberRange",
    "TweenInfo",
    "BrickColor",
    "Rect",
    "Ray",
];

#[derive(Default)]
pub(super) struct Annotations {
    pub parameters: Vec<(Local, Word)>,
    pub results: Vec<(FnId, Word)>,
}

pub(super) fn annotations(namer: &mut Namer<'_>) -> Annotations {
    let mut annotations = Annotations::default();
    let mut globals = None;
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
        let id = FnId(index as u32);
        if index != 0 && returns_evenly(namer, id) {
            let globals = globals.get_or_insert_with(|| Globals::of(namer));
            if let Some(name) = result(namer, id, globals) {
                annotations.results.push((id, namer.pool.word(&name)));
            }
        }
    }
    annotations
}

/// A global is what the host put there if the script stores nothing in it and
/// does not reach for its environment.
struct Globals {
    environment: bool,
    defined: Vec<Text>,
}

impl Globals {
    fn of(namer: &Namer<'_>) -> Self {
        let mut read = namer.census.globals.iter().map(|&(name, _)| namer.source.bytes(name));
        let mut defined: Vec<_> = namer.census.defined.iter().map(|&(name, _)| name).collect();
        defined.sort_unstable();
        Self { environment: read.any(|name| matches!(name, b"getfenv" | b"setfenv")), defined }
    }

    fn trusted(&self, name: Text) -> bool {
        !self.environment && self.defined.binary_search(&name).is_err()
    }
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

/// Whether every way out of a function gives as many values, at least one.
/// Falling off the end gives none.
fn returns_evenly(namer: &Namer<'_>, id: FnId) -> bool {
    let function = &namer.census.functions[id.index()];
    // `table.sort(list, function(a, b) return a < b end)`: who reads it sees.
    let evident =
        matches!(function.place, Place::Argument(..)) && namer.tree.functions[id.index()].body.len == 1;
    !function.falls && !evident && {
        let returns = namer.census.returns(id);
        returns.first().is_some_and(|(_, first)| {
            first.len != 0 && returns.iter().all(|(_, values)| values.len == first.len)
        })
    }
}

fn result(namer: &Namer<'_>, id: FnId, globals: &Globals) -> Option<String> {
    let returns = namer.census.returns(id);
    let count = returns[0].1.len as usize;
    let mut types = vec![0; count];
    for (_, values) in returns {
        for (known, &value) in types.iter_mut().zip(namer.tree.list(*values)) {
            *known |= proven(namer.tree, namer.source.strings, value, &|name| globals.trusted(name), 0)?;
        }
    }
    let written: Vec<String> = types
        .into_iter()
        .map(|bits| {
            let some = TYPES.iter().enumerate().skip(1).filter(|(bit, _)| bits >> bit & 1 != 0).map(|(_, name)| *name);
            let names: Vec<_> = some.collect();
            match (bits & NIL != 0, &names[..]) {
                (true, []) => "nil".to_owned(),
                (true, [name]) => format!("{name}?"),
                (true, _) => names.join(" | ") + " | nil",
                _ => names.join(" | "),
            }
        })
        .collect();
    Some(if count == 1 { written[0].clone() } else { format!("({})", written.join(", ")) })
}

/// The types a value can have, as bits, if all of them are known. `trusted`
/// says of a global whether it is the library it is named after.
pub(in crate::engine) fn proven(
    tree: &Tree,
    strings: &[&[u8]],
    id: Id,
    trusted: &dyn Fn(Text) -> bool,
    depth: u32,
) -> Option<u32> {
    if depth == 64 {
        return None;
    }
    let inner = |id| proven(tree, strings, id, trusted, depth + 1);
    let name = |text| tree.text(strings, text);
    match tree.expr(id) {
        Expr::Nil => Some(NIL),
        Expr::True | Expr::False => Some(BOOLEAN),
        Expr::Number(_) => Some(NUMBER),
        Expr::String(_) => Some(STRING),
        Expr::One(value) => inner(value),
        Expr::Unary { op, value } => match op {
            Unary::Not => Some(BOOLEAN),
            Unary::Minus => inner(value).filter(|&kind| kind == NUMBER),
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
            Binary::Concat => ((inner(left)? | inner(right)?) & !(STRING | NUMBER) == 0).then_some(STRING),
            _ => (inner(left)? == NUMBER && inner(right)? == NUMBER).then_some(NUMBER),
        },
        Expr::And(list) | Expr::Or(list) => {
            tree.list(list).iter().try_fold(0, |kinds, &value| Some(kinds | inner(value)?))
        }
        Expr::Select { arms, other } => tree
            .list(arms)
            .iter()
            .skip(1)
            .step_by(2)
            .try_fold(inner(other)?, |kinds, &value| Some(kinds | inner(value)?)),
        Expr::Call { callee, args, count, .. } => {
            let first = (count != 0).then(|| tree.expr(tree.args[args as usize]));
            match tree.expr(callee) {
                Expr::Global(function) if trusted(function) => library(
                    b"",
                    name(function),
                    first == first.filter(|first| matches!(first, Expr::String(text) if name(*text) == b"#"))
                        && first.is_some(),
                ),
                Expr::Field { base, name: function } => match tree.expr(base) {
                    Expr::Global(table) if trusted(table) => library(name(table), name(function), false),
                    _ => None,
                },
                _ => None,
            }
        }
        Expr::Method { object, name: method, .. } if inner(object) == Some(STRING) => {
            library(b"string", name(method), false)
        }
        _ => None,
    }
}

/// What a function of a library gives: one value of one type, or it raises.
fn library(table: &[u8], name: &[u8], counts: bool) -> Option<u32> {
    let of = |name: &str| TYPES.iter().position(|kind| *kind == name).map(|bit| 1 << bit);
    match (table, name) {
        (
            b"math",
            b"abs" | b"acos" | b"asin" | b"atan" | b"atan2" | b"ceil" | b"cos" | b"cosh" | b"deg" | b"exp" | b"floor"
            | b"fmod" | b"log" | b"log10" | b"max" | b"min" | b"pow" | b"rad" | b"random" | b"sin" | b"sinh" | b"sqrt"
            | b"tan" | b"tanh" | b"clamp" | b"sign" | b"round" | b"noise" | b"lerp" | b"map",
        )
        | (b"string", b"len")
        | (b"os", b"clock")
        | (b"", b"tick") => Some(NUMBER),
        (b"", b"select") if counts => Some(NUMBER),
        (b"string", b"format" | b"sub" | b"rep" | b"lower" | b"upper" | b"reverse" | b"char")
        | (b"", b"tostring" | b"type" | b"typeof") => Some(STRING),
        (b"vector", b"create") => of("vector"),
        (
            b"Vector3"
            | b"Vector2"
            | b"UDim"
            | b"ColorSequence"
            | b"ColorSequenceKeypoint"
            | b"NumberSequence"
            | b"NumberSequenceKeypoint"
            | b"NumberRange"
            | b"TweenInfo"
            | b"Rect"
            | b"Ray",
            b"new",
        )
        | (b"Color3", b"new" | b"fromRGB" | b"fromHSV" | b"fromHex")
        | (b"UDim2", b"new" | b"fromScale" | b"fromOffset")
        | (
            b"CFrame",
            b"new"
            | b"lookAt"
            | b"Angles"
            | b"fromEulerAnglesXYZ"
            | b"fromEulerAnglesYXZ"
            | b"fromOrientation"
            | b"fromAxisAngle"
            | b"fromMatrix",
        )
        | (
            b"BrickColor",
            b"new" | b"random" | b"White" | b"Black" | b"Red" | b"Green" | b"Blue" | b"Gray" | b"DarkGray" | b"Yellow",
        ) => of(std::str::from_utf8(table).ok()?),
        _ => None,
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
