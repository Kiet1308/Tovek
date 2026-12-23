//! Which functions take the thing they belong to as their first parameter.
//! `function T.m(self, y)` and `function T:m(y)` compile to the same bytes and
//! calls are separate nodes, so a wrong answer here is only a matter of style.
//! The evidence is what the whole script does: how it calls a function of that
//! name, and whether the function treats its first parameter as the others of
//! the table treat theirs.

use super::{
    Namer, api,
    own::{Is, Values},
    uses::{Home, Kind, Place, Use},
    words,
};
use crate::deserializer::function::LBC_TYPE_ANY;
use crate::engine::tree::{Expr, FnId, Id, Key, Local, NONE, Text};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Receiver {
    #[default]
    None,
    /// Called `self`, but not written with a colon.
    Named,
    Method,
}

struct Definition {
    owner: u64,
    name: Text,
    function: FnId,
    /// Written in a table constructor.
    entry: bool,
}

/// The tables of the script that have functions.
#[derive(Default)]
pub(super) struct Tables {
    /// The paths to those that are classes, in order.
    classes: Vec<u64>,
    /// The same of those Luau calls a class, and which it is.
    real: Vec<(u64, u32)>,
    /// By the path to each function that is stored at one place alone.
    members: Vec<(u64, FnId)>,
    /// The table whose functions an object has: that of a `self`, the class of
    /// what `setmetatable` gave one.
    objects: Vec<(Local, u64)>,
}

const COLON: u8 = 1;
const DOT: u8 = 2;

/// Beside [`crate::engine::tree::Tree::functions`].
pub(super) fn receivers(namer: &Namer<'_>) -> (Vec<Receiver>, Tables) {
    let mut receivers = vec![Receiver::None; namer.tree.functions.len()];
    let mut definitions = definitions(namer);
    let real = real_classes(namer);
    let script = Script::of(namer, !definitions.is_empty(), &real);
    let mut members: Vec<_> = definitions
        .iter()
        .map(|definition| (joined(definition.owner, definition.name.0), definition.function))
        .collect();
    members.sort_unstable();
    let members = members.chunk_by(|a, b| a.0 == b.0).filter(|same| same.len() == 1).map(|same| same[0]).collect();
    let mut objects: Vec<_> =
        script.objects.iter().filter_map(|&(object, class)| Some((object, class?))).collect();
    let mut methods = Vec::new();
    definitions.retain(|definition| namer.receiver(definition.function).is_some());
    definitions.sort_by_key(|definition| definition.owner);
    for group in definitions.chunk_by(|a, b| a.owner == b.owner) {
        let class = real.iter().find(|class| class.0 == group[0].owner);
        let judged = match class {
            Some(&(_, class)) => script.judge_class(namer, group, class),
            None => script.judge(namer, group),
        };
        for (definition, takes) in group.iter().zip(judged) {
            receivers[definition.function.index()] = if !takes && (class.is_some() || !namer.has_private(definition.function)) {
                Receiver::None
            } else if takes && namer.written_with_colon(definition.function) {
                Receiver::Method
            } else {
                Receiver::Named
            };
            if receivers[definition.function.index()] != Receiver::None {
                objects.extend(namer.receiver(definition.function).map(|object| (object, definition.owner)));
                if class.is_some() {
                    methods.push(definition.function);
                }
            }
        }
    }
    objects.sort_unstable();
    methods.sort_unstable();
    for &method in &methods {
        // A class in a method has a `self` of its own.
        let object = namer.receiver(method).expect("it takes one");
        let hidden = |mut within: u32| {
            while within != method.0 && methods.binary_search(&FnId(within)).is_err() {
                within = namer.census.functions[within as usize].parent;
            }
            within != method.0
        };
        if namer.census.uses(object).iter().any(|used| hidden(used.function)) {
            receivers[method.index()] = Receiver::None;
        }
    }
    let mut real = real;
    real.sort_unstable();
    (receivers, Tables { classes: script.classes, real, members, objects })
}

