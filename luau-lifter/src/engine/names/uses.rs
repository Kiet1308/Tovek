//! One walk over the finished program in the order it is printed. It notes
//! where every variable is declared and what is done with it, and decides
//! nothing.
//!
//! A clock ticks at every declaration, use and end of a scope. Scopes nest, so
//! a variable can be read exactly at the times `visible..=end`, and whether two
//! names meet is a comparison of numbers.

use super::{
    api,
    pool::{Pool, Source},
};
use crate::engine::tree::{Binary, Expr, FnId, Id, Key, List, Local, NONE, Stmt, Text, Tree, Unary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// `x = value`: `node` the value or [`NONE`], with [`RESULT`] one of the
    /// results of the call it is, `slot` which; `other` the statement.
    Set,
    /// `x op= node`, `slot` the operator.
    Update,
    /// `x.name`, `node` the expression.
    Field,
    /// `node = other` where `node` is `x.name`.
    FieldSet,
    /// `x[key]`, `node` the expression.
    Index,
    /// `node = other` where `node` is `x[key]`.
    IndexSet,
    /// `t[x]`, `node` the expression, or [`NONE`] in a table.
    Key,
    /// `x(...)`, `node` the call.
    Callee,
    /// `x:name(...)`, `node` the call.
    Receiver,
    /// Argument `slot` of the call `node`; [`THROUGH`] if that is all a
    /// `return` gives.
    Argument,
    /// An operand of `node`, `slot` which.
    Operand,
    /// `#x`.
    Length,
    /// Stored under `name` in the field or the table `other`;
    /// [`THROUGH`] a default or a conversion.
    Stored,
    /// An entry without a name of the table `node`, or stored under a computed key.
    Item,
    /// Stored in the variable `node`.
    Copied,
    /// Result `slot` of `other`; [`THROUGH`] in `x or default`.
    Returned,
    /// Tested as it stands, in the statement `node` or [`NONE`].
    Tested,
    /// `x or default`: `node` the default.
    Defaulted,
    /// `for ... in x`.
    Iterated,
    /// Start, limit or step (`slot`) of the counting loop `node`.
    Limit,
    /// `type(x) == name`.
    TypeTest,
    /// The one variable in the condition of `assert(..., name)`.
    Checked,
    /// `require(x.a.b)`.
    Imports,
    /// `y.name += x`, `slot` the operator.
    Added,
    /// What is done with a field of it: `slot` one of [`SCREEN`],
    /// [`INSTANCE`], [`OPTIONAL`] and [`GIVEN`]; or with one of the things in
    /// it: [`ELEMENT`], stored under `name`.
    Inner,
    /// `class ... extends x`.
    Extended,
    Other,
}

/// Some [`Kind`]s as bits.
pub(super) type Kinds = u32;
/// Beside the bits of the kinds: stored into after its declaration; a call or a
/// function is stored in it; it is one of the things in a collection.
pub(super) const LATER: Kinds = 1 << 31;
pub(super) const CALLED: Kinds = 1 << 30;
pub(super) const FUNCTION: Kinds = 1 << 29;
pub(super) const ONE_OF: Kinds = 1 << 28;
const STORED: Kinds = LATER | CALLED | FUNCTION | ONE_OF;

pub(super) const fn any(kinds: &[Kind]) -> Kinds {
    let (mut all, mut at) = (0, 0);
    while at < kinds.len() {
        all |= 1 << kinds[at] as u32;
        at += 1;
    }
    all
}

pub(super) const DECLARED: u8 = 1;
/// In a loop of its function.
pub(super) const LOOP: u8 = 2;
pub(super) const RESULT: u8 = 4;
pub(super) const THROUGH: u8 = 8;
/// The next statement is `break`.
pub(super) const BREAKS: u8 = 16;
/// `if x then return end`.
pub(super) const LEAVES: u8 = 32;
pub(super) const NEGATED: u8 = 64;

/// `x.a.Text`: only what is drawn on a screen has it.
pub(super) const SCREEN: u8 = 1;
/// `x.a:FindFirstChild(...)`.
pub(super) const INSTANCE: u8 = 2;
/// `{ a = x.a }`.
pub(super) const GIVEN: u8 = 8;
/// `x.a or 5`.
pub(super) const OPTIONAL: u8 = 4;
/// `y.name = x[key]`.
pub(super) const ELEMENT: u8 = 16;

const NO_NAME: Text = Text(u32::MAX);

/// Behind so many arms a place is far away, see [`Census::reaches`].
const FAR: usize = 64;

#[derive(Clone, Copy, Debug)]
pub(super) struct Use {
    pub node: Id,
    pub other: Id,
    /// [`NO_NAME`] where the kind has none.
    pub name: Text,
    pub kind: Kind,
    pub slot: u8,
    pub flags: u8,
    /// The function it stands in, by its place among [`Tree::functions`].
    pub function: u32,
    pub at: u32,
}

impl Use {
    /// When and where it is comes with [`Walk::note`].
    fn new(kind: Kind, node: Id) -> Self {
        Self { node, other: NONE, name: NO_NAME, kind, slot: 0, flags: 0, function: 0, at: 0 }
    }

