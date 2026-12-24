//! Which functions take the thing they belong to as their first parameter.
//! `function T.m(self, y)` and `function T:m(y)` compile to the same bytes and
//! calls are separate nodes, so a wrong answer here is only a matter of style.
//! The evidence is what the whole script does: how it calls a function of that
//! name, and whether the function treats its first parameter as the others of
//! the table treat theirs.

use super::{
    Namer, api,
    own::{Is, Values},
    pool::Word,
    uses::{Home, Kind, Place, Use, any},
    vocabulary as w, words,
};
use crate::{
    deserializer::function::{LBC_TYPE_ANY, LBC_TYPE_TABLE},
    engine::tree::{Expr, FnId, Id, Key, Local, NONE, Text},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Receiver {
    #[default]
    None,
    /// Called `self`, but not written with a colon.
    Named,
    /// Works on what it is given, and nothing shows that this is the table:
    /// called `self` for want of a better name.
    Worked,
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

/// Notes what the first parameter of every function is, and the tables.
pub(super) fn receivers(namer: &mut Namer<'_>) {
    let mut script = Script::default();
    script.classes(namer);
    let mut definitions = definitions(namer);
    script.real = real_classes(namer);
    if definitions.is_empty() {
        namer.on.tables = Tables { classes: script.classes, real: script.real, ..Tables::default() };
        return;
    }
    script.look(namer);
    let mut members: Vec<_> = definitions
        .iter()
        .map(|definition| (joined(definition.owner, definition.name.0), definition.function))
        .collect();
    members.sort_unstable();
    let members = members.chunk_by(|a, b| a.0 == b.0).filter(|same| same.len() == 1).map(|same| same[0]).collect();
    let mut objects: Vec<_> =
        script.objects.iter().filter_map(|&(object, class)| Some((object, class?))).collect();
    let mut methods = Vec::new();
    // Functions that take nothing, by their table.
    let mut empty = Vec::new();
    definitions.retain(|definition| {
        if is_callback(namer.source.bytes(definition.name)) && script.classes.binary_search(&definition.owner).is_err() {
            return false;
        }
        let takes = namer.receiver(definition.function).is_some();
        if !takes {
            empty.push((definition.owner, definition.name));
        }
        takes
    });
    empty.sort_unstable();
    definitions.sort_by_key(|definition| definition.owner);
    for group in definitions.chunk_by(|a, b| a.owner == b.owner) {
        let class = script.real_class(group[0].owner);
        let takes = match class {
            Some(class) => script.judge_class(namer, group, class),
            None => script.judge(namer, group),
        };
        let mut judged: Vec<_> =
            takes.into_iter().map(|takes| if takes { Receiver::Method } else { Receiver::None }).collect();
        if class.is_none() {
            if let Some(table) = script.plain_table(namer, group) {
                script.judge_plain(namer, group, table, &mut judged);
            }
            script.judge_unread(namer, group, &empty, &mut judged);
        }
        for (definition, judged) in group.iter().zip(judged) {
            let receiver = match judged {
                Receiver::None if class.is_none() && namer.has_private(definition.function) => Receiver::Named,
                Receiver::Worked | Receiver::Method if !namer.written_with_colon(definition.function) => Receiver::Named,
                judged => judged,
            };
            namer.on.receivers[definition.function.index()] = receiver;
            if !matches!(receiver, Receiver::None | Receiver::Worked) {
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
            namer.on.receivers[method.index()] = Receiver::None;
        }
    }
    namer.on.tables = Tables { classes: script.classes, real: script.real, members, objects };
}

/// The classes of Luau in the script: the path to each, in order, and which it is.
fn real_classes(namer: &Namer<'_>) -> Vec<(u64, u32)> {
    if namer.tree.classes.is_empty() {
        return Vec::new();
    }
    let class = |value: Id| match if value == NONE { return None } else { namer.tree.expr(value) } {
        Expr::Class(class) => Some(class),
        _ => None,
    };
    let locals = namer.census.order.iter().filter_map(|&local| {
        Some((local_path(local), class(namer.binding(local).only)?))
    });
    let globals = namer.census.defined.iter().filter_map(|&(name, value)| Some((global_path(name), class(value)?)));
    let mut real: Vec<_> = locals.chain(globals).collect();
    real.sort_unstable();
    real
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
            let only = namer.binding(local).only;
            (only != NONE && matches!(namer.tree.expr(only), Expr::Table { .. } | Expr::Class(_))).then(|| (only, local_path(local)))
        });
        let fields = namer.census.tables.iter().filter_map(|&(table, field)| Some((table, namer.path(field)?)));
        let classes = namer.census.defined.iter().filter_map(|&(name, value)| {
            matches!(namer.tree.expr(value), Expr::Class(_)).then(|| (value, global_path(name)))
        });
        let mut owners: Vec<(Id, u64)> = tables.chain(fields).chain(classes).collect();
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

fn real_class(real: &[(u64, u32)], path: u64) -> Option<u32> {
    real.binary_search_by_key(&path, |class| class.0).ok().map(|at| real[at].1)
}

fn global_path(name: Text) -> u64 {
    joined(2 << 32, name.0)
}

/// Of another range than those of globals: neither may be taken for the other.
fn local_path(local: Local) -> u64 {
    joined(1 << 32, local.0)
}

impl Namer<'_> {
    pub(super) fn is_class(&self, local: Local) -> bool {
        self.on.tables.classes.binary_search(&local_path(local)).is_ok()
    }

    /// Whether what is called makes an object of a class of Luau.
    pub(super) fn is_real_class(&self, callee: Id) -> bool {
        let real = &self.on.tables.real;
        !real.is_empty() && self.path(callee).is_some_and(|path| real_class(real, path).is_some())
    }

    /// The `__init` that a call of a class of Luau runs: its own, or that of a
    /// class it extends.
    pub(super) fn constructor(&self, callee: Id) -> Option<FnId> {
        let (real, tree) = (&self.on.tables.real, self.tree);
        let mut class = callee;
        for _ in 0..real.len() {
            let found = &tree.classes[real_class(real, self.path(class)?)? as usize];
            let members = &tree.members[found.members.range()];
            match members.iter().find(|member| member.method != NONE && self.source.bytes(member.name) == b"__init") {
                Some(init) => {
                    let Expr::Function(init) = tree.expr(init.method) else { return None };
                    return Some(init);
                }
                None => class = found.base()?,
            }
        }
        None
    }

    /// What the class of Luau is called that an object in a variable is of.
    pub(super) fn class_of(&mut self, local: Local) -> Option<Word> {
        let Tables { objects, real, .. } = &self.on.tables;
        if real.is_empty() {
            return None;
        }
        let at = objects.binary_search_by_key(&local, |&(object, _)| object).ok()?;
        let class = real_class(real, objects[at].1)?;
        Some(self.text(self.tree.classes[class as usize].name))
    }

    /// The function a table of the script, or an object of one, has under a name.
    pub(super) fn own_member(&self, object: Id, name: Text) -> Option<FnId> {
        let Tables { members, objects, .. } = &self.on.tables;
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
                Expr::Global(name) => break global_path(name),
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
    /// does not have. That an author wrote `T.m(self, x)`, which recorded types
    /// tell, is no reason: beside `t:m(x)` a colon reads better.
    fn written_with_colon(&mut self, id: FnId) -> bool {
        let function = &self.tree.functions[id.index()];
        let Place::Field(mut base, name) = self.census.functions[id.index()].place else { return false };
        loop {
            match self.tree.expr(base) {
                Expr::Field { base: next, name } if self.spelled(name) => base = next,
                Expr::Local(_) => break,
                Expr::Global(name) if self.spelled(name) => break,
                _ => return false,
            }
        }
        self.spelled(name) && !function.unnamed
    }

    /// Whether a text is a name.
    fn spelled(&mut self, text: Text) -> bool {
        self.pool.spelled(self.source, text).is_some()
    }

    /// The fields and methods used on a variable.
    fn members(&self, local: Local) -> impl Iterator<Item = Text> + use<'_> {
        self.census.uses(local).iter().filter(|used| MEMBERS & any(&[used.kind]) != 0).map(|used| used.name)
    }

    /// The names a table is made with.
    fn entries(&self, table: Id) -> impl Iterator<Item = Text> + use<'_> {
        let items = match self.bare(table) {
            Expr::Table { items } => &self.tree.items[items.range()],
            _ => &[],
        };
        items.iter().filter_map(|item| match item.key {
            Key::Name(name) => Some(name),
            _ => None,
        })
    }
}

