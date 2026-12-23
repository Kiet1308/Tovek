//! What a variable is for, told by what is done with it: the field it is
//! stored under, the argument it fills, the methods it has. A rule speaks only
//! when all uses it looks at agree, and a word that only tells the kind of
//! thing (`list`, `callback`) stands below everything that names it.

use super::api;
use super::{
    Agreed, Best, Namer, SETTLED,
    own::{self, Is, Own, TYPE, Values},
    uses::{self, Home, Kind, LEAVES, Place, THROUGH, Use},
    words,
};
use crate::engine::tree::{Binary, Expr, FnId, Id, Local, NONE, Stmt, Text};

/// `onClose`, `setVisible`: a field that takes a function to call.
fn callback_key(key: &str) -> bool {
    words::legal(key.as_bytes())
        && ["on", "set"].iter().any(|verb| key.strip_prefix(verb).is_some_and(|rest| rest.starts_with(words::upper)))
}

/// What calls a function with each thing in a collection.
fn goes_over(function: &str) -> bool {
    matches!(
        function,
        "filter" | "map" | "forEach" | "each" | "some" | "every" | "any" | "all" | "find" | "findWhere" | "findIndex"
            | "findLast" | "flatMap" | "filterMap" | "partition" | "Filter" | "Map" | "ForEach" | "Each" | "Some" | "Every"
            | "Any" | "All" | "Find" | "FindIndex" | "Partition"
    )
}

/// The things a type test can tell apart.
fn tested_type(name: &str) -> u8 {
    match name {
        "nil" => 0,
        "string" => 1,
        "number" => 2,
        "Instance" => 4,
        "function" => 8,
        "table" => 16,
        _ => 32,
    }
}
const STRING: u8 = 1;
const NUMBER: u8 = 2;
const INSTANCE: u8 = 4;
const FUNCTION: u8 = 8;
const TABLE: u8 = 16;

/// What a field says of the thing that has it.
fn field(name: &str) -> u32 {
    match name {
        "Character" => CHARACTER,
        "UserId" => USER_ID,
        "DisplayName" => DISPLAY_NAME,
        "Keypoints" => KEYPOINTS,
        "Archivable"
        | "AncestryChanged"
        | "ChildAdded"
        | "ChildRemoved"
        | "DescendantAdded"
        | "DescendantRemoving"
        | "Destroying"
        | "PrimaryPart"
        | "AssemblyLinearVelocity"
        | "AssemblyAngularVelocity"
        | "Humanoid" => ONLY_INSTANCE,
        name if api::on_screen(name) => SCREEN | if matches!(name, "Visible" | "Text") { PROPERTY } else { 0 },
        "ClassName" => ONLY_INSTANCE | PROPERTY,
        "Parent" => PARENT,
        "CFrame" => PROPERTY | CFRAME,
        "Position" | "Size" => PROPERTY | PLACED,
        "Name" | "Anchored" | "Transparency" | "Enabled" | "Color" | "Material" | "CanCollide"
        | "Adornee" | "Orientation" | "Rotation" | "Velocity" | "Massless" | "CanQuery" | "CanTouch" => PROPERTY,
        "UserInputType" => INPUT,
        "UserInputState" | "KeyCode" => INPUT_MORE,
        "RepeatCount" => REPEATS,
        "Reverses" => REVERSES,
        "Time" | "DelayTime" => TIMES,
        "EasingStyle" => STYLE,
        "EasingDirection" => DIRECTION,
        "state" => STATE,
        "data" => DATA,
        "R" => RED,
        "G" => GREEN,
        "B" => BLUE,
        "X" | "x" => AXIS_X,
        "Y" | "y" => AXIS_Y,
        "Z" | "z" => AXIS_Z,
        _ => 0,
    }
}
const CHARACTER: u32 = 1;
const USER_ID: u32 = 1 << 1;
const DISPLAY_NAME: u32 = 1 << 2;
const KEYPOINTS: u32 = 1 << 3;
/// Instances alone have it.
const ONLY_INSTANCE: u32 = 1 << 4;
const PARENT: u32 = 1 << 5;
/// Instances have it, and tables of their properties.
const PROPERTY: u32 = 1 << 6;
const CFRAME: u32 = 1 << 7;
const PLACED: u32 = 1 << 8;
const INPUT: u32 = 1 << 9;
const INPUT_MORE: u32 = 1 << 10;
const REPEATS: u32 = 1 << 11;
const REVERSES: u32 = 1 << 12;
const TIMES: u32 = 1 << 13;
const STYLE: u32 = 1 << 14;
const DIRECTION: u32 = 1 << 15;
const STATE: u32 = 1 << 16;
const DATA: u32 = 1 << 17;
/// Things drawn on a screen alone have it.
const SCREEN: u32 = 1 << 18;
const RED: u32 = 1 << 19;
const GREEN: u32 = 1 << 20;
const BLUE: u32 = 1 << 21;
const AXIS_X: u32 = 1 << 22;
const AXIS_Y: u32 = 1 << 23;
const AXIS_Z: u32 = 1 << 24;

