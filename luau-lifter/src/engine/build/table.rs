//! Table constructors with their entries. What belongs to one is decided; it
//! is written where the last entry stands.

use super::*;
use crate::{deserializer::constant::Constant, instruction::Instruction};

/// How many `nil` a list may have between its items before nobody can have
/// written it.
const LONGEST_GAP: usize = 255;
/// Luau takes 200 variables at a time.
const VARIABLES: usize = 190;

impl Builder<'_, '_> {
    pub(super) fn finish_literal(&mut self, id: LiteralId) {
        let plan = self.plan;
        let Literal { table, last, .. } = plan.literals[id.index()];
        let value = ValueId(self.ir.op(table).writes.start);
        let items = self.items(table, plan.literal(id));
        let lines = self.lines(table);
        let expr = self.push(Expr::Table { items }, lines);
        self.note_bare(table, expr);
        if self.plan.variable[value.index()].known() {
            self.put(value, expr, last, lines);
        } else {
            self.work.built[value.index()] = expr;
        }
    }

    /// The entries of a table: those it is made with and those `entries` store.
    pub(super) fn items(&mut self, table: OpId, entries: &[OpId]) -> List {
        if self.ir.op(table).code == LOP_DUPTABLE {
            return self.record(table, entries);
        }
        let items = self.sized(table, entries);
        self.number_away(table, items);
        if let Some(at) = self.bracketed(&self.tree.items[items.range()], entries) {
            let item = &mut self.tree.items[items.start as usize + at];
            let Key::Name(name) = item.key else { unreachable!("all are names") };
            item.key = Key::Value(Id(self.tree.exprs.len() as u32));
            self.push(Expr::String(name), Lines::default());
        }
        items
    }

    /// `{ [1] = a, [2] = b }` is the table `{ a, b }` is, if the array has room
    /// for them. The numbers say something only beside entries of many lines.
    fn number_away(&mut self, table: OpId, items: List) {
        let Instruction::BC { op_code: LOP_NEWTABLE, b: 0, aux: room, .. } = self.ir.word(table) else { return };
        let plain = |(at, item): (usize, &Item)| {
            matches!(item.key, Key::Value(key) if self.tree.expr(key) == Expr::Number(at as f64 + 1.0))
                && matches!(
                    self.tree.expr(item.value),
                    Expr::Number(_) | Expr::String(_) | Expr::Local(_) | Expr::Field { .. } | Expr::Vector(_) | Expr::True
                )
        };
        if room == items.len && self.tree.items[items.range()].iter().enumerate().all(plain) {
            self.tree.items[items.range()].iter_mut().for_each(|item| item.key = Key::Next);
        }
    }

    /// A table copied from a template: its keys in the order of the template,
    /// with the constants it has and the values that are stored.
    fn record(&mut self, table: OpId, entries: &[OpId]) -> List {
        let ir = self.ir;
        let start = self.tree.items.len();
        match ir.constant(table) {
            Some(Constant::Table(keys)) => keys.iter().for_each(|&key| self.field(table, key, None)),
            Some(Constant::TableWithConstants(keys)) => {
                for &(key, value) in keys {
                    self.field(table, key, usize::try_from(value).ok().and_then(|value| ir.constants.get(value)));
                }
            }
            _ => self.fail(table, "a template that is no table"),
        }
        let mut end = self.tree.items.len();
        let mut next = start;
        for &store in entries {
            let key = match self.key(store) {
                Key::Name(name) => name,
                _ => {
                    self.fail(store, "a store that is no field of the template");
                    continue;
                }
            };
            let value = self.read(store, ir.op(store).reads.len() - 1);
            let item = Item { key: Key::Name(key), value, line: self.line(store) };
            // The stores come in the order of the template. One to a field
            // that is filled gives it a second time.
            if let Some(at) = (next..end).find(|&at| self.tree.items[at].key == item.key) {
                self.tree.items[at] = item;
                next = at + 1;
            } else if self.tree.items[start..next].iter().any(|other| other.key == item.key) {
                self.tree.items.insert(next, item);
                (next, end) = (next + 1, end + 1);
            } else {
                self.fail(store, "a store that is no field of the template");
            }
        }
        List { start: start as u32, len: (end - start) as u32 }
    }

    /// A key of a template. The loader puts a zero where a store has to come.
    fn field(&mut self, table: OpId, key: usize, value: Option<&Constant>) {
        let name = self.name(table, key);
        let value = if value.is_some() { self.constant(table, value) } else { Expr::Number(0.0) };
        let value = self.push(value, Lines::default());
        self.tree.items.push(Item { key: Key::Name(name), value, line: 0 });
    }