/// The classes of Luau in the script: the path to each and what it has. One
/// nobody can name is known by itself.
fn real_classes(namer: &Namer<'_>) -> Vec<(u64, u32)> {
    if namer.tree.classes.is_empty() {
        return Vec::new();
    }
    let class = |value: Id| match if value == NONE { return None } else { namer.tree.expr(value) } {
        Expr::Class(class) => Some(class),
        _ => None,
    };
    let locals = namer.census.order.iter().filter_map(|&local| {
        Some((local_path(local), class(namer.census.bindings[local.index()].only)?))
    });
    let globals = namer.census.defined.iter().filter_map(|&(name, value)| Some((joined(2, name.0), class(value)?)));
    locals.chain(globals).collect()
}

fn definitions(namer: &Namer<'_>) -> Vec<Definition> {
    let functions = namer.census.functions.iter().enumerate();
    let mut definitions: Vec<_> = functions
        .filter_map(|(index, made)| {
            let function = FnId(index as u32);
            let (owner, name, entry) = match made.place {
                // `t[k].name`: a table nothing else is known of.
                Place::Field(base, name) => (namer.path(base).unwrap_or(u64::from(base.0)), name, false),
                // Until the variable of the table is known: the table itself.
                Place::Entry(table, name) => (u64::from(table.0), name, true),
                _ => return None,
            };
            Some(Definition { owner, name, function, entry })
        })
        .collect();
    if definitions.iter().any(|definition| definition.entry) {
        let tables = namer.census.order.iter().filter_map(|&local| {
            let only = namer.census.bindings[local.index()].only;
            (only != NONE && matches!(namer.tree.expr(only), Expr::Table { .. } | Expr::Class(_))).then(|| (only, local_path(local)))
        });
        let globals = namer.census.defined.iter().filter_map(|&(name, value)| {
            matches!(namer.tree.expr(value), Expr::Class(_)).then(|| (value, joined(2, name.0)))
        });
        let fields = namer.census.stores.iter().filter_map(|&(target, value)| {
            if matches!(namer.tree.expr(value), Expr::Table { .. }) { Some((value, namer.path(target)?)) } else { None }
        });
        let mut owners: Vec<(Id, u64)> = tables.chain(fields).chain(globals).collect();
        owners.sort_unstable();
        for definition in definitions.iter_mut().filter(|definition| definition.entry) {
            if let Ok(at) = owners.binary_search_by_key(&definition.owner, |&(table, _)| u64::from(table.0)) {
                definition.owner = owners[at].1;
            }
        }
    }
    definitions
}

/// A number for the thing a path of names leads to: far above that of any
/// table without a name.
fn joined(path: u64, name: u32) -> u64 {
    (path.rotate_left(5) ^ u64::from(name)).wrapping_mul(0x517c_c1b7_2722_0a95) | 1 << 63
}

fn local_path(local: Local) -> u64 {
    joined(1, local.0)
}