const FIELDS: u32 = any(&[Kind::Field, Kind::FieldSet]);
const MEMBERS: u32 = FIELDS | any(&[Kind::Receiver]);

/// What Roblox calls by itself: `remote.OnServerInvoke = function(player) end`.
/// None gets the object it is stored in.
pub(super) fn is_callback(name: &[u8]) -> bool {
    matches!(
        name,
        b"OnInvoke"
            | b"OnServerInvoke"
            | b"OnClientInvoke"
            | b"OnIncomingMessage"
            | b"OnBubbleAdded"
            | b"OnChatWindowAdded"
            | b"ShouldDeliverCallback"
            | b"ProcessReceipt"
    )
}

/// Whether what Luau calls by itself under a name gets the object, or either of two.
fn metamethod(name: Word) -> Option<bool> {
    match name {
        w::__index | w::__newindex | w::__call | w::__tostring | w::__len | w::__iter | w::__unm | w::__close => Some(true),
        w::__eq | w::__lt | w::__le | w::__add | w::__sub | w::__mul | w::__div | w::__idiv | w::__mod | w::__pow
        | w::__concat => Some(false),
        _ => None,
    }
}

/// What the calls and stores of the script say of its tables.
#[derive(Default)]
struct Script {
    /// By text: how functions of that name are called.
    called: Vec<u8>,
    /// Functions of a table called on something else, by the path to them.
    on_others: Vec<u64>,
    /// Names of functions that are called with a dot on what can be no object.
    static_calls: Vec<Text>,
    classes: Vec<u64>,
    /// See [`Tables::real`].
    real: Vec<(u64, u32)>,
    components: Vec<u64>,
    /// The fields objects of a class are made with.
    made_with: Vec<(u64, Text)>,
    /// What `setmetatable` gave a class.
    objects: Vec<(Local, Option<u64>)>,
    /// By text: what the name is in the table looked at last that has it, and
    /// above that which one it is.
    marks: Vec<u32>,
    /// The number of tables so far.
    tables: u32,
}