/// Everything the uses of one variable say of the kind of thing it is.
#[derive(Default)]
struct Shape {
    fields: u32,
    /// The first different fields; no rule counts further.
    different: [Option<Text>; 3],
    types: u8,
    defaults: u8,
    instance: bool,
    string: bool,
    /// Has a method no Instance, string or value type of Roblox has.
    object: bool,
    called: bool,
    written: bool,
    indexed: bool,
    counted: bool,
    iterated: bool,
    measured: bool,
    key: bool,
    /// Asked for its type, whatever that may be.
    probed: bool,
    /// What its fields are, of [`uses::SCREEN`] and so on.
    inner: u8,
    /// It has no fields but axes.
    axes: bool,
    /// All its fields have names like those of an Instance.
    titled: bool,
    /// Most of what is read of it need not be there.
    optional: bool,
    /// Added to a field, and whether that counts time.
    added: bool,
    timed: bool,
    /// Used in some other way than as a number.
    more: bool,
}

impl Shape {
    fn scalar(&self) -> bool {
        self.string || (self.types | self.defaults) & (STRING | NUMBER) != 0
    }

    fn of_instance(&self) -> bool {
        self.instance || self.types & INSTANCE != 0
    }

    fn has(&self, fields: u32) -> bool {
        self.fields & fields == fields
    }

    fn any(&self, fields: u32) -> bool {
        self.fields & fields != 0
    }

    fn count(&self) -> usize {
        self.different.iter().flatten().count()
    }

    fn note(&mut self, field: Text) {
        if !self.different.contains(&Some(field))
            && let Some(free) = self.different.iter_mut().find(|seen| seen.is_none())
        {
            *free = Some(field);
        }
    }
}

/// The names a variable is given where it is stored.
#[derive(Default)]
struct Said {
    stored: Agreed<String>,
    /// Under a key that says too little.
    vague: Agreed<String>,
    callback: Agreed<String>,
}

impl Said {
    fn stored_under(&mut self, key: &str) {
        match words::of_key(key) {
            Ok(name) => self.stored.note(name),
            Err(Some(name)) => self.vague.note(name),
            Err(None) => {}
        }
    }
}

/// Records of Roblox that are known by the fields they have.
fn fields(shape: &Shape, best: &mut Best) {
    if shape.of_instance() {
        return;
    }
    let input = shape.has(INPUT | INPUT_MORE);
    let tween = shape.has(REPEATS | REVERSES) && shape.any(TIMES | STYLE)
        || shape.has(STYLE | DIRECTION) && shape.any(TIMES | REPEATS);
    match (input, tween) {
        (true, false) => best.offer("input", 61),
        (false, true) => best.offer("tweenInfo", 61),
        (false, false) => {}
        // Parts of both: none of them.
        (true, true) => best.offer("data", 61),
    }
    // Nothing else has these three, and little else only the others.
    if shape.has(RED | GREEN | BLUE) {
        best.offer("color", 45);
    }
    let axes = (shape.fields & (AXIS_X | AXIS_Y | AXIS_Z)).count_ones();
    if axes > 1 && shape.axes && !shape.written && !shape.scalar() {
        best.offer("vector", 23);
    }
}

