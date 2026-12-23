//! One walk over the finished program in the order it is printed. It notes
//! where every variable is declared and what is done with it, and decides
//! nothing.
//!
//! A clock ticks at every declaration, use and end of a scope. Scopes nest, so
//! a variable can be read exactly at the times `visible..=end`, and whether two
//! names meet is a comparison of numbers.

use super::{
    api,
    pool::{Pool, Source, Word},
    vocabulary as w,
};
use crate::engine::tree::{Binary, Expr, FnId, Id, Key, List, Local, NONE, Stmt, Text, Tree, Unary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// `x = value`: `node` the value or [`NONE`], with [`RESULT`] one of the
    /// results of the call it is, `slot` which; `other` the statement.
    Set,
    /// `x op= node`, `slot` the operator.
    Update,
    /// `x.word`, `node` the expression.
    Field,
    /// `node = other` where `node` is `x.word`.
    FieldSet,
    /// `x[key]`, `node` the expression.
    Index,
    /// `node = other` where `node` is `x[key]`.
    IndexSet,
    /// `t[x]`, `node` the expression, or [`NONE`] in a table.
    Key,
    /// `x(...)`, `node` the call.
    Callee,
    /// `x:word(...)`, `node` the call.
    Receiver,
    /// Argument `slot` of the call `node`; [`THROUGH`] if that is all a
    /// `return` gives.
    Argument,
    /// An operand of `node`, `slot` which.
    Operand,
    /// `#x`.
    Length,
    /// Stored under the name `word` in the field or the table `other`;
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
    /// `type(x) == word`.
    TypeTest,
    /// The one variable in the condition of `assert(..., word)`.
    Checked,
    /// `require(x.a.b)`.
    Imports,
    /// `y.word += x`, `slot` the operator.
    Added,
    /// What is done with a field of it: `slot` one of [`SCREEN`],
    /// [`INSTANCE`], [`OPTIONAL`] and [`GIVEN`].
    Inner,
    /// `class ... extends x`.
    Extended,
    Other,
}

/// Some [`Kind`]s as bits.
pub(super) type Kinds = u32;
/// Stored into after its declaration, beside the bits of the kinds.
pub(super) const LATER: Kinds = 1 << 31;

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

#[derive(Clone, Copy, Debug)]
pub(super) struct Use {
    pub at: u32,
    pub node: Id,
    pub other: Id,
    /// [`w::NOTHING`] where the kind has none.
    pub word: Word,
    /// The function it stands in, by its place among [`Tree::functions`].
    pub function: u32,
    pub kind: Kind,
    pub slot: u8,
    pub flags: u8,
}

impl Use {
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
        self.kinds & !any(&[Kind::Set]) == 0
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
    pub vectors: bool,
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
        self.metatables.clear();
        self.extends = false;
        self.tables.clear();
        self.indexed.clear();
        self.globals.clear();
        self.defined.clear();
        self.returns.clear();
        self.counters.clear();
        self.vectors = false;
        self.open.clear();
        self.stack.clear();
        if !tree.functions.is_empty() {
            let mut walk = Walk { source, tree, pool, out: self, clock: 0, returned: NONE, function: 0, loops: 0, top: true };
            walk.function(FnId(0));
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
    clock: u32,
    /// What the `return` at hand gives, if it is one value.
    returned: Id,
    function: u32,
    loops: u32,
    top: bool,
}

impl Walk<'_> {
    fn word(&mut self, text: Text) -> Word {
        self.pool.read(self.source, text)
    }

    fn tick(&mut self) -> u32 {
        self.clock += 1;
        self.clock
    }

    fn note(&mut self, local: Local, kind: Kind, node: Id, slot: usize, flags: u8) {
        self.note_all(local, kind, node, NONE, w::NOTHING, slot, flags);
    }

    #[allow(clippy::too_many_arguments)]
    fn note_all(&mut self, local: Local, kind: Kind, node: Id, other: Id, word: Word, slot: usize, flags: u8) {
        let at = self.tick();
        let slot = slot.min(255) as u8;
        let flags = flags | if self.loops != 0 { LOOP } else { 0 };
        let binding = &mut self.out.bindings[local.index()];
        binding.count += 1;
        binding.kinds |= 1 << kind as u32;
        self.out.noted.push((local, Use { at, node, other, word, function: self.function, kind, slot, flags }));
    }