    pub fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    pub fn writes(self) -> bool {
        matches!(self.kind, Kind::Set | Kind::Update)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Home {
    #[default]
    Nowhere,
    Parameter(u16),
    /// `top`: a statement of the script itself, not in a block or function.
    Local {
        top: bool,
    },
    /// Of the `for` that is this statement.
    Counter(u32),
    Each(u32, u16),
}

impl Home {
    pub fn is_local(self) -> bool {
        matches!(self, Self::Local { .. })
    }

    pub fn is_parameter(self) -> bool {
        matches!(self, Self::Parameter(_))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Binding {
    pub home: Home,
    /// The function it belongs to.
    pub function: u32,
    pub visible: u32,
    pub end: u32,
    /// How often something other than `nil` is stored, a parameter or loop
    /// variable once more than written; and the value if it is only one.
    pub stores: u32,
    pub only: Id,
    /// What its uses are.
    pub kinds: Kinds,
    first: u32,
    count: u32,
}

impl Binding {
    /// Whether some use is of one of these kinds.
    pub fn has(&self, kinds: Kinds) -> bool {
        self.kinds & kinds != 0
    }

    /// Whether nothing reads it. A second store counts: its value goes
    /// somewhere.
    pub fn unread(&self) -> bool {
        self.kinds & !(any(&[Kind::Set]) | STORED & !LATER) == 0
    }

    /// Whether some use is of a kind that is none of these.
    pub fn has_other_than(&self, kinds: Kinds) -> bool {
        self.kinds & !(kinds | STORED) != 0
    }
}

/// Where a function goes when it is made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Place {
    #[default]
    Unknown,
    Local(Local),
    Global(Text),
    /// `base.name = function`.
    Field(Id, Text),
    /// `{ name = function }`, the table first.
    Entry(Id, Text),
    Argument(Id, u8),
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Made {
    pub place: Place,
    /// The function it is written in.
    pub parent: u32,
    /// The times of its parameters and body.
    pub visible: u32,
    pub end: u32,
    /// Control can get to its end without a `return`.
    pub falls: bool,
    /// It calls `createElement`.
    pub renders: bool,
}

/// When the methods of a class are written.
#[derive(Clone, Copy, Debug)]
pub(super) struct Declared {
    pub class: u32,
    /// The variable it goes to, or no variable of the tree.
    pub local: Local,
    pub start: u32,
    pub end: u32,
}

/// What the walk notes. Its storage goes from script to script.
#[derive(Default)]
pub(super) struct Census {
    /// In the order of the walk, and then by variable.
    noted: Vec<(Local, Use)>,
    uses: Vec<Use>,
    pub bindings: Vec<Binding>,
    /// As they are declared.
    pub order: Vec<Local>,
    pub functions: Vec<Made>,
    pub classes: Vec<Declared>,
    pub calls: Vec<(Id, u32)>,
    /// The calls that connect a function to an event.
    pub connections: Vec<Id>,
    /// `T.m` of `remote.OnServerInvoke = T.m`.
    pub callbacks: Vec<Id>,
    /// `setmetatable(object, class)`.
    pub metatables: Vec<Id>,
    /// Some class is extended.
    pub extends: bool,
    /// `base.name = {}`: the table and the field.
    pub tables: Vec<(Id, Id)>,
    /// What an `__index` is stored in, and what is stored in it.
    pub indexed: Vec<Id>,
    pub globals: Vec<(Text, u32)>,
    pub defined: Vec<(Text, Id)>,
    /// By function.
    returns: Vec<(u32, List)>,
    /// When each counting loop starts.
    pub counters: Vec<u32>,
    /// `2 * x` and `2 + x`: a number stands first.
    pub first: Vec<Id>,
    /// What is stored from the first time on and before the second is not there
    /// from the second to the third: one arm of an `if` does not see another, and
    /// nothing sees what was stored before a `return`. By the second time.
    apart: Vec<[u32; 3]>,
    pub vectors: bool,
    /// Something names a variable where none is declared.
    pub outside: bool,
    open: Vec<Local>,
    stack: Vec<Id>,
}

/// `(f())` is `f()` where one value is wanted.
pub(super) fn bare(tree: &Tree, mut id: Id) -> Id {
    while let Expr::One(value) = tree.expr(id) {
        id = value;
    }
    id
}

impl Census {
    pub fn fill(&mut self, source: Source<'_>, pool: &mut Pool) {
        let nowhere = Binding {
            home: Home::Nowhere,
            function: 0,
            visible: 0,
            end: 0,
            stores: 0,
            only: NONE,
            kinds: 0,
            first: 0,
            count: 0,
        };
        let tree = source.tree;
        self.noted.clear();
        self.uses.clear();
        self.bindings.clear();
        self.bindings.resize(tree.locals.len(), nowhere);
        self.order.clear();
        self.functions.clear();
        self.functions.resize(tree.functions.len(), Made::default());
        self.classes.clear();
        self.calls.clear();
        self.connections.clear();
        self.callbacks.clear();
        self.metatables.clear();
        self.extends = false;
        self.tables.clear();
        self.indexed.clear();
        self.globals.clear();
        self.defined.clear();
        self.returns.clear();
        self.counters.clear();
        self.first.clear();
        self.apart.clear();
        self.vectors = false;
        self.outside = false;
        self.open.clear();
        self.stack.clear();
        if !tree.functions.is_empty() {
            let mut walk = Walk {
                source,
                tree,
                pool,
                noted: std::mem::take(&mut self.noted),
                bindings: std::mem::take(&mut self.bindings),
                open: std::mem::take(&mut self.open),
                stack: std::mem::take(&mut self.stack),
                out: self,
                clock: 0,
                returned: NONE,
                function: 0,
                loops: 0,
                top: true,
                outside: false,
            };
            walk.function(FnId(0));
            let Walk { noted, bindings, open, stack, outside, .. } = walk;
            (self.noted, self.bindings, self.open, self.stack, self.outside) = (noted, bindings, open, stack, outside);
        }
        self.sort();
    }

    /// Everything done with a variable, in the order it is printed.
    pub fn uses(&self, local: Local) -> &[Use] {
        let binding = &self.bindings[local.index()];
        &self.uses[binding.first as usize..(binding.first + binding.count) as usize]
    }

    fn sort(&mut self) {
        let mut first = 0;
        for binding in &mut self.bindings {
            binding.first = first;
            first += binding.count;
            binding.count = 0;
        }
        if let Some(&(_, any)) = self.noted.first() {
            self.uses.resize(self.noted.len(), any);
        }
        for &(local, used) in &self.noted {
            let binding = &mut self.bindings[local.index()];
            self.uses[(binding.first + binding.count) as usize] = used;
            binding.count += 1;
        }
        self.returns.sort_by_key(|&(function, _)| function);
        self.counters.sort_unstable();
    }

    /// Whether what is stored at one time may still be there at a later one, which
    /// is said of no place far behind and of none in the next turn of a loop.
    pub fn reaches(&self, store: u32, later: u32) -> bool {
        let up_to = |time: u32| self.apart.partition_point(|&[_, to, _]| to <= time);
        let between = &self.apart[up_to(store)..up_to(later)];
        between.len() <= FAR && !between.iter().any(|&[from, _, end]| from <= store && later <= end)
    }

    /// What the `return`s of a function give, in their order.
    pub fn returns(&self, function: FnId) -> &[(u32, List)] {
        let first = self.returns.partition_point(|&(within, _)| within < function.0);
        let rest = &self.returns[first..];
        &rest[..rest.partition_point(|&(within, _)| within == function.0)]
    }
}

struct Walk<'w> {
    source: Source<'w>,
    tree: &'w Tree,
    pool: &'w mut Pool,
    out: &'w mut Census,
    /// These four of `out` are at hand.
    noted: Vec<(Local, Use)>,
    bindings: Vec<Binding>,
    open: Vec<Local>,
    stack: Vec<Id>,
    clock: u32,
    /// What the `return` at hand gives, if it is one value.
    returned: Id,
    function: u32,
    loops: u32,
    top: bool,
    outside: bool,
}

/// Which operand it is; those behind the 255th are not told apart.
fn place(slot: usize) -> u8 {
    slot.min(255) as u8
}

impl Walk<'_> {
    fn tick(&mut self) -> u32 {
        self.clock += 1;
        self.clock
    }

    #[inline(always)]
    fn note(&mut self, local: Local, used: Use) {
        let at = self.tick();
        let flags = used.flags | if self.loops != 0 { LOOP } else { 0 };
        let binding = &mut self.bindings[local.index()];
        binding.count += 1;
        // It is over, or was never there.
        self.outside |= binding.end != u32::MAX;
        binding.kinds |= 1 << used.kind as u32;
        self.noted.push((local, Use { at, flags, function: self.function, ..used }));
    }

    fn declare(&mut self, local: Local, home: Home, visible: u32) {
        let binding = &mut self.bindings[local.index()];
        *binding = Binding { home, function: self.function, visible, end: u32::MAX, ..*binding };
        binding.stores += u32::from(!matches!(home, Home::Local { .. }));
        if let Home::Each(_, 1) = home {
            binding.kinds |= ONE_OF;
        }
        self.out.order.push(local);
        self.open.push(local);
    }

    fn close(&mut self, depth: usize) {
        let end = self.tick();
        for local in self.open.drain(depth..) {
            self.bindings[local.index()].end = end;
        }
    }

    fn function(&mut self, id: FnId) {
        let function = &self.tree.functions[id.index()];
        let outer = (self.function, self.loops, self.top, self.open.len());
        (self.function, self.loops, self.top) = (id.0, 0, id.0 == 0);
        self.out.functions[id.index()].parent = outer.0;
        let visible = self.tick();
        self.out.functions[id.index()].visible = visible;
        for (index, at) in function.parameters.range().enumerate() {
            self.declare(self.tree.bindings[at], Home::Parameter(index as u16), visible);
        }
        if id.0 == 0 {
            self.tree.hoisted().for_each(|local| self.declare(local, Home::Local { top: true }, visible));
        }
        let falls = self.statements(function.body);
        self.close(outer.3);
        let made = &mut self.out.functions[id.index()];
        (made.falls, made.end) = (falls, self.clock);
        (self.function, self.loops, self.top) = (outer.0, outer.1, outer.2);
    }

    fn block(&mut self, body: List) -> bool {
        let (depth, top) = (self.open.len(), std::mem::replace(&mut self.top, false));
        let falls = self.statements(body);
        self.close(depth);
        self.top = top;
        falls
    }

    /// An arm of an `if` that began at `first`.
    fn arm(&mut self, first: u32, walk: impl FnOnce(&mut Self) -> bool) -> bool {
        let (start, own) = (self.clock + 1, self.out.apart.len());
        if first != start {
            self.out.apart.push([first, start, start]);
        }
        let falls = walk(self);
        if first != start {
            self.out.apart[own][2] = self.clock;
        }
        if !falls {
            self.out.apart.push([start, self.clock + 1, u32::MAX]);
        }
        falls
    }

    fn repeated(&mut self, body: List) {
        self.loops += 1;
        self.block(body);
        self.loops -= 1;
    }

    /// Whether control gets to the end of a body.
    fn statements(&mut self, body: List) -> bool {
        let mut falls = true;
        for at in body.range() {
            falls &= self.statement(at, body.range().end);
        }
        falls
    }

    fn statement(&mut self, at: usize, end: usize) -> bool {
        let tree = self.tree;
        let node = Id(at as u32);
        // What has operands of its own waits above this.
        let base = self.stack.len();
        match tree.stmts[at] {
            Stmt::Declare { names, values } => {
                let values = tree.list(values);
                let names = &tree.bindings[names.range()];
                if let (&[name], &[value]) = (names, values)
                    && let Expr::Class(class) = tree.expr(value)
                {
                    self.class_declared(name, value, class, node);
                    return true;
                }
                if let (&[name], &[value]) = (names, values)
                    && let Expr::Function(function) = tree.expr(value)
                {
                    // `local function f` can call itself.
                    let visible = self.tick();
                    self.declare(name, Home::Local { top: self.top }, visible);
                    self.set(name, value, node, 0, DECLARED);
                    self.out.functions[function.index()].place = Place::Local(name);
                    self.function(function);
                    return true;
                }
                for (index, &value) in values.iter().enumerate() {
                    let target = names.get(index).map_or(NONE, |name| Id(name.0));
                    self.operand(value, Use::new(Kind::Copied, target));
                }
                self.drain(base);
                let visible = self.tick();
                for (index, &name) in names.iter().enumerate() {
                    self.declare(name, Home::Local { top: self.top }, visible);
                    self.assigned(name, node, index, names.len(), values, DECLARED);
                }
            }
            Stmt::Assign { targets, values } => {
                let (targets, values) = (tree.list(targets), tree.list(values));
                if let (&[target], &[value]) = (targets, values)
                    && let Expr::Class(class) = tree.expr(value)
                {
                    self.class_stored(target, value, class, node);
                    return true;
                }
                for (index, &value) in values.iter().enumerate() {
                    match targets.get(index).map(|&target| tree.expr(target)) {
                        Some(Expr::Local(local)) => self.operand(value, Use::new(Kind::Copied, Id(local.0))),
                        Some(Expr::Field { base, name }) => {
                            if let Expr::Table { .. } = tree.expr(value) {
                                self.out.tables.push((value, targets[index]));
                            }
                            if let Expr::Field { .. } = tree.expr(value)
                                && super::methods::is_callback(self.source.bytes(name))
                            {
                                self.out.callbacks.push(value);
                            }
                            if self.source.bytes(name) == b"__index" {
                                self.out.indexed.extend([base, value]);
                            }
                            self.stored(value, name, targets[index], Place::Field(base, name));
                        }
                        Some(Expr::Index { .. }) => self.operand(value, Use::new(Kind::Item, targets[index])),
                        Some(Expr::Global(name)) => {
                            self.out.defined.push((name, value));
                            if let Expr::Function(function) = tree.expr(value) {
                                self.out.functions[function.index()].place = Place::Global(name);
                            }
                            self.operand(value, Use::new(Kind::Other, NONE));
                        }
                        _ => self.operand(value, Use::new(Kind::Other, NONE)),
                    }
                }
                self.drain(base);
                let breaks = at + 1 < end && tree.stmts[at + 1] == Stmt::Break;
                for (index, &target) in targets.iter().enumerate() {
                    let value = values.get(index).copied().unwrap_or(NONE);
                    match tree.expr(target) {
                        Expr::Local(local) => {
                            self.assigned(local, node, index, targets.len(), values, if breaks { BREAKS } else { 0 })
                        }
                        _ => self.target(target, value),
                    }
                }
                self.drain(base);
            }
            Stmt::Compound { op, target, value } => {
                let added = tree.expr(target);
                match added {
                    Expr::Field { name, .. } => {
                        self.operand(value, Use { name, slot: op as u8, ..Use::new(Kind::Added, NONE) });
                    }
                    _ => self.operand(value, Use::new(Kind::Other, NONE)),
                }
                match added {
                    Expr::Local(local) => {
                        self.note(local, Use { slot: op as u8, ..Use::new(Kind::Update, value) });
                        let binding = &mut self.bindings[local.index()];
                        binding.stores += 1;
                        binding.only = NONE;
                        binding.kinds |= LATER;
                    }
                    _ => self.target(target, NONE),
                }
                self.drain(base);
            }
            Stmt::Call(call) => self.value(call),
            Stmt::If { arms, other } => {
                let first = self.clock + 1;
                let mut falls = other.is_empty();
                for arm in &tree.arms[arms.range()] {
                    let leaves = arm.body.len == 1
                        && matches!(tree.block(arm.body)[0], Stmt::Return(_) | Stmt::Break | Stmt::Continue);
                    falls |= self.arm(first, |walk| {
                        walk.condition(arm.test, node, if leaves { LEAVES } else { 0 }, 0);
                        walk.block(arm.body)
                    });
                }
                if !other.is_empty() {
                    falls |= self.arm(first, |walk| walk.block(other));
                }
                return falls;
            }
            Stmt::While { test, body } => {
                self.condition(test, node, 0, 0);
                self.repeated(body);
            }
            Stmt::Repeat { body, until } => {
                let (depth, top) = (self.open.len(), std::mem::replace(&mut self.top, false));
                self.loops += 1;
                self.statements(body);
                self.condition(until, node, 0, 0);
                self.loops -= 1;
                self.close(depth);
                self.top = top;
            }
            Stmt::Count { local, from, to, step, body } => {
                for (slot, value) in [from, to, step].into_iter().enumerate().filter(|&(_, value)| value != NONE) {
                    self.operand(value, Use { slot: place(slot), ..Use::new(Kind::Limit, node) });
                }
                self.drain(base);
                self.each(&[local], body, |_| Home::Counter(node.0));
                self.out.counters.push(self.bindings[local.index()].visible);
            }
            Stmt::Each { names, values, body } => {
                for (slot, &value) in tree.list(values).iter().enumerate() {
                    self.operand(value, Use { slot: place(slot), ..Use::new(Kind::Iterated, node) });
                }
                self.drain(base);
                self.each(&tree.bindings[names.range()], body, |index| Home::Each(node.0, index));
            }
            Stmt::Return(values) => {
                self.out.returns.push((self.function, values));
                let count = Id(values.len);
                self.returned = match *tree.list(values) {
                    [value] => bare(tree, value),
                    _ => NONE,
                };
                for (slot, &value) in tree.list(values).iter().enumerate() {
                    let used = Use { other: count, slot: place(slot), ..Use::new(Kind::Returned, node) };
                    if let Expr::Or(list) = tree.expr(value)
                        && let Expr::Local(local) = tree.expr(tree.list(list)[0])
                    {
                        self.note(local, Use { flags: THROUGH, ..used });
                    }
                    self.operand(value, used);
                }
                self.drain(base);
                return false;
            }
            Stmt::Break | Stmt::Continue => return false,
            Stmt::Do(body) => return self.block(body),
        }
        true
    }

    fn each(&mut self, names: &[Local], body: List, home: impl Fn(u16) -> Home) {
        let (depth, visible) = (self.open.len(), self.tick());
        for (index, &name) in names.iter().enumerate() {
            self.declare(name, home(index as u16), visible);
        }
        self.repeated(body);
        self.close(depth);
    }

    /// Which value target `index` of `count` gets.
    fn assigned(&mut self, local: Local, node: Id, index: usize, count: usize, values: &[Id], flags: u8) {
        let Some(last) = values.len().checked_sub(1) else { return self.set(local, NONE, node, 0, flags) };
        if index < last || index == last && count <= values.len() {
            return self.set(local, values[index], node, 0, flags);
        }
        let open = matches!(
            self.tree.expr(bare(self.tree, values[last])),
            Expr::Call { .. } | Expr::Method { .. } | Expr::VarArg
        );
        if open {
            self.set(local, values[last], node, index - last, flags | RESULT);
        } else {
            self.set(local, values.get(index).copied().unwrap_or(NONE), node, 0, flags);
        }
    }

    fn set(&mut self, local: Local, value: Id, node: Id, slot: usize, flags: u8) {
        self.note(local, Use { other: node, slot: place(slot), flags, ..Use::new(Kind::Set, value) });
        let binding = &mut self.bindings[local.index()];
        if flags & DECLARED == 0 {
            binding.kinds |= LATER;
        }
        let stored = if value == NONE { Expr::Nil } else { self.tree.expr(value) };
        if stored != Expr::Nil {
            binding.kinds |= match stored {
                Expr::Function(_) => FUNCTION,
                Expr::Call { .. } | Expr::Method { .. } => CALLED,
                Expr::Index { .. } => ONE_OF,
                // `x[key] or default`
                Expr::Or(list) if matches!(self.tree.expr(self.tree.list(list)[0]), Expr::Index { .. }) => ONE_OF,
                Expr::One(_) => STORED & !LATER,
                _ => 0,
            };
            binding.stores += 1;
            binding.only = if binding.stores == 1 && flags & RESULT == 0 { bare(self.tree, value) } else { NONE };
        }
    }

    /// The place a store goes to, but for a variable.
    fn target(&mut self, target: Id, value: Id) {
        match self.tree.expr(target) {
            Expr::Field { base, name } => {
                self.inner(base, name);
                self.operand(base, Use { other: value, name, ..Use::new(Kind::FieldSet, target) });
            }
            Expr::Index { base, key } => {
                self.operand(base, Use { other: value, ..Use::new(Kind::IndexSet, target) });
                self.operand(key, Use { slot: 1, ..Use::new(Kind::Key, target) });
            }
            Expr::Global(name) => self.global(name),
            _ => {}
        }
    }

    fn global(&mut self, name: Text) {
        let at = self.tick();
        self.out.globals.push((name, at));
    }

    /// A value that is stored under a name.
    fn stored(&mut self, value: Id, name: Text, within: Id, place: Place) {
        let tree = self.tree;
        let value = bare(tree, value);
        let used = Use { other: within, name, ..Use::new(Kind::Stored, NONE) };
        match tree.expr(value) {
            Expr::Nil | Expr::True | Expr::False | Expr::VarArg | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) => {}
            Expr::Local(local) => self.note(local, used),
            Expr::Function(function) => {
                self.out.functions[function.index()].place = place;
                self.stack.push(value);
            }
            // `{ rate = p.rate }`: it hands over what it was given.
            Expr::Field { base, name: from } => {
                if let Expr::Local(local) = tree.expr(base)
                    && from == name
                {
                    self.note(local, Use { slot: GIVEN, ..Use::new(Kind::Inner, NONE) });
                }
                self.stack.push(value);
            }
            _ => {
                if let Some(local) = self.kept(value) {
                    self.note(local, Use { flags: THROUGH, ..used });
                } else if let Some(local) = self.taken_from(value) {
                    self.note(local, Use { name, slot: ELEMENT, ..Use::new(Kind::Inner, NONE) });
                }
                self.stack.push(value);
            }
        }
    }

    /// `x` of `x[key]` and of `x[key] or default`.
    fn taken_from(&self, value: Id) -> Option<Local> {
        let tree = self.tree;
        let one = match tree.expr(value) {
            Expr::Or(list) => tree.list(list)[0],
            _ => value,
        };
        match tree.expr(one) {
            Expr::Index { base, .. } => match tree.expr(base) {
                Expr::Local(local) => Some(local),
                _ => None,
            },
            _ => None,
        }
    }

    /// What a store under a name keeps, but for a default, a check or a change
    /// of its form: `x` of `tonumber(x)`, `x or 5`, `if x == nil then 5 else x`.
    fn kept(&self, value: Id) -> Option<Local> {
        let tree = self.tree;
        let local = |id| match tree.expr(bare(tree, id)) {
            Expr::Local(local) => Some(local),
            _ => None,
        };
        match tree.expr(value) {
            Expr::Or(list) => local(tree.list(list)[0]),
            Expr::Unary { op: Unary::Not, value } => match tree.expr(value) {
                Expr::Unary { op: Unary::Not, value } => local(value),
                _ => None,
            },
            Expr::Select { arms, other } => {
                let &[test, then] = tree.list(arms) else { return None };
                let Expr::Binary { op: op @ (Binary::Equal | Binary::NotEqual), left, right } = tree.expr(test) else {
                    return None;
                };
                let value = if op == Binary::Equal { other } else { then };
                (tree.expr(right) == Expr::Nil && local(left).is_some())
                    .then(|| local(value))
                    .flatten()
                    .filter(|&kept| Some(kept) == local(left))
            }
            Expr::Call { callee, args, count, .. } if count != 0 => {
                let kept = local(tree.args[args as usize])?;
                let known = match tree.expr(callee) {
                    Expr::Global(name) => matches!(self.source.bytes(name), b"assert" | b"tonumber" | b"tostring"),
                    Expr::Field { base, name } => match tree.expr(base) {
                        Expr::Global(library) => matches!(
                            (self.source.bytes(library), self.source.bytes(name)),
                            (b"table", b"clone" | b"freeze")
                                | (b"string", b"lower" | b"upper")
                                | (b"math", b"max" | b"min" | b"clamp" | b"floor" | b"abs" | b"round")
                        ),
                        _ => false,
                    },
                    _ => false,
                };
                known.then_some(kept)
            }
            _ => None,
        }
    }

    fn condition(&mut self, test: Id, statement: Id, flags: u8, depth: u32) {
        let test = bare(self.tree, test);
        match self.tree.expr(test) {
            Expr::And(list) if depth < 32 => {
                self.tree.list(list).iter().for_each(|&test| self.condition(test, statement, 0, depth + 1));
            }
            Expr::Or(list) if depth < 32 => {
                self.tree.list(list).iter().for_each(|&test| self.condition(test, statement, flags, depth + 1));
            }
            Expr::Local(local) => self.note(local, Use { flags, ..Use::new(Kind::Tested, statement) }),
            Expr::Unary { op: Unary::Not, value } if let Expr::Local(local) = self.tree.expr(value) => {
                self.note(local, Use { flags: NEGATED, ..Use::new(Kind::Tested, statement) });
            }
            _ => self.value(test),
        }
    }

    fn value(&mut self, id: Id) {
        self.walk(Some(bare(self.tree, id)), self.stack.len());
    }

    /// Notes the use of a variable, or leaves an expression for [`Self::drain`].
    fn operand(&mut self, id: Id, used: Use) {
        if let Some(id) = self.leaf(id, used) {
            self.stack.push(id);
        }
    }

    /// Notes the use of a variable, or gives back an expression that has
    /// operands of its own.
    #[inline(always)]
    fn leaf(&mut self, mut id: Id, used: Use) -> Option<Id> {
        loop {
            match self.tree.expr(id) {
                Expr::Local(local) => {
                    self.note(local, used);
                    return None;
                }
                Expr::Nil | Expr::True | Expr::False | Expr::VarArg | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) => {
                    return None;
                }
                Expr::One(value) => id = value,
                _ => return Some(id),
            }
        }
    }