impl Namer<'_> {
    pub(super) fn is_class(&self, local: Local) -> bool {
        self.tables.classes.binary_search(&local_path(local)).is_ok()
    }

    /// Whether what is called makes an object of a class of Luau.
    pub(super) fn is_real_class(&self, callee: Id) -> bool {
        !self.tables.real.is_empty() && self.path(callee).is_some_and(|path| self.real_class(path).is_some())
    }

    fn real_class(&self, path: u64) -> Option<u32> {
        let real = &self.tables.real;
        real.binary_search_by_key(&path, |class| class.0).ok().map(|at| real[at].1)
    }

    /// What the class of Luau is called that an object in a variable is of.
    pub(super) fn class_of(&self, local: Local) -> Option<&str> {
        let Tables { objects, real, .. } = &self.tables;
        if real.is_empty() {
            return None;
        }
        let at = objects.binary_search_by_key(&local, |&(object, _)| object).ok()?;
        self.real_class(objects[at].1).map(|class| self.text(self.tree.classes[class as usize].name))
    }

    /// The function a table of the script, or an object of one, has under a name.
    pub(super) fn own_member(&self, object: Id, name: Text) -> Option<FnId> {
        let Tables { members, objects, .. } = &self.tables;
        let class = self
            .local(object)
            .and_then(|local| objects.binary_search_by_key(&local, |&(object, _)| object).ok())
            .map(|at| objects[at].1);
        let path = joined(class.or_else(|| self.path(object))?, name.0);
        members.binary_search_by_key(&path, |&(path, _)| path).ok().map(|at| members[at].1)
    }

    fn path(&self, id: Id) -> Option<u64> {
        let mut names = Vec::new();
        let mut at = id;
        let root = loop {
            match self.bare(at) {
                Expr::Local(local) => break local_path(local),
                Expr::Global(name) => break joined(2, name.0),
                Expr::Field { base, name } => {
                    names.push(name);
                    at = base;
                }
                _ => return None,
            }
        };
        Some(names.iter().rev().fold(root, |path, name| joined(path, name.0)))
    }

    /// Whether `function a.b:name(` can stand for the store of a function: the
    /// path is spelled in names, and nobody asks the function for a name it
    /// does not have. Where the types of the parameters are recorded, that of a
    /// `self` nobody wrote is a table and not unknown.
    fn written_with_colon(&self, id: FnId) -> bool {
        let function = &self.tree.functions[id.index()];
        let Place::Field(mut base, name) = self.census.functions[id.index()].place else { return false };
        let legal = |name| words::legal(self.tree.text(self.strings, name));
        loop {
            match self.tree.expr(base) {
                Expr::Field { base: next, name } if legal(name) => base = next,
                Expr::Local(_) => break,
                Expr::Global(name) if legal(name) => break,
                _ => return false,
            }
        }
        let written = self.receiver(id).and_then(|local| self.tag(local)) == Some(LBC_TYPE_ANY);
        legal(name) && !function.unnamed && !written
    }

    /// The fields and methods used on a variable.
    fn members(&self, local: Local, fields: &mut Vec<Text>) {
        fields.extend(self.census.uses(local).iter().filter_map(|&used| self.member(used)));
    }

    fn member(&self, used: Use) -> Option<Text> {
        match (used.kind, if used.node == NONE { return None } else { used.node }) {
            (Kind::Field | Kind::FieldSet, node) => match self.tree.expr(node) {
                Expr::Field { name, .. } => Some(name),
                _ => None,
            },
            (Kind::Receiver, node) => match self.tree.expr(node) {
                Expr::Method { name, .. } => Some(name),
                _ => None,
            },
            _ => None,
        }
    }

    fn entries(&self, table: Id, fields: &mut Vec<Text>) {
        if let Expr::Table { items } = self.bare(table) {
            fields.extend(self.tree.items[items.range()].iter().filter_map(|item| match item.key {
                Key::Name(name) => Some(name),
                _ => None,
            }));
        }
    }
}

/// What the calls and stores of the script say of its tables.
struct Script {
    /// By text: how functions of that name are called.
    called: Vec<u8>,
    /// Functions of a table called on something else, by the path to them.
    on_others: Vec<u64>,
    /// Names of functions that are called with a dot on what can be no object.
    static_calls: Vec<Text>,
    classes: Vec<u64>,
    components: Vec<u64>,
    /// The fields objects of a class are made with.
    made_with: Vec<(u64, Text)>,
    /// What `setmetatable` gave a class.
    objects: Vec<(Local, Option<u64>)>,
}