    fn declare(&mut self, local: Local, home: Home, visible: u32) {
        let binding = &mut self.out.bindings[local.index()];
        *binding = Binding { home, function: self.function, visible, end: u32::MAX, ..*binding };
        binding.stores += u32::from(!matches!(home, Home::Local { .. }));
        self.out.order.push(local);
        self.out.open.push(local);
    }

    fn close(&mut self, depth: usize) {
        let end = self.tick();
        for local in self.out.open.drain(depth..) {
            self.out.bindings[local.index()].end = end;
        }
    }

    fn function(&mut self, id: FnId) {
        let function = &self.tree.functions[id.index()];
        let outer = (self.function, self.loops, self.top, self.out.open.len());
        (self.function, self.loops, self.top) = (id.0, 0, id.0 == 0);
        self.out.functions[id.index()].parent = outer.0;
        let visible = self.tick();
        for (index, at) in function.parameters.range().enumerate() {
            self.declare(self.tree.bindings[at], Home::Parameter(index as u16), visible);
        }
        if id.0 == 0 {
            self.tree.hoisted().for_each(|local| self.declare(local, Home::Local { top: true }, visible));
        }
        self.out.functions[id.index()].falls = self.statements(function.body);
        self.close(outer.3);
        (self.function, self.loops, self.top) = (outer.0, outer.1, outer.2);
    }

