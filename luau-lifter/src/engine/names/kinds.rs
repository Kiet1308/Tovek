//! Which names a variable cannot have. A word like `text` or `count` says of
//! what kind a value is; where the bytecode or the value itself says another
//! kind, the name misleads more than none. Only words the rules put there are
//! asked for: what the script itself calls a thing is what its author calls it,
//! whatever it holds.

use super::{
    Namer,
    host::{self, CLASSES, NIL},
    pool::Word,
    uses::{Home, Kind, THROUGH},
    vocabulary::{self as w, KNOWN},
};
use crate::{
    deserializer::function::*,
    engine::tree::{Expr, Id, Local, NONE},
};

/// Kinds of values as bits.
pub(super) type Kinds = u8;
// The first three as [`host`] has them, which is for all types.
const BOOLEAN: Kinds = host::BOOLEAN as Kinds;
pub(super) const NUMBER: Kinds = host::NUMBER as Kinds;
pub(super) const STRING: Kinds = host::STRING as Kinds;
pub(super) const TABLE: Kinds = 16;
const FUNCTION: Kinds = 32;
pub(super) const INSTANCE: Kinds = 64;
/// A `Vector3`, a `CFrame` and so on.
const OTHER: Kinds = 128;

/// The kinds a name can mean, none for one that does not say. The `map` of a
/// game is a place as often as a table.
const fn meant(name: Word) -> Kinds {
    match name {
        w::name | w::text | w::string | w::str | w::message | w::title | w::description | w::caption | w::suffix
        | w::prefix | w::childName | w::className | w::attributeName | w::propertyName | w::ancestorName | w::serviceName
        | w::actionName | w::keyframeName | w::typeName | w::formatString => STRING,
        w::count | w::amount | w::number | w::duration | w::distance | w::maxDistance | w::angle | w::radius | w::price
        | w::index | w::repeatCount | w::bitCount | w::clickCount => NUMBER,
        w::flag | w::enabled | w::visible => BOOLEAN,
        w::list | w::items | w::options | w::config | w::dict | w::entries | w::array => TABLE,
        w::callback | w::r#fn | w::handler => FUNCTION,
        w::part | w::otherPart | w::seatPart | w::model | w::character | w::humanoid | w::button | w::tool
        | w::instance => INSTANCE,
        w::ray => OTHER,
        _ => 0,
    }
}

static MEANT: [Kinds; KNOWN.len()] = {
    let (mut kinds, mut at) = ([0; KNOWN.len()], 0);
    while at < kinds.len() {
        kinds[at] = meant(Word(at as u32));
        at += 1;
    }
    kinds
};

/// Whether something of one of these kinds can have a name.
pub(super) fn can_be(name: Word, kinds: Kinds) -> bool {
    let meant = name.known().map_or(0, |at| MEANT[at]);
    meant == 0 || meant & kinds != 0
}

impl Namer<'_> {
    /// Whether nothing says that a variable is of another kind than its name.
    #[inline]
    pub(super) fn fits(&mut self, local: Local, name: Word) -> bool {
        // Most names say no kind, and nothing is asked of their variables.
        can_be(name, 0) || self.is_of_a_kind(local, name)
    }

    fn is_of_a_kind(&mut self, local: Local, name: Word) -> bool {
        let kinds = self.certain(local);
        kinds == 0 || can_be(name, kinds) || self.is_stored_as(local, name)
    }

    /// The kinds a variable can be of, none if nothing says.
    fn certain(&mut self, local: Local) -> Kinds {
        let binding = self.binding(local);
        match binding.home {
            Home::Parameter(_) => self.tag(local).map_or(0, recorded),
            Home::Local { .. } if binding.only != NONE => self.known_of(binding.only),
            _ => 0,
        }
    }

    fn known_of(&mut self, value: Id) -> Kinds {
        match self.tree.expr(value) {
            Expr::Field { .. } | Expr::Index { .. } | Expr::Local(_) | Expr::Table { .. } => return 0,
            Expr::Call { .. } => match self.callee(value) {
                Some((w::NOTHING, w::tonumber)) => return NUMBER,
                None | Some((w::UNKNOWN | w::Instance, _)) => return 0,
                _ => {}
            },
            _ => {}
        }
        // That it may be `nil` is no kind. And an object of Roblox often has the
        // name of what it stands for: `local count = stats:FindFirstChild("Count")`.
        let types = self.proven(value).unwrap_or(0) & !NIL;
        if types & CLASSES != 0 {
            return 0;
        }
        types as Kinds & (BOOLEAN | NUMBER | STRING) | if types >> 4 != 0 { OTHER } else { 0 }
    }

    /// `x.index = index`. A `Text` and a `Name` take a number too.
    fn is_stored_as(&mut self, local: Local, name: Word) -> bool {
        self.census.uses(local).iter().filter(|used| used.kind == Kind::Stored && !used.has(THROUGH)).any(|used| {
            let key = self.text(used.name);
            !matches!(key, w::Text | w::Name) && self.pool.of_key(key).map_or_else(|vague| vague, Some) == Some(name)
        })
    }
}

/// What the recorded type of a parameter lets it be. Userdata (7) says nothing:
/// Luau writes it for every type it does not know, also for `table` and `Number`.
fn recorded(tag: u8) -> Kinds {
    match tag & !LBC_TYPE_OPTIONAL_BIT {
        LBC_TYPE_BOOLEAN => BOOLEAN,
        LBC_TYPE_NUMBER => NUMBER,
        LBC_TYPE_STRING => STRING,
        // An object that can be called, or stands for a thing in the world.
        LBC_TYPE_TABLE => TABLE | FUNCTION | INSTANCE,
        LBC_TYPE_FUNCTION => FUNCTION,
        LBC_TYPE_VECTOR | LBC_TYPE_BUFFER | LBC_TYPE_THREAD
        | LBC_TYPE_TAGGED_USERDATA_BASE..LBC_TYPE_TAGGED_USERDATA_END => OTHER,
        _ => 0,
    }
}