impl Script {
    /// `judged`: there are functions to ask of.
    fn of(namer: &Namer<'_>, judged: bool, real: &[(u64, u32)]) -> Self {
        let tree = namer.tree;
        let mut script = Self {
            called: vec![0; if judged { namer.strings.len() + tree.texts.len() } else { 0 }],
            on_others: Vec::new(),
            static_calls: Vec::new(),
            classes: Vec::new(),
            components: Vec::new(),
            made_with: Vec::new(),
            objects: Vec::new(),
        };
        let mut objects = Vec::new();
        let mut fields = Vec::new();
        for &local in &namer.census.order {
            let only = namer.census.bindings[local.index()].only;
            if only == NONE {
                continue;
            }
            match namer.is(only) {
                Is::Call { callee, .. } if !real.is_empty() && namer.path(callee).is_some_and(|path| real.iter().any(|class| class.0 == path)) => {
                    objects.push((local, namer.path(callee)));
                }
                Is::Call { callee, count: 2 } if namer.is(callee) == Is::Global("setmetatable") => {
                    objects.push((local, namer.path(namer.arguments(super::bare(tree, only))[1])));
                }
                Is::Method { name: "extend", .. } => script.components.push(local_path(local)),
                Is::Call { callee, .. } if matches!(namer.is(callee), Is::Field { key: "extend", .. }) => {
                    script.components.push(local_path(local));
                }
                _ => {}
            }
        }
        for &(call, _) in &namer.census.calls {
            if let Expr::Call { callee, count: 2, .. } = tree.expr(call)
                && let &[object, meta] = namer.arguments(call)
                && namer.is(callee) == Is::Global("setmetatable")
                && let Some(class) = namer.path(meta)
            {
                script.classes.push(class);
                fields.clear();
                namer.entries(object, &mut fields);
                script.made_with.extend(fields.iter().map(|&field| (class, field)));
                objects.extend(namer.local(object).map(|object| (object, Some(class))));
            }
        }
        // It is of the first class it got, however often it gets one.
        objects.sort_by_key(|&(object, _)| object);
        objects.dedup_by_key(|&mut (object, _)| object);
        for &(object, class) in &objects {
            let Some(class) = class else { continue };
            fields.clear();
            let only = namer.census.bindings[object.index()].only;
            if only != NONE {
                namer.entries(only, &mut fields);
            }
            namer.members(object, &mut fields);
            script.made_with.extend(fields.iter().map(|&field| (class, field)));
        }
        for &(call, _) in namer.census.calls.iter().filter(|_| judged) {
            match tree.expr(call) {
                Expr::Method { name, .. } => script.called[name.index()] |= COLON,
                Expr::Call { callee, .. } => {
                    let Expr::Field { base, name } = tree.expr(callee) else { continue };
                    script.called[name.index()] |= DOT;
                    let Some(&first) = namer.arguments(call).first() else { continue };
                    if !real.is_empty() {
                        let object = match namer.bare(first) {
                            Expr::Local(local) => match namer.census.bindings[local.index()].home {
                                Home::Parameter(index) => index == 0,
                                _ => true,
                            },
                            Expr::Global(_) | Expr::Field { .. } => namer.path(first) == namer.path(base),
                            Expr::Call { .. } | Expr::Method { .. } | Expr::Index { .. } => true,
                            _ => false,
                        };
                        if !object {
                            script.static_calls.push(name);
                        }
                    }
                    let own = match namer.local(first) {
                        Some(local) => {
                            namer.census.bindings[local.index()].home.is_parameter()
                                || objects.binary_search_by_key(&local, |&(object, _)| object).is_ok()
                        }
                        None => false,
                    };
                    if !own
                        && let Some(path) = namer.path(base)
                        && namer.path(first) != Some(path)
                    {
                        script.on_others.push(joined(path, name.0));
                    }
                }
                _ => {}
            }
        }
        for &(target, value) in &namer.census.stores {
            if let Expr::Field { base, name } = tree.expr(target)
                && namer.text(name) == "__index"
            {
                script.classes.extend(namer.path(base));
                script.classes.extend(namer.path(value));
            }
        }
        for made in &namer.census.indexed {
            script.classes.extend(namer.path(*made));
        }
        script.classes.sort_unstable();
        script.components.sort_unstable();
        script.made_with.sort_unstable();
        script.on_others.sort_unstable();
        script.static_calls.sort_unstable();
        script.objects = objects;
        script
    }

