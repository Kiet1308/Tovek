//! What a variable is for, told by what is done with it: the field it is
//! stored under, the argument it fills, the methods it has. A rule speaks only
//! when all uses it looks at agree, and a word that only tells the kind of
//! thing (`list`, `callback`) stands below everything that names it.

use super::{
    Agreed, Best, Namer, SETTLED, api,
    kinds::{self, can_be},
    own::{self, Is, TYPE, Values},
    pool::{CAPITALIZED, LEGAL, Own, Pool, Word},
    uses::{self, Home, Kind, LEAVES, Place, THROUGH, Use, any},
    vocabulary::{self as w, KNOWN},
    words,
};
use crate::{
    deserializer::function::LBC_TYPE_BOOLEAN,
    engine::tree::{Binary, Expr, FnId, Id, Local, NONE, Stmt, Text, Tree},
};

/// `onClose`, `setVisible`: a field that takes a function to call.
fn callback_key(pool: &Pool, key: Word) -> bool {
    let text = pool.str(key);
    pool.is(key, LEGAL)
        && ["on", "set"].iter().any(|verb| text.strip_prefix(verb).is_some_and(|rest| rest.starts_with(words::upper)))
}

/// The things a type test can tell apart.
fn tested_type(name: Word) -> u8 {
    match name {
        w::nil => 0,
        w::string => STRING,
        w::number => NUMBER,
        w::Instance => INSTANCE,
        w::function => FUNCTION,
        w::table => TABLE,
        w::ColorSequence | w::NumberSequence => SEQUENCE,
        _ => 32,
    }
}
const STRING: u8 = 1;
const NUMBER: u8 = 2;
const INSTANCE: u8 = 4;
const FUNCTION: u8 = 8;
const TABLE: u8 = 16;
const SEQUENCE: u8 = 64;

