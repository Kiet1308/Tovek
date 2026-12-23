//! One walk over the finished program in the order it is printed. It notes
//! where every variable is declared and what is done with it, and decides
//! nothing.
//!
//! A clock ticks at every declaration, use and end of a scope. Scopes nest, so
//! a variable can be read exactly at the times `visible..=end`, and whether two
//! names meet is a comparison of numbers.

use super::{Agreed, api, own};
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
    /// Stored under the name `node` in the field or the table `other`;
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
    /// `type(x) == node`, a string.
    TypeTest,
    /// The one variable in the condition of `assert(..., node)`.
    Checked,
    /// `require(x.a.b)`.
    Imports,
    /// `y.node += x`, `slot` the operator.
    Added,
    /// What is done with a field of it: `slot` one of [`SCREEN`],
    /// [`INSTANCE`], [`OPTIONAL`] and [`GIVEN`].
    Inner,
    /// `class ... extends x`.
    Extended,
    Other,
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
pub(super) const SCREEN: usize = 1;
/// `x.a:FindFirstChild(...)`.
pub(super) const INSTANCE: usize = 2;
/// `{ a = x.a }`.
pub(super) const GIVEN: usize = 8;
/// `x.a or 5`.
pub(super) const OPTIONAL: usize = 4;

#[derive(Clone, Copy, Debug)]
pub(super) struct Use {
    pub at: u32,
    pub node: Id,
    pub other: Id,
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

    pub fn text(self) -> Text {
        Text(self.node.0)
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
    /// The literal all stores into its field `Name` give it.
    pub title: Agreed<Option<Text>>,
    first: u32,
    count: u32,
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

pub(super) struct Census<'t> {
    tree: &'t Tree,
    strings: &'t [&'t [u8]],
    clock: u32,
    noted: Vec<(Local, Use)>,
    uses: Vec<Use>,
    pub bindings: Vec<Binding>,
    /// As they are declared.
    pub order: Vec<Local>,
    pub functions: Vec<Made>,
    pub classes: Vec<Declared>,
    pub calls: Vec<(Id, u32)>,
    /// `base.name = value`.
    pub stores: Vec<(Id, Id)>,
    pub globals: Vec<(Text, u32)>,
    pub defined: Vec<(Text, Id)>,
    /// By function.
    returns: Vec<(u32, List)>,
    /// `{ __index = value }`.
    pub indexed: Vec<Id>,
    /// When each counting loop starts.
    pub counters: Vec<u32>,
    pub vectors: bool,
    open: Vec<Local>,
    /// What the `return` at hand gives, if it is one value.
    returned: Id,
    stack: Vec<Id>,
    base: usize,
    function: u32,
    loops: u32,
    top: bool,
}

/// `(f())` is `f()` where one value is wanted.
pub(super) fn bare(tree: &Tree, mut id: Id) -> Id {
    while let Expr::One(value) = tree.expr(id) {
        id = value;
    }
    id
}

/// What a store under a name keeps, but for a default, a check or a change of
/// its form: `x` of `tonumber(x)`, `x or 5`, `if x == nil then 5 else x`.
fn kept(tree: &Tree, strings: &[&[u8]], value: Id) -> Option<Local> {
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
            let known = match tree.expr(callee) {
                Expr::Global(name) => matches!(tree.text(strings, name), b"assert" | b"tonumber" | b"tostring"),
                Expr::Field { base, name } => match tree.expr(base) {
                    Expr::Global(library) => matches!(
                        (tree.text(strings, library), tree.text(strings, name)),
                        (b"table", b"clone" | b"freeze")
                            | (b"string", b"lower" | b"upper")
                            | (b"math", b"max" | b"min" | b"clamp" | b"floor" | b"abs" | b"round")
                    ),
                    _ => false,
                },
                _ => false,
            };
            if known { local(tree.args[args as usize]) } else { None }
        }
        _ => None,
    }
}