    /// Of two operands that are left, the first is walked at once.
    fn both(&mut self, first: Option<Id>, second: Option<Id>) -> Option<Id> {
        if first.is_some() {
            self.stack.extend(second);
            return first;
        }
        second
    }

    /// Walks what [`Self::operand`] left above `base`.
    fn drain(&mut self, base: usize) {
        self.turn(base);
        self.walk(None, base);
    }

    /// Walks an expression and what is left above `base`. An expression can be
    /// as deep as the input likes; only functions within functions recurse,
    /// which has a limit.
    fn walk(&mut self, mut next: Option<Id>, base: usize) {
        while let Some(id) = next.or_else(|| if self.stack.len() > base { self.stack.pop() } else { None }) {
            let from = self.stack.len();
            next = self.expression(id);
            self.turn(from);
        }
    }

    /// What was left first is walked first.
    fn turn(&mut self, from: usize) {
        if self.stack.len() > from + 1 {
            self.stack[from..].reverse();
        }
    }

    /// Notes what an expression does, and gives the first of its operands that
    /// has some of its own; the others are left.
    fn expression(&mut self, id: Id) -> Option<Id> {
        let tree = self.tree;
        match tree.expr(id) {
            Expr::Field { base, name } => self.field(base, name, id),
            Expr::Call { callee, args, count, .. } => {
                self.out.calls.push((id, self.function));
                match tree.expr(callee) {
                    Expr::Global(name) => {
                        self.called(id, name, args, count);
                        self.global(name);
                        self.arguments(id, args, count);
                        None
                    }
                    Expr::Field { base, name } => {
                        self.finds(name);
                        self.arguments(id, args, count);
                        self.field(base, name, callee)
                    }
                    Expr::Local(local) => {
                        // A variable that only stands for `React.createElement`.
                        let only = self.bindings[local.index()].only;
                        if only != NONE
                            && let Expr::Field { name, .. } = tree.expr(only)
                        {
                            self.finds(name);
                        }
                        self.note(local, Use::new(Kind::Callee, id));
                        self.arguments(id, args, count);
                        None
                    }
                    _ => {
                        let callee = self.leaf(callee, Use::new(Kind::Callee, id));
                        self.arguments(id, args, count);
                        callee
                    }
                }
            }
            Expr::Method { object, name, args, count, .. } => {
                self.out.calls.push((id, self.function));
                match self.source.bytes(name) {
                    b"Connect" | b"Once" | b"ConnectParallel" | b"connect" if count != 0 => self.out.connections.push(id),
                    b"extend" => self.out.extends = true,
                    _ => {}
                }
                if let Some(local) = self.field_of(object)
                    && api::of_instance(self.pool.read(self.source, name))
                {
                    self.note(local, Use { slot: INSTANCE, ..Use::new(Kind::Inner, NONE) });
                }
                let object = self.leaf(object, Use { name, ..Use::new(Kind::Receiver, id) });
                self.arguments(id, args, count);
                object
            }
            Expr::Binary { op, left, right } => {
                if matches!(op, Binary::Equal | Binary::NotEqual) {
                    self.type_test(left, right);
                    self.type_test(right, left);
                } else if matches!(op, Binary::Add | Binary::Mul) && matches!(self.tree.expr(left), Expr::Number(_)) {
                    self.out.first.push(id);
                }
                let left = self.leaf(left, Use::new(Kind::Operand, id));
                let right = self.leaf(right, Use { slot: 1, ..Use::new(Kind::Operand, id) });
                self.both(left, right)
            }
            Expr::Index { base, key } => {
                let base = self.leaf(base, Use::new(Kind::Index, id));
                let key = self.leaf(key, Use::new(Kind::Key, id));
                self.both(base, key)
            }
            Expr::Unary { op, value } => {
                let used = match op {
                    Unary::Not => Use::new(Kind::Tested, NONE),
                    Unary::Length => Use::new(Kind::Length, id),
                    Unary::Minus => Use::new(Kind::Operand, id),
                };
                self.leaf(value, Use { flags: NEGATED, ..used })
            }
            Expr::Global(name) => {
                self.global(name);
                None
            }
            Expr::Function(function) => {
                self.function(function);
                None
            }
            Expr::Table { items } => {
                for item in &tree.items[items.range()] {
                    match item.key {
                        Key::Name(name) => self.entry(item.value, name, id),
                        Key::Next => self.operand(item.value, Use::new(Kind::Item, id)),
                        Key::Value(key) => {
                            self.operand(key, Use::new(Kind::Key, NONE));
                            self.operand(item.value, Use::new(Kind::Item, id));
                        }
                    }
                }
                None
            }
            Expr::And(list) => {
                let list = tree.list(list);
                for (index, &value) in list.iter().enumerate() {
                    let kind = if index + 1 == list.len() { Kind::Other } else { Kind::Tested };
                    self.operand(value, Use::new(kind, NONE));
                }
                None
            }
            Expr::Or(list) => {
                let list = tree.list(list);
                if let Some(local) = self.field_of(list[0])
                    && matches!(tree.expr(list[1]), Expr::Number(_) | Expr::String(_) | Expr::True | Expr::False | Expr::Table { .. })
                {
                    self.note(local, Use { slot: OPTIONAL, ..Use::new(Kind::Inner, NONE) });
                }
                self.operand(list[0], Use::new(Kind::Defaulted, list[1]));
                for &value in &list[1..] {
                    self.operand(value, Use::new(Kind::Other, NONE));
                }
                None
            }
            Expr::Select { arms, other } => {
                for (index, &value) in tree.list(arms).iter().enumerate() {
                    self.operand(value, Use::new(if index % 2 == 0 { Kind::Tested } else { Kind::Other }, NONE));
                }
                self.operand(other, Use::new(Kind::Other, NONE));
                None
            }
            Expr::Vector(_) => {
                self.out.vectors = true;
                None
            }
            _ => None,
        }
    }