    /// Which functions of a class of Luau take an object. All of them write it as
    /// a parameter, and most do.
    fn judge_class(&self, namer: &Namer<'_>, group: &[Definition], class: u32) -> Vec<bool> {
        let tree = namer.tree;
        let of = &tree.classes[class as usize];
        let mut members: Vec<Text> = tree.members[of.members.range()].iter().map(|member| member.name).collect();
        members.sort_unstable();
        let takes = |definition: &Definition| {
            let name = namer.text(definition.name);
            let receiver = namer.receiver(definition.function).filter(|&local| namer.can_be_self(local))?;
            let uses = namer.census.uses(receiver);
            let own = |used: &Use| namer.member(*used).is_some_and(|name| members.binary_search(&name).is_ok());
            // What no object is good for, or only one of another class.
            let other = |used: &Use| match used.kind {
                Kind::Field | Kind::FieldSet | Kind::Receiver => of.base == NONE,
                Kind::Other | Kind::Extended | Kind::Argument | Kind::Stored | Kind::Item | Kind::Copied | Kind::Returned | Kind::Inner => false,
                _ => true,
            };
            Some(match name {
                "__add" | "__sub" | "__mul" | "__div" | "__idiv" | "__mod" | "__pow" | "__concat" | "__eq" | "__lt" | "__le" => false,
                _ if name.starts_with("__") || self.called[definition.name.index()] & COLON != 0 || uses.iter().any(own) => true,
                _ if self.on_others.binary_search(&joined(definition.owner, definition.name.0)).is_ok()
                    || self.static_calls.binary_search(&definition.name).is_ok() => false,
                "new" | "create" | "Create" => false,
                _ if ["from", "From", "of", "is"].iter().any(|verb| {
                    name.strip_prefix(verb).is_some_and(|rest| rest.starts_with(words::upper))
                }) => false,
                _ => !uses.iter().any(other),
            })
        };
        group.iter().map(|definition| takes(definition) == Some(true)).collect()
    }