/// A field of the table, no function.
const OWN: u32 = 1;
/// A function of the table.
const FUNCTION: u32 = 2;
/// What is called with a colon on the table, or by a function of it on its parameter.
const CALLED: u32 = 4;
/// What a method uses of its object.
const KEPT: u32 = 8;

/// The variable of a table that gets functions under names.
fn variable(namer: &Namer<'_>, group: &[Definition]) -> Option<Local> {
    let stored = group.iter().find(|definition| !definition.entry)?;
    let Place::Field(base, _) = namer.census.functions[stored.function.index()].place else { return None };
    namer.local(base)
}

impl Script {
    fn classes(&mut self, namer: &Namer<'_>) {
        let metatables = namer.census.metatables.iter().map(|&call| namer.arguments(call)[1]);
        self.classes.extend(metatables.chain(namer.census.indexed.iter().copied()).filter_map(|class| namer.path(class)));
        self.classes.sort_unstable();
    }

    fn look(&mut self, namer: &mut Namer<'_>) {
        let census = namer.census;
        if census.extends || !census.metatables.is_empty() || !self.real.is_empty() {
            self.objects(namer);
        }
        self.called.resize(namer.source.strings.len() + namer.tree.texts.len(), 0);
        self.marks.resize(self.called.len(), 0);
        for &(call, _) in &census.calls {
            match namer.tree.expr(call) {
                // `StarterGui:SetCore(...)` says nothing of a `SetCore` of the script.
                Expr::Method { object, name, .. } => {
                    if self.called[name.index()] & COLON == 0 && !(namer.on.fields.any(name) && namer.is_service(object)) {
                        self.called[name.index()] |= COLON;
                    }
                }
                Expr::Call { callee, .. } => {
                    let Expr::Field { base, name } = namer.tree.expr(callee) else { continue };
                    self.called[name.index()] |= DOT;
                    if !namer.on.fields.any(name) {
                        continue;
                    }
                    let Some(&first) = namer.arguments(call).first() else { continue };
                    if !self.real.is_empty() {
                        let object = match namer.bare(first) {
                            Expr::Local(local) => match namer.binding(local).home {
                                Home::Parameter(index) => index == 0,
                                _ => true,
                            },
                            Expr::Global(_) | Expr::Field { .. } => namer.path(first) == namer.path(base),
                            Expr::Call { .. } | Expr::Method { .. } | Expr::Index { .. } => true,
                            _ => false,
                        };
                        if !object {
                            self.static_calls.push(name);
                        }
                    }
                    let own = namer.local(first).is_some_and(|local| {
                        namer.binding(local).home.is_parameter()
                            || self.objects.binary_search_by_key(&local, |&(object, _)| object).is_ok()
                    });
                    if !own
                        && let Some(path) = namer.path(base)
                        && namer.path(first) != Some(path)
                    {
                        self.on_others.push(joined(path, name.0));
                    }
                }
                _ => {}
            }
        }
        // `event:Connect(T.m)`, `remote.OnServerInvoke = T.m`: it gets what the event
        // gives.
        let handlers = census.connections.iter().filter_map(|&call| namer.arguments(call).first());
        for &given in handlers.chain(&census.callbacks) {
            if let Expr::Field { base, name } = namer.bare(given)
                && namer.on.fields.any(name)
            {
                self.on_others.extend(namer.path(base).map(|path| joined(path, name.0)));
            }
        }
        self.on_others.sort_unstable();
    }