    // Few scripts have classes: what is done for them stands apart from the walk.

    #[cold]
    fn class_declared(&mut self, name: Local, value: Id, class: u32, node: Id) {
        self.extended(class);
        // The methods of a class can make its objects.
        if !self.tree.first_classes {
            let visible = self.tick();
            self.declare(name, Home::Local { top: self.top }, visible);
        }
        self.set(name, value, node, 0, DECLARED);
        self.methods(value, class, name);
    }

    #[cold]
    fn class_stored(&mut self, target: Id, value: Id, class: u32, node: Id) {
        self.extended(class);
        match self.tree.expr(target) {
            Expr::Local(local) => {
                self.methods(value, class, local);
                self.set(local, value, node, 0, 0);
            }
            // It is called like the class.
            _ => {
                self.methods(value, class, Local(u32::MAX));
                if let Expr::Global(name) = self.tree.expr(target) {
                    self.out.defined.push((name, value));
                }
                let base = self.stack.len();
                self.target(target, value);
                self.drain(base);
            }
        }
    }

    fn extended(&mut self, class: u32) {
        if let Some(base) = self.tree.classes[class as usize].base() {
            let from = self.stack.len();
            self.operand(base, Use::new(Kind::Extended, NONE));
            self.drain(from);
        }
    }