impl<'t> Namer<'t> {
    pub(super) fn string(&self, value: Id) -> Option<&'t str> {
        match self.bare(value) {
            Expr::String(text) => Some(self.text(text)),
            _ => None,
        }
    }

    /// Offers all names the uses of a variable give it.
    pub(super) fn used(&self, local: Local, best: &mut Best) {
        let binding = &self.census.bindings[local.index()];
        let parameter = matches!(binding.home, Home::Parameter(_));
        let mut shape = Shape { titled: true, axes: true, ..Shape::default() };
        let mut said = Said::default();
        let mut argument = Agreed::Unseen;
        let mut checked = Agreed::Unseen;
        let mut classes = Vec::new();
        let (mut optional, mut read, mut texts) = (0, 0, 0);
        let mut owners = Agreed::Unseen;
        let (mut parent, mut like, mut one_of) = (false, Agreed::Unseen, Agreed::Unseen);
        for &used in self.census.uses(local) {
            shape.more = shape.more || parameter && !self.reckons(used);
            match used.kind {
                Kind::Inner => {
                    shape.inner |= used.slot;
                    // What a constructor is given for an object are its options.
                    optional += u32::from(match usize::from(used.slot) {
                        uses::OPTIONAL => true,
                        uses::GIVEN => parameter && self.constructs(FnId(used.function)),
                        _ => false,
                    });
                }
                Kind::Added => {
                    shape.added = true;
                    shape.timed |= words::timer(self.text(used.text()));
                }
                Kind::Field | Kind::FieldSet => {
                    if let Expr::Field { name, .. } = self.tree.expr(used.node) {
                        let text = self.text(name);
                        let titled = text.starts_with(words::upper);
                        if titled && let Some(owner) = api::owner(text) {
                            owners.note(owner);
                        }
                        shape.titled &= titled;
                        let field = field(text);
                        shape.fields |= field;
                        shape.axes &= field & (AXIS_X | AXIS_Y | AXIS_Z) != 0;
                        shape.note(name);
                    }
                    shape.written |= used.kind == Kind::FieldSet;
                    read += 1;
                }
                Kind::Index | Kind::IndexSet => {
                    shape.indexed = true;
                    if let Expr::Index { key, .. } = self.tree.expr(used.node) {
                        shape.counted |= match self.bare(key) {
                            Expr::Number(_) => true,
                            Expr::Local(key) => matches!(self.census.bindings[key.index()].home, Home::Counter(_)),
                            _ => false,
                        };
                    }
                }
                Kind::Key => shape.key = true,
                Kind::Operand if self.meets_a_text(used) => texts += 1,
                Kind::Operand if let Some(name) = self.met(used) => like.note(name),
                // `items[key] = x`.
                Kind::Item if let Expr::Index { base, .. } = self.tree.expr(used.node) => one_of.note(self.one_of(base)),
                Kind::Operand if self.meets_a_vector(used) => {
                    shape.more = true;
                    best.offer("vector", 22);
                }
                // Whose hours are asked for.
                Kind::Operand
                    if matches!(self.tree.expr(used.node), Expr::Binary { op: Binary::Div | Binary::IDiv, right, .. }
                        if used.slot == 0 && matches!(self.bare(right), Expr::Number(3600.0 | 86400.0))) =>
                {
                    best.offer("seconds", 35);
                }
                // `now - lastTime < x`.
                Kind::Operand if self.bounds_a_time(used) => best.offer("duration", 42),
                Kind::Callee => shape.called = true,
                Kind::Length => shape.measured = true,
                // `in next, x` goes over the second.
                Kind::Iterated => shape.iterated |= used.slot < 2,
                Kind::TypeTest => shape.types |= tested_type(self.text(used.text())),
                Kind::Receiver => {
                    let Expr::Method { name, .. } = self.tree.expr(used.node) else { continue };
                    let name = self.text(name);
                    let first = self.arguments(used.node).first().copied();
                    if let Some(owner) = api::owner(name) {
                        owners.note(owner);
                    }
                    shape.instance |= api::of_instance(name);
                    shape.string |= api::of_string(name);
                    shape.object |= !api::of_instance(name) && !api::of_string(name) && !api::of_value(name);
                    match name {
                        "IsA" => classes.extend(first.and_then(|first| self.string(first))),
                        "New" if first.is_some_and(|first| self.string(first).is_some()) => best.offer("scope", 50),
                        // What takes a function or a new thing to keep cleans up.
                        "Add"
                            if first.is_some_and(|first| {
                                matches!(self.bare(first), Expr::Function(_) | Expr::Call { .. } | Expr::Method { .. })
                            }) =>
                        {
                            best.offer("maid", 41)
                        }
                        _ => {
                            if let Some((name, rank)) = api::receiver(name) {
                                best.offer(name, rank);
                            }
                        }
                    }
                }
                Kind::Argument => {
                    if used.slot != 0 && self.callee(used.node) == Some(("table", "insert")) {
                        one_of.note(self.one_of(self.arguments(used.node)[0]));
                    }
                    let word = self.passed(local, used, &mut shape, &mut said, best);
                    if !word.is_empty() {
                        argument.note(word);
                    }
                }
                Kind::Stored => {
                    let key = self.text(used.text());
                    if callback_key(key) && !used.has(THROUGH) {
                        said.callback.note(key.to_owned());
                    }
                    if key == "Parent" {
                        parent = true;
                    } else if key != "__index" {
                        said.stored_under(key);
                    }
                }
                Kind::Defaulted => {
                    shape.defaults |= match self.bare(used.node) {
                        Expr::Number(_) => NUMBER,
                        Expr::String(_) => STRING,
                        Expr::Table { items } if items.is_empty() => TABLE,
                        _ => 0,
                    };
                }
                Kind::Checked => {
                    if let Some(said) = words::of_message(self.text(used.text())) {
                        checked.note(said);
                    }
                }
                Kind::Limit => match self.tree.stmts[used.node.index()] {
                    _ if used.slot == 0 => {}
                    Stmt::Count { .. } if used.slot == 2 => best.offer("step", 30),
                    Stmt::Count { from, step, .. } if self.bare(from) == Expr::Number(1.0) && step == NONE => {
                        best.offer("count", 30)
                    }
                    _ => best.offer("limit", 30),
                },
                _ => {}
            }
        }
        if let Some(owner) = owners.on()
            && !shape.object
            && !matches!(self.is(binding.only), Is::Table)
        {
            // The parent of a script is its tool, if tools alone have what is
            // used of it.
            let place = best.0.as_ref().is_some_and(|own| matches!(&*own.name, "parent" | "child" | "descendant"));
            best.offer(owner, if place { own::PARENT + 1 } else { 35 });
        }
        shape.optional = optional > 1 && optional * 2 >= read;
        if let Some((name, rank)) = checked.on()
            && parameter
        {
            best.offer(name, rank);
        }
        let nameless = self.function_in(local).is_some_and(|function| self.tree.functions[function.index()].name == 0);
        if let Some(name) = said.callback.on()
            && (parameter || nameless)
        {
            best.offer(name, 62);
        }
        self.classes(local, &classes, best);
        if parent && said.stored == Agreed::Unseen && said.vague == Agreed::Unseen {
            // What a thing is the parent of says little of a variable that
            // holds it.
            best.offer("parent", if parameter { 48 } else { 21 });
        }
        if said.stored == Agreed::Unseen
            && let Some(name) = said.vague.on()
        {
            best.offer(name, if parameter { SETTLED - 1 } else { 31 });
        }
        if let Some(name) = said.stored.on() {
            best.offer(name, 48);
        }
        if let Some(name) = one_of.on().flatten() {
            best.offer(name, 35);
        }
        if let Some(name) = like.on() {
            best.offer(name, 33);
        }
        // A name of something is no Instance, whatever else is said of it.
        if let Some(word) = argument.on()
            && !shape.of_instance()
            && shape.types.count_ones() < 2
            // What has fields may be unpacked too, but is no list; but for the
            // `n` of `table.pack`.
            && !(word == "list" && shape.different.iter().flatten().any(|&field| self.text(field) != "n"))
        {
            let kind = matches!(word, "list" | "value" | "text" | "callback" | "instance");
            best.offer(
                word,
                match binding.home {
                    Home::Each(..) | Home::Counter(_) => 50,
                    Home::Local { .. } if kind => 32,
                    // What the calls pass says which one.
                    _ if kind => SETTLED - 1,
                    _ => 43,
                },
            );
        }
        fields(&shape, best);
        if parameter {
            self.kind(local, &shape, best);
        } else {
            if shape.any(SCREEN) && self.like_an_instance(local) {
                let table = matches!(self.is(binding.only), Is::Table);
                best.offer(if table { "props" } else { "guiObject" }, 34);
            }
            if shape.instance && !shape.string {
                best.offer("instance", 34);
            }
            if shape.called {
                best.offer("fn", 18);
            }
            if shape.key && self.only_looks_up(local) {
                best.offer(if self.is_number(self.census.bindings[local.index()].only) { "index" } else { "key" }, 18);
            }
        }
        if texts > 1 {
            // What a call answers is no kind of thing.
            let answer = matches!(self.is(binding.only), Is::Call { .. } | Is::Method { .. });
            best.offer(if answer { "result" } else { "kind" }, 19);
        }
        if best.rank() < TYPE
            && let Some(word) = self.type_word(local)
        {
            best.offer(word, TYPE);
        }
    }

    /// The documented word for the place a variable is passed at, `""` for
    /// none; and what else the call says of it.
    fn passed(&self, local: Local, used: Use, shape: &mut Shape, said: &mut Said, best: &mut Best) -> &'static str {
        let slot = usize::from(used.slot);
        let words: &[&'static str] = match self.tree.expr(used.node) {
            Expr::Method { object, name, count, .. } => match self.text(name) {
                "SetAttribute" if slot == 1 => {
                    if let Some(key) = self.string(self.arguments(used.node)[0]) {
                        said.stored_under(key);
                    }
                    &[]
                }
                "Connect" | "Once" | "ConnectParallel" if slot == 0 => {
                    if let Is::Field { key, .. } = self.is(object)
                        && let Some(event) = words::kept(key)
                    {
                        said.callback.note("on".to_owned() + &words::capitalized(&event));
                    }
                    &[]
                }
                "Create" if count == 3 && own::tweens(self, used.node, object) => &["instance", "tweenInfo", "goal"],
                name => {
                    // `label:SetColor(x)`.
                    if count == 1
                        && let Some(set) = words::of_setter(name)
                    {
                        said.stored_under(&set);
                    }
                    api::method_arguments(name, count.into())
                }
            },
            Expr::Call { callee, count, .. } => {
                let Some((library, name)) = own::member(self, callee) else { return "" };
                let global = library.is_empty();
                shape.probed |= global && matches!(name, "typeof" | "type");
                if count == 1
                    && !global
                    && let Some(set) = words::of_setter(name)
                {
                    said.stored_under(&set);
                }
                if matches!(name, "error" | "warn" | "Error" | "Warn") && count == 1 {
                    return "message";
                }
                shape.iterated |= slot == 0 && global && matches!(name, "pairs" | "next" | "ipairs");
                shape.string |= slot == 0 && library == "string" && api::of_string(name);
                // Loaded by what some call passes as text, it is a name.
                let loads = global && name == "require"
                    || global
                        && name == "pcall"
                        && slot == 1
                        && self.is(self.arguments(used.node)[0]) == Is::Global("require");
                if loads && self.told[local.index()] {
                    best.offer("name", 43);
                }
                match name {
                    "innerScope" => &["outerScope"],
                    "deriveScope" | "doCleanup" => &["scope"],
                    "peek" => &["state"],
                    _ => api::library_arguments(library, name, count.into()),
                }
            }
            _ => &[],
        };
        words.get(slot).copied().unwrap_or_default()
    }

    /// The classes a variable is tested for: the one, what several have in
    /// common, or only that it is an Instance.
    fn classes(&self, local: Local, classes: &[&str], best: &mut Best) {
        let Some((&first, rest)) = classes.split_first() else { return };
        if rest.iter().all(|class| words::of_class(class) == words::of_class(first)) {
            if let Some(name) = words::of_class(first) {
                best.offer(name, 55);
            }
        } else if rest.iter().all(|class| words::family(class) == words::family(first)) {
            best.offer(words::family(first).to_owned(), 56);
        } else {
            let child = match self.census.bindings[local.index()].home {
                Home::Each(statement, 1) => self.children(statement),
                _ => None,
            };
            best.offer(child.unwrap_or("instance"), if child.is_some() { 56 } else { 41 });
        }
    }

    /// Whether a use takes a variable for a number.
    pub(super) fn reckons(&self, used: Use) -> bool {
        match used.kind {
            Kind::Operand => !matches!(
                self.tree.expr(used.node),
                Expr::Binary { op: Binary::Equal | Binary::NotEqual | Binary::Concat, .. }
            ),
            Kind::Update | Kind::Added | Kind::Limit => true,
            Kind::Argument => matches!(self.callee(used.node), Some(("math", _))),
            _ => false,
        }
    }

    /// Whether a variable has nothing but what every Instance or thing on a
    /// screen has.
    pub(super) fn like_an_instance(&self, local: Local) -> bool {
        let mut members = self.census.uses(local).iter().filter_map(|used| match self.done(*used) {
            Expr::Field { name, .. } => {
                Some(field(self.text(name)) & (ONLY_INSTANCE | PARENT | PROPERTY | CFRAME | PLACED | SCREEN) != 0)
            }
            Expr::Method { name, .. } if used.kind == Kind::Receiver => Some(api::of_instance(self.text(name))),
            _ => None,
        });
        members.next() == Some(true) && members.all(|of_instance| of_instance)
    }

    fn constructs(&self, function: FnId) -> bool {
        matches!(self.function_name(function), Some("new" | "New" | "create" | "Create" | "__init" | "init" | "constructor"))
    }

    /// `x == "Sword"`.
    pub(super) fn meets_a_text(&self, used: Use) -> bool {
        let Expr::Binary { op: Binary::Equal | Binary::NotEqual, left, right } = self.tree.expr(used.node) else {
            return false;
        };
        matches!(self.bare(if used.slot == 0 { right } else { left }), Expr::String(_))
    }

    /// `x == input.KeyCode`, `x == Enum.KeyCode.E`: a key code.
    fn met(&self, used: Use) -> Option<String> {
        let Expr::Binary { op: Binary::Equal | Binary::NotEqual, left, right } = self.tree.expr(used.node) else {
            return None;
        };
        let other = if used.slot == 0 { right } else { left };
        let key = match self.is(other) {
            Is::Field { base, key } => match self.is(base) {
                Is::Field { base, key } if self.is(base) == Is::Global("Enum") => key,
                _ if self.is_handle(base) => return None,
                _ => key,
            },
            Is::Method { name: "GetAttribute", .. } => self.string(self.argument(other, 0)?)?,
            _ => return None,
        };
        words::of_key(key).ok()
    }

    /// What one of the things in a collection is called.
    fn one_of(&self, collection: Id) -> Option<String> {
        let many = own::collection(self, collection).filter(|many| !words::bare_collection(many))?;
        // `cleanupTable` holds no cleanup.
        let of_many = |one: &str| words::plural(one).is_some_and(|all| many.to_ascii_lowercase().contains(&all.to_ascii_lowercase()));
        words::element(&many).filter(|one| !super::weak(one) && of_many(one))
    }

    /// `x + Vector3.new(...)`.
    fn meets_a_vector(&self, used: Use) -> bool {
        let Expr::Binary { op: Binary::Add | Binary::Sub, left, right } = self.tree.expr(used.node) else {
            return false;
        };
        let other = if used.slot == 0 { right } else { left };
        match self.bare(other) {
            Expr::Vector(_) => true,
            Expr::Call { .. } => {
                matches!(self.callee(other), Some(("Vector3" | "Vector2", "new") | ("vector", "create")))
            }
            _ => false,
        }
    }

    fn bounds_a_time(&self, used: Use) -> bool {
        let Expr::Binary { op: Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual, left, right } =
            self.tree.expr(used.node)
        else {
            return false;
        };
        let other = if used.slot == 0 { right } else { left };
        match self.bare(other) {
            Expr::Binary { op: Binary::Sub, left, right } => {
                self.clock(left, 0).is_some_and(|clock| self.clock(right, 0) == Some(clock))
            }
            Expr::Local(other) => self.name(other).0 == "elapsed",
            _ => false,
        }
    }

    fn is_number(&self, value: Id) -> bool {
        match self.is(value) {
            Is::Binary(op, ..) => op > Binary::Concat,
            Is::Length(_) => true,
            Is::Call { .. } => matches!(self.callee(value), Some(("math", _))),
            _ => false,
        }
    }

    fn only_looks_up(&self, local: Local) -> bool {
        self.census.uses(local).iter().all(|used| matches!(used.kind, Kind::Set | Kind::Key | Kind::Tested))
    }

    /// The kind of thing a parameter is that nothing names.
    fn kind(&self, local: Local, shape: &Shape, best: &mut Best) {
        if !shape.more {
            self.number(local, shape, best);
        }
        let typed = shape.types & (STRING | NUMBER);
        if shape.types.count_ones() > 1 {
            let callable = shape.called && shape.types & !(FUNCTION | TABLE) == 0 && !shape.instance;
            return best.offer(if callable { "callback" } else { "value" }, 34);
        }
        if shape.any(CHARACTER) || shape.has(USER_ID | DISPLAY_NAME) {
            return best.offer("player", 44);
        }
        if shape.probed && shape.types == 0 {
            return best.offer("value", 34);
        }
        if shape.instance {
            if typed == 0 {
                best.offer("instance", 34);
            }
            return;
        }
        if shape.types & INSTANCE != 0 {
            return best.offer("instance", 34);
        }
        if shape.types & FUNCTION != 0 {
            return best.offer("callback", 32);
        }
        if shape.any(KEYPOINTS) {
            best.offer("sequence", 40);
        }
        if shape.defaults == TABLE || shape.optional && !shape.written && !shape.object {
            best.offer("options", 33);
        }
        if shape.any(SCREEN) && self.like_an_instance(local) {
            best.offer("guiObject", 34);
        }
        // A thing on a screen, or a table of its parts, which have names like
        // `Title`.
        if shape.inner & uses::SCREEN as u8 != 0 && !shape.object && !shape.written && shape.titled {
            best.offer("gui", 33);
        }
        let sequence = shape.measured || shape.counted;
        if !shape.scalar()
            && shape.defaults == 0
            && !sequence
            && (shape.any(ONLY_INSTANCE) || shape.has(PARENT | PROPERTY) || shape.has(CFRAME | PLACED))
        {
            best.offer("instance", 34);
        }
        if shape.scalar() {
            return best.offer("value", 32);
        }
        if shape.count() == 0 && (sequence || shape.iterated) {
            best.offer(if sequence { "list" } else { "items" }, 32);
        }
        if shape.called {
            return best.offer("callback", 31);
        }
        // The bytecode records only types that are no tables.
        let typed = self.type_word(local).is_some() || self.annotation(local).is_some();
        if !typed && !sequence && !shape.iterated {
            if shape.object {
                best.offer("object", 28);
            }
            if !shape.axes && shape.count() >= if shape.written { 2 } else { 3 } {
                let (word, own) = if shape.written { ("state", STATE) } else { ("data", DATA) };
                best.offer(if shape.any(own) { "object" } else { word }, 27);
            }
        }
        if shape.key && shape.count() == 0 && !shape.indexed {
            best.offer("key", 18);
        }
    }

    /// A parameter that is only reckoned with.
    fn number(&self, local: Local, shape: &Shape, best: &mut Best) {
        let function = FnId(self.census.bindings[local.index()].function);
        let name = self.function_name(function).unwrap_or_default();
        let parameters = &self.tree.bindings[self.tree.functions[function.index()].parameters.range()];
        let alone = parameters.len() == 1;
        if shape.timed {
            best.offer("dt", 42);
        } else if words::steps(name) && parameters.last() == Some(&local) && (shape.added || self.scales(local)) {
            best.offer("dt", 36);
        } else if words::eases(name) && (alone || self.is_share(local)) {
            // Everybody calls it that, whatever is passed.
            best.offer("t", if alone { 36 } else { 45 });
        } else if shape.added {
            best.offer("amount", 30);
        } else if alone {
            // What the calls pass is no `x`.
            best.own(Some(Own { name: "x".into(), rank: 17, noun: false }));
        }
    }

    fn scales(&self, local: Local) -> bool {
        self.census.uses(local).iter().any(|&used| matches!(self.done(used), Expr::Binary { op: Binary::Mul, .. }))
    }

    /// `1 - x`: a share of something, and the rest of it.
    fn is_share(&self, local: Local) -> bool {
        self.census.uses(local).iter().any(|&used| {
            matches!(self.done(used), Expr::Binary { op: Binary::Sub, left, .. }
                if used.slot == 1 && self.bare(left) == Expr::Number(1.0))
        })
    }

    /// What the function says of its parameter: the event it is connected to,
    /// the metamethod it is, the call it is passed to.
    pub(super) fn parameter(&self, local: Local, index: usize, best: &mut Best) {
        let binding = &self.census.bindings[local.index()];
        let id = FnId(binding.function);
        let function = &self.tree.functions[id.index()];
        let parameters = &self.tree.bindings[function.parameters.range()];
        let place = self.census.functions[id.index()].place;
        let name = self.function_name(id).unwrap_or_default();
        let event = self.events[id.index()];
        if event != NONE
            && let Expr::Method { object, .. } = self.tree.expr(event)
        {
            let words = match self.is(object) {
                Is::Field { key, .. } => api::event_parameters(key),
                Is::Method { name, .. } => api::signal_parameters(name),
                _ => &[],
            };
            if let Some(word) = words.get(index).filter(|word| !word.is_empty()) {
                best.offer(*word, 50);
            }
        }
        // `{ FocusLost = function(enterPressed) ... end }`.
        if let Place::Entry(..) = place
            && let Some(word) = api::event_parameters(name).get(index).filter(|word| !word.is_empty())
            && !self.census.uses(local).iter().any(|used| matches!(used.kind, Kind::Field | Kind::FieldSet))
        {
            best.offer(*word, SETTLED - 1);
        }
        let meta: &[&str] = match name {
            "__index" => &["self", "key"],
            "__newindex" => &["self", "key", "value"],
            "__eq" | "__lt" | "__le" | "__add" | "__sub" | "__mul" | "__div" | "__idiv" | "__mod" | "__pow"
            | "__concat" => &["a", "b"],
            _ => &[],
        };
        if let Some(word) = meta.get(index).filter(|word| **word != "self") {
            best.offer(*word, 50);
        }
        if let Place::Argument(call, slot) = place {
            let maker = match self.tree.expr(call) {
                Expr::Method { name, .. } => self.text(name),
                Expr::Call { callee, .. } => match self.is(callee) {
                    Is::Field { key: "sort", .. } => {
                        if let Some(word) = ["a", "b"].get(index) {
                            best.offer(*word, 45);
                        }
                        ""
                    }
                    Is::Field { key, .. } => key,
                    _ => self.called(callee).map_or("", |(name, _)| name),
                },
                _ => "",
            };
            // `List.filter(players, function(player)`.
            if index == 0
                && slot != 0
                && matches!(self.tree.expr(call), Expr::Call { .. })
                && goes_over(maker)
                && let Some(one) = own::collection(self, self.arguments(call)[0])
            {
                match words::bare_collection(&one) {
                    true => best.offer("item", 26),
                    false => best.own(words::element(&one).map(|name| Own { name: name.into(), rank: 46, noun: true })),
                }
            }
            let words: &[&str] = match maker {
                "Computed" => &["use", "scope"],
                "ForPairs" => &["use", "scope", "key", "value"],
                "ForKeys" => &["use", "scope", "key"],
                "ForValues" => &["use", "scope", "value"],
                _ => &[],
            };
            // `use` is what the first is used for: called, no more.
            if usize::from(slot) + 1 == self.arguments(call).len()
                && let Some(word) = words.get(index)
                && !self.census.uses(parameters[0]).iter().any(|used| {
                    matches!(
                        used.kind,
                        Kind::Field | Kind::FieldSet | Kind::Index | Kind::IndexSet | Kind::Iterated | Kind::Receiver
                    )
                })
            {
                best.offer(*word, 46);
            }
        }
        if index == 0 && self.component(id, local, name) {
            best.offer("props", 50);
        }
        if let [first, second] = *parameters
            && self.alike(first, second)
        {
            best.own(Some(Own { name: ["a", "b"][index].into(), rank: 35, noun: false }));
        }
        if let &[from, to, share] = parameters
            && self.blends(id, from, to, share)
        {
            best.offer(["a", "b", "t"][index], 46);
        }
        if let Some(name) = words::of_setter(name)
            && index + 1 == parameters.len()
            && parameters.len() <= 2
        {
            best.offer(name, 25);
        }
    }

    /// Whether a function renders an element from the record it is passed.
    fn component(&self, function: FnId, local: Local, name: &str) -> bool {
        if !self.census.functions[function.index()].renders {
            return false;
        }
        let mut shape = Shape::default();
        for used in self.census.uses(local) {
            match used.kind {
                Kind::Field if let Expr::Field { name, .. } = self.tree.expr(used.node) => shape.note(name),
                Kind::Callee | Kind::Index | Kind::IndexSet | Kind::Iterated | Kind::FieldSet | Kind::Receiver => {
                    return false;
                }
                _ => {}
            }
        }
        shape.count() >= 3 || shape.count() != 0 && words::type_like(name)
    }

    /// Whether the same is done with both of two parameters: they are two of a
    /// kind, and nothing tells which is which.
    fn alike(&self, first: Local, second: Local) -> bool {
        let uses = |local| {
            let mut uses = Vec::new();
            for used in self.census.uses(local) {
                let what = match (used.kind, self.done(*used)) {
                    (Kind::Set | Kind::Update | Kind::Callee, _) => return None,
                    (Kind::Operand, Expr::Binary { op, .. }) => op as u32,
                    (Kind::Field | Kind::FieldSet, Expr::Field { name, .. })
                    | (Kind::Receiver, Expr::Method { name, .. })
                    | (Kind::Argument, Expr::Method { name, .. }) => name.0,
                    (Kind::Argument, Expr::Call { callee, .. }) => match self.bare(callee) {
                        Expr::Local(callee) => callee.0,
                        Expr::Global(name) | Expr::Field { name, .. } => name.0,
                        _ => return None,
                    },
                    _ => 0,
                };
                uses.push((used.kind as u8, what));
            }
            uses.sort_unstable();
            Some(uses)
        };
        uses(first).is_some_and(|done| !done.is_empty() && uses(second) == Some(done))
            && self.type_word(first) == self.type_word(second)
            && self.annotation(first) == self.annotation(second)
    }

    /// `return a + (b - a) * t`.
    fn blends(&self, function: FnId, from: Local, to: Local, share: Local) -> bool {
        let is = |id, local| self.local(id) == Some(local);
        self.census.returns(function).iter().any(|(_, values)| {
            let &[value] = self.tree.list(*values) else { return false };
            let Expr::Binary { op: Binary::Add, left, right } = self.bare(value) else { return false };
            let Expr::Binary { op: Binary::Mul, left: way, right: part } = self.bare(right) else { return false };
            let (way, part) = if is(way, share) { (part, way) } else { (way, part) };
            is(left, from) && is(part, share)
                && matches!(self.bare(way), Expr::Binary { op: Binary::Sub, left, right }
                    if is(left, to) && is(right, from))
        })
    }

    /// The expression a variable is an operand of. Other uses have a statement,
    /// a variable or a text for a node.
    pub(super) fn done(&self, used: Use) -> Expr {
        match used.kind {
            Kind::Operand | Kind::Field | Kind::FieldSet | Kind::Receiver | Kind::Argument => self.tree.expr(used.node),
            _ => Expr::Nil,
        }
    }

    /// The thing a `for ... in` goes over, behind `pairs`.
    pub(super) fn iterated(&self, statement: u32) -> Option<Id> {
        let Stmt::Each { values, .. } = self.tree.stmts[statement as usize] else { return None };
        let values = self.tree.list(values);
        Some(match self.callee(values[0]) {
            Some(("", "pairs" | "ipairs" | "next")) => *self.arguments(values[0]).first()?,
            _ if values.len() > 1 && own::member(self, values[0]) == Some(("", "next")) => values[1],
            _ => values[0],
        })
    }

    fn children(&self, statement: u32) -> Option<&'static str> {
        match self.is(self.iterated(statement)?) {
            Is::Method { name: "GetChildren", .. } => Some("child"),
            Is::Method { name: "GetDescendants", .. } => Some("descendant"),
            _ => None,
        }
    }

    pub(super) fn element(&self, local: Local, statement: u32, index: u16, best: &mut Best) {
        let Stmt::Each { values, .. } = self.tree.stmts[statement as usize] else { return };
        let first = self.tree.list(values)[0];
        if index == 0 {
            let counts = self.callee(first) == Some(("", "ipairs"))
                || self.children(statement).is_some()
                || self.census.uses(local).iter().any(|used| {
                    used.kind == Kind::Operand
                        && matches!(self.tree.expr(used.node),
                    Expr::Binary { op, .. } if !matches!(op, Binary::Equal | Binary::NotEqual | Binary::Concat))
                });
            best.offer(if counts { "i" } else { "k" }, 30);
        }
        if index != 1 {
            return;
        }
        if let Some(child) = self.children(statement) {
            best.offer(child, 45);
        } else if let Some(over) = self.iterated(statement)
            && let Some(collection) = own::collection(self, over)
        {
            if words::bare_collection(&collection) {
                best.offer("item", 26);
            } else if let Some(name) = words::element(&collection) {
                best.offer(name, 47);
            }
        }
    }

    /// Whether a variable is tested in an `if` that leaves at once.
    pub(super) fn guards(&self, used: Use) -> bool {
        used.kind == Kind::Tested && used.has(LEAVES)
    }
}
