//! The size a table is made with. It decides the order `pairs` goes in and
//! what `#` finds beside a hole, so a table must not come out of the compiler
//! with another one. Luau guesses the size of an empty table that starts a
//! variable from what is stored into it later on; and a constructor of names
//! alone copies a template, in which a field stored as nil still has a place.
//!
//! One guessed field changes nothing: the first store makes a table of no
//! fields one of a single field.
//!
//! A table with room for a list and a hole in what is stored into it comes from
//! a function Luau copied, where a store was left out: `if b then t[2] = b end`
//! with nil for `b`. It is written with that many nil. So is one whose stores
//! stand in another order here than in the source, if Luau finds less room then.

use super::{anew::Part, grown, *};
use crate::builtins;
use rustc_hash::{FxHashMap, FxHashSet};

/// What is stored into tables written as `{}`, by the variable.
#[derive(Default)]
pub(super) struct Hints {
    /// Those made with no room, and where the declarations have them in
    /// [`Tree::args`].
    empty: Vec<(Local, u32)>,
    /// Those made with room for a list, how much, and whether for fields too.
    sized: Vec<(Local, Id, u32, bool)>,
    /// The latter of the table in [`Workspace::bare`].
    hashed: bool,
    fields: Vec<(Local, Text)>,
    /// Numbers something is stored at, from one to another.
    listed: Vec<Listed>,
    /// Variables that hold one of `sized` as well: Luau does not see what is
    /// stored through them.
    copies: FxHashMap<Local, Local>,
}

type Listed = (Local, u32, u32);

/// The number of a store through a copy.
const UNSEEN: u32 = u32::MAX;

/// In [`Workspace::holds`]: a table written as `{}`.
pub(super) const EMPTY_TABLE: FnId = FnId(u32::MAX - 1);

/// Luau unrolls no loop to guess a size beyond this many turns.
const TURNS: f64 = 16.0;
/// Nobody writes a list with more places than this for nil.
const PLACES: u32 = 4096;

impl Hints {
    pub fn clear(&mut self) {
        self.empty.clear();
        self.sized.clear();
        self.fields.clear();
        self.listed.clear();
        self.copies.clear();
    }

    /// Whether no table has a size to keep.
    pub fn is_empty(&self) -> bool {
        self.sized.is_empty()
    }

    /// Forgets what is said of the variables from `local` on.
    pub fn forget(&mut self, local: Local) {
        self.empty.retain(|&(other, _)| other < local);
        self.sized.retain(|&(other, ..)| other < local);
        self.fields.retain(|&(other, _)| other < local);
        self.listed.retain(|&(other, ..)| other < local);
        self.copies.retain(|_, of| *of < local);
    }

    /// Hides the tables whose size would be guessed: `local t = ({})`; and
    /// gives those their size for which it would not.
    pub fn finish(&mut self, tree: &mut Tree, strings: &[&[u8]]) {
        self.listed.sort_by_key(|store| store.0);
        let unsure = |&(local, ..): &(Local, Id, u32, bool)| of(&self.listed, |store| store.0, local).iter().any(|store| store.1 > 1);
        let mut unsure: Vec<Local> = self.sized.iter().filter(|table| unsure(table)).map(|table| table.0).collect();
        if !unsure.is_empty() {
            unsure.sort_unstable();
            self.listed.retain(|store| unsure.binary_search(&store.0).is_err());
            read_stores(tree, &unsure, &self.copies, &mut self.listed);
            self.listed.sort_by_key(|store| store.0);
        }
        self.fields.sort_by_key(|field| field.0);
        for &(local, expr, room, hashed) in &self.sized {
            let (mut guessed, mut holes) = (0, false);
            for &(_, from, to) in of(&self.listed, |store| store.0, local) {
                if from == guessed + 1 {
                    guessed = to;
                } else {
                    // One beyond the room had no place in the source either.
                    holes |= from == UNSEEN || (guessed + 1..=room).contains(&from);
                }
            }
            if holes && guessed < room && room <= PLACES {
                let start = tree.items.len() as u32;
                let nil = |key| Item { key, value: Id(0), line: 0 };
                tree.items.extend(std::iter::repeat_n(nil(Key::Next), room as usize));
                if hashed {
                    let mut seen = FxHashSet::default();
                    let names = of(&self.fields, |field| field.0, local).iter().map(|field| field.1);
                    tree.items.extend(names.filter(|&name| seen.insert(name)).map(|name| nil(Key::Name(name))));
                }
                let len = tree.items.len() as u32 - start;
                tree.exprs[expr.index()] = Expr::Table { items: List { start, len } };
            }
        }
        let guessed = |&&(local, _): &&(Local, u32)| {
            let fields = of(&self.fields, |field| field.0, local);
            fields.iter().any(|field| field.1 != fields[0].1) || of(&self.listed, |store| store.0, local).iter().any(|store| store.1 == 1)
        };
        let guessed: Vec<(Local, u32)> = self.empty.iter().filter(guessed).copied().collect();
        let named = guessed.iter().filter(|table| of(&self.listed, |store| store.0, table.0).is_empty()).map(|&(local, at)| {
            let mut names: Vec<Text> = of(&self.fields, |field| field.0, local).iter().map(|field| field.1).collect();
            names.sort_unstable();
            names.dedup();
            (local, at, names.len())
        });
        let same = grown::same_with_room(tree, strings, &named.collect::<Vec<_>>());
        for (local, at) in guessed {
            if !same.contains(&local) {
                let mut value = tree.args[at as usize];
                // A call is one value for the declaration as it is.
                for _ in 0..if let Expr::Table { .. } = tree.expr(value) { 1 } else { 2 } {
                    value = tree.push(Expr::One(value), Lines::default());
                }
                tree.args[at as usize] = value;
            }
        }
    }
}