    /// The methods of a class that goes to a variable, if it does.
    fn methods(&mut self, id: Id, class: u32, local: Local) {
        let tree = self.tree;
        let start = self.tick();
        for member in &tree.members[tree.classes[class as usize].members.range()] {
            if member.method != NONE
                && let Expr::Function(function) = tree.expr(member.method)
            {
                self.out.functions[function.index()].place = Place::Entry(id, member.name);
                self.function(function);
            }
        }
        let end = self.tick();
        self.out.classes.push(Declared { class, local, start, end });
    }

    /// `base.name`, which is `id`.
    fn field(&mut self, base: Id, name: Text, id: Id) -> Option<Id> {
        self.inner(base, name);
        self.leaf(base, Use { name, ..Use::new(Kind::Field, id) })
    }

    /// `{ name = value }`.
    fn entry(&mut self, value: Id, name: Text, table: Id) {
        // Most values of a table of data.
        if matches!(self.tree.expr(value), Expr::Number(_) | Expr::String(_) | Expr::True | Expr::False) {
            return;
        }
        if self.source.bytes(name) == b"__index" {
            self.out.indexed.push(value);
        }
        self.stored(value, name, table, Place::Entry(table, name));
    }

    fn arguments(&mut self, call: Id, args: u32, count: u16) {
        let flags = if call == self.returned { THROUGH } else { 0 };
        for (slot, &value) in self.tree.args[args as usize..][..usize::from(count)].iter().enumerate() {
            let slot = place(slot);
            if let Some(value) = self.leaf(value, Use { slot, flags, ..Use::new(Kind::Argument, call) }) {
                if let Expr::Function(function) = self.tree.expr(value) {
                    self.out.functions[function.index()].place = Place::Argument(call, slot);
                }
                self.stack.push(value);
            }
        }
    }