    /// The key a store of an entry names.
    fn key(&mut self, store: OpId) -> Key {
        let ir = self.ir;
        match ir.op(store).code {
            LOP_SETTABLEKS => Key::Name(self.name(store, value::key_of(Word::from(ir.word(store))))),
            LOP_SETTABLEN => {
                let index = f64::from(Word::from(ir.word(store)).c) + 1.0;
                Key::Value(self.push(Expr::Number(index), Lines::default()))
            }
            _ => {
                let key = self.read(store, 1);
                match self.tree.expr(key) {
                    Expr::String(name) => Key::Name(name),
                    _ => Key::Value(key),
                }
            }
        }
    }

    /// A table made with a size: stores and lists as they come.
    fn sized(&mut self, table: OpId, entries: &[OpId]) -> List {
        let ir = self.ir;
        let top = self.line(table);
        let start = self.tree.items.len();
        let mut listed = 0;
        let mut begin = ir.op(table).end.0;
        for (at, &store) in entries.iter().enumerate() {
            let op = ir.op(store);
            if op.code != LOP_SETLIST {
                let key = self.key(store);
                let value = self.read(store, op.reads.len() - 1);
                let line = self.line(store);
                self.tree.items.push(Item { key, value, line });
                continue;
            }
            let first = (Word::from(ir.word(store)).aux as usize).wrapping_sub(1);
            if first < listed || first - listed > LONGEST_GAP {
                self.fail(store, "a SETLIST index far past the array its constructor fills");
                break;
            }
            while listed < first {
                let value = self.push(Expr::Nil, Lines::default());
                self.tree.items.push(Item { key: Key::Next, value, line: 0 });
                listed += 1;
            }
            let base = self.work.list.len();
            self.read_all(store, 1);
            // Only the last entry of all gives more than one.
            if at + 1 == entries.len() {
                self.cut_last(base, None, op.consumes.known());
            }
            listed += self.work.list.len() - base;
            let apart = self.item_lines(store, table, begin);
            for index in base..self.work.list.len() {
                let line = if apart { self.work.starts.get(index - base).copied().unwrap_or(0) } else { top };
                self.tree.items.push(Item { key: Key::Next, value: self.work.list[index], line });
            }
            begin = op.end.0;
            self.work.list.truncate(base);
        }
        List { start: start as u32, len: (self.tree.items.len() - start) as u32 }
    }

    /// A script that returns a table of functions is a module: they read best
    /// as `function M.name()`, one below the other. What it returns then.
    pub(super) fn module(&mut self, returned: List) -> List {
        let &[value] = self.tree.list(returned) else { return returned };
        let Expr::Table { items } = self.tree.expr(value) else { return returned };
        let functions = self.tree.items[items.range()].iter();
        let functions = functions.filter(|item| matches!(self.tree.expr(item.value), Expr::Function(_))).count();
        let named = |item: &Item| matches!(item.key, Key::Name(name) if self.is_plain(name));
        if functions < 2
            || functions * 2 <= items.len as usize
            || !self.tree.items[items.range()].iter().all(named)
            || self.plan.vars.len() > VARIABLES
        {
            return returned;
        }
        self.tree.locals.push(Variable { register: u8::MAX, ..Variable::default() });
        self.work.holds.push(NO_FUNCTION);
        let module = Local(self.tree.locals.len() as u32 - 1);
        // Its brackets went around all of it, so the first function that
        // follows stands apart.
        let mut lines = self.tree.lines_of(value);
        for item in &self.tree.items[items.range()] {
            if let Expr::Function(function) = self.tree.expr(item.value) {
                lines.include(self.tree.functions[function.index()].lines);
            }
        }
        let table = self.push(Expr::Table { items: List::EMPTY }, lines);
        let (names, values) = (self.names(&[module]), self.list(&[table]));
        self.begins(self.ir.op(self.op).end);
        self.draft(Stmt::Declare { names, values }, Lines::at(lines.first), 1, false);
        for at in items.range() {
            let Item { key: Key::Name(name), value, line } = self.tree.items[at] else { unreachable!("all are names") };
            let base = self.local(module);
            let target = self.push(Expr::Field { base, name }, Lines::default());
            let (targets, values) = (self.list(&[target]), self.list(&[value]));
            self.draft(Stmt::Assign { targets, values }, Lines::at(line), 1, false);
        }
        let module = self.local(module);
        self.list(&[module])
    }
}