    /// The variables that hold an object of a class, or a component.
    fn objects(&mut self, namer: &mut Namer<'_>) {
        let census = namer.census;
        for &local in &census.order {
            let only = namer.binding(local).only;
            if only == NONE {
                continue;
            }
            match namer.is(only) {
                Is::Call { callee, .. }
                    if !self.real.is_empty()
                        && let Some(path) = namer.path(callee)
                        && self.real_class(path).is_some() =>
                {
                    self.objects.push((local, Some(path)));
                }
                Is::Call { callee, count: 2 } if namer.global(callee) == Some(w::setmetatable) => {
                    self.objects.push((local, namer.path(namer.arguments(only)[1])));
                }
                Is::Method { name: w::extend, .. } => self.components.push(local_path(local)),
                Is::Call { callee, .. } if matches!(namer.is(callee), Is::Field { key: w::extend, .. }) => {
                    self.components.push(local_path(local));
                }
                _ => {}
            }
        }
        for &call in &census.metatables {
            let &[object, meta] = namer.arguments(call) else { continue };
            let Some(class) = namer.path(meta) else { continue };
            self.made_with.extend(namer.entries(object).map(|field| (class, field)));
            self.objects.extend(namer.local(object).map(|object| (object, Some(class))));
        }
        // It is of the first class it got, however often it gets one.
        self.objects.sort_by_key(|&(object, _)| object);
        self.objects.dedup_by_key(|&mut (object, _)| object);
        for &(object, class) in &self.objects {
            let Some(class) = class else { continue };
            let only = namer.binding(object).only;
            if only != NONE {
                self.made_with.extend(namer.entries(only).map(|field| (class, field)));
            }
            self.made_with.extend(namer.members(object).map(|field| (class, field)));
        }
        self.components.sort_unstable();
        self.made_with.sort_unstable();
    }

    fn real_class(&self, path: u64) -> Option<u32> {
        real_class(&self.real, path)
    }

    /// Whether some call with a dot passes the function something else than its table.
    fn is_on_others(&self, definition: &Definition) -> bool {
        self.on_others.binary_search(&joined(definition.owner, definition.name.0)).is_ok()
    }

    /// Which functions of a class of Luau take an object. All of them write it as
    /// a parameter, and most do.
    fn judge_class(&self, namer: &mut Namer<'_>, group: &[Definition], class: u32) -> Vec<bool> {
        let tree = namer.tree;
        let of = &tree.classes[class as usize];
        let mut members: Vec<Text> = tree.members[of.members.range()].iter().map(|member| member.name).collect();
        members.sort_unstable();
        let takes = |definition: &Definition| {
            let name = namer.text(definition.name);
            let Some(receiver) = namer.receiver(definition.function).filter(|&local| namer.can_be_self(local)) else {
                return false;
            };
            let uses = namer.census.uses(receiver);
            let own = |used: &Use| MEMBERS & any(&[used.kind]) != 0 && members.binary_search(&used.name).is_ok();
            // What no object is good for, or only one of another class.
            let other = |used: &Use| match used.kind {
                Kind::Field | Kind::FieldSet | Kind::Receiver => of.base == NONE,
                Kind::Other | Kind::Extended | Kind::Argument | Kind::Stored | Kind::Item | Kind::Copied | Kind::Returned
                | Kind::Inner => false,
                _ => true,
            };
            let text = namer.pool.str(name);
            match name {
                w::__add | w::__sub | w::__mul | w::__div | w::__idiv | w::__mod | w::__pow | w::__concat | w::__eq | w::__lt
                | w::__le => false,
                _ if text.starts_with("__") || self.called[definition.name.index()] & COLON != 0 || uses.iter().any(own) => true,
                _ if self.is_on_others(definition)
                    || self.static_calls.contains(&definition.name) =>
                {
                    false
                }
                w::new | w::create | w::Create => false,
                _ if ["from", "From", "of", "is"].iter().any(|verb| {
                    text.strip_prefix(verb).is_some_and(|rest| rest.starts_with(words::upper))
                }) =>
                {
                    false
                }
                _ => !uses.iter().any(other),
            }
        };
        group.iter().map(takes).collect()
    }

