//! The size a table is made with. It decides the order `pairs` goes in and
//! what `#` finds beside a hole, so a table must not come out of the compiler
//! with another one. Luau guesses the size of an empty table that starts a
//! variable from what is stored into it later on; and a constructor of names
//! alone copies a template, in which a field stored as nil still has a place.
//!
//! One guessed field changes nothing: the first store makes a table of no
//! fields one of a single field.

use super::*;
use crate::builtins;

/// What is stored into tables made with no room, by the variable.
#[derive(Default)]
pub(super) struct Hints {
    /// The empty tables and where the declarations have them in [`Tree::args`].
    empty: Vec<(Local, u32)>,
    fields: Vec<(Local, Text)>,
    /// A store at the start of the list.
    listed: Vec<Local>,
}

/// In [`Workspace::holds`]: a table made with no room.
pub(super) const EMPTY_TABLE: FnId = FnId(u32::MAX - 1);

/// Luau unrolls no loop to guess a size beyond this many turns.
const TURNS: f64 = 16.0;

impl Hints {
    pub fn clear(&mut self) {
        self.empty.clear();
        self.fields.clear();
        self.listed.clear();
    }

    /// Forgets what is said of the variables from `local` on.
    pub fn forget(&mut self, local: Local) {
        self.empty.retain(|&(other, _)| other < local);
        self.fields.retain(|&(other, _)| other < local);
        self.listed.retain(|&other| other < local);
    }

    /// Hides the tables whose size would be guessed: `local t = ({})`.
    pub fn finish(&mut self, tree: &mut Tree) {
        self.fields.sort_unstable();
        self.fields.dedup();
        self.listed.sort_unstable();
        for &(local, at) in &self.empty {
            let first = self.fields.partition_point(|field| field.0 < local);
            let several = self.fields.get(first + 1).is_some_and(|field| field.0 == local);
            if several || self.listed.binary_search(&local).is_ok() {
                let mut value = tree.args[at as usize];
                // A call is one value for the declaration as it is.
                for _ in 0..if let Expr::Table { .. } = tree.expr(value) { 1 } else { 2 } {
                    tree.exprs.push(Expr::One(value));
                    if !tree.expr_lines.is_empty() {
                        tree.expr_lines.push(Lines::default());
                    }
                    value = Id(tree.exprs.len() as u32 - 1);
                }
                tree.args[at as usize] = value;
            }
        }
    }
}

impl Builder<'_, '_> {
    /// Notes a table made with no room, for the statement that takes it.
    pub(super) fn note_bare(&mut self, table: OpId, expr: Id) {
        let word = Word::from(self.ir.word(table));
        if word.code == LOP_NEWTABLE && word.b == 0 && word.aux == 0 {
            self.work.bare = Some(expr);
        }
    }

    /// Notes `local t = {}` where the table was made with no room.
    pub(super) fn note_table(&mut self, local: Local, value: Id, values: List) {
        if self.work.bare.take().is_some_and(|bare| bare == value || self.is_guessed(value, bare)) {
            self.work.holds[local.index()] = EMPTY_TABLE;
            self.work.hints.empty.push((local, values.start));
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
                let first = match self.tree.expr(key) {
                    Expr::Number(number) => number == 1.0,
                    Expr::Local(counter) => self.counts_up(counter),
                    _ => false,
                };
                if first {
                    self.work.hints.listed.push(local);
                }
            }
            _ => {}
        }
    }

    /// Whether a variable is that of a short loop from one.
    fn counts_up(&self, counter: Local) -> bool {
        self.work.open.iter().any(|open| {
            let Open::For { header, values, .. } = *open else { return false };
            let own = self.plan.variable[self.ir.op(header).writes.start as usize];
            own.known()
                && self.work.locals[own.index()] == counter
                && matches!(*self.tree.list(values), [from, to, NONE]
                    if self.tree.expr(from) == Expr::Number(1.0)
                        && matches!(self.tree.expr(to), Expr::Number(turns) if (1.0..=TURNS).contains(&turns)))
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