/// What a field says of the thing that has it.
fn field(name: Word) -> u32 {
    static FIELDS: [u32; KNOWN.len()] = {
        let (mut fields, mut at) = ([0; KNOWN.len()], 0);
        while at < fields.len() {
            fields[at] = says(Word(at as u32));
            at += 1;
        }
        fields
    };
    const fn says(name: Word) -> u32 {
        match name {
            w::Character => CHARACTER,
            w::UserId => USER_ID,
            w::DisplayName => DISPLAY_NAME,
            w::Keypoints => KEYPOINTS,
            w::Archivable | w::AncestryChanged | w::ChildAdded | w::ChildRemoved | w::DescendantAdded | w::DescendantRemoving
            | w::Destroying | w::PrimaryPart | w::AssemblyLinearVelocity | w::AssemblyAngularVelocity | w::Humanoid => {
                ONLY_INSTANCE
            }
            w::Visible | w::Text => SCREEN | PROPERTY,
            name if api::is_drawn(name) => SCREEN,
            w::ClassName => ONLY_INSTANCE | PROPERTY,
            w::Parent => PARENT,
            w::CFrame => PROPERTY | CFRAME,
            w::Position | w::Size => PROPERTY | PLACED,
            w::Name | w::Anchored | w::Transparency | w::Enabled | w::Color | w::Material | w::CanCollide | w::Adornee
            | w::Orientation | w::Rotation | w::Velocity | w::Massless | w::CanQuery | w::CanTouch => PROPERTY,
            w::UserInputType => INPUT,
            w::UserInputState | w::KeyCode => INPUT_MORE,
            w::RepeatCount => REPEATS,
            w::Reverses => REVERSES,
            w::Time | w::DelayTime => TIMES,
            w::EasingStyle => STYLE,
            w::EasingDirection => DIRECTION,
            w::state => STATE,
            w::data => DATA,
            w::R => RED,
            w::G => GREEN,
            w::B => BLUE,
            w::X | w::x => AXIS_X,
            w::Y | w::y => AXIS_Y,
            w::Z | w::z => AXIS_Z,
            name if api::of_effect(name) => EFFECT,
            _ => 0,
        }
    }
    FIELDS.get(name.0 as usize).copied().unwrap_or(0)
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
/// Emitters, beams and joints have it.
const EFFECT: u32 = 1 << 25;
/// What every Instance or thing on a screen may have.
const OF_INSTANCE: u32 = ONLY_INSTANCE | PARENT | PROPERTY | CFRAME | PLACED | SCREEN;

/// Everything the uses of one variable say of the kind of thing it is.
#[derive(Default)]
struct Shape {
    fields: u32,
    /// The first different fields; no rule counts further.
    different: Fields,
    types: u8,
    /// The type it is asked for first, and whether it is for another one too:
    /// `CFrame` and `Vector3` are one bit and two kinds.
    asked: Option<Text>,
    mixed: bool,
    defaults: u8,
    instance: bool,
    string: bool,
    /// Has a method no Instance, string or value type of Roblox has; or one
    /// that only one class has.
    object: bool,
    special: bool,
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
    /// It has a field no emitter, beam, joint or light has.
    custom: bool,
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

    #[cold]
    fn test(&mut self, name: Word, text: Text) {
        self.types |= tested_type(name);
        // What is asked first of anything the host makes is no kind.
        if !matches!(name, w::nil | w::userdata) {
            self.mixed |= *self.asked.get_or_insert(text) != text;
        }
    }

    fn any(&self, fields: u32) -> bool {
        self.fields & fields != 0
    }
}

/// The first three different ones of some fields.
#[derive(Default)]
struct Fields([Option<Text>; 3]);

impl Fields {
    fn note(&mut self, field: Text) {
        if !self.0.contains(&Some(field))
            && let Some(free) = self.0.iter_mut().find(|seen| seen.is_none())
        {
            *free = Some(field);
        }
    }

    fn count(&self) -> usize {
        self.0.iter().flatten().count()
    }
}

/// The names a variable is given where it is stored.
#[derive(Default)]
struct Said {
    stored: Agreed<Word>,
    /// Under a key that says too little.
    vague: Agreed<Word>,
    callback: Agreed<Word>,
}

impl Said {
    fn stored_under(&mut self, pool: &mut Pool, key: Word) {
        match pool.of_key(key) {
            Ok(name) => {
                // Stored as `Part0` and as `Part1` it is a part.
                let stem = pool.uncounted(name);
                match self.stored {
                    Agreed::On(seen) if seen != name && pool.uncounted(seen) == stem => self.stored = Agreed::On(stem),
                    _ => self.stored.note(name),
                }
            }
            Err(Some(name)) => self.vague.note(name),
            Err(None) => {}
        }
    }
}

/// What a `for ... in` goes over.
#[derive(Clone, Copy)]
pub(super) struct Walked {
    statement: u32,
    over: Option<Id>,
    child: Option<Word>,
}

impl Walked {
    pub const NOTHING: Self = Self { statement: u32::MAX, over: None, child: None };
}

/// Records of Roblox that are known by the fields they have.
fn fields(shape: &Shape, best: &mut Best) {
    if shape.fields == 0 || shape.of_instance() {
        return;
    }
    let input = shape.has(INPUT | INPUT_MORE);
    let tween = shape.has(REPEATS | REVERSES) && shape.any(TIMES | STYLE)
        || shape.has(STYLE | DIRECTION) && shape.any(TIMES | REPEATS);
    match (input, tween) {
        (true, false) => best.offer(w::input, 61),
        (false, true) => best.offer(w::tweenInfo, 61),
        (false, false) => {}
        // Parts of both: none of them.
        (true, true) => best.offer(w::data, 61),
    }
    // Nothing else has these three, and little else only the others.
    if shape.has(RED | GREEN | BLUE) {
        best.offer(w::color, 45);
    }
    let axes = (shape.fields & (AXIS_X | AXIS_Y | AXIS_Z)).count_ones();
    if axes > 1 && shape.axes && !shape.written && !shape.scalar() {
        best.offer(w::vector, 23);
    }
}

/// The kinds of uses that say nothing of a variable.
const SILENT: uses::Kinds = any(&[
    Kind::Set,
    Kind::Update,
    Kind::Copied,
    Kind::Returned,
    Kind::Tested,
    Kind::Imports,
    Kind::Other,
]);
/// The kinds that may take a variable for a number.
const RECKONING: uses::Kinds =
    any(&[Kind::Operand, Kind::Update, Kind::Added, Kind::Limit, Kind::Argument]);

/// The rank of `value` for a parameter that may be one thing or another.
pub(super) const MIXED: u8 = 34;

/// Whether a call makes the next value of the variable it takes, whose `later`
/// uses are these: `x = f(x)`.
fn makes_next(tree: &Tree, later: &[Use], call: Id) -> bool {
    later.iter().take(4).any(|used| used.kind == Kind::Set && uses::bare(tree, used.node) == call)
}

/// What calls a function with each thing in a collection.
fn goes_over(function: Word) -> bool {
    matches!(
        function,
        w::filter | w::map | w::forEach | w::each | w::some | w::every | w::any | w::all | w::find | w::findWhere
            | w::findIndex | w::findLast | w::flatMap | w::filterMap | w::partition | w::Filter | w::Map | w::ForEach
            | w::Each | w::Some | w::Every | w::Any | w::All | w::Find | w::FindIndex | w::Partition
    )
}

impl Namer<'_> {
    /// `x == "Sword"`.
    pub(super) fn meets_a_text(&self, used: Use) -> bool {
        used.kind == Kind::Operand
            && matches!(self.tree.expr(used.node), Expr::Binary { op: Binary::Equal | Binary::NotEqual, left, right }
                if matches!(self.bare(if used.slot == 0 { right } else { left }), Expr::String(_)))
    }

    /// What is compared with `input.KeyCode` or `Enum.KeyCode.E` is a key code.
    fn met(&mut self, other: Id) -> Option<Word> {
        if own::is_called(self, other, w::LocalPlayer) || own::is_called(self, other, w::localPlayer) {
            return Some(w::player);
        }
        let key = match self.is(other) {
            Is::Field { base, key } => match self.is(base) {
                Is::Field { base, key } if self.global(base) == Some(w::Enum) => key,
                _ if self.is_handle(base) && !own::is_called(self, base, w::LocalPlayer) => return None,
                _ => key,
            },
            Is::Method { name: w::GetAttribute, .. } => self.literal(self.argument(other, 0)?)?,
            _ => return None,
        };
        self.pool.of_key(key).ok()
    }

    /// What one of the things in a collection is called.
    fn one_of(&mut self, collection: Id) -> Option<Word> {
        let many = own::collection(self, collection).filter(|&many| !self.pool.bare_collection(many))?;
        let one = self.pool.element(many)?;
        // `cleanupTable` holds no cleanup.
        let all = words::plural(self.pool.str(one))?.to_ascii_lowercase();
        (!super::weak(one) && self.pool.str(many).to_ascii_lowercase().contains(&all)).then_some(one)
    }

    /// How far one thing is from another.
    fn is_distance(&mut self, value: Id) -> bool {
        match self.is(value) {
            Is::Field { key, .. } => matches!(key, w::Magnitude | w::magnitude),
            Is::Variable => self.called(value).is_some_and(|(name, _)| name == w::distance),
            _ => false,
        }
    }

    /// Offers all names the uses of a variable give it.
    pub(super) fn used(&mut self, local: Local, best: &mut Best) {
        let binding = self.binding(local);
        if binding.has_other_than(SILENT) {
            self.told_by_uses(local, best);
        } else if binding.home.is_parameter() {
            let shape = Shape { titled: true, axes: true, more: binding.has_other_than(RECKONING), ..Shape::default() };
            self.kind(local, &shape, best);
        }
        if best.rank() < TYPE
            && let Some(word) = self.type_word(local)
        {
            best.offer(word, TYPE);
        }
    }

    fn told_by_uses(&mut self, local: Local, best: &mut Best) {
        let binding = self.binding(local);
        let parameter = binding.home.is_parameter();
        let told = best.own;
        let more = parameter && binding.has_other_than(RECKONING);
        let mut shape = Shape { titled: true, axes: true, more, ..Shape::default() };
        let mut said = Said::default();
        let (mut argument, mut step) = (Agreed::Unseen, Agreed::Unseen);
        let mut given = Agreed::Unseen;
        let mut checked = Agreed::Unseen;
        let mut classes = Vec::new();
        let (mut optional, mut read, mut texts) = (0, 0, 0);
        // Whose members it has, and whether all of them could be of a table too.
        let (mut owners, mut common) = (Agreed::Unseen, true);
        let (mut parent, mut like, mut one_of) = (false, Agreed::Unseen, Agreed::Unseen);
        let uses = self.census.uses(local);
        for (at, &used) in uses.iter().enumerate() {
            match used.kind {
                Kind::Inner if used.slot == uses::ELEMENT => given.note(used.name),
                Kind::Inner => {
                    shape.inner |= used.slot;
                    // What a constructor is given for an object are its options.
                    optional += u32::from(match used.slot {
                        uses::OPTIONAL => true,
                        uses::GIVEN => parameter && self.constructs(FnId(used.function)),
                        _ => false,
                    });
                }
                Kind::Added => {
                    shape.added = true;
                    shape.timed |= {
                        let name = self.text(used.name);
                        self.pool.timer(name)
                    };
                }
                Kind::Field | Kind::FieldSet => {
                    let name = self.text(used.name);
                    let titled = self.pool.is(name, CAPITALIZED);
                    let field = field(name);
                    if titled && let Some(owner) = api::owner(name) {
                        owners.note(owner);
                        common &= api::is_common(name);
                    }
                    shape.custom |= field & (OF_INSTANCE | EFFECT) == 0;
                    shape.titled &= titled;
                    shape.fields |= field;
                    shape.axes &= field & (AXIS_X | AXIS_Y | AXIS_Z) != 0;
                    shape.different.note(used.name);
                    shape.written |= used.kind == Kind::FieldSet;
                    read += 1;
                }
                Kind::Index | Kind::IndexSet => {
                    shape.indexed = true;
                    if let Expr::Index { key, .. } = self.tree.expr(used.node) {
                        shape.counted |= match self.bare(key) {
                            Expr::Number(_) => true,
                            Expr::Local(key) => matches!(self.binding(key).home, Home::Counter(_)),
                            _ => false,
                        };
                    }
                }
                Kind::Key => shape.key = true,
                Kind::Operand => {
                    let Expr::Binary { op, left, right } = self.tree.expr(used.node) else { continue };
                    let other = if used.slot == 0 { right } else { left };
                    shape.more |= parameter && matches!(op, Binary::Equal | Binary::NotEqual | Binary::Concat);
                    match op {
                        // `x == "Sword"`.
                        Binary::Equal | Binary::NotEqual => {
                            texts += u32::from(matches!(self.bare(other), Expr::String(_)));
                            if let Some(name) = self.met(other) {
                                like.note(name);
                            }
                        }
                        Binary::Add | Binary::Sub if self.is_vector(other) => {
                            shape.more = true;
                            best.offer(w::vector, 22);
                        }
                        // Whose hours are asked for.
                        Binary::Div | Binary::IDiv
                            if used.slot == 0 && matches!(self.bare(other), Expr::Number(3600.0 | 86400.0)) =>
                        {
                            best.offer(w::seconds, 35);
                        }
                        // `now - lastTime < x`.
                        Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual
                            if self.is_time_gone(other) =>
                        {
                            best.offer(w::duration, 42)
                        }
                        // `(a - b).Magnitude > x`
                        Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual
                            if self.is_distance(other) =>
                        {
                            best.offer(w::maxDistance, 32)
                        }
                        _ => {}
                    }
                }
                Kind::Callee => shape.called = true,
                Kind::Extended => best.offer(w::base, 50),
                Kind::Length => shape.measured = true,
                // `in next, x` goes over the second.
                Kind::Iterated => shape.iterated |= used.slot < 2,
                Kind::TypeTest => shape.test(self.text(used.name), used.name),
                Kind::Receiver => {
                    let first = self.arguments(used.node).first().copied();
                    let name = self.text(used.name);
                    let owner = api::owner(name);
                    if let Some(owner) = owner {
                        owners.note(owner);
                        common &= api::is_common(name);
                    }
                    let kinds = api::kinds(name);
                    shape.instance |= kinds & api::OF_INSTANCE != 0;
                    shape.string |= kinds & api::OF_STRING != 0;
                    if kinds == 0 {
                        // Scripts write remotes of their own.
                        match owner {
                            None | Some(w::remoteEvent | w::remoteFunction) => shape.object = true,
                            Some(_) => shape.special = true,
                        }
                    }
                    match name {
                        w::IsA => classes.extend(first.and_then(|first| self.literal(first))),
                        w::New if first.is_some_and(|first| self.literal(first).is_some()) => best.offer(w::scope, 50),
                        // What takes a function or a new thing to keep cleans up.
                        w::Add
                            if first.is_some_and(|first| {
                                matches!(self.bare(first), Expr::Function(_) | Expr::Call { .. } | Expr::Method { .. })
                            }) =>
                        {
                            best.offer(w::maid, 41)
                        }
                        name => {
                            if let Some((name, rank)) = api::receiver(name) {
                                best.offer(name, rank);
                            }
                        }
                    }
                }
                // `items[key] = x`.
                Kind::Item if let Expr::Index { base, .. } = self.tree.expr(used.node) => one_of.note(self.one_of(base)),
                Kind::Argument => {
                    let known = self.callee(used.node);
                    // `table.insert(parts, part)`, `table.find(parts, part)`.
                    if used.slot != 0
                        && matches!(known, Some((w::table, w::insert | w::find)))
                        && let arguments = self.arguments(used.node)
                        && usize::from(used.slot) == if known == Some((w::table, w::find)) { 1 } else { arguments.len() - 1 }
                    {
                        one_of.note(self.one_of(arguments[0]));
                    }
                    shape.more |= parameter && !matches!(known, Some((w::math, _)));
                    let word = self.passed(local, used, known, &mut shape, &mut said, best);
                    if word != w::NOTHING {
                        let next = makes_next(self.tree, &uses[at + 1..], used.node);
                        if next { &mut step } else { &mut argument }.note(word);
                    }
                }
                Kind::Stored => {
                    let key = self.text(used.name);
                    if !used.has(THROUGH) && callback_key(self.pool, key) {
                        said.callback.note(key);
                    }
                    if key == w::Parent {
                        parent = true;
                    } else if key != w::__index {
                        said.stored_under(self.pool, key);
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
                    if let Some((said, rank)) = {
                        let message = self.text(used.name);
                        words::of_message(self.pool.str(message))
                    } {
                        checked.note((self.pool.word(&said), rank));
                    }
                }
                Kind::Limit => match self.tree.stmts[used.node.index()] {
                    _ if used.slot == 0 => best.offer(w::start, 30),
                    Stmt::Count { .. } if used.slot == 2 => best.offer(w::step, 30),
                    Stmt::Count { from, step, .. } if self.bare(from) == Expr::Number(1.0) && step == NONE => {
                        best.offer(w::count, 30)
                    }
                    _ => best.offer(w::limit, 30),
                },
                _ => {}
            }
        }
        // What one arm does with it is not what it is in the others.
        let mixed = parameter && shape.mixed;
        if mixed {
            best.own = told;
        }
        let owner = owners.on().filter(|&owner| {
            !mixed
                && !shape.object
                && !self.holds_table(local)
                && !(shape.custom && api::is_copied(owner))
                // Asked for another class, it has the member only sometimes.
                && classes.iter().all(|&class| self.of_class(class) == Some(owner))
                && (!common
                    || shape.written
                    || shape.of_instance()
                    || best.own.is_some_and(|own| matches!(own.name, w::child | w::descendant)))
        });
        shape.object |= shape.special && owner.is_none();
        if let Some(owner) = owner {
            // The parent of a script is its tool, if tools alone have what is
            // used of it.
            let place = best.own.is_some_and(|own| matches!(own.name, w::parent | w::child | w::descendant));
            // `local part = Util.Ray(origin, direction)` is what was hit.
            let vague = |name| super::weak(name) || matches!(name, w::item | w::k) || !can_be(name, kinds::INSTANCE | kinds::TABLE);
            if best.own.is_none_or(|own| place || vague(own.name)) {
                best.offer(owner, if place { own::PARENT + 1 } else { 35 });
            }
        }
        shape.optional = optional > 1 && optional * 2 >= read;
        if let Some((name, rank)) = checked.on()
            && parameter
        {
            best.offer(name, rank);
        }
        if let Some(name) = said.callback.on()
            && (parameter
                || self.function_in(local).is_some_and(|function| self.tree.functions[function.index()].name == 0))
        {
            best.offer(name, 62);
        }
        if !mixed {
            self.classes(local, &classes, best);
        }
        if parent && !mixed && said.stored == Agreed::Unseen && said.vague == Agreed::Unseen {
            // What a thing is the parent of says little of a variable that
            // holds it.
            best.offer(w::parent, if parameter { 48 } else { 21 });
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
            // `partsByModel[model] = parts` with a table that is filled.
            let filled = matches!(self.bare(binding.only), Expr::Table { items } if items.is_empty())
                && !binding.has(any(&[Kind::Field, Kind::FieldSet]));
            let many = if filled { self.pool.many(name) } else { None };
            best.offer(many.unwrap_or(name), 35);
        }
        // `label.Image = images[kind]`
        if let Some(name) = given.on()
            && let name = self.text(name)
            && let Ok(one) = self.pool.of_key(name)
            && !super::state::vague(self.pool, one)
            && let Some(many) = self.pool.many(one)
        {
            best.offer(many, 33);
        }
        if let Some(name) = like.on() {
            best.offer(name, 33);
        }
        // What it is on the way says less than what is done with it then.
        if argument == Agreed::Unseen {
            argument = step;
        }
        // A name of something is no Instance, whatever else is said of it.
        if let Some(word) = argument.on()
            && !shape.of_instance()
            && !shape.mixed
            // What has fields may be unpacked too, but is no list; but for the
            // `n` of `table.pack`. One that is asked for its type is of more kinds.
            && !(word == w::buf && shape.probed)
            && !(word == w::list && shape.different.0.iter().flatten().any(|&field| self.text(field) != w::n))
        {
            let kind = matches!(word, w::list | w::value | w::text | w::callback | w::instance | w::buf);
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
        if !mixed {
            fields(&shape, best);
        }
        if parameter {
            self.kind(local, &shape, best);
        } else {
            if shape.any(SCREEN) && self.like_an_instance(local) {
                best.offer(if self.holds_table(local) { w::props } else { w::guiObject }, 34);
            }
            if shape.instance && !shape.string {
                best.offer(w::instance, 34);
            }
            if shape.called {
                best.offer(w::r#fn, 18);
            }
            // It only looks up.
            if shape.key && !binding.has_other_than(any(&[Kind::Set, Kind::Key, Kind::Tested])) {
                best.offer(if self.is_number(binding.only) { w::index } else { w::key }, 18);
            }
        }
        if let Some(owner) = owner
            && let Some(own) = &mut best.own
            && matches!(own.name, w::instance | w::guiObject)
        {
            own.name = owner;
        }
        if texts > 1 {
            // What a call answers is no kind of thing.
            let answer = matches!(self.bare(binding.only), Expr::Call { .. } | Expr::Method { .. });
            best.offer(if answer { w::result } else { w::kind }, 19);
        }
    }

    /// `local kind = typeof(x)`, and what `kind` is compared with. One that is
    /// only compared once may still be anything else.
    #[cold]
    fn tested_later(&mut self, used: Use, shape: &mut Shape) {
        let (order, bindings) = (&self.census.order, &self.census.bindings);
        // It is declared behind its value.
        let next = order.partition_point(|local| bindings[local.index()].visible <= used.at);
        let Some(&kind) = order.get(next).filter(|kind| bindings[kind.index()].only == used.node) else { return };
        let known = shape.types;
        for test in self.census.uses(kind).iter().filter(|test| test.kind == Kind::Operand) {
            if let Expr::Binary { op: Binary::Equal | Binary::NotEqual, left, right } = self.tree.expr(test.node)
                && let Expr::String(name) = self.bare(if test.slot == 0 { right } else { left })
            {
                shape.test(self.text(name), name);
            }
        }
        if !shape.mixed {
            shape.types = known;
        }
    }

    fn holds_table(&mut self, local: Local) -> bool {
        matches!(self.is(self.binding(local).only), Is::Table)
    }

    /// The documented word for the place a variable is passed at,
    /// [`w::NOTHING`] for none; and what else the call says of it.
    fn passed(
        &mut self,
        local: Local,
        used: Use,
        known: Option<(Word, Word)>,
        shape: &mut Shape,
        said: &mut Said,
        best: &mut Best,
    ) -> Word {
        let slot = usize::from(used.slot);
        let words: &[Word] = match self.tree.expr(used.node) {
            Expr::Method { object, name, count, .. } => match self.text(name) {
                w::SetAttribute if slot == 1 => {
                    if let Some(key) = self.literal(self.arguments(used.node)[0]) {
                        said.stored_under(self.pool, key);
                    }
                    &[]
                }
                w::Connect | w::connect | w::Once | w::ConnectParallel if slot == 0 => {
                    if let Is::Field { key, .. } = self.is(object)
                        && let Some(event) = self.pool.kept(key)
                    {
                        // `onLoaded` for `self._loadedSignal`.
                        let event = words::public(self.pool.str(event));
                        let event = event.strip_suffix("Signal").filter(|event| !event.is_empty()).unwrap_or(event);
                        let name = "on".to_owned() + &words::capitalized(event);
                        said.callback.note(self.pool.word(&name));
                    }
                    &[]
                }
                w::Create if count == 3 && own::tweens(self, used.node, object) => &[w::instance, w::tweenInfo, w::goal],
                name => {
                    // `label:SetColor(x)`.
                    if count == 1
                        && let Some(set) = self.pool.of_setter(name)
                    {
                        said.stored_under(self.pool, set);
                    }
                    api::method_arguments(name, count.into())
                }
            },
            Expr::Call { count, .. } => {
                let Some((library, name)) = known else { return w::NOTHING };
                let global = library == w::NOTHING;
                if global && matches!(name, w::r#typeof | w::r#type) {
                    shape.probed = true;
                    self.tested_later(used, shape);
                }
                if count == 1
                    && !global
                    && let Some(set) = self.pool.of_setter(name)
                {
                    said.stored_under(self.pool, set);
                }
                if count == 1 && matches!(name, w::error | w::warn | w::Error | w::Warn) {
                    return w::message;
                }
                shape.iterated |= slot == 0 && global && matches!(name, w::pairs | w::next | w::ipairs);
                shape.string |= slot == 0 && library == w::string && api::of_string(name);
                // Loaded by what some call passes as text, it is a name.
                let loads = global && name == w::require
                    || global
                        && name == w::pcall
                        && slot == 1
                        && self.global(self.arguments(used.node)[0]) == Some(w::require);
                if loads && self.on.told[local.index()] {
                    best.offer(w::name, 43);
                }
                match name {
                    w::innerScope => &[w::outerScope],
                    w::deriveScope | w::doCleanup => &[w::scope],
                    w::peek => &[w::state],
                    _ => api::library_arguments(library, name, count.into()),
                }
            }
            _ => &[],
        };
        words.get(slot).copied().unwrap_or(w::NOTHING)
    }

    /// The classes a variable is tested for: the one, what several have in
    /// common, or only that it is an Instance.
    fn classes(&mut self, local: Local, classes: &[Word], best: &mut Best) {
        let Some((&first, rest)) = classes.split_first() else { return };
        let name = self.of_class(first);
        if rest.iter().all(|&class| self.of_class(class) == name) {
            if let Some(name) = name {
                best.offer(name, 55);
            }
        } else if rest.iter().all(|&class| words::family(class) == words::family(first)) {
            best.offer(words::family(first), 56);
        } else {
            let child = match self.binding(local).home {
                Home::Each(statement, 1) => self.children(statement),
                _ => None,
            };
            best.offer(child.unwrap_or(w::instance), if child.is_some() { 56 } else { 41 });
        }
    }

    /// The name of a variable that is asked for a class.
    fn of_class(&mut self, class: Word) -> Option<Word> {
        words::of_class(class).or_else(|| self.pool.camel(class))
    }

    /// Whether a use takes a variable for a number.
    pub(super) fn reckons(&mut self, used: Use) -> bool {
        match used.kind {
            Kind::Operand => !matches!(
                self.tree.expr(used.node),
                Expr::Binary { op: Binary::Equal | Binary::NotEqual | Binary::Concat, .. }
            ),
            Kind::Update | Kind::Added | Kind::Limit => true,
            Kind::Argument => matches!(self.callee(used.node), Some((w::math, _))),
            _ => false,
        }
    }

    /// Whether a variable has nothing but what every Instance or thing on a
    /// screen has.
    pub(super) fn like_an_instance(&mut self, local: Local) -> bool {
        let mut members = false;
        for used in self.census.uses(local) {
            let of_instance = match used.kind {
                Kind::Field | Kind::FieldSet => field(self.text(used.name)) & OF_INSTANCE != 0,
                Kind::Receiver => api::of_instance(self.text(used.name)),
                _ => continue,
            };
            if !of_instance {
                return false;
            }
            members = true;
        }
        members
    }

    fn constructs(&mut self, function: FnId) -> bool {
        matches!(
            self.function_name(function),
            Some(w::new | w::New | w::create | w::Create | w::__init | w::init | w::constructor)
        )
    }

    /// `Vector3.new(...)`.
    fn is_vector(&mut self, value: Id) -> bool {
        match self.bare(value) {
            Expr::Vector(_) => true,
            Expr::Call { .. } => {
                matches!(self.callee(value), Some((w::Vector3 | w::Vector2, w::new) | (w::vector, w::create)))
            }
            _ => false,
        }
    }

    /// `now - lastTime`.
    fn is_time_gone(&mut self, value: Id) -> bool {
        match self.bare(value) {
            Expr::Binary { op: Binary::Sub, left, right } => {
                self.clock(left, 0).is_some_and(|clock| self.clock(right, 0) == Some(clock))
            }
            Expr::Local(value) => self.name(value).0 == w::elapsed,
            _ => false,
        }
    }

    fn is_number(&mut self, value: Id) -> bool {
        match self.is(value) {
            Is::Binary(op, ..) => op > Binary::Concat,
            Is::Length(_) => true,
            Is::Call { .. } => matches!(self.callee(value), Some((w::math, _))),
            _ => false,
        }
    }

    /// The kind of thing a parameter is that nothing names.
    fn kind(&mut self, local: Local, shape: &Shape, best: &mut Best) {
        if !shape.more {
            self.number(local, shape, best);
        }
        let typed = shape.types & (STRING | NUMBER);
        if shape.mixed {
            let word = if shape.called && shape.types & !(FUNCTION | TABLE) == 0 && !shape.instance {
                w::callback
            } else if shape.types == SEQUENCE {
                w::sequence
            } else {
                w::value
            };
            return best.offer(word, MIXED);
        }
        if shape.any(CHARACTER) || shape.has(USER_ID | DISPLAY_NAME) {
            return best.offer(w::player, 44);
        }
        if shape.probed && shape.types == 0 {
            return best.offer(w::value, MIXED);
        }
        if shape.instance {
            if typed == 0 {
                best.offer(w::instance, 34);
            }
            return;
        }
        if shape.types & INSTANCE != 0 {
            return best.offer(w::instance, 34);
        }
        if shape.types & FUNCTION != 0 {
            return best.offer(w::callback, 32);
        }
        if shape.any(KEYPOINTS) {
            best.offer(w::sequence, 40);
        }
        if shape.defaults == TABLE || shape.optional && !shape.written && !shape.object {
            best.offer(w::options, 33);
        }
        if shape.any(SCREEN) && self.like_an_instance(local) {
            best.offer(w::guiObject, 34);
        }
        // A thing on a screen, or a table of its parts, which have names like
        // `Title`.
        if shape.inner & uses::SCREEN != 0 && !shape.object && !shape.written && shape.titled {
            best.offer(w::gui, 33);
        }
        let sequence = shape.measured || shape.counted;
        if !shape.scalar()
            && shape.defaults == 0
            && !sequence
            && (shape.any(ONLY_INSTANCE) || shape.has(PARENT | PROPERTY) || shape.has(CFRAME | PLACED))
        {
            best.offer(w::instance, 34);
        }
        if shape.scalar() {
            // Nothing but a text is split.
            let text = shape.string
                && (shape.types | shape.defaults) & !STRING == 0
                && shape.different.count() == 0
                && !(shape.iterated || shape.indexed || shape.called);
            return best.offer(if text { w::text } else { w::value }, 32);
        }
        let fields = shape.different.count();
        if fields == 0 && (sequence || shape.iterated) {
            best.offer(if sequence { w::list } else { w::items }, 32);
        }
        if shape.called {
            return best.offer(w::callback, 31);
        }
        // The bytecode records only types that are no tables.
        if !sequence && !shape.iterated && (shape.object || fields > 1) && !self.is_typed(local) {
            if shape.object {
                best.offer(w::object, 28);
            }
            if !shape.axes && fields >= if shape.written { 2 } else { 3 } {
                let (word, own) = if shape.written { (w::state, STATE) } else { (w::data, DATA) };
                best.offer(if shape.any(own) { w::object } else { word }, 27);
            }
        }
        if shape.key && fields == 0 && !shape.indexed {
            best.offer(w::key, 18);
        }
    }

    /// A parameter that is only reckoned with.
    fn number(&mut self, local: Local, shape: &Shape, best: &mut Best) {
        let function = FnId(self.binding(local).function);
        let name = self.function_name(function).unwrap_or(w::NOTHING);
        let parameters = &self.tree.bindings[self.tree.functions[function.index()].parameters.range()];
        let alone = parameters.len() == 1;
        if shape.timed {
            best.offer(w::dt, 42);
        } else if parameters.last() == Some(&local) && (shape.added || self.scales(local)) && self.pool.steps(name) {
            best.offer(w::dt, 36);
        } else if (alone || self.is_share(local)) && self.pool.eases(name) {
            // Everybody calls it that, whatever is passed.
            best.offer(w::t, if alone { 36 } else { 45 });
        } else if shape.added {
            best.offer(w::amount, 30);
        } else if alone {
            // What the calls pass is no `x`.
            best.own(Some(Own { name: w::x, rank: 17, noun: false }));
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
    pub(super) fn parameter(&mut self, local: Local, index: usize, best: &mut Best) {
        const HAS_FIELDS: uses::Kinds = any(&[Kind::Field, Kind::FieldSet]);
        const NO_FUNCTION: uses::Kinds =
            HAS_FIELDS | any(&[Kind::Index, Kind::IndexSet, Kind::Iterated, Kind::Receiver]);
        let binding = self.binding(local);
        let id = FnId(binding.function);
        let function = &self.tree.functions[id.index()];
        let parameters = &self.tree.bindings[function.parameters.range()];
        let place = self.census.functions[id.index()].place;
        let name = self.function_name(id).unwrap_or(w::NOTHING);
        let event = self.on.events[id.index()];
        if event != NONE
            && let Expr::Method { object, .. } = self.tree.expr(event)
        {
            let words = match self.is(object) {
                Is::Field { key, .. } => api::event_parameters(key),
                Is::Method { name, .. } => api::signal_parameters(name),
                _ => &[],
            };
            if let Some(&word) = words.get(index).filter(|word| **word != w::NOTHING) {
                best.offer(word, 50);
            }
        }
        // `{ FocusLost = function(enterPressed) ... end }`.
        if let Place::Entry(..) = place
            && let Some(&word) = api::event_parameters(name).get(index).filter(|word| **word != w::NOTHING)
            && !binding.has(HAS_FIELDS)
        {
            best.offer(word, SETTLED - 1);
        }
        let meta: &[Word] = match name {
            w::__index => &[w::SELF, w::key],
            w::__newindex => &[w::SELF, w::key, w::value],
            w::__eq | w::__lt | w::__le | w::__add | w::__sub | w::__mul | w::__div | w::__idiv | w::__mod | w::__pow
            | w::__concat => &[w::a, w::b],
            _ => &[],
        };
        if let Some(&word) = meta.get(index).filter(|word| **word != w::SELF) {
            best.offer(word, 50);
        }
        if let Place::Argument(call, slot) = place {
            let maker = match self.tree.expr(call) {
                Expr::Method { name, .. } => self.text(name),
                Expr::Call { callee, .. } => match self.is(callee) {
                    Is::Field { key: w::sort, .. } => {
                        if let Some(&word) = [w::a, w::b].get(index) {
                            best.offer(word, 45);
                        }
                        w::NOTHING
                    }
                    Is::Field { key, .. } => key,
                    _ => self.called(callee).map_or(w::NOTHING, |(name, _)| name),
                },
                _ => w::NOTHING,
            };
            if maker == w::new
                && let Expr::Call { callee, .. } = self.tree.expr(call)
                && let Is::Field { base, .. } = self.is(callee)
                && own::is_called(self, base, w::Promise)
                && let Some(&word) = [w::resolve, w::reject, w::onCancel].get(index)
            {
                best.offer(word, 62);
            }
            // `List.filter(players, function(player)`.
            if index == 0
                && slot != 0
                && goes_over(maker)
                && matches!(self.tree.expr(call), Expr::Call { .. })
                && let Some(one) = own::collection(self, self.arguments(call)[0])
            {
                if self.pool.bare_collection(one) {
                    best.offer(w::item, 26);
                } else if let Some(one) = self.pool.element(one) {
                    best.offer(one, 46);
                }
            }
            // `store:Observe({ "Events", "GateOpen" }, function(gateOpen)`
            if index == 0
                && slot != 0
                && self.pool.watches(maker)
                && let Some(name) = own::told_by_path(self, self.arguments(call)[usize::from(slot) - 1])
            {
                best.offer(name, 46);
            }
            let words: &[Word] = match maker {
                w::Computed => &[w::r#use, w::scope],
                w::ForPairs => &[w::r#use, w::scope, w::key, w::value],
                w::ForKeys => &[w::r#use, w::scope, w::key],
                w::ForValues => &[w::r#use, w::scope, w::value],
                _ => &[],
            };
            // `use` is what the first is used for: called, no more.
            if let Some(&word) = words.get(index)
                && usize::from(slot) + 1 == self.arguments(call).len()
                && !self.binding(parameters[0]).has(NO_FUNCTION)
            {
                best.offer(word, 46);
            }
        }
        if index == 0 && self.component(id, local, name) {
            best.offer(w::props, 50);
        }
        if let [first, second] = *parameters
            && self.alike(first, second)
        {
            best.own(Some(Own { name: [w::a, w::b][index], rank: 35, noun: false }));
        }
        if let &[from, to, share] = parameters
            && self.blends(id, from, to, share)
        {
            best.offer([w::a, w::b, w::t][index], 46);
        }
        if parameters.len() >= 4
            && let Some(&word) = self.pool.curve(name, parameters.len()).get(index)
        {
            best.offer(word, 50);
        }
        if self.tag(local) == Some(LBC_TYPE_BOOLEAN)
            && let Some(state) = self.pool.state_set_by(name)
        {
            best.offer(state, 24);
        }
        if index + 1 == parameters.len()
            && parameters.len() <= 2
            && let Some(name) = self.pool.of_setter(name)
        {
            best.offer(name, 25);
        }
    }

    /// Whether a function renders an element from the record it is passed.
    fn component(&self, function: FnId, local: Local, name: Word) -> bool {
        const NO_RECORD: uses::Kinds = any(&[
            Kind::Callee,
            Kind::Index,
            Kind::IndexSet,
            Kind::Iterated,
            Kind::FieldSet,
            Kind::Receiver,
        ]);
        if !self.census.functions[function.index()].renders || self.binding(local).has(NO_RECORD) {
            return false;
        }
        let mut fields = Fields::default();
        self.census.uses(local).iter().filter(|used| used.kind == Kind::Field).for_each(|used| fields.note(used.name));
        fields.count() >= 3 || fields.count() != 0 && self.pool.type_like(name)
    }

    /// Whether the same is done with both of two parameters: they are two of a
    /// kind, and nothing tells which is which.
    fn alike(&mut self, first: Local, second: Local) -> bool {
        const TOLD_APART: uses::Kinds = any(&[Kind::Set, Kind::Update, Kind::Callee]);
        let kinds = self.binding(first).kinds;
        if kinds == 0 || kinds & TOLD_APART != 0 || kinds != self.binding(second).kinds {
            return false;
        }
        let (one, other) = (self.census.uses(first), self.census.uses(second));
        let done = |uses: &[Use]| {
            let mut all = Vec::with_capacity(uses.len());
            for used in uses {
                let what = match (used.kind, self.done(*used)) {
                    (Kind::Operand, Expr::Binary { op, .. }) => op as u32,
                    (Kind::Field | Kind::FieldSet | Kind::Receiver, _) => used.name.0,
                    (Kind::Argument, Expr::Method { name, .. }) => name.0,
                    (Kind::Argument, Expr::Call { callee, .. }) => match self.bare(callee) {
                        Expr::Local(callee) => callee.0,
                        Expr::Global(name) | Expr::Field { name, .. } => name.0,
                        _ => return None,
                    },
                    _ => 0,
                };
                all.push((used.kind as u8, what));
            }
            all.sort_unstable();
            Some(all)
        };
        one.len() == other.len()
            && done(one).is_some_and(|one| done(other) == Some(one))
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
    pub(super) fn iterated(&mut self, statement: u32) -> Option<Id> {
        self.walked(statement).over
    }

    /// `child` where it goes over the children of something.
    fn children(&mut self, statement: u32) -> Option<Word> {
        self.walked(statement).child
    }

    /// Both variables of a loop ask, one after the other.
    fn walked(&mut self, statement: u32) -> Walked {
        if self.walked.statement != statement {
            let over = self.goes_over(statement);
            let child = match over.map(|over| self.is(over)) {
                Some(Is::Method { name: w::GetChildren, .. }) => Some(w::child),
                Some(Is::Method { name: w::GetDescendants, .. }) => Some(w::descendant),
                _ => None,
            };
            self.walked = Walked { statement, over, child };
        }
        self.walked
    }

    fn goes_over(&mut self, statement: u32) -> Option<Id> {
        let Stmt::Each { values, .. } = self.tree.stmts[statement as usize] else { return None };
        let values = self.tree.list(values);
        Some(match self.callee(values[0]) {
            Some((w::NOTHING, w::pairs | w::ipairs | w::next)) => *self.arguments(values[0]).first()?,
            _ if values.len() > 1 && own::member(self, values[0]) == Some((w::NOTHING, w::next)) => values[1],
            _ => values[0],
        })
    }

    pub(super) fn element(&mut self, local: Local, statement: u32, index: u16, best: &mut Best) {
        if index == 0 {
            let Stmt::Each { values, .. } = self.tree.stmts[statement as usize] else { return };
            let first = self.tree.list(values)[0];
            let counts = self.census.uses(local).iter().any(|used| {
                used.kind == Kind::Operand
                    && matches!(self.tree.expr(used.node),
                Expr::Binary { op, .. } if !matches!(op, Binary::Equal | Binary::NotEqual | Binary::Concat))
            }) || self.callee(first) == Some((w::NOTHING, w::ipairs))
                || self.children(statement).is_some();
            // `for word in string.gmatch(text, "%a+")`
            let matches = match self.is(first) {
                Is::Method { name, .. } => name == w::gmatch,
                Is::Call { .. } => self.callee(first) == Some((w::string, w::gmatch)),
                _ => false,
            };
            best.offer(if matches { w::r#match } else if counts { w::i } else { w::k }, 30);
        }
        if index != 1 {
            return;
        }
        if let Some(child) = self.children(statement) {
            best.offer(child, 45);
        } else if let Some(over) = self.iterated(statement)
            && let Some(collection) = own::collection(self, over)
        {
            if self.pool.bare_collection(collection) {
                best.offer(w::item, 26);
            } else if let Some(name) = self.pool.element(collection) {
                // Named after a guess, it is one as well.
                let rank = self.called(over).map_or(47, |(_, rank)| rank.clamp(26, 47));
                best.offer(name, rank);
            }
        }
    }

    /// Whether a variable is tested in an `if` that leaves at once.
    pub(super) fn guards(&self, used: Use) -> bool {
        used.kind == Kind::Tested && used.has(LEAVES)
    }
}
