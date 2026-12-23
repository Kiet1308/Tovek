//! `export local`, `export function` and `export class`. Luau keeps what a
//! script exports in a table that the source does not show: it makes that
//! before the first of them, stores in it what they declare, functions and
//! classes at the end, reads it wherever one of the others is read, and
//! returns it frozen. Here the table goes and the declarations come back.
//!
//! A script that does anything else with the table, or that could mean another
//! variable by one of the names, keeps it: that says the same.

use rustc_hash::{FxHashMap, FxHashSet};

use super::{anew::*, *};
use crate::{
    deserializer::function::LPF_USES_EXPORT,
    engine::{program::is_name, tree},
};

/// What the output may call without having it as a node.
const IMPLIED: [&[u8]; 4] = [b"getfenv", b"math", b"vector", b"Vector3"];

/// How the script is written with `export`.
struct Exports {
    /// The table and the statement that makes it, if that is not the last one.
    table: Option<(Local, usize)>,
    /// The first of the statements that only give it functions and classes and
    /// return it.
    end: usize,
    /// Reads and stores of what is exported.
    uses: Vec<(Id, Text)>,
    /// Functions and classes: the declaration, the variable, the name.
    held: Vec<(usize, Local, Text)>,
    /// Entries of the table that are declarations, and the statement they stand
    /// above.
    entries: Vec<(usize, Item)>,
    /// The statements that declare one of the others, in order.
    first: Vec<usize>,
}

/// What the script does with one name before the end.
struct Known {
    /// The first statement that has it, and how often that does.
    first: usize,
    times: u32,
    stores: u32,
    /// Some statement has it that is in no function.
    outside: bool,
}

pub(super) fn find(program: &Program, tree: &mut Tree) {
    if program.function(program.main()).flags & LPF_USES_EXPORT != 0
        && let Some(exports) = Exports::of(program, tree)
    {
        exports.write(tree);
    }
}