    fn block(&mut self, body: List) -> bool {
        let (depth, top) = (self.out.open.len(), std::mem::replace(&mut self.top, false));
        let falls = self.statements(body);
        self.close(depth);
        self.top = top;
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
        let base = self.out.stack.len();
        match tree.stmts[at] {
            Stmt::Declare { names, values } => {
                let values = tree.list(values);
                let names = &tree.bindings[names.range()];
                if let (&[name], &[value]) = (names, values)
                    && let Expr::Class(class) = tree.expr(value)
                {
                    // So can the methods of a class make its objects.
                    self.extended(class);
                    if !tree.first_classes {
                        let visible = self.tick();
                        self.declare(name, Home::Local { top: self.top }, visible);
                    }
                    self.set(name, value, node, 0, DECLARED);
                    self.methods(value, class, name);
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
                    self.operand(value, Kind::Copied, target, 0, 0);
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
                    self.extended(class);
                    match tree.expr(target) {
                        Expr::Local(local) => {
                            self.methods(value, class, local);
                            self.set(local, value, node, 0, 0);
                        }
                        // It is called like the class.
                        _ => {
                            self.methods(value, class, Local(u32::MAX));
                            if let Expr::Global(name) = tree.expr(target) {
                                self.out.defined.push((name, value));
                            }
                            self.target(target, value);
                            self.drain(base);
                        }
                    }
                    return true;
                }
                for (index, &value) in values.iter().enumerate() {
                    match targets.get(index).map(|&target| tree.expr(target)) {
                        Some(Expr::Local(local)) => self.operand(value, Kind::Copied, Id(local.0), 0, 0),
                        Some(Expr::Field { base, name }) => {
                            if let Expr::Table { .. } = tree.expr(value) {
                                self.out.tables.push((value, targets[index]));
                            }
                            if self.word(name) == w::__index {
                                self.out.indexed.extend([base, value]);
                            }
                            self.stored(value, name, targets[index], Place::Field(base, name));
                        }
                        Some(Expr::Index { .. }) => self.operand(value, Kind::Item, targets[index], 0, 0),
                        Some(Expr::Global(name)) => {
                            self.out.defined.push((name, value));
                            if let Expr::Function(function) = tree.expr(value) {
                                self.out.functions[function.index()].place = Place::Global(name);
                            }
                            self.operand(value, Kind::Other, NONE, 0, 0);
                        }
                        _ => self.operand(value, Kind::Other, NONE, 0, 0),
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
                        let word = self.word(name);
                        self.operand_all(value, Kind::Added, NONE, NONE, word, op as usize, 0);
                    }
                    _ => self.operand(value, Kind::Other, NONE, 0, 0),
                }
                match added {
                    Expr::Local(local) => {
                        self.note(local, Kind::Update, value, op as usize, 0);
                        let binding = &mut self.out.bindings[local.index()];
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
                let mut falls = other.is_empty();
                for arm in &tree.arms[arms.range()] {
                    let leaves = arm.body.len == 1
                        && matches!(tree.block(arm.body)[0], Stmt::Return(_) | Stmt::Break | Stmt::Continue);
                    self.condition(arm.test, node, if leaves { LEAVES } else { 0 }, 0);
                    falls |= self.block(arm.body);
                }
                if !other.is_empty() {
                    falls |= self.block(other);
                }
                return falls;
            }
            Stmt::While { test, body } => {
                self.condition(test, node, 0, 0);
                self.repeated(body);
            }
            Stmt::Repeat { body, until } => {
                let (depth, top) = (self.out.open.len(), std::mem::replace(&mut self.top, false));
                self.loops += 1;
                self.statements(body);
                self.condition(until, node, 0, 0);
                self.loops -= 1;
                self.close(depth);
                self.top = top;
            }
            Stmt::Count { local, from, to, step, body } => {
                for (slot, value) in [from, to, step].into_iter().enumerate().filter(|&(_, value)| value != NONE) {
                    self.operand(value, Kind::Limit, node, slot, 0);
                }
                self.drain(base);
                self.each(&[local], body, |_| Home::Counter(node.0));
                self.out.counters.push(self.out.bindings[local.index()].visible);
            }
            Stmt::Each { names, values, body } => {
                for (slot, &value) in tree.list(values).iter().enumerate() {
                    self.operand(value, Kind::Iterated, node, slot, 0);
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
                    if let Expr::Or(list) = tree.expr(value)
                        && let Expr::Local(local) = tree.expr(tree.list(list)[0])
                    {
                        self.note_all(local, Kind::Returned, node, count, w::NOTHING, slot, THROUGH);
                    }
                    self.operand_all(value, Kind::Returned, node, count, w::NOTHING, slot, 0);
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
        let (depth, visible) = (self.out.open.len(), self.tick());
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
        self.note_all(local, Kind::Set, value, node, w::NOTHING, slot, flags);
        let binding = &mut self.out.bindings[local.index()];
        if flags & DECLARED == 0 {
            binding.kinds |= LATER;
        }
        if value != NONE && self.tree.expr(value) != Expr::Nil {
            binding.stores += 1;
            binding.only = if binding.stores == 1 && flags & RESULT == 0 { bare(self.tree, value) } else { NONE };
        }
    }

    /// The place a store goes to, but for a variable.
    fn target(&mut self, target: Id, value: Id) {
        match self.tree.expr(target) {
            Expr::Field { base, name } => {
                self.inner(base, name);
                let word = self.word(name);
                self.operand_all(base, Kind::FieldSet, target, value, word, 0, 0);
            }
            Expr::Index { base, key } => {
                self.operand_all(base, Kind::IndexSet, target, value, w::NOTHING, 0, 0);
                self.operand(key, Kind::Key, target, 1, 0);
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
        match tree.expr(value) {
            Expr::Nil | Expr::True | Expr::False | Expr::VarArg | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) => {}
            Expr::Local(local) => {
                let word = self.word(name);
                self.note_all(local, Kind::Stored, NONE, within, word, 0, 0);
            }
            Expr::Function(function) => {
                self.out.functions[function.index()].place = place;
                self.out.stack.push(value);
            }
            // `{ rate = p.rate }`: it hands over what it was given.
            Expr::Field { base, name: from } => {
                if let Expr::Local(local) = tree.expr(base)
                    && from == name
                {
                    self.note(local, Kind::Inner, NONE, GIVEN.into(), 0);
                }
                self.out.stack.push(value);
            }
            _ => {
                if let Some(local) = self.kept(value) {
                    let word = self.word(name);
                    self.note_all(local, Kind::Stored, NONE, within, word, 0, THROUGH);
                }
                self.out.stack.push(value);
            }
        }
    }

    /// What a store under a name keeps, but for a default, a check or a change
    /// of its form: `x` of `tonumber(x)`, `x or 5`, `if x == nil then 5 else x`.
    fn kept(&mut self, value: Id) -> Option<Local> {
        let tree = self.tree;
        let local = |id| match tree.expr(bare(tree, id)) {
            Expr::Local(local) => Some(local),
            _ => None,
        };
        match tree.expr(value) {
            Expr::Or(list) => local(tree.list(list)[0]),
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
                    Expr::Global(name) => matches!(self.word(name), w::assert | w::tonumber | w::tostring),
                    Expr::Field { base, name } => match tree.expr(base) {
                        Expr::Global(library) => matches!(
                            (self.word(library), self.word(name)),
                            (w::table, w::clone | w::freeze)
                                | (w::string, w::lower | w::upper)
                                | (w::math, w::max | w::min | w::clamp | w::floor | w::abs | w::round)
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
            Expr::Local(local) => self.note(local, Kind::Tested, statement, 0, flags),
            Expr::Unary { op: Unary::Not, value } if let Expr::Local(local) = self.tree.expr(value) => {
                self.note(local, Kind::Tested, statement, 0, NEGATED);
            }
            _ => self.value(test),
        }
    }

    fn value(&mut self, id: Id) {
        let base = self.out.stack.len();
        self.out.stack.push(bare(self.tree, id));
        self.drain(base);
    }

    fn operand(&mut self, id: Id, kind: Kind, node: Id, slot: usize, flags: u8) {
        self.operand_all(id, kind, node, NONE, w::NOTHING, slot, flags);
    }

    /// Notes the use of a variable, or leaves an expression for [`Self::drain`].
    #[allow(clippy::too_many_arguments)]
    fn operand_all(&mut self, mut id: Id, kind: Kind, node: Id, other: Id, word: Word, slot: usize, flags: u8) {
        loop {
            match self.tree.expr(id) {
                Expr::Local(local) => return self.note_all(local, kind, node, other, word, slot, flags),
                Expr::Nil | Expr::True | Expr::False | Expr::VarArg | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) => {
                    return;
                }
                Expr::One(value) => id = value,
                _ => return self.out.stack.push(id),
            }
        }
    }

    /// Walks what [`Self::operand`] left above `base`. An expression can be as
    /// deep as the input likes; only functions within functions recurse, which
    /// has a limit.
    fn drain(&mut self, base: usize) {
        self.turn(base);
        while self.out.stack.len() > base {
            let id = self.out.stack.pop().expect("more than the base");
            let from = self.out.stack.len();
            self.expression(id);
            self.turn(from);
        }
    }

    /// What was left first is walked first.
    fn turn(&mut self, from: usize) {
        if self.out.stack.len() > from + 1 {
            self.out.stack[from..].reverse();
        }
    }

    fn expression(&mut self, id: Id) {
        let tree = self.tree;
        match tree.expr(id) {
            Expr::Vector(_) => self.out.vectors = true,
            Expr::Global(name) => self.global(name),
            Expr::Field { base, name } => {
                self.inner(base, name);
                self.member(base, name, id);
            }
            Expr::Index { base, key } => {
                self.operand(base, Kind::Index, id, 0, 0);
                self.operand(key, Kind::Key, id, 0, 0);
            }
            Expr::Call { callee, args, count, .. } => {
                self.out.calls.push((id, self.function));
                self.called(id, callee, args, count);
                self.operand(callee, Kind::Callee, id, 0, 0);
                self.arguments(id, args, count);
            }
            Expr::Method { object, name, args, count, .. } => {
                self.out.calls.push((id, self.function));
                let method = self.word(name);
                match method {
                    w::Connect | w::Once | w::ConnectParallel | w::connect if count != 0 => self.out.connections.push(id),
                    w::extend => self.out.extends = true,
                    _ => {}
                }
                if let Some(local) = self.field_of(object)
                    && api::of_instance(method)
                {
                    self.note(local, Kind::Inner, NONE, INSTANCE.into(), 0);
                }
                self.operand_all(object, Kind::Receiver, id, NONE, method, 0, 0);
                self.arguments(id, args, count);
            }
            Expr::Function(function) => self.function(function),
            Expr::Table { items } => {
                for item in &tree.items[items.range()] {
                    match item.key {
                        Key::Name(name) => self.entry(item.value, name, id),
                        Key::Next => self.operand(item.value, Kind::Item, id, 0, 0),
                        Key::Value(key) => {
                            self.operand(key, Kind::Key, NONE, 0, 0);
                            self.operand(item.value, Kind::Item, id, 0, 0);
                        }
                    }
                }
            }
            Expr::Unary { op, value } => {
                let kind = match op {
                    Unary::Not => Kind::Tested,
                    Unary::Length => Kind::Length,
                    Unary::Minus => Kind::Operand,
                };
                let node = if op == Unary::Not { NONE } else { id };
                self.operand(value, kind, node, 0, NEGATED);
            }
            Expr::Binary { op, left, right } => {
                if matches!(op, Binary::Equal | Binary::NotEqual) {
                    self.type_test(left, right);
                    self.type_test(right, left);
                }
                self.operand(left, Kind::Operand, id, 0, 0);
                self.operand(right, Kind::Operand, id, 1, 0);
            }
            Expr::And(list) => {
                let list = tree.list(list);
                for (index, &value) in list.iter().enumerate() {
                    let kind = if index + 1 == list.len() { Kind::Other } else { Kind::Tested };
                    self.operand(value, kind, NONE, 0, 0);
                }
            }
            Expr::Or(list) => {
                let list = tree.list(list);
                if let Some(local) = self.field_of(list[0])
                    && matches!(tree.expr(list[1]), Expr::Number(_) | Expr::String(_) | Expr::True | Expr::False | Expr::Table { .. })
                {
                    self.note(local, Kind::Inner, NONE, OPTIONAL.into(), 0);
                }
                self.operand(list[0], Kind::Defaulted, list[1], 0, 0);
                for &value in &list[1..] {
                    self.operand(value, Kind::Other, NONE, 0, 0);
                }
            }
            Expr::Select { arms, other } => {
                for (index, &value) in tree.list(arms).iter().enumerate() {
                    self.operand(value, if index % 2 == 0 { Kind::Tested } else { Kind::Other }, NONE, 0, 0);
                }
                self.operand(other, Kind::Other, NONE, 0, 0);
            }
            _ => {}
        }
    }

    fn extended(&mut self, class: u32) {
        if let Some(base) = self.tree.classes[class as usize].base() {
            let from = self.out.stack.len();
            self.operand(base, Kind::Extended, NONE, 0, 0);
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

    /// `{ name = value }`.
    fn entry(&mut self, value: Id, name: Text, table: Id) {
        // Most values of a table of data.
        if matches!(self.tree.expr(value), Expr::Number(_) | Expr::String(_) | Expr::True | Expr::False) {
            return;
        }
        if self.word(name) == w::__index {
            self.out.indexed.push(value);
        }
        self.stored(value, name, table, Place::Entry(table, name));
    }

    /// `base.name`, which is `field`.
    fn member(&mut self, base: Id, name: Text, field: Id) {
        match self.tree.expr(base) {
            Expr::Local(_) | Expr::One(_) => {
                let word = self.word(name);
                self.operand_all(base, Kind::Field, field, NONE, word, 0, 0);
            }
            _ => self.operand(base, Kind::Field, field, 0, 0),
        }
    }

    fn arguments(&mut self, call: Id, args: u32, count: u16) {
        let flags = if call == self.returned { THROUGH } else { 0 };
        for slot in 0..usize::from(count) {
            let value = self.tree.args[args as usize + slot];
            if let Expr::Function(function) = self.tree.expr(value) {
                self.out.functions[function.index()].place = Place::Argument(call, slot.min(255) as u8);
            }
            self.operand(value, Kind::Argument, call, slot, flags);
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
            && api::on_screen(self.word(name))
        {
            self.note(local, Kind::Inner, NONE, SCREEN.into(), 0);
        }
    }

    /// Notes what is said by the function a call calls.
    fn called(&mut self, call: Id, callee: Id, args: u32, count: u16) {
        match self.tree.expr(callee) {
            Expr::Global(name) => match self.word(name) {
                w::require if count == 1 => self.imports(self.tree.args[args as usize]),
                w::assert if count == 2 => self.asserted(self.tree.args[args as usize], self.tree.args[args as usize + 1]),
                w::setmetatable if count == 2 => self.out.metatables.push(call),
                _ => {}
            },
            Expr::Field { name, .. } => match self.word(name) {
                w::createElement => self.out.functions[self.function as usize].renders = true,
                w::extend => self.out.extends = true,
                _ => {}
            },
            // A variable that only stands for `React.createElement`.
            Expr::Local(local) => {
                let only = self.out.bindings[local.index()].only;
                if only != NONE
                    && let Expr::Field { name, .. } = self.tree.expr(only)
                    && self.word(name) == w::createElement
                {
                    self.out.functions[self.function as usize].renders = true;
                }
            }
            _ => {}
        }
    }

    fn type_test(&mut self, call: Id, name: Id) {
        if let (Expr::Call { callee, args, count: 1, .. }, Expr::String(name)) =
            (self.tree.expr(call), self.tree.expr(name))
            && let Expr::Local(local) = self.tree.expr(self.tree.args[args as usize])
            && let Expr::Global(function) = self.tree.expr(callee)
            && matches!(self.word(function), w::r#typeof | w::r#type)
        {
            let word = self.word(name);
            self.note_all(local, Kind::TypeTest, NONE, NONE, word, 0, 0);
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
            self.note(local, Kind::Imports, NONE, 0, 0);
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
            let word = self.word(message);
            self.note_all(local, Kind::Checked, NONE, NONE, word, 0, 0);
        }
    }
}