    /// The variable of a table that is made here, is no class and gets functions
    /// under names: they are called with the table or with something else.
    fn plain_table(&self, namer: &Namer<'_>, group: &[Definition]) -> Option<Local> {
        let table = variable(namer, group)?;
        let made = matches!(namer.bare(namer.binding(table).only), Expr::Table { .. });
        (made && self.classes.binary_search(&group[0].owner).is_err()).then_some(table)
    }

    /// Which functions of such a table that look like methods are. One that works
    /// on a record it is given looks like it: it stores fields, private ones too,
    /// and calls what is named like a function beside it on something else. But a
    /// method is called on the table, calls another one on its parameter, is
    /// called so by another one, or uses a field that the table has or something
    /// that such a method uses.
    fn judge_plain(&mut self, namer: &mut Namer<'_>, group: &[Definition], table: Local, judged: &mut [Receiver]) {
        // `judge` has marked the functions of this table.
        let mut known = judged.contains(&Receiver::Method);
        let entries = namer.entries(namer.binding(table).only).map(|name| (name, OWN));
        let uses = namer.census.uses(table).iter().filter(|used| MEMBERS & any(&[used.kind]) != 0);
        for (name, what) in entries.chain(uses.map(|used| (used.name, if used.kind == Kind::Receiver { CALLED } else { OWN }))) {
            if namer.on.fields.any(name) == (what == CALLED) {
                known = true;
                self.mark(name, what);
            }
        }
        if !known {
            return;
        }
        // The functions that may take the table: the place of each, what it takes,
        // and whether what it does with that is what a method does.
        let mut open = Vec::with_capacity(group.len());
        for (at, definition) in group.iter().enumerate() {
            let Some(receiver) = namer.receiver(definition.function).filter(|&local| namer.can_be_self(local)) else { continue };
            let name = namer.text(definition.name);
            if self.is_on_others(definition) || metamethod(name).is_some() {
                continue;
            }
            let (mut calls, mut shares) = (false, false);
            // `sound:Stop() sound:Play()` is a sound, whatever the table calls its own `Stop`.
            let instance = namer.like_an_instance(receiver)
                || namer.census.uses(receiver).iter().any(|used| used.kind == Kind::Receiver && !self.is_marked(used.name, FUNCTION));
            for used in namer.census.uses(receiver).iter().filter(|used| MEMBERS & any(&[used.kind]) != 0) {
                shares |= self.is_marked(used.name, OWN);
                if used.kind == Kind::Receiver
                    && used.name != definition.name
                    && self.is_marked(used.name, FUNCTION)
                    && !(instance && api::of_roblox(namer.text(used.name)))
                {
                    self.mark(used.name, CALLED);
                    calls = true;
                }
            }
            let makes = matches!(name, w::new | w::New | w::create | w::Create);
            // A function that places a frame is no method of the frame.
            shares = shares && !makes && !namer.like_an_instance(receiver);
            open.push((at, receiver, calls && !makes, shares));
        }
        let mut proven = false;
        open.retain(|&(at, receiver, calls, shares)| {
            let called = calls || self.is_marked(group[at].name, CALLED);
            if called || shares {
                proven = true;
                judged[at] = Receiver::Method;
                // That one field is called like another says nothing of the rest.
                let kinds = if called { MEMBERS } else { any(&[Kind::FieldSet]) };
                for used in namer.census.uses(receiver).iter().filter(|used| kinds & any(&[used.kind]) != 0) {
                    // That two functions call a third is no sign of an object.
                    if !self.is_marked(used.name, FUNCTION) {
                        self.mark(used.name, KEPT);
                    }
                }
            }
            !(called || shares)
        });
        for (at, receiver, ..) in open {
            let reads = namer.binding(receiver).kinds != 0;
            let like_them = if reads { namer.members(receiver).any(|name| self.is_marked(name, KEPT)) } else { proven };
            if like_them && !namer.stands_apart(group[at].name) {
                judged[at] = Receiver::Method;
            } else if reads && judged[at] == Receiver::Method && namer.tree.locals[receiver.index()].debug == 0 {
                // `function Effects.fade(part)`: that it is some object says more than `self`.
                judged[at] = if namer.like_an_instance(receiver) { Receiver::None } else { Receiver::Worked };
            }
        }
    }