impl Exports {
    fn of(program: &Program, tree: &Tree) -> Option<Self> {
        let strings = &program.chunk.string_table;
        let body = tree.functions[0].body.range();
        let one = |list: List| <[Id; 1]>::try_from(tree.list(list)).ok().map(|[id]| id);
        let is_global = |id: Id, name: &[u8]| matches!(tree.expr(id), Expr::Global(text) if tree.text(strings, text) == name);
        // `return table.freeze(module)`.
        let last = body.end.checked_sub(1).filter(|last| body.contains(last))?;
        let Stmt::Return(values) = tree.stmts[last] else { return None };
        let Expr::Call { callee, args, count: 1, .. } = tree.expr(one(values)?) else { return None };
        let Expr::Field { base, name } = tree.expr(callee) else { return None };
        let table = tree.expr(tree.args[args as usize]);
        if !is_global(base, b"table") || tree.text(strings, name) != b"freeze" {
            return None;
        }
        let mut stored: FxHashMap<Local, u32> = FxHashMap::default();
        for target in targets(tree) {
            if let Expr::Local(local) = tree.expr(target) {
                *stored.entry(local).or_default() += 1;
            }
        }
        // `local f` and `f = function` are a declaration, too.
        let declared = |at: usize| match tree.stmts[at] {
            Stmt::Declare { names, values } if names.len == 1 => {
                let local = tree.bindings[names.start as usize];
                Some((local, (at, tree.expr(one(values)?)))).filter(|_| !stored.contains_key(&local))
            }
            Stmt::Assign { targets, values } if at > body.start => {
                let Expr::Local(local) = tree.expr(one(targets)?) else { return None };
                let Stmt::Declare { names, values: List { len: 0, .. } } = tree.stmts[at - 1] else { return None };
                (tree.bindings[names.range()] == [local] && stored[&local] == 1).then_some((local, (at, tree.expr(one(values)?))))
            }
            _ => None,
        };
        let declared: FxHashMap<Local, (usize, Expr)> = body.clone().filter_map(declared).collect();
        let (made, mut value) = match table {
            Expr::Local(table) => declared.get(&table).map(|&(made, value)| (Some((table, made)), value))?,
            _ => (None, table),
        };
        while let Expr::One(inner) = value {
            value = tree.expr(inner);
        }
        let Expr::Table { items } = value else { return None };

        let field = |id: Id| match tree.expr(id) {
            Expr::Field { base, name } if made.is_some() && tree.expr(base) == table => Some(name),
            _ => None,
        };
        let (mut uses, mut globals, mut tables) = (Vec::new(), Vec::new(), 0);
        visit(tree, vec![Part::Block(tree.functions[0].body)], true, &mut |id, expr| match expr {
            Expr::Field { .. } => uses.extend(field(id).map(|name| (id, name))),
            Expr::Global(name) => globals.push(name),
            Expr::Local(_) if expr == table => tables += 1,
            _ => {}
        });
        // Each use, and the `return`.
        if tables != uses.len() + usize::from(made.is_some()) {
            return None;
        }

        let (mut held, mut names, mut variables) = (Vec::new(), FxHashSet::default(), FxHashSet::default());
        let mut end = last;
        let mut declaration = |name: Text, value: Id| {
            let Expr::Local(local) = tree.expr(value) else { return None };
            let &(at, function) = declared.get(&local)?;
            let right = match function {
                Expr::Function(_) => true,
                // No function can take it from anywhere but the table.
                Expr::Class(class) => {
                    !tree.locals[local.index()].captured
                        && tree.text(strings, tree.classes[class as usize].name) == tree.text(strings, name)
                }
                _ => false,
            };
            (right && names.insert(name) && variables.insert(local)).then_some((at, local, name))
        };
        while let Some(at) = end.checked_sub(1).filter(|&at| made.is_some_and(|(_, made)| at > made))
            && let Stmt::Assign { targets, values } = tree.stmts[at]
            && let (Some(target), Some(value)) = (one(targets), one(values))
            && let Some(name) = field(target)
            && let Some(declaration) = declaration(name, value)
        {
            held.push(declaration);
            end = at;
        }
        let items = &tree.items[items.range()];
        held.extend(items.iter().filter_map(|item| match item.key {
            Key::Name(name) => declaration(name, item.value),
            _ => None,
        }));
        // What Luau compiled before a class has it from the table.
        let mut known: FxHashMap<Text, Known> = FxHashMap::default();
        for at in body.start..end {
            for functions in [true, false] {
                visit(tree, vec![Part::Stmt(at)], functions, &mut |id, _| {
                    let Some(name) = field(id) else { return };
                    let known = known.entry(name).or_insert(Known { first: at, times: 0, stores: 0, outside: false });
                    known.times += u32::from(functions && known.first == at);
                    known.outside |= !functions;
                });
            }
        }
        for name in targets(tree).filter_map(field) {
            known.entry(name).and_modify(|known| known.stores += 1);
        }
        for &(at, local, name) in &held {
            let class = tree.locals[local.index()].class != 0;
            if known.remove(&name).is_some_and(|known| !class || known.outside || known.stores != 1 || known.first < at) {
                return None;
            }
        }

        // The first statement that has a name declares it. A function can have its
        // own, and is never stored in again.
        let declares = |known: &FxHashMap<Text, Known>, at: usize| {
            let Stmt::Assign { targets, values } = tree.stmts[at] else { return false };
            let value = one(values).map(|value| tree.expr(value));
            let (function, class) = (matches!(value, Some(Expr::Function(_))), matches!(value, Some(Expr::Class(_))));
            let new = |name: Text| {
                known.get(&name).is_some_and(|known| known.first == at && if function { known.stores == 1 } else { known.times == 1 })
            };
            !class && tree.list(targets).iter().all(|&target| field(target).is_some_and(new))
        };
        let (mut entries, mut taken) = (Vec::new(), FxHashSet::default());
        let made_at = made.map_or(end, |(_, made)| made);
        for item in items {
            let Key::Name(name) = item.key else { return None };
            let value = tree.expr(item.value);
            let constant = matches!(
                value,
                Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) | Expr::Vector(_)
            );
            // Before its store there is a zero, or the constant it begins with.
            let later = names.contains(&name) || known.get(&name).is_some_and(|one| declares(&known, one.first));
            if later && (constant || matches!(value, Expr::Local(_))) {
                continue;
            }
            if matches!(value, Expr::Function(_) | Expr::Class(_)) || known.get(&name).is_some_and(|known| known.first < made_at) {
                return None;
            }
            if !taken.insert(name) {
                return None;
            }
            entries.push((if constant && made.is_none() { body.start } else { made_at }, *item));
        }
        taken.iter().for_each(|name| drop(known.remove(name)));
        if known.values().any(|one| one.first < made_at || !declares(&known, one.first)) {
            return None;
        }
        entries.sort_by_key(|entry| entry.0);
        let mut first: Vec<usize> = known.values().map(|one| one.first).chain(held.iter().map(|&(at, ..)| at)).collect();
        first.sort_unstable();
        let globals: FxHashSet<&[u8]> = globals.iter().map(|&global| tree.text(strings, global)).collect();
        let clash = |name: Text| {
            let name = tree.text(strings, name);
            !is_name(name) || IMPLIED.contains(&name) || globals.contains(name)
        };
        let this = Self { table: made, end, uses, held, entries, first };
        // `export type` alone leaves an empty table, and no names.
        let right = this.names().next().is_some() && !this.names().any(clash);
        right.then_some(this)
    }

    fn names(&self) -> impl Iterator<Item = Text> {
        let entries = self.entries.iter().filter_map(|(_, item)| match item.key {
            Key::Name(name) => Some(name),
            _ => None,
        });
        self.uses.iter().map(|&(_, name)| name).chain(self.held.iter().map(|&(.., name)| name)).chain(entries)
    }

    fn write(&self, tree: &mut Tree) {
        tree.exported.extend(self.names());
        tree.exported.sort_unstable();
        tree.exported.dedup();
        for &(id, name) in &self.uses {
            tree.exprs[id.index()] = Expr::Global(name);
        }
        for &(_, local, name) in &self.held {
            let variable = &mut tree.locals[local.index()];
            (variable.class, variable.exported) = (name.0 + 1, true);
        }
        if let Some((table, _)) = self.table {
            tree.bindings.iter_mut().filter(|binding| **binding == table).for_each(|binding| *binding = NO_LOCAL);
        }
        let old = tree.functions[0].body.range();
        let start = tree.stmts.len();
        let mut entries = self.entries.iter().peekable();
        for at in old.start..=self.end {
            while let Some((_, item)) = entries.next_if(|entry| entry.0 == at) {
                let Key::Name(name) = item.key else { unreachable!("it was looked at") };
                let target = tree.add(Expr::Global(name));
                let from = tree.args.len() as u32;
                tree.args.extend([target, item.value]);
                let (targets, values) = (List { start: from, len: 1 }, List { start: from + 1, len: 1 });
                tree.say(Stmt::Assign { targets, values }, Lines::at(item.line));
                tree.stmt_lines.last_mut().expect("just said").sort = tree::Sort::Exported;
            }
            if at == self.end || self.table.is_some_and(|(_, made)| made == at) {
                continue;
            }
            let exported = |at: usize| self.first.binary_search(&at).is_ok();
            let alone = |at: usize| match tree.stmts[at] {
                Stmt::Assign { targets, .. } if exported(at) => matches!(tree.expr(tree.list(targets)[0]), Expr::Local(_)),
                _ => false,
            };
            if at + 1 < self.end && alone(at + 1) {
                continue;
            }
            let (mut stmt, mut row) = (tree.stmts[at], tree.stmt_lines[at]);
            if exported(at) {
                if alone(at)
                    && let (Stmt::Declare { names, .. }, Stmt::Assign { values, .. }) = (tree.stmts[at - 1], stmt)
                {
                    stmt = Stmt::Declare { names, values };
                }
                row.sort = tree::Sort::Exported;
            }
            tree.stmts.push(stmt);
            tree.stmt_lines.push(row);
        }
        tree.functions[0].body = List { start: start as u32, len: (tree.stmts.len() - start) as u32 };
        // Nothing has the old ones any more.
        tree.stmts[old].fill(Stmt::Do(List::EMPTY));
    }
}

/// Everything the tree stores in.
fn targets(tree: &Tree) -> impl Iterator<Item = Id> {
    tree.stmts.iter().flat_map(|stmt| match stmt {
        Stmt::Assign { targets, .. } => tree.list(*targets),
        Stmt::Compound { target, .. } => std::slice::from_ref(target),
        _ => &[],
    }).copied()
}
