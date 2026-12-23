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
//! with nil for `b`. It is written with that many nil.

use super::*;
use crate::builtins;

/// What is stored into tables written as `{}`, by the variable.
#[derive(Default)]
pub(super) struct Hints {
    /// Those made with no room, and where the declarations have them in
    /// [`Tree::args`].
    empty: Vec<(Local, u32)>,
    /// Those made with room for a list, and how much.
    sized: Vec<(Local, Id, u32)>,
    fields: Vec<(Local, Text)>,
    /// Numbers something is stored at, from one to another.
    listed: Vec<(Local, u32, u32)>,
}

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
    }

    /// Forgets what is said of the variables from `local` on.
    pub fn forget(&mut self, local: Local) {
        self.empty.retain(|&(other, _)| other < local);
        self.sized.retain(|&(other, ..)| other < local);
        self.fields.retain(|&(other, _)| other < local);
        self.listed.retain(|&(other, ..)| other < local);
    }

    /// Hides the tables whose size would be guessed: `local t = ({})`; and
    /// gives those their size for which it would not.
    pub fn finish(&mut self, tree: &mut Tree) {
        self.fields.sort_unstable();
        self.fields.dedup();
        self.listed.sort_unstable();
        for &(local, expr, room) in &self.sized {
            let stores = &self.listed[self.listed.partition_point(|store| store.0 < local)..];
            // Luau counts in the order of the text, which may be another one.
            let (mut guessed, mut holes) = (0, false);
            for &(_, from, to) in stores.iter().take_while(|store| store.0 == local) {
                holes |= from > guessed + 1;
                guessed = if holes { guessed } else { guessed.max(to) };
            }
            if holes && guessed < room && room <= PLACES {
                let start = tree.items.len() as u32;
                let item = Item { key: Key::Next, value: Id(0), line: 0 };
                tree.items.extend(std::iter::repeat_n(item, room as usize));
                tree.exprs[expr.index()] = Expr::Table { items: List { start, len: room } };
            }
        }
        for &(local, at) in &self.empty {
            let first = self.fields.partition_point(|field| field.0 < local);
            let several = self.fields.get(first + 1).is_some_and(|field| field.0 == local);
            if several || self.listed.binary_search_by_key(&(local, 1), |store| (store.0, store.1)).is_ok() {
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

impl Builder<'_, '_> {
    /// Notes a table written as `{}`, for the statement that takes it.
    pub(super) fn note_bare(&mut self, table: OpId, expr: Id) {
        let word = Word::from(self.ir.word(table));
        if word.code == LOP_NEWTABLE
            && word.b == 0
            && matches!(self.tree.expr(expr), Expr::Table { items } if items.is_empty())
        {
            self.work.bare = Some((expr, word.aux));
        }
    }

    /// Notes `local t = {}`.
    pub(super) fn note_table(&mut self, local: Local, value: Id, values: List) {
        let bare = self.work.bare.take().filter(|&(bare, _)| bare == value || self.is_guessed(value, bare));
        let Some((bare, room)) = bare else { return };
        self.work.holds[local.index()] = EMPTY_TABLE;
        if room == 0 {
            self.work.hints.empty.push((local, values.start));
        } else {
            self.work.hints.sized.push((local, bare, room));
        }
    }

    /// `setmetatable({}, class)` with the table in it.
    fn is_guessed(&self, value: Id, table: Id) -> bool {
        let Expr::Call { callee, args, count: 2, .. } = self.tree.expr(value) else { return false };
        self.tree.args[args as usize] == table
            && matches!(self.tree.expr(callee), Expr::Global(name) if self.bytes(name) == b"setmetatable")
    }

    /// Notes a store into a variable's table.
    pub(super) fn note_store(&mut self, target: Expr) {
        let (Expr::Field { base, .. } | Expr::Index { base, .. }) = target else { return };
        let Expr::Local(local) = self.tree.expr(base) else { return };
        if self.work.holds[local.index()] != EMPTY_TABLE {
            return;
        }
        match target {
            Expr::Field { name, .. } => self.work.hints.fields.push((local, name)),
            Expr::Index { key, .. } => {
                let stored = match self.tree.expr(key) {
                    Expr::Number(number) => Some((number as u32, number as u32)).filter(|at| f64::from(at.0) == number),
                    Expr::Local(counter) => self.counts_up(counter).map(|turns| (1, turns)),
                    _ => None,
                };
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
            match self.tree.expr(to) {
                Expr::Number(turns) if (1.0..=TURNS).contains(&turns) => Some(turns as u32),
                _ => None,
            }.filter(|_| own.known() && self.local_of(own) == counter && self.tree.expr(from) == Expr::Number(1.0))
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