    /// `x` of `x.name`.
    fn field_of(&self, value: Id) -> Option<Local> {
        match self.tree.expr(value) {
            Expr::Field { base, .. } => match self.tree.expr(base) {
                Expr::Local(local) => Some(local),
                _ => None,
            },
            _ => None,
        }
    }

    /// Notes a field of a field, if it says what has it.
    fn inner(&mut self, base: Id, name: Text) {
        if let Some(local) = self.field_of(base)
            && api::on_screen(self.pool.read(self.source, name))
        {
            self.note(local, Use { slot: SCREEN, ..Use::new(Kind::Inner, NONE) });
        }
    }

    /// Notes what is said by the function of the host or the library a call
    /// calls.
    fn called(&mut self, call: Id, function: Text, args: u32, count: u16) {
        match self.source.bytes(function) {
            b"require" if count == 1 => self.imports(self.tree.args[args as usize]),
            b"assert" if count == 2 => self.asserted(self.tree.args[args as usize], self.tree.args[args as usize + 1]),
            b"setmetatable" if count == 2 => self.out.metatables.push(call),
            _ => {}
        }
    }

    /// The same of the field a call calls.
    fn finds(&mut self, function: Text) {
        match self.source.bytes(function) {
            b"createElement" => self.out.functions[self.function as usize].renders = true,
            b"extend" => self.out.extends = true,
            _ => {}
        }
    }