/// The stores into the lists of some tables in the order Luau goes through the
/// text: a block may have moved behind another one, two equal ends of arms are
/// one, and a function stands where it is made.
fn read_stores(tree: &Tree, tables: &[Local], copies: &FxHashMap<Local, Local>, listed: &mut Vec<Listed>) {
    let mut counters = FxHashMap::default();
    let mut todo = vec![Part::Block(tree.functions[0].body)];
    let mut parts = Vec::new();
    while let Some(part) = todo.pop() {
        let exprs = |list: List| tree.list(list).iter().copied().map(Part::Expr);
        match part {
            Part::Block(body) => parts.extend(body.range().map(Part::Stmt)),
            Part::Expr(id) => match tree.expr(id) {
                Expr::Function(function) => parts.push(Part::Block(tree.functions[function.index()].body)),
                _ => tree.operands(id, &mut |operand| parts.push(Part::Expr(operand))),
            },
            Part::Stmt(at) => match tree.stmts[at] {
                Stmt::Assign { targets, values } => {
                    for &target in tree.list(targets) {
                        let Expr::Index { base, key } = tree.expr(target) else { continue };
                        let Expr::Local(local) = tree.expr(base) else { continue };
                        if tables.binary_search(&local).is_ok() {
                            listed.extend(places(tree, key, |counter| counters.get(&counter).copied()).map(|(from, to)| (local, from, to)));
                        } else if let Some(&table) = copies.get(&local).filter(|table| tables.binary_search(table).is_ok()) {
                            listed.push((table, UNSEEN, UNSEEN));
                        }
                    }
                    parts.extend(exprs(values));
                }
                Stmt::Declare { values, .. } | Stmt::Return(values) => parts.extend(exprs(values)),
                Stmt::Compound { target, value, .. } => parts.extend([target, value].map(Part::Expr)),
                Stmt::Call(id) => parts.push(Part::Expr(id)),
                Stmt::If { arms, other } => {
                    parts.extend(tree.arms[arms.range()].iter().flat_map(|arm| [Part::Expr(arm.test), Part::Block(arm.body)]));
                    parts.push(Part::Block(other));
                }
                Stmt::Count { local, from, to, step, body } => {
                    if step == NONE {
                        counters.extend(turns(tree, from, to).map(|turns| (local, turns)));
                    }
                    parts.push(Part::Block(body));
                }
                Stmt::Each { values, body, .. } => parts.extend(exprs(values).chain([Part::Block(body)])),
                Stmt::While { test, body } => parts.extend([Part::Expr(test), Part::Block(body)]),
                Stmt::Repeat { body, until } => parts.extend([Part::Block(body), Part::Expr(until)]),
                Stmt::Do(body) => parts.push(Part::Block(body)),
                Stmt::Break | Stmt::Continue => {}
            },
        }
        todo.extend(parts.drain(..).rev());
    }
}

/// The places Luau counts for a store at `key`.
fn places(tree: &Tree, key: Id, turns: impl Fn(Local) -> Option<u32>) -> Option<(u32, u32)> {
    match tree.expr(key) {
        Expr::Number(number) => Some((number as u32, number as u32)).filter(|at| f64::from(at.0) == number),
        Expr::Local(counter) => turns(counter).map(|turns| (1, turns)),
        _ => None,
    }
}

/// The turns of a loop from one on, if they are few.
fn turns(tree: &Tree, from: Id, to: Id) -> Option<u32> {
    match (tree.expr(from), tree.expr(to)) {
        (Expr::Number(1.0), Expr::Number(turns)) if (1.0..=TURNS).contains(&turns) => Some(turns as u32),
        _ => None,
    }
}

/// The part of a list sorted by variables that is about one.
fn of<T>(all: &[T], variable: impl Fn(&T) -> Local, local: Local) -> &[T] {
    let rest = &all[all.partition_point(|one| variable(one) < local)..];
    &rest[..rest.partition_point(|one| variable(one) == local)]
}