    fn mark(&mut self, name: Text, what: u32) {
        let mark = &mut self.marks[name.index()];
        if *mark >> 4 != self.tables {
            *mark = self.tables << 4;
        }
        *mark |= what;
    }

    fn is_marked(&self, name: Text, what: u32) -> bool {
        let mark = self.marks[name.index()];
        mark >> 4 == self.tables && mark & what != 0
    }

    /// Where no function of a table reads what it takes but the methods, the
    /// author wrote them all with a colon.
    fn judge_unread(&self, namer: &mut Namer<'_>, group: &[Definition], empty: &[(u64, Text)], judged: &mut [Receiver]) {
        let mut open = Vec::new();
        for (at, definition) in group.iter().enumerate() {
            if judged[at] == Receiver::Method {
                continue;
            }
            let receiver = namer.receiver(definition.function).expect("the others are gone");
            if namer.stands_apart(definition.name) {
                continue;
            }
            if namer.binding(receiver).kinds != 0 || !namer.can_be_self(receiver) || self.is_on_others(definition) {
                return;
            }
            // One the author wrote, he wrote behind a dot.
            if !definition.entry && !namer.is_of(receiver, LBC_TYPE_ANY) {
                open.push(at);
            }
        }
        // `Handlers[action](player, data)`: what is taken out by its key gets
        // something else.
        let uses = variable(namer, group).map_or(&[][..], |table| namer.census.uses(table));
        let by_key = |used: &Use| match used.kind {
            Kind::Index | Kind::Iterated => true,
            Kind::Argument => matches!(namer.callee(used.node), Some((w::NOTHING, w::pairs | w::next))),
            _ => false,
        };
        if uses.iter().any(by_key) {
            return;
        }
        let owner = group[0].owner;
        let empty = &empty[empty.partition_point(|&(table, _)| table < owner)..];
        if open.is_empty()
            || empty.iter().take_while(|&&(table, _)| table == owner).any(|&(_, name)| !namer.stands_apart(name))
        {
            return;
        }
        for at in open {
            if namer.written_with_colon(group[at].function) {
                judged[at] = Receiver::Method;
            }
        }
    }

