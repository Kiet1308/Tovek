//! The program as it will be printed, in flat arrays. A node is a small value
//! that names others by index, a list is a range of a side array, and an
//! expression always stands after its operands. So a pass over all of them is
//! a loop over an array, and nothing is freed one by one.
//!
//! The tree is written once, from checked plans. What it says is decided
//! there; the passes behind it only name and print.

#[cfg(test)]
pub(in crate::engine) mod read;

/// A range of one of the side arrays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct List {
    pub start: u32,
    pub len: u32,
}

impl List {
    pub const EMPTY: Self = Self { start: 0, len: 0 };

    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn range(self) -> std::ops::Range<usize> {
        self.start as usize..(self.start + self.len) as usize
    }

    pub fn last(self) -> Option<usize> {
        (self.len != 0).then(|| (self.start + self.len - 1) as usize)
    }
}

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(in crate::engine) struct $name(pub u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    )+};
}
ids!(
    /// An expression.
    Id,
    /// A variable of the printed program.
    Local,
    /// A printed function: one use of a prototype.
    FnId,
    /// A string of the chunk's table, or one of [`Tree::texts`] behind them.
    Text,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Unary {
    Not,
    Minus,
    Length,
}

/// Without `and` and `or`, which take any number of operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::engine) enum Binary {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Concat,
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
    Pow,
}