    fn type_test(&mut self, call: Id, name: Id) {
        if let (Expr::Call { callee, args, count: 1, .. }, Expr::String(name)) =
            (self.tree.expr(call), self.tree.expr(name))
            && let Expr::Local(local) = self.tree.expr(self.tree.args[args as usize])
            && let Expr::Global(function) = self.tree.expr(callee)
            && matches!(self.source.bytes(function), b"typeof" | b"type")
        {
            self.note(local, Use { name, ..Use::new(Kind::TypeTest, NONE) });
        }
    }

    /// `require(x.a.b)` says something of `x`.
    fn imports(&mut self, path: Id) {
        let mut root = path;
        while let Expr::Field { base, .. } = self.tree.expr(root) {
            root = base;
        }
        if let Expr::Local(local) = self.tree.expr(root)
            && root != path
        {
            self.note(local, Use::new(Kind::Imports, NONE));
        }
    }

    /// `assert(typeof(x) == "Instance", "Bad x")` of the one variable in it.
    fn asserted(&mut self, test: Id, message: Id) {
        let Expr::String(message) = self.tree.expr(message) else { return };
        let mut found = None;
        let mut stack = vec![test];
        while let Some(id) = stack.pop() {
            match self.tree.expr(id) {
                Expr::Local(local) if *found.get_or_insert(local) != local => return,
                Expr::Function(_) | Expr::Table { .. } => return,
                // Of a call its arguments are looked at, not what is called.
                Expr::Call { args, count, .. } => {
                    stack.extend_from_slice(&self.tree.args[args as usize..args as usize + usize::from(count)]);
                }
                _ => self.tree.operands(id, &mut |operand| stack.push(operand)),
            }
        }
        if let Some(local) = found {
            self.note(local, Use { name: message, ..Use::new(Kind::Checked, NONE) });
        }
    }
}