impl Builder<'_, '_> {
    /// Notes a table written as `{}`, for the statement that takes it.
    pub(super) fn note_bare(&mut self, table: OpId, expr: Id) {
        let word = self.ir.word(table);
        if word.code == LOP_NEWTABLE
            && (word.b == 0 || word.aux != 0)
            && matches!(self.tree.expr(expr), Expr::Table { items } if items.is_empty())
        {
            self.work.hints.hashed = word.b != 0;
            self.work.bare = Some((expr, word.aux));
        }
    }

    /// Notes `local t = {}`.
    pub(super) fn note_table(&mut self, local: Local, value: Id, values: List) {
        let bare = self.work.bare.take().filter(|&(bare, _)| bare == value || self.is_guessed(value, bare));
        let Some((bare, room)) = bare else { return };
        self.holds(local, EMPTY_TABLE);
        if room == 0 {
            self.work.hints.empty.push((local, values.start));
        } else {
            self.work.hints.sized.push((local, bare, room, self.work.hints.hashed));
        }
    }

    /// `setmetatable({}, class)` with the table in it.
    fn is_guessed(&self, value: Id, table: Id) -> bool {
        let Expr::Call { callee, args, count: 2, .. } = self.tree.expr(value) else { return false };
        self.tree.args[args as usize] == table
            && matches!(self.tree.expr(callee), Expr::Global(name) if self.bytes(name) == b"setmetatable")
    }

    /// Notes `local copy = t`.
    pub(super) fn note_copy(&mut self, copy: Local, value: Id) {
        if let Expr::Local(of) = self.tree.expr(value)
            && self.held(of) == EMPTY_TABLE
        {
            self.work.hints.copies.insert(copy, of);
        }
    }

    /// Notes a store into a variable's table.
    pub(super) fn note_store(&mut self, target: Expr) {
        let (Expr::Field { base, .. } | Expr::Index { base, .. }) = target else { return };
        let Expr::Local(local) = self.tree.expr(base) else { return };
        if self.held(local) != EMPTY_TABLE {
            if let Some(&table) = self.work.hints.copies.get(&local)
                && matches!(target, Expr::Index { .. })
            {
                self.work.hints.listed.push((table, UNSEEN, UNSEEN));
            }
            return;
        }
        match target {
            Expr::Field { name, .. } => self.work.hints.fields.push((local, name)),
            Expr::Index { key, .. } => {
                let stored = places(self.tree, key, |counter| self.counts_up(counter));
                self.work.hints.listed.extend(stored.map(|(from, to)| (local, from, to)));
            }
            _ => {}
        }
    }

    /// The turns of the loop from one a variable is that of, if they are few.
    fn counts_up(&self, counter: Local) -> Option<u32> {
        self.work.open.iter().find_map(|open| {
            let Open::For { header, values, .. } = *open else { return None };
            let own = self.plan.variable[self.ir.op(header).writes.start as usize];
            let [from, to, NONE] = *self.tree.list(values) else { return None };
            turns(self.tree, from, to).filter(|_| own.known() && self.local_of(own) == counter)
        })
    }

    /// The entry of a table made by size that keeps its key in brackets, so
    /// that it is no copy of a template: the first whose value may be nil.
    /// Behind the last one nothing is left to take its place.
    pub(super) fn bracketed(&self, items: &[Item], entries: &[OpId]) -> Option<usize> {
        if items.len() > 32 || !items.iter().all(|item| matches!(item.key, Key::Name(name) if self.is_plain(name))) {
            return None;
        }
        let twice = |at: usize| items[..at].iter().any(|item| item.key == items[at].key);
        if (1..items.len()).any(twice) {
            return Some(0);
        }
        let mut before = items.iter().zip(entries).take(items.len().saturating_sub(1));
        before.position(|(item, &store)| !self.is_something(item.value, store))
    }

    pub(super) fn is_plain(&self, name: Text) -> bool {
        crate::engine::program::is_name(self.bytes(name))
    }

    /// Whether the value of an entry is never nil.
    fn is_something(&self, value: Id, store: OpId) -> bool {
        let stored = self.plan.operands(self.ir.op(store)).last();
        let proven = stored.is_some_and(|&stored| !matches!(self.ir.value(stored).kind, Kind::Unknown | Kind::Nil));
        proven
            || match self.tree.expr(value) {
                Expr::Call { callee, .. } => self.library(callee).is_some_and(builtins::makes),
                // It raises where there is no such service.
                Expr::Method { object, name, .. } => {
                    self.bytes(name) == b"GetService" && matches!(self.tree.expr(object), Expr::Global(_))
                }
                // And here where there is no such item.
                Expr::Field { base, .. } => matches!(self.tree.expr(base), Expr::Field { base, .. }
                    if matches!(self.tree.expr(base), Expr::Global(name) if self.bytes(name) == b"Enum")),
                Expr::Vector(_) | Expr::Integer(_) => true,
                _ => false,
            }
    }
}
