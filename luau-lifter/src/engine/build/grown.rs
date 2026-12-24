//! A table made empty that grew with its stores, and the one Luau makes with room
//! for all of them where it guesses the size. Often they are the same in the end,
//! down to the place of each name and the next one that is free. Then `{}` is as
//! good as `({})`, which keeps Luau from guessing.

use super::{anew::{Part, visit}, *};

/// So many tables of a script are looked at, each with what follows it.
const MOST: usize = 64;

/// The hash part of a table as the VM fills it with names, by their hashes.
#[derive(PartialEq, Eq)]
struct Nodes {
    keys: Vec<Option<u32>>,
    /// How far the next one of a chain is.
    next: Vec<isize>,
    /// All from here on have been given away once.
    free: usize,
}

impl Nodes {
    fn new(size: usize) -> Self {
        Self { keys: vec![None; size], next: vec![0; size], free: size }
    }

    fn main(&self, hash: u32) -> usize {
        hash as usize & (self.keys.len() - 1)
    }

    /// Of names that are not there yet.
    fn insert(&mut self, hash: u32) {
        if self.keys.is_empty() {
            return self.grow(hash);
        }
        let mut at = self.main(hash);
        if let Some(other) = self.keys[at] {
            let Some(free) = (0..self.free).rev().find(|&free| self.keys[free].is_none()) else { return self.grow(hash) };
            self.free = free;
            let step = |from: usize, to: usize| to as isize - from as isize;
            let mut before = self.main(other);
            if before == at {
                // It starts the chain, and the new one comes behind it.
                self.next[free] = if self.next[at] == 0 { 0 } else { step(free, at) + self.next[at] };
                self.next[at] = step(at, free);
                at = free;
            } else {
                // It is out of its place, and makes room.
                while before.wrapping_add_signed(self.next[before]) != at {
                    before = before.wrapping_add_signed(self.next[before]);
                }
                self.next[before] = step(before, free);
                self.keys[free] = self.keys[at];
                self.next[free] = if self.next[at] == 0 { 0 } else { step(free, at) + self.next[at] };
                self.next[at] = 0;
            }
        }
        self.keys[at] = Some(hash);
    }

    fn grow(&mut self, hash: u32) {
        let count = self.keys.iter().flatten().count() + 1;
        let old = std::mem::replace(self, Self::new(count.next_power_of_two()));
        old.keys.into_iter().rev().flatten().for_each(|key| self.insert(key));
        self.insert(hash);
    }
}

/// Whether both ways lead to the same table.
fn is_same(names: &[u32]) -> bool {
    let (mut grown, mut sized) = (Nodes::new(0), Nodes::new(names.len().next_power_of_two()));
    names.iter().for_each(|&name| {
        grown.insert(name);
        sized.insert(name);
    });
    grown == sized
}

/// The hash of a string; none for a long one, which has another.
fn hash(text: &[u8]) -> Option<u32> {
    let mix = |hash: u32, &byte: &u8| hash ^ (hash << 5).wrapping_add(hash >> 2).wrapping_add(byte.into());
    (text.len() < 32).then(|| text.iter().rev().fold(text.len() as u32, mix))
}

/// Of some variables whose tables are declared as `{}`, each with the place of its
/// value in [`Tree::args`] and how many names Luau finds stored to: those whose
/// tables are the same if Luau makes them with that size.
pub(super) fn same_with_room(tree: &Tree, strings: &[&[u8]], tables: &[(Local, u32, usize)]) -> Vec<Local> {
    let mut same = Vec::new();
    let tables = &tables[..tables.len().min(MOST)];
    let mut bodies: Vec<List> = if tables.is_empty() { Vec::new() } else { tree.functions.iter().map(|function| function.body).collect() };
    while let Some(body) = bodies.pop() {
        for at in body.range() {
            match tree.stmts[at] {
                Stmt::If { arms, other } => {
                    bodies.extend(tree.arms[arms.range()].iter().map(|arm| arm.body));
                    bodies.push(other);
                }
                Stmt::While { body, .. } | Stmt::Repeat { body, .. } | Stmt::Count { body, .. } | Stmt::Each { body, .. } | Stmt::Do(body) => {
                    bodies.push(body);
                }
                Stmt::Declare { values, .. } => {
                    let table = tables.iter().find(|table| table.1 == values.start && values.len == 1);
                    same.extend(table.filter(|table| fills(tree, strings, table, at + 1..body.range().end)).map(|table| table.0));
                }
                _ => {}
            }
        }
    }
    same
}