/// What the printer has to know about a call beyond its operands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct CallMarks {
    /// Put back where the compiler or the VM had copied the function: a hook on
    /// it does not see this place, and the comment beside it says so.
    pub restored: bool,
    /// `(math.abs)(x)`: compiled again it must stay a plain call.
    pub grouped: bool,
    /// Gives exactly one result, whatever it is asked for.
    pub single: bool,
    /// `f { ... }`: what makes an object where `f` is a class.
    pub constructs: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::engine) enum Expr {
    Nil,
    True,
    False,
    VarArg,
    Number(f64),
    Integer(i64),
    String(Text),
    /// Index into [`Tree::vectors`].
    Vector(u32),
    Local(Local),
    Global(Text),
    /// `base.name`, or `base["name"]` where it is no identifier.
    Field { base: Id, name: Text },
    /// With a string for a key: brackets it has to keep.
    Index { base: Id, key: Id },
    Call { callee: Id, args: u32, count: u16, marks: CallMarks },
    /// `restored` as in [`CallMarks`].
    Method { object: Id, name: Text, args: u32, count: u16, restored: bool },
    Function(FnId),
    /// `class name ... end`: the one value of a declaration or an assignment,
    /// nowhere else. Index into [`Tree::classes`].
    Class(u32),
    /// A range of [`Tree::items`].
    Table { items: List },
    Unary { op: Unary, value: Id },
    Binary { op: Binary, left: Id, right: Id },
    /// Two operands or more, in [`Tree::args`], none of them an `and` itself.
    And(List),
    Or(List),
    /// `if a then b elseif c then d else e`: tests and values in turn in
    /// [`Tree::args`], then the last value.
    Select { arms: List, other: Id },
    /// `(f())`: one result of several. Around what is one value anyway the
    /// parentheses keep the compiler from looking through them: `({})`.
    One(Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Key {
    /// The next item of the list part.
    Next,
    Name(Text),
    Value(Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Item {
    pub key: Key,
    pub value: Id,
    /// The line its store carries, zero without one.
    pub line: u32,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Class {
    pub name: Text,
    /// Others may extend it.
    pub open: bool,
    /// What it extends: a name, or one field of it. [`NONE`] if nothing.
    pub base: Id,
    /// A range of [`Tree::members`], the fields first.
    pub members: List,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Member {
    pub name: Text,
    pub private: bool,
    /// The method; [`NONE`] of a field.
    pub method: Id,
}

/// Block bodies are ranges of [`Tree::stmts`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::engine) enum Stmt {
    /// `local a, b = ...`; variables in [`Tree::bindings`], values in [`Tree::args`].
    Declare { names: List, values: List },
    /// Targets and values in [`Tree::args`].
    Assign { targets: List, values: List },
    Compound { op: Binary, target: Id, value: Id },
    Call(Id),
    /// `if` and every `elseif` in [`Tree::arms`], then what `else` holds.
    If { arms: List, other: List },
    While { test: Id, body: List },
    Repeat { body: List, until: Id },
    /// `for v = from, to, step`; no step is [`NONE`].
    Count { local: Local, from: Id, to: Id, step: Id, body: List },
    Each { names: List, values: List, body: List },
    Return(List),
    Break,
    Continue,
    Do(List),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Arm {
    pub test: Id,
    pub body: List,
    /// The line of the jump that makes it an arm. Zero without one, and where
    /// a restored call stands in the test: the line is one of its function.
    pub line: u32,
}

/// The place of an operand that is not there.
pub(in crate::engine) const NONE: Id = Id(u32::MAX);

/// The source lines a node carries; zero for none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Lines {
    pub first: u32,
    pub last: u32,
}

impl Lines {
    pub fn at(line: u32) -> Self {
        Self { first: line, last: line }
    }

    /// From the first to the last of some lines; one that is zero is not known.
    pub fn of(lines: &[u32], range: std::ops::Range<usize>) -> Self {
        let (mut above, mut last) = (u32::MAX, 0);
        let mut see = |line: u32| {
            above = above.min(line.wrapping_sub(1));
            last = last.max(line);
        };
        // Most are few, and always looking at eight is cheaper than a loop that
        // ends at another place each time.
        let count = range.len();
        match lines[..range.end].last_chunk::<8>() {
            Some(eight) if count <= 8 => {
                eight.iter().enumerate().for_each(|(at, &line)| see(if at + count >= 8 { line } else { 0 }));
            }
            _ => lines[range].iter().for_each(|&line| see(line)),
        }
        Self { first: above.wrapping_add(1), last }
    }

    pub fn known(self) -> bool {
        self.first != 0
    }

    /// Without what stands above `start`: a copy the compiler put into a
    /// function keeps the lines of the function it comes from.
    pub fn below(self, start: u32) -> Self {
        if self.known() { Self { first: self.first.max(start), last: self.last.max(start) } } else { self }
    }

    pub fn include(&mut self, other: Self) {
        // One that is not known is above all.
        self.first = self.first.wrapping_sub(1).min(other.first.wrapping_sub(1)).wrapping_add(1);
        self.last = self.last.max(other.last);
    }
}

/// The source lines of an expression and of all below it: also those its
/// arguments and entries start on, and of a function those of its own code. One
/// is made for each expression, so it fits into a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Reach {
    /// The largest number if no line is known, so that the least of two is
    /// that of both.
    first: u32,
    /// The last line, and [`ASKS`] and [`PARTS`]: no source has so many lines.
    last: u32,
}

/// Has brackets or a body that may close further below.
const ASKS: u32 = 1 << 31;
/// A call with lines of its own in [`Tree::parts`].
const PARTS: u32 = 1 << 30;
const LAST: u32 = PARTS - 1;

/// The lines of an expression by itself, and with all below it.
#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Placed {
    pub own: Lines,
    pub reach: Reach,
}

impl Reach {
    pub const NONE: Self = Self { first: u32::MAX, last: 0 };

    pub fn of(lines: Lines) -> Self {
        Self { first: if lines.known() { lines.first.min(LAST) } else { u32::MAX }, last: lines.last.min(LAST) }
    }

    pub fn with(self, other: Self) -> Self {
        let last = (self.last & LAST).max(other.last & LAST);
        Self { first: self.first.min(other.first), last: last | self.last & PARTS | (self.last | other.last) & ASKS }
    }

    pub fn asks(self) -> bool {
        self.last & ASKS != 0
    }

    pub fn parts(self) -> bool {
        self.last & PARTS != 0
    }

    pub fn lines(self) -> Lines {
        let last = self.last & LAST;
        Lines { first: if last == 0 { 0 } else { self.first }, last }
    }
}

/// What the printer has to know of a statement before it looks at it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) enum Sort {
    #[default]
    Plain,
    /// A declaration without a value. Luau compiles `local x = nil` to the same.
    Bare,
    /// A variable stored into another.
    Copy,
    /// It stores or returns the value of one `if` expression.
    Chosen,
    /// Has a body.
    Block,
    /// `export` stands in front of it.
    Exported,
}

/// The lines of a statement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Row {
    pub sort: Sort,
    /// Those of the store, the `return` or the bare declaration itself.
    pub own: Lines,
    /// The line it starts on. A header without a line stands above its body.
    pub first: u32,
    /// The last line of what one without a body stores, returns or calls...
    pub last: u32,
    /// ...which may close further below.
    pub asks: bool,
}

impl Row {
    /// That of a statement which may still change, or whose body does.
    pub fn later(own: Lines) -> Self {
        Self { sort: Sort::Block, own, ..Self::default() }
    }
}

/// What the plan knows about a variable that its name or its declaration
/// depend on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Variable {
    /// Its name in the debug information, one above the string's index.
    pub debug: u32,
    /// The name of its recorded type, one above the string's index.
    pub hint: u32,
    pub parameter: bool,
    /// Bound by a `for`.
    pub loops: bool,
    /// Held by a closure.
    pub captured: bool,
    /// Stored into after its declaration.
    pub assigned: bool,
    /// All it ever holds is a constant.
    pub constant: bool,
    /// Made up by the plan: the flag of a jump, a copy of a value.
    pub invented: bool,
    /// The register it lives in, [`u8::MAX`] if none.
    pub register: u8,
    /// The name of the class it holds, one above the text's index: `class A`
    /// declares or stores an `A`.
    pub class: u32,
    /// The script exports it, under that name.
    pub exported: bool,
    /// Its annotation, one above the text's index.
    pub annotation: u32,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Function {
    pub proto: u32,
    /// The function it is written in and the word that makes it there.
    pub parent: FnId,
    pub pc: u32,
    /// `function t:name()`: the first parameter is `self` and not written.
    pub method: bool,
    pub native: bool,
    /// The script asks functions for their names and this one has none.
    pub unnamed: bool,
    pub parameters: List,
    /// The variable behind each upvalue, in [`Tree::bindings`].
    pub captures: List,
    /// The annotation of its results, one above the text's index.
    pub returns: u32,
    pub vararg: bool,
    pub body: List,
    /// Its name in the bytecode, one above the string's index.
    pub name: u32,
    pub lines: Lines,
    /// The last of them is known to be that of its `end`.
    pub ends: bool,
    /// How many places call it where the compiler had copied it.
    pub restored: u32,
    /// What its code would have done that never runs, one above the text's index.
    pub left_out: u32,
}

impl Class {
    pub fn base(&self) -> Option<Id> {
        Some(self.base).filter(|&base| base != NONE)
    }
}

pub(in crate::engine) const RECEIVER: u32 = u32::MAX;

/// Texts by number.
#[derive(Debug, Default)]
pub(in crate::engine) struct Texts {
    all: String,
    /// Where each starts and ends.
    parts: Vec<(u32, u32)>,
}

impl Texts {
    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn push(&mut self, text: &str) {
        let start = self.append(text);
        self.push_part(start, text.len() as u32);
    }

    /// Text that is there for [`Self::push_part`]; where it starts.
    pub fn append(&mut self, text: &str) -> u32 {
        self.all.push_str(text);
        (self.all.len() - text.len()) as u32
    }

    pub fn push_part(&mut self, start: u32, length: u32) {
        self.parts.push((start, start + length));
    }

    pub fn get(&self, at: usize) -> &str {
        &self.all[self.range(at)]
    }

    fn range(&self, at: usize) -> std::ops::Range<usize> {
        let (start, end) = self.parts[at];
        start as usize..end as usize
    }

    /// All of them.
    pub fn bytes(&self) -> &[u8] {
        self.all.as_bytes()
    }

    /// Keeps the first ones, if each was pushed as a whole.
    pub fn truncate(&mut self, count: usize) {
        self.parts.truncate(count);
        self.all.truncate(self.parts.last().map_or(0, |part| part.1 as usize));
    }

    pub fn clear(&mut self) {
        self.truncate(0);
    }
}

#[derive(Default)]
pub(in crate::engine) struct Tree {
    /// `--!native`.
    pub native: bool,
    /// See [`Chunk::first_classes`](crate::deserializer::chunk::Chunk::first_classes).
    pub first_classes: bool,
    pub exprs: Vec<Expr>,
    /// Beside [`Self::exprs`]; empty where the chunk has no lines.
    pub expr_lines: Vec<Placed>,
    pub args: Vec<Id>,
    pub items: Vec<Item>,
    pub classes: Vec<Class>,
    pub members: Vec<Member>,
    /// (call, argument, line) of the arguments that start a line of their own,
    /// in the order of the calls. [`RECEIVER`] stands for the object of a
    /// method that was made on a line above the method's name.
    pub parts: Vec<(Id, u32, u32)>,
    /// The calls that were put back, in the order of their expressions, and the
    /// function each calls.
    pub restored: Vec<(Id, FnId)>,
    pub arms: Vec<Arm>,
    pub stmts: Vec<Stmt>,
    pub stmt_lines: Vec<Row>,
    pub bindings: Vec<Local>,
    pub locals: Vec<Variable>,
    /// The function each variable belongs to is the last one starting at or
    /// before it.
    pub functions: Vec<Function>,
    pub vectors: Vec<[f64; 4]>,
    /// The number constants that are not whole, as they come: what they have in
    /// common tells how each is best written.
    pub fractions: Vec<f64>,
    /// Names no string of the chunk spells.
    pub texts: Texts,
    /// The statements that hold functions no code makes, each a `do`.
    pub lost: std::ops::Range<usize>,
    /// What `export` declares, in order. Variables among them are globals here.
    pub exported: Vec<Text>,
    /// The comment above the program: which library its functions are from.
    pub heading: String,
    /// Names of variables from this text on are those of a library, one above
    /// its index; zero without any.
    pub borrowed: u32,
}

impl Tree {
    /// Its storage, for the next one.
    pub fn emptied(self) -> Self {
        macro_rules! emptied {
            ($($name:ident),+) => {
                Self { $($name: { let mut all = self.$name; all.clear(); all },)+ ..Self::default() }
            };
        }
        emptied!(
            exprs, expr_lines, args, items, classes, members, parts, restored, arms, stmts, stmt_lines, bindings, locals,
            functions, vectors, fractions, texts
        )
    }

    /// Begins with an expression that nothing is made of. `lined`: they have
    /// lines.
    pub fn begin(&mut self, lined: bool) {
        if lined {
            self.expr_lines.push(Placed { own: Lines::default(), reach: Reach::NONE });
        }
        self.exprs.push(Expr::Nil);
    }

    /// Adds an expression, behind those it is made of. Inlined: most callers
    /// know what kind of expression it is.
    #[inline(always)]
    pub fn push(&mut self, expr: Expr, lines: Lines) -> Id {
        let reach = if self.expr_lines.is_empty() { Reach::NONE } else { self.reach_of(expr, lines) };
        self.placed(expr, lines, reach)
    }

    /// Adds one that is made of no others: a name or a literal, which has no
    /// line.
    #[inline(always)]
    pub fn leaf(&mut self, expr: Expr) -> Id {
        self.placed(expr, Lines::default(), Reach::NONE)
    }

    /// Adds one that is made of `inner` alone.
    #[inline(always)]
    pub fn around(&mut self, expr: Expr, lines: Lines, inner: Id) -> Id {
        let inner = self.expr_lines.get(inner.index()).map_or(Reach::NONE, |inner| inner.reach);
        self.placed(expr, lines, Reach::of(lines).with(inner))
    }

    #[inline(always)]
    fn placed(&mut self, expr: Expr, lines: Lines, reach: Reach) -> Id {
        if !self.expr_lines.is_empty() {
            self.expr_lines.push(Placed { own: lines, reach });
        }
        self.exprs.push(expr);
        Id(self.exprs.len() as u32 - 1)
    }

    #[inline(always)]
    fn reach_of(&self, expr: Expr, lines: Lines) -> Reach {
        let mut all = Reach::of(lines);
        let mut add = |id: Id| all = all.with(self.expr_lines[id.index()].reach);
        match expr {
            Expr::Nil | Expr::True | Expr::False | Expr::VarArg | Expr::Number(_) | Expr::Integer(_)
            | Expr::String(_) | Expr::Vector(_) | Expr::Local(_) | Expr::Global(_) => {}
            Expr::Field { base: value, .. } | Expr::Unary { value, .. } | Expr::One(value) => add(value),
            Expr::Index { base: left, key: right } | Expr::Binary { left, right, .. } => {
                add(left);
                add(right);
            }
            Expr::Call { callee: first, args, count, .. } | Expr::Method { object: first, args, count, .. } => {
                add(first);
                self.args[args as usize..][..usize::from(count)].iter().for_each(|&id| add(id));
            }
            Expr::And(list) | Expr::Or(list) => self.list(list).iter().for_each(|&id| add(id)),
            Expr::Select { arms, other } => {
                self.list(arms).iter().for_each(|&id| add(id));
                add(other);
            }
            Expr::Table { items } => {
                for item in &self.items[items.range()] {
                    if let Key::Value(key) = item.key {
                        add(key);
                    }
                    add(item.value);
                }
                self.items[items.range()].iter().for_each(|item| all = all.with(Reach::of(Lines::at(item.line))));
                all.last |= if items.is_empty() { 0 } else { ASKS };
            }
            Expr::Function(function) => {
                all = all.with(Reach::of(self.functions[function.index()].lines.below(lines.first)));
                all.last |= ASKS;
            }
            Expr::Class(class) => {
                let methods = self.methods(class);
                self.classes[class as usize].base().into_iter().chain(methods).for_each(|id| add(id));
                all.last |= ASKS;
            }
        }
        all
    }

    /// An argument of the call that was added last starts on this line.
    pub fn part(&mut self, argument: u32, line: u32) {
        self.parts.push((Id(self.exprs.len() as u32 - 1), argument, line));
        let reach = &mut self.expr_lines.last_mut().expect("the call").reach;
        *reach = reach.with(Reach::of(Lines::at(line)));
        reach.last |= ASKS | PARTS;
    }

    /// Finds what follows from the lines anew, for trees where they are filled in
    /// later.
    #[cfg(test)]
    pub fn reached(&mut self) {
        for at in 0..self.expr_lines.len() {
            let mut all = self.reach_of(self.exprs[at], self.expr_lines[at].own);
            for part in self.parts.iter().filter(|part| part.0.index() == at) {
                all = all.with(Reach::of(Lines::at(part.2)));
                all.last |= ASKS | PARTS;
            }
            self.expr_lines[at].reach = all;
        }
        for at in 0..self.stmt_lines.len() {
            self.stmt_lines[at] = self.row(self.stmts[at], self.stmt_lines[at].own);
        }
    }

    /// Adds a statement, behind those in it. `own`: the lines of its store.
    pub fn say(&mut self, stmt: Stmt, own: Lines) {
        self.say_with(stmt, Row::later(own));
    }

    /// The same if its row may be known.
    #[inline]
    pub fn say_with(&mut self, stmt: Stmt, row: Row) {
        let row = if row.sort == Sort::Block { self.row(stmt, row.own) } else { row };
        self.stmt_lines.push(row);
        self.stmts.push(stmt);
    }

    /// Puts another statement in the place of one.
    pub fn say_instead(&mut self, at: usize, stmt: Stmt) {
        self.stmt_lines[at] = self.row(stmt, self.stmt_lines[at].own);
        self.stmts[at] = stmt;
    }

    /// What there is to know of a statement.
    #[inline(always)]
    pub fn row(&self, stmt: Stmt, own: Lines) -> Row {
        let sort = self.sort(stmt);
        if self.expr_lines.is_empty() {
            return Row { sort, own, ..Row::default() };
        }
        let reach = |id: Id| self.expr_lines[id.index()].reach;
        let all = |list: List| self.list(list).iter().fold(Reach::NONE, |all, &id| all.with(reach(id)));
        let (above, held) = match stmt {
            Stmt::Declare { values, .. } | Stmt::Return(values) => (Reach::NONE, all(values)),
            Stmt::Assign { targets, values } => (all(targets), all(values)),
            Stmt::Compound { target, value, .. } => (reach(target), reach(value)),
            Stmt::Call(call) => (Reach::NONE, reach(call)),
            Stmt::Break | Stmt::Continue => (Reach::NONE, Reach::NONE),
            Stmt::If { .. } | Stmt::While { .. } | Stmt::Repeat { .. } | Stmt::Count { .. } | Stmt::Each { .. } | Stmt::Do(_) => {
                return Row { sort, own, first: self.header(stmt, own), ..Row::default() };
            }
        };
        let first = Reach::of(own).with(above).with(held).lines().first;
        Row { sort, own, first, last: held.lines().last, asks: held.asks() }
    }

    #[inline(always)]
    fn sort(&self, stmt: Stmt) -> Sort {
        let one = |list: List| if let &[id] = self.list(list) { Some(self.expr(id)) } else { None };
        match stmt {
            Stmt::Declare { names, values } => match one(values) {
                Some(Expr::Select { .. }) => Sort::Chosen,
                Some(Expr::Nil) => Sort::Bare,
                Some(_) => Sort::Plain,
                None if values.len > names.len || self.list(values).iter().any(|&id| self.expr(id) != Expr::Nil) => Sort::Plain,
                None => Sort::Bare,
            },
            Stmt::Assign { targets, values } => match (one(values), one(targets)) {
                (Some(Expr::Select { .. }), _) => Sort::Chosen,
                (Some(Expr::Local(_)), Some(Expr::Local(_))) => Sort::Copy,
                _ => Sort::Plain,
            },
            Stmt::Return(values) if let Some(Expr::Select { .. }) = one(values) => Sort::Chosen,
            Stmt::Return(_) | Stmt::Compound { .. } | Stmt::Call(_) | Stmt::Break | Stmt::Continue => Sort::Plain,
            _ => Sort::Block,
        }
    }

    /// The line a statement with a body starts on.
    fn header(&self, stmt: Stmt, own: Lines) -> u32 {
        let (header, body) = match stmt {
            Stmt::If { arms, .. } => {
                let Arm { test, body, line } = self.arms[arms.start as usize];
                let mut lines = self.reach(test);
                lines.include(Lines::at(line));
                (lines, body)
            }
            Stmt::While { test, body } => (self.reach(test), body),
            Stmt::Count { from, to, step, body, .. } => {
                let mut lines = self.reach(step);
                lines.include(self.reach(from));
                lines.include(self.reach(to));
                (lines, body)
            }
            Stmt::Each { values, body, .. } => {
                let mut lines = Lines::default();
                self.list(values).iter().for_each(|&value| lines.include(self.reach(value)));
                (lines, body)
            }
            Stmt::Do(body) => (own, body),
            Stmt::Repeat { body, .. } => (Lines::default(), body),
            _ => return own.first,
        };
        match header.first {
            0 if !body.is_empty() => self.stmt_lines[body.start as usize].first.saturating_sub(1),
            line => line,
        }
    }

    /// The lines of an expression and all it holds.
    pub fn reach(&self, id: Id) -> Lines {
        self.expr_lines.get(id.index()).map_or(Lines::default(), |lines| lines.reach.lines())
    }

    /// The bytes of a name: a string of the chunk, or a text of the tree.
    pub fn text<'a>(&'a self, strings: &[&'a [u8]], id: Text) -> &'a [u8] {
        match strings.get(id.index()) {
            Some(text) => text,
            None => &self.texts.bytes()[self.texts.range(id.index() - strings.len())],
        }
    }

    /// The variables of classes that all of the script sees, wherever they stand.
    pub fn hoisted(&self) -> impl Iterator<Item = Local> {
        let all = if self.first_classes { self.locals.len() } else { 0 };
        (0..all as u32).map(Local).filter(|local| self.locals[local.index()].class != 0)
    }

    /// The methods of a class, each an [`Expr::Function`].
    pub fn methods(&self, class: u32) -> impl Iterator<Item = Id> {
        let members = &self.members[self.classes[class as usize].members.range()];
        members.iter().map(|member| member.method).filter(|&method| method != NONE)
    }

    pub fn expr(&self, id: Id) -> Expr {
        self.exprs[id.index()]
    }

    pub fn list(&self, list: List) -> &[Id] {
        &self.args[list.range()]
    }

    pub fn block(&self, list: List) -> &[Stmt] {
        &self.stmts[list.range()]
    }

    pub fn lines_of(&self, id: Id) -> Lines {
        self.expr_lines.get(id.index()).map_or(Lines::default(), |lines| lines.own)
    }

    pub fn lines_at(&self, statement: usize) -> Lines {
        self.stmt_lines.get(statement).map_or(Lines::default(), |row| row.own)
    }

    /// How deep statements stand one in the other. Those of a body come before
    /// the one it belongs to.
    pub fn depth(&self) -> u32 {
        let mut deep = vec![0u32; self.stmts.len()];
        for at in 0..self.stmts.len() {
            let inside = |body: List| body.range().filter(|&inner| inner < at).map(|inner| deep[inner] + 1).max().unwrap_or(0);
            deep[at] = match self.stmts[at] {
                Stmt::If { arms, other } => {
                    self.arms[arms.range()].iter().map(|arm| inside(arm.body)).fold(inside(other), u32::max)
                }
                Stmt::While { body, .. }
                | Stmt::Repeat { body, .. }
                | Stmt::Count { body, .. }
                | Stmt::Each { body, .. }
                | Stmt::Do(body) => inside(body),
                _ => 0,
            };
        }
        deep.into_iter().max().unwrap_or(0)
    }

    /// Puts statements into the blocks around others, each right above the one
    /// that stands there: that one stays in the same block.
    pub fn insert(&mut self, added: &[(usize, Stmt)]) {
        let before = |at: u32| added.partition_point(|&(other, _)| other < at as usize) as u32;
        let moved = |list: List| {
            let start = list.start + before(list.start);
            List { start, len: list.start + list.len + before(list.start + list.len) - start }
        };
        for function in &mut self.functions {
            function.body = moved(function.body);
        }
        for arm in &mut self.arms {
            arm.body = moved(arm.body);
        }
        let blocks = |stmt: &mut Stmt| match stmt {
            Stmt::If { other: body, .. }
            | Stmt::While { body, .. }
            | Stmt::Repeat { body, .. }
            | Stmt::Count { body, .. }
            | Stmt::Each { body, .. }
            | Stmt::Do(body) => *body = moved(*body),
            _ => {}
        };
        self.stmts.iter_mut().for_each(blocks);
        let (stmts, lines) = (std::mem::take(&mut self.stmts), std::mem::take(&mut self.stmt_lines));
        let mut added = added.iter().peekable();
        for (at, (stmt, line)) in stmts.into_iter().zip(lines).enumerate() {
            while let Some(&(_, new)) = added.next_if(|new| new.0 == at) {
                self.say(new, Lines::default());
            }
            self.stmts.push(stmt);
            self.stmt_lines.push(line);
        }
    }

    /// An expression no line tells anything of.
    pub fn add(&mut self, expr: Expr) -> Id {
        self.push(expr, Lines::default())
    }

    /// Calls `visit` with every operand of an expression, in the order they
    /// are evaluated.
    pub fn operands(&self, id: Id, visit: &mut impl FnMut(Id)) {
        match self.expr(id) {
            Expr::Nil | Expr::True | Expr::False | Expr::VarArg | Expr::Number(_) | Expr::Integer(_)
            | Expr::String(_) | Expr::Vector(_) | Expr::Local(_) | Expr::Global(_) | Expr::Function(_) => {}
            Expr::Field { base: value, .. } | Expr::Unary { value, .. } | Expr::One(value) => visit(value),
            Expr::Index { base: left, key: right } | Expr::Binary { left, right, .. } => {
                visit(left);
                visit(right);
            }
            Expr::Call { callee: first, args, count, .. } | Expr::Method { object: first, args, count, .. } => {
                visit(first);
                self.args[args as usize..args as usize + usize::from(count)].iter().copied().for_each(visit);
            }
            Expr::Table { items } => {
                for item in &self.items[items.range()] {
                    if let Key::Value(key) = item.key {
                        visit(key);
                    }
                    visit(item.value);
                }
            }
            Expr::And(list) | Expr::Or(list) => self.list(list).iter().copied().for_each(visit),
            Expr::Class(class) => self.classes[class as usize].base().into_iter().chain(self.methods(class)).for_each(visit),
            Expr::Select { arms, other } => {
                self.list(arms).iter().copied().for_each(&mut *visit);
                visit(other);
            }
        }
    }
}

const _: () = assert!(size_of::<Expr>() == 16 && size_of::<Item>() == 16);