    /// Which functions of one table are methods, or look like it.
    fn judge(&mut self, namer: &mut Namer<'_>, group: &[Definition]) -> Vec<bool> {
        self.tables += 1;
        for definition in group {
            self.mark(definition.name, FUNCTION);
        }
        let owner = group[0].owner;
        let component = self.components.binary_search(&owner).is_ok();
        let class = component || self.classes.binary_search(&owner).is_ok();
        let mut takes: Vec<Option<bool>> = Vec::with_capacity(group.len());
        let mut proven = false;
        let mut shared: Vec<Text> = Vec::new();
        let mut kept: Vec<Text> = Vec::new();
        for definition in group {
            let name = namer.text(definition.name);
            let receiver = namer.receiver(definition.function).filter(|&local| namer.can_be_self(local));
            let called = self.called[definition.name.index()];
            let Some(receiver) = receiver else {
                takes.push(Some(false));
                continue;
            };
            let uses = namer.census.uses(receiver);
            let answer = {
                let sibling = || {
                    uses.iter().any(|used| used.kind == Kind::Receiver && self.is_marked(used.name, FUNCTION))
                };
                let private = || namer.members(receiver).any(|name| namer.source.bytes(name).starts_with(b"_"));
                let other = self.is_on_others(definition);
                // `emitter:Emit(5)` says nothing of an `Emit` of the script.
                let by_colon = called == COLON && (class || !api::of_roblox(name));
                match name {
                    _ if let Some(takes) = metamethod(name) => Some(takes),
                    w::new | w::New | w::create | w::Create if !by_colon => Some(false),
                    // `function T.Kick(player) player:Kick() end`: else it never ends. An
                    // object may have a reason to begin again.
                    _ if !class && !private() && api::of_roblox(name) && uses.iter().any(|used| used.kind == Kind::Receiver && used.name == definition.name) => {
                        Some(false)
                    }
                    _ if by_colon || (class || !other) && sibling() => {
                        proven = true;
                        Some(true)
                    }
                    // A function that places a frame is no method of the frame.
                    _ if !other
                        && !definition.entry
                        && (namer.binding(receiver).has(any(&[Kind::FieldSet, Kind::IndexSet])) || private())
                        && (class || !namer.like_an_instance(receiver)) =>
                    {
                        proven |= class;
                        Some(true)
                    }
                    w::getDerivedStateFromProps | w::validateProps if component => Some(false),
                    _ if component => {
                        proven = true;
                        Some(true)
                    }
                    _ if other => Some(false),
                    _ => None,
                }
            };
            if answer == Some(true) && !namer.source.bytes(definition.name).starts_with(b"__") {
                shared.extend(namer.members(receiver));
                kept.extend(uses.iter().filter(|used| used.kind == Kind::FieldSet).map(|used| used.name));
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
                    namer.members(receiver).any(|field| kept.binary_search(&field).is_ok())
                })
            };
            return group.iter().zip(takes).map(|(definition, takes)| takes.unwrap_or_else(|| reads(definition))).collect();
        }
        let made_with = &self.made_with[self.made_with.partition_point(|&(class, _)| class < owner)..];
        shared.extend(made_with.iter().take_while(|&&(class, _)| class == owner).map(|&(_, field)| field));
        // That two functions call a third is no sign of an object.
        shared.retain(|&field| !self.is_marked(field, FUNCTION));
        shared.sort_unstable();
        let mut answers = Vec::with_capacity(group.len());
        for (definition, takes) in group.iter().zip(takes) {
            answers.push(takes.unwrap_or_else(|| {
                let receiver = namer.receiver(definition.function).expect("one without has its answer");
                if namer.binding(receiver).kinds == 0 {
                    return proven;
                }
                let name = namer.source.bytes(definition.name);
                let of_any = [&b"is"[..], b"Is", b"from", b"From"].iter().any(|verb| {
                    name.strip_prefix(*verb).is_some_and(|rest| !rest.first().is_some_and(u8::is_ascii_lowercase))
                });
                namer.members(receiver).any(|name| shared.binary_search(&name).is_ok())
                    || class && !of_any && namer.binding(receiver).has(any(&[Kind::Index, Kind::IndexSet]))
            }));
        }
        answers
    }
}

impl Namer<'_> {
    /// Whether a value is a service: nothing the script defines.
    fn is_service(&mut self, value: Id) -> bool {
        match self.is(self.behind(value).unwrap_or(value)) {
            Is::Method { name: w::GetService, .. } => true,
            Is::Field { base, .. } => self.global(base) == Some(w::game),
            _ => false,
        }
    }

    pub(super) fn receiver(&self, function: FnId) -> Option<Local> {
        let parameters = self.tree.functions[function.index()].parameters;
        self.tree.bindings[parameters.range()].first().copied()
    }

    /// Whether a function says nothing of those beside it: what makes an object,
    /// and what Luau or React calls by itself.
    fn stands_apart(&mut self, name: Text) -> bool {
        self.source.bytes(name).starts_with(b"__")
            || matches!(
                self.text(name),
                w::new | w::New | w::create | w::Create | w::getDerivedStateFromProps | w::validateProps
            )
    }

    /// A parameter that is stored into again, was called something else or has a
    /// type is no `self`: that of a method is recorded as any table.
    fn can_be_self(&mut self, local: Local) -> bool {
        let recorded = self.tree.locals[local.index()].debug;
        self.binding(local).stores == 1
            && (recorded == 0 || self.text(Text(recorded - 1)) == w::SELF)
            && matches!(self.tag(local), None | Some(LBC_TYPE_TABLE | LBC_TYPE_ANY))
    }

    /// A function in a field whose first parameter has private fields takes an
    /// object, whatever else is known of it.
    fn has_private(&mut self, function: FnId) -> bool {
        let Some(local) = self.receiver(function).filter(|&local| self.can_be_self(local)) else { return false };
        self.census.uses(local).iter().any(|used| {
            used.kind == Kind::Field
                && matches!(self.source.bytes(used.name), [b'_', b'a'..=b'z', ..])
        })
    }
}