/// Whether the statements behind a declaration store all the names, one after the
/// other, before anybody else can look at the table.
fn fills(tree: &Tree, strings: &[&[u8]], &(table, value, count): &(Local, u32, usize), rest: std::ops::Range<usize>) -> bool {
    if !matches!(tree.expr(tree.args[value as usize]), Expr::Table { .. }) {
        return false;
    }
    let is_table = |id: Id| tree.expr(id) == Expr::Local(table);
    // How often the table is there as a whole, and whether other code may run.
    let look = |part: Part, functions: bool| {
        let (mut whole, mut runs) = (0, false);
        visit(tree, vec![part], functions, &mut |_, expr| {
            whole += i32::from(expr == Expr::Local(table));
            match expr {
                Expr::Field { base, .. } if is_table(base) => whole -= 1,
                Expr::Field { .. } | Expr::Index { .. } | Expr::Call { .. } | Expr::Method { .. } | Expr::Unary { .. } | Expr::Binary { .. }
                | Expr::Class(_) => runs = true,
                _ => {}
            }
        });
        (whole != 0, runs)
    };
    let mut names: Vec<Text> = Vec::new();
    // A function has it as a whole: whoever calls that may look.
    let mut shown = false;
    for at in rest {
        let stmt = tree.stmts[at];
        let stored = match stmt {
            Stmt::Assign { targets, values } => match (tree.list(targets), tree.list(values)) {
                (&[target], &[value]) => match tree.expr(target) {
                    Expr::Field { base, name } if is_table(base) => Some((name, value)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let part = || stored.map_or(Part::Stmt(at), |(_, value)| Part::Expr(value));
        let itself = stored.is_some_and(|(_, value)| is_table(value));
        let (whole, runs) = look(part(), false);
        shown |= look(part(), true).0 && !itself;
        if whole && !itself || shown && (runs || matches!(stmt, Stmt::Each { .. })) {
            return false;
        }
        let Some((name, value)) = stored else {
            // Something may be stored in it there, or not.
            let simple = matches!(stmt, Stmt::Declare { .. } | Stmt::Call(_));
            if !simple && mentions(tree, table, Part::Stmt(at)) {
                return false;
            }
            continue;
        };
        // Nil takes no place, or not for long.
        let is_something = matches!(tree.expr(value), Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_)
            | Expr::Vector(_) | Expr::Function(_) | Expr::Table { .. });
        if !is_something && !itself {
            return false;
        }
        if !names.contains(&name) {
            names.push(name);
        }
        if names.len() == count {
            let hashes: Option<Vec<u32>> = names.iter().map(|&name| hash(tree.text(strings, name))).collect();
            return hashes.is_some_and(|hashes| is_same(&hashes));
        }
    }
    false
}

fn mentions(tree: &Tree, table: Local, part: Part) -> bool {
    let mut found = false;
    visit(tree, vec![part], false, &mut |_, expr| found |= expr == Expr::Local(table));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `pairs` of Luau 0.736 and 0.751 tells: 400 lists were held against both.
    #[test]
    fn a_table_that_grew_may_be_another_one() {
        let same = |names: &str| is_same(&names.split(' ').map(|name| hash(name.as_bytes()).unwrap()).collect::<Vec<_>>());
        assert_eq!(hash(b"WorldPosition"), Some(0x5bc7_f2e0));
        for names in [
            "Show New Open", "Close Player Save Update Kind", "Remove Start List Hide Add Color Init Config Size",
            "Part Set Connect Value Data Count Show Get Player",
        ] {
            assert!(same(names), "{names}");
        }
        for names in [
            "Kind Save Init Get Remove", "Text Step Player Remove Name Data Init Save Clone", "Color Get Save Send Text Update Open Stop Toggle",
            "Stop Sound List New Add Remove Clone Size Destroy",
        ] {
            assert!(!same(names), "{names}");
        }
    }
}