    /// Which functions of one table are methods.
    fn judge(&self, namer: &Namer<'_>, group: &[Definition]) -> Vec<bool> {
        let owner = group[0].owner;
        let component = self.components.binary_search(&owner).is_ok();
        let class = component || self.classes.binary_search(&owner).is_ok();
        let mut takes: Vec<Option<bool>> = Vec::with_capacity(group.len());
        let mut names: Vec<Text> = group.iter().map(|definition| definition.name).collect();
        names.sort_unstable();
        let mut proven = false;
        let mut shared: Vec<Text> = Vec::new();
        let mut kept: Vec<Text> = Vec::new();
        for definition in group {
            let name = namer.text(definition.name);
            let receiver = namer.receiver(definition.function);
            let called = self.called[definition.name.index()];
            let answer = if !receiver.is_some_and(|local| namer.can_be_self(local)) {
                Some(false)
            } else {
                let receiver = receiver.expect("asked just now");
                let uses = namer.census.uses(receiver);
                let sibling = uses.iter().any(|&used| {
                    used.kind == Kind::Receiver
                        && namer.member(used).is_some_and(|name| names.binary_search(&name).is_ok())
                });
                let private =
                    uses.iter().any(|&used| namer.member(used).is_some_and(|name| namer.text(name).starts_with('_')));
                let kept = uses.iter().any(|used| matches!(used.kind, Kind::FieldSet | Kind::IndexSet));
                let other = self.on_others.binary_search(&joined(owner, definition.name.0)).is_ok();
                // `emitter:Emit(5)` says nothing of an `Emit` of the script.
                let by_colon = called == COLON && (class || !api::of_roblox(name));
                match name {
                    "__index" | "__newindex" | "__call" | "__tostring" | "__len" | "__iter" | "__unm" | "__close" => {
                        Some(true)
                    }
                    "__eq" | "__lt" | "__le" | "__add" | "__sub" | "__mul" | "__div" | "__idiv" | "__mod" | "__pow"
                    | "__concat" => Some(false),
                    "new" | "New" | "create" | "Create" if !by_colon => Some(false),
                    _ if by_colon || sibling && (class || !other) => {
                        proven = true;
                        Some(true)
                    }
                    // A function that places a frame is no method of the frame.
                    _ if (kept || private)
                        && !other
                        && !definition.entry
                        && (class || !namer.like_an_instance(receiver)) =>
                    {
                        proven |= class;
                        Some(true)
                    }
                    "getDerivedStateFromProps" | "validateProps" if component => Some(false),
                    _ if component => {
                        proven = true;
                        Some(true)
                    }
                    _ if other => Some(false),
                    _ => None,
                }
            };
            if answer == Some(true)
                && !name.starts_with("__")
                && let Some(receiver) = receiver
            {
                namer.members(receiver, &mut shared);
                kept.extend(namer.census.uses(receiver).iter().filter(|used| used.kind == Kind::FieldSet).filter_map(|&used| namer.member(used)));
            }
            takes.push(answer);
        }
        if takes.iter().all(Option::is_some) {
            return takes.into_iter().map(|takes| takes == Some(true)).collect();
        }
        if !(class || proven && !group.iter().all(|definition| definition.entry)) {
            // Nothing shows that the table has objects. What reads a field the
            // methods keep up to date is one of them all the same.
            kept.sort_unstable();
            let reads = |definition: &Definition| {
                namer.receiver(definition.function).is_some_and(|receiver| {
                    let uses = namer.census.uses(receiver);
                    uses.iter().any(|&used| namer.member(used).is_some_and(|field| kept.binary_search(&field).is_ok()))
                })
            };
            return group.iter().zip(takes).map(|(definition, takes)| takes.unwrap_or_else(|| reads(definition))).collect();
        }
        let made_with = &self.made_with[self.made_with.partition_point(|&(class, _)| class < owner)..];
        shared.extend(made_with.iter().take_while(|&&(class, _)| class == owner).map(|&(_, field)| field));
        // That two functions call a third is no sign of an object.
        shared.retain(|field| names.binary_search(field).is_err());
        shared.sort_unstable();
        group
            .iter()
            .zip(takes)
            .map(|(definition, takes)| {
                takes.unwrap_or_else(|| {
                    let receiver = namer.receiver(definition.function).expect("one without has its answer");
                    let uses = namer.census.uses(receiver);
                    if uses.is_empty() {
                        return proven;
                    }
                    let name = namer.text(definition.name);
                    let of_any = ["is", "Is", "from", "From"].iter().any(|verb| {
                        name.strip_prefix(verb).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_lowercase()))
                    });
                    uses.iter().any(|&used| namer.member(used).is_some_and(|name| shared.binary_search(&name).is_ok()))
                        || class && !of_any && uses.iter().any(|used| matches!(used.kind, Kind::Index | Kind::IndexSet))
                })
            })
            .collect()
    }
}

impl Namer<'_> {
    pub(super) fn receiver(&self, function: FnId) -> Option<Local> {
        let parameters = self.tree.functions[function.index()].parameters;
        self.tree.bindings[parameters.range()].first().copied()
    }

    /// A parameter that is stored into again, was called something else or has a
    /// type to be written is no `self`.
    fn can_be_self(&self, local: Local) -> bool {
        let variable = &self.tree.locals[local.index()];
        let recorded = variable.debug.checked_sub(1).map(|name| self.text(Text(name)));
        self.census.bindings[local.index()].stores == 1
            && recorded.is_none_or(|name| name == "self")
            && self.annotation(local).is_none()
    }

    /// A function in a field whose first parameter has private fields takes an
    /// object, whatever else is known of it.
    fn has_private(&self, function: FnId) -> bool {
        matches!(self.census.functions[function.index()].place, Place::Field(..) | Place::Entry(..))
            && self.receiver(function).is_some_and(|local| {
                self.can_be_self(local)
                    && self.census.uses(local).iter().any(|&used| {
                        used.kind == Kind::Field
                            && self.member(used).is_some_and(|name| {
                                self.text(name)
                                    .strip_prefix('_')
                                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_lowercase()))
                            })
                    })
            })
    }
}