impl<'t> Census<'t> {
    pub fn of(tree: &'t Tree, strings: &'t [&'t [u8]]) -> Self {
        let nowhere = Binding {
            home: Home::Nowhere,
            function: 0,
            visible: 0,
            end: 0,
            stores: 0,
            only: NONE,
            title: Agreed::Unseen,
            first: 0,
            count: 0,
        };
        let mut census = Self {
            tree,
            strings,
            clock: 0,
            noted: Vec::with_capacity(tree.exprs.len() / 2),
            uses: Vec::new(),
            bindings: vec![nowhere; tree.locals.len()],
            order: Vec::with_capacity(tree.locals.len()),
            functions: vec![Made::default(); tree.functions.len()],
            classes: Vec::new(),
            calls: Vec::with_capacity(tree.exprs.len() / 8),
            stores: Vec::with_capacity(tree.stmts.len() / 4),
            globals: Vec::with_capacity(tree.exprs.len() / 8),
            defined: Vec::new(),
            returns: Vec::with_capacity(tree.functions.len()),
            indexed: Vec::new(),
            counters: Vec::new(),
            vectors: false,
            open: Vec::with_capacity(tree.locals.len().min(64)),
            returned: NONE,
            stack: Vec::with_capacity(32),
            base: 0,
            function: 0,
            loops: 0,
            top: true,
        };
        if !tree.functions.is_empty() {
            census.function(FnId(0));
        }
        census.sort();
        census
    }

    /// Everything done with a variable, in the order it is printed.
    pub fn uses(&self, local: Local) -> &[Use] {
        let binding = &self.bindings[local.index()];
        &self.uses[binding.first as usize..(binding.first + binding.count) as usize]
    }

    fn sort(&mut self) {
        for (local, _) in &self.noted {
            self.bindings[local.index()].count += 1;
        }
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
        self.noted = Vec::new();
        self.returns.sort_by_key(|&(function, _)| function);
        self.counters.sort_unstable();
    }

    /// What the `return`s of a function give, in their order.
    pub fn returns(&self, function: FnId) -> &[(u32, List)] {
        let first = self.returns.partition_point(|&(within, _)| within < function.0);
        let rest = &self.returns[first..];
        &rest[..rest.partition_point(|&(within, _)| within == function.0)]
    }

    fn tick(&mut self) -> u32 {
        self.clock += 1;
        self.clock
    }

    fn note(&mut self, local: Local, kind: Kind, node: Id, other: Id, slot: usize, flags: u8) {
        let at = self.tick();
        let slot = slot.min(255) as u8;
        let flags = flags | if self.loops != 0 { LOOP } else { 0 };
        self.noted.push((local, Use { at, node, other, function: self.function, kind, slot, flags }));
    }

    fn declare(&mut self, local: Local, home: Home, visible: u32) {
        let binding = &mut self.bindings[local.index()];
        *binding = Binding { home, function: self.function, visible, end: u32::MAX, ..*binding };
        binding.stores += u32::from(!matches!(home, Home::Local { .. }));
        self.order.push(local);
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
        self.functions[id.index()].parent = outer.0;
        let visible = self.tick();
        for (index, at) in function.parameters.range().enumerate() {
            self.declare(self.tree.bindings[at], Home::Parameter(index as u16), visible);
        }
        if id.0 == 0 {
            self.tree.hoisted().for_each(|local| self.declare(local, Home::Local { top: true }, visible));
        }
        self.functions[id.index()].falls = self.statements(function.body);
        self.close(outer.3);
        (self.function, self.loops, self.top) = (outer.0, outer.1, outer.2);
    }

    fn block(&mut self, body: List) -> bool {
        let (depth, top) = (self.open.len(), std::mem::replace(&mut self.top, false));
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
                    self.functions[function.index()].place = Place::Local(name);
                    self.function(function);
                    return true;
                }
                for (index, &value) in values.iter().enumerate() {
                    let target = names.get(index).map_or(NONE, |name| Id(name.0));
                    self.operand(value, Kind::Copied, target, NONE, 0, 0);
                }
                self.drain();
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
                                self.defined.push((name, value));
                            }
                            self.target(target, value);
                            self.drain();
                        }
                    }
                    return true;
                }
                for (index, &value) in values.iter().enumerate() {
                    match targets.get(index).map(|&target| tree.expr(target)) {
                        Some(Expr::Local(local)) => self.operand(value, Kind::Copied, Id(local.0), NONE, 0, 0),
                        Some(Expr::Field { base, name }) => {
                            self.stores.push((targets[index], value));
                            self.stored(value, name, targets[index], Place::Field(base, name));
                        }
                        Some(Expr::Index { .. }) => self.operand(value, Kind::Item, targets[index], NONE, 0, 0),
                        Some(Expr::Global(name)) => {
                            self.defined.push((name, value));
                            if let Expr::Function(function) = tree.expr(value) {
                                self.functions[function.index()].place = Place::Global(name);
                            }
                            self.operand(value, Kind::Other, NONE, NONE, 0, 0);
                        }
                        _ => self.operand(value, Kind::Other, NONE, NONE, 0, 0),
                    }
                }
                self.drain();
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
                self.drain();
            }
            Stmt::Compound { op, target, value } => {
                match tree.expr(target) {
                    Expr::Field { name, .. } => self.operand(value, Kind::Added, Id(name.0), NONE, op as usize, 0),
                    _ => self.operand(value, Kind::Other, NONE, NONE, 0, 0),
                }
                match tree.expr(target) {
                    Expr::Local(local) => {
                        self.note(local, Kind::Update, value, NONE, op as usize, 0);
                        let binding = &mut self.bindings[local.index()];
                        binding.stores += 1;
                        binding.only = NONE;
                    }
                    _ => self.target(target, NONE),
                }
                self.drain();
            }
            Stmt::Call(call) => self.value(call),
            Stmt::If { arms, other } => {
                let mut falls = other.is_empty();
                for arm in &tree.arms[arms.range()] {
                    let leaves = arm.body.len == 1
                        && matches!(tree.block(arm.body)[0], Stmt::Return(_) | Stmt::Break | Stmt::Continue);
                    self.condition(arm.test, node, if leaves { LEAVES } else { 0 });
                    falls |= self.block(arm.body);
                }
                if !other.is_empty() {
                    falls |= self.block(other);
                }
                return falls;
            }
            Stmt::While { test, body } => {
                self.condition(test, node, 0);
                self.repeated(body);
            }
            Stmt::Repeat { body, until } => {
                let (depth, top) = (self.open.len(), std::mem::replace(&mut self.top, false));
                self.loops += 1;
                self.statements(body);
                self.condition(until, node, 0);
                self.loops -= 1;
                self.close(depth);
                self.top = top;
            }
            Stmt::Count { local, from, to, step, body } => {
                for (slot, value) in [from, to, step].into_iter().enumerate().filter(|&(_, value)| value != NONE) {
                    self.operand(value, Kind::Limit, node, NONE, slot, 0);
                }
                self.drain();
                self.each(&[local], body, |_| Home::Counter(node.0));
                self.counters.push(self.bindings[local.index()].visible);
            }
            Stmt::Each { names, values, body } => {
                for (slot, &value) in tree.list(values).iter().enumerate() {
                    self.operand(value, Kind::Iterated, node, NONE, slot, 0);
                }
                self.drain();
                self.each(&tree.bindings[names.range()], body, |index| Home::Each(node.0, index));
            }
            Stmt::Return(values) => {
                self.returns.push((self.function, values));
                let count = Id(values.len);
                self.returned = match *tree.list(values) {
                    [value] => bare(tree, value),
                    _ => NONE,
                };
                for (slot, &value) in tree.list(values).iter().enumerate() {
                    if let Expr::Or(list) = tree.expr(value)
                        && let Expr::Local(local) = tree.expr(tree.list(list)[0])
                    {
                        self.note(local, Kind::Returned, node, count, slot, THROUGH);
                    }
                    self.operand(value, Kind::Returned, node, count, slot, 0);
                }
                self.drain();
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
        let open = matches!(
            self.tree.expr(bare(self.tree, values[last])),
            Expr::Call { .. } | Expr::Method { .. } | Expr::VarArg
        );
        if index < last || index == last && !(open && count > values.len()) {
            self.set(local, values[index], node, 0, flags);
        } else if open {
            self.set(local, values[last], node, index - last, flags | RESULT);
        } else {
            self.set(local, NONE, node, 0, flags);
        }
    }

    fn set(&mut self, local: Local, value: Id, node: Id, slot: usize, flags: u8) {
        self.note(local, Kind::Set, value, node, slot, flags);
        if value != NONE && self.tree.expr(value) != Expr::Nil {
            let binding = &mut self.bindings[local.index()];
            binding.stores += 1;
            binding.only = if binding.stores == 1 && flags & RESULT == 0 { bare(self.tree, value) } else { NONE };
        }
    }

    /// The place a store goes to, but for a variable.
    fn target(&mut self, target: Id, value: Id) {
        match self.tree.expr(target) {
            Expr::Field { base, name } => {
                if let Expr::Local(local) = self.tree.expr(base)
                    && self.tree.text(self.strings, name) == b"Name"
                {
                    self.bindings[local.index()].title.note(
                        match if value == NONE { Expr::Nil } else { self.tree.expr(value) } {
                            Expr::String(title) => Some(title),
                            _ => None,
                        },
                    );
                }
                self.inner(base, name);
                self.operand(base, Kind::FieldSet, target, value, 0, 0);
            }
            Expr::Index { base, key } => {
                self.operand(base, Kind::IndexSet, target, value, 0, 0);
                self.operand(key, Kind::Key, target, NONE, 1, 0);
            }
            Expr::Global(name) => {
                let at = self.tick();
                self.globals.push((name, at));
            }
            _ => {}
        }
    }

    fn stored(&mut self, value: Id, name: Text, within: Id, place: Place) {
        let value = bare(self.tree, value);
        if let Expr::Function(function) = self.tree.expr(value) {
            self.functions[function.index()].place = place;
        } else if let Some(local) = kept(self.tree, self.strings, value) {
            self.note(local, Kind::Stored, Id(name.0), within, 0, THROUGH);
        }
        // `{ rate = p.rate }`: it hands over what it was given.
        if let Some(local) = self.field_of(value)
            && matches!(self.tree.expr(value), Expr::Field { name: from, .. } if from == name)
        {
            self.note(local, Kind::Inner, NONE, NONE, GIVEN, 0);
        }
        self.operand(value, Kind::Stored, Id(name.0), within, 0, 0);
    }

    fn condition(&mut self, test: Id, statement: Id, flags: u8) {
        self.tested(test, statement, flags, 0);
    }

    fn tested(&mut self, test: Id, statement: Id, flags: u8, depth: u32) {
        let test = bare(self.tree, test);
        match self.tree.expr(test) {
            Expr::And(list) | Expr::Or(list) if depth < 32 => {
                let flags = if matches!(self.tree.expr(test), Expr::Or(_)) { flags } else { 0 };
                self.tree.list(list).iter().for_each(|&test| self.tested(test, statement, flags, depth + 1));
            }
            Expr::Local(local) => self.note(local, Kind::Tested, statement, NONE, 0, flags),
            Expr::Unary { op: Unary::Not, value } if matches!(self.tree.expr(value), Expr::Local(_)) => {
                self.operand(value, Kind::Tested, statement, NONE, 0, NEGATED);
            }
            _ => self.value(test),
        }
    }

    fn value(&mut self, id: Id) {
        self.stack.push(bare(self.tree, id));
        self.drain();
    }

    /// Notes the use of a variable, or leaves an expression for [`Self::drain`].
    fn operand(&mut self, id: Id, kind: Kind, node: Id, other: Id, slot: usize, flags: u8) {
        let id = bare(self.tree, id);
        match self.tree.expr(id) {
            Expr::Local(local) => self.note(local, kind, node, other, slot, flags),
            Expr::Nil
            | Expr::True
            | Expr::False
            | Expr::VarArg
            | Expr::Number(_)
            | Expr::Integer(_)
            | Expr::String(_) => {}
            _ => self.stack.push(id),
        }
    }

    /// Walks what [`Self::operand`] left. An expression can be as deep as the
    /// input likes; only functions within functions recurse, which has a limit.
    fn drain(&mut self) {
        let base = self.base;
        self.stack[base..].reverse();
        while self.stack.len() > base {
            let id = self.stack.pop().expect("more than the base");
            // A function met on the way walks its own statements above the rest.
            self.base = self.stack.len();
            self.expression(id);
            self.stack[self.base..].reverse();
            self.base = base;
        }
    }

    fn expression(&mut self, id: Id) {
        let tree = self.tree;
        match tree.expr(id) {
            Expr::Vector(_) => self.vectors = true,
            Expr::Global(name) => {
                let at = self.tick();
                self.globals.push((name, at));
            }
            Expr::Field { base, name } => {
                self.inner(base, name);
                self.operand(base, Kind::Field, id, NONE, 0, 0);
            }
            Expr::Index { base, key } => {
                self.operand(base, Kind::Index, id, NONE, 0, 0);
                self.operand(key, Kind::Key, id, NONE, 0, 0);
            }
            Expr::Call { callee, args, count, .. } => {
                self.calls.push((id, self.function));
                if self.renders(callee) {
                    self.functions[self.function as usize].renders = true;
                }
                self.checked(callee, args, count);
                self.operand(callee, Kind::Callee, id, NONE, 0, 0);
                self.arguments(id, args, count);
            }
            Expr::Method { object, name, args, count, .. } => {
                self.calls.push((id, self.function));
                if let Some(local) = self.field_of(object)
                    && api::of_instance(own::text(tree.text(self.strings, name)))
                {
                    self.note(local, Kind::Inner, NONE, NONE, INSTANCE, 0);
                }
                self.operand(object, Kind::Receiver, id, NONE, 0, 0);
                self.arguments(id, args, count);
            }
            Expr::Function(function) => self.function(function),
            Expr::Table { items } => {
                for item in &tree.items[items.range()] {
                    match item.key {
                        Key::Name(name) => {
                            if tree.text(self.strings, name) == b"__index" {
                                self.indexed.push(item.value);
                            }
                            self.stored(item.value, name, id, Place::Entry(id, name));
                        }
                        Key::Next => self.operand(item.value, Kind::Item, id, NONE, 0, 0),
                        Key::Value(key) => {
                            self.operand(key, Kind::Key, NONE, NONE, 0, 0);
                            self.operand(item.value, Kind::Item, id, NONE, 0, 0);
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
                self.operand(value, kind, node, NONE, 0, NEGATED);
            }
            Expr::Binary { op, left, right } => {
                if matches!(op, Binary::Equal | Binary::NotEqual) {
                    self.type_test(left, right);
                    self.type_test(right, left);
                }
                self.operand(left, Kind::Operand, id, NONE, 0, 0);
                self.operand(right, Kind::Operand, id, NONE, 1, 0);
            }
            Expr::And(list) => {
                let list = tree.list(list);
                for (index, &value) in list.iter().enumerate() {
                    let kind = if index + 1 == list.len() { Kind::Other } else { Kind::Tested };
                    self.operand(value, kind, NONE, NONE, 0, 0);
                }
            }
            Expr::Or(list) => {
                let list = tree.list(list);
                if let Some(local) = self.field_of(list[0])
                    && matches!(tree.expr(list[1]), Expr::Number(_) | Expr::String(_) | Expr::True | Expr::False | Expr::Table { .. })
                {
                    self.note(local, Kind::Inner, NONE, NONE, OPTIONAL, 0);
                }
                self.operand(list[0], Kind::Defaulted, list[1], NONE, 0, 0);
                for &value in &list[1..] {
                    self.operand(value, Kind::Other, NONE, NONE, 0, 0);
                }
            }
            Expr::Select { arms, other } => {
                for (index, &value) in tree.list(arms).iter().enumerate() {
                    self.operand(value, if index % 2 == 0 { Kind::Tested } else { Kind::Other }, NONE, NONE, 0, 0);
                }
                self.operand(other, Kind::Other, NONE, NONE, 0, 0);
            }
            _ => {}
        }
    }

    fn extended(&mut self, class: u32) {
        if let Some(base) = self.tree.classes[class as usize].base() {
            self.operand(base, Kind::Extended, NONE, NONE, 0, 0);
            self.drain();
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
                self.functions[function.index()].place = Place::Entry(id, member.name);
                self.function(function);
            }
        }
        let end = self.tick();
        self.classes.push(Declared { class, local, start, end });
    }

    fn arguments(&mut self, call: Id, args: u32, count: u16) {
        let flags = if call == self.returned { THROUGH } else { 0 };
        for slot in 0..usize::from(count) {
            let value = self.tree.args[args as usize + slot];
            if let Expr::Function(function) = self.tree.expr(value) {
                self.functions[function.index()].place = Place::Argument(call, slot.min(255) as u8);
            }
            self.operand(value, Kind::Argument, call, NONE, slot, flags);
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
            && api::on_screen(own::text(self.tree.text(self.strings, name)))
        {
            self.note(local, Kind::Inner, NONE, NONE, SCREEN, 0);
        }
    }

    /// `React.createElement`, or a variable that only stands for it.
    fn renders(&self, callee: Id) -> bool {
        match self.tree.expr(callee) {
            Expr::Field { name, .. } => self.tree.text(self.strings, name) == b"createElement",
            Expr::Local(local) => {
                let only = self.bindings[local.index()].only;
                only != NONE && matches!(self.tree.expr(only), Expr::Field { .. }) && self.renders(only)
            }
            _ => false,
        }
    }

    fn is_global(&self, id: Id, name: &[u8]) -> bool {
        matches!(self.tree.expr(id), Expr::Global(global) if self.tree.text(self.strings, global) == name)
    }

    fn type_test(&mut self, call: Id, name: Id) {
        if let (Expr::Call { callee, args, count: 1, .. }, Expr::String(name)) =
            (self.tree.expr(call), self.tree.expr(name))
            && let Expr::Local(local) = self.tree.expr(self.tree.args[args as usize])
            && (self.is_global(callee, b"typeof") || self.is_global(callee, b"type"))
        {
            self.note(local, Kind::TypeTest, Id(name.0), NONE, 0, 0);
        }
    }

    /// The two calls that say something of a variable deep in their argument:
    /// `require(x.a.b)` and `assert(typeof(x) == "Instance", "Bad x")`.
    fn checked(&mut self, callee: Id, args: u32, count: u16) {
        if count == 1 && self.is_global(callee, b"require") {
            let mut path = self.tree.args[args as usize];
            while let Expr::Field { base, .. } = self.tree.expr(path) {
                path = base;
            }
            if let Expr::Local(local) = self.tree.expr(path)
                && path != self.tree.args[args as usize]
            {
                self.note(local, Kind::Imports, NONE, NONE, 0, 0);
            }
        }
        if count == 2
            && self.is_global(callee, b"assert")
            && let Expr::String(message) = self.tree.expr(self.tree.args[args as usize + 1])
        {
            let mut found = None;
            let mut stack = vec![self.tree.args[args as usize]];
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
                self.note(local, Kind::Checked, Id(message.0), NONE, 0, 0);
            }
        }
    }
}
