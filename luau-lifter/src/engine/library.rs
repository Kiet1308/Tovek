//! Functions of well-known public libraries, and what their authors called the
//! variables in them.
//!
//! Every function of the finished tree has a key: a hash of what it says, with
//! its variables counted in the order they are met. Names, types and lines are
//! not in it, so the same source has the same key at every `-O` level, and two
//! functions with one key are the same operation by operation. The name the
//! bytecode records for the function is part of the key: siblings may have one
//! body. The [`Table`] beside this file says which functions of public libraries
//! have which key, and what each of their variables is called there; [`table`]
//! makes it.
//!
//! Small functions are alike by chance, so one counts only if others of the same
//! file are in the script too, or if the script is that file function by
//! function. The names go in as if the bytecode had recorded them: they are
//! spelled and checked like those, and cannot make a program wrong. The line at
//! the top says where they are from, and which functions are not the same.

pub mod table;
#[cfg(test)]
mod tests;

use super::{
    program::is_name,
    tree::{Arm, Binary, Expr, Function, Id, Item, Key, List, Local, NONE, Stmt, Text, Tree},
};
use std::{fmt::Write, ops::Range};

/// A function of fewer tokens says too little.
const SMALLEST: u32 = 12;
/// So many tokens of other functions of the same file have to be there...
const AROUND: u32 = 40;
/// ...and so many beyond the [`SMALLEST`] first of each, or a third of the script has
/// to be a third of the file: short helpers are alike everywhere...
const BEYOND: u32 = 30;
/// ...or so many in all if the script has the functions of that file and no others.
const WHOLE: u32 = 20;
/// So many names are listed, and so many libraries.
const LISTED: usize = 5;
const LIBRARIES: usize = 3;

/// What is known of public libraries, as [`table::make`] lays it out: numbers
/// in little endian, read where they lie.
#[derive(Clone, Copy)]
pub(in crate::engine) struct Table<'a> {
    /// Two bits for what [`Walk::key`] is after the first token of each function,
    /// and two for what it is after so many as [`SMALLEST`].
    heads: &'a [u8],
    /// Of the functions, sorted.
    keys: &'a [u8],
    /// Beside them: the file, and where its names start in `names`.
    files: &'a [u8],
    starts: &'a [u8],
    /// Names by the number of their word, zero for one that is not known: the
    /// variables of a function in the order they are met, then those of the
    /// functions around it.
    names: &'a [u8],
    /// The library of each file: the word that says name, version, home and
    /// licence.
    libraries: &'a [u8],
    /// How many different functions each file has.
    sizes: &'a [u8],
    /// Where each word ends.
    ends: &'a [u8],
    words: &'a [u8],
}

const HEADS: usize = 1 << 17;

/// Where [`Table::heads`] has a key.
fn bits(key: u64) -> [usize; 2] {
    [key as usize % HEADS, (key >> 32) as usize % HEADS]
}

/// The public libraries.
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::engine) fn public() -> Option<Table<'static>> {
    Some(Table::read(include_bytes!("library/public.table")))
}

/// The wasm builds would grow by a third with the table in them, so they know
/// what somebody gave them.
#[cfg(target_arch = "wasm32")]
pub(in crate::engine) fn public() -> Option<Table<'static>> {
    GIVEN.get().copied()
}

#[cfg(target_arch = "wasm32")]
static GIVEN: std::sync::OnceLock<Table<'static>> = std::sync::OnceLock::new();

/// Gives a wasm build the bytes of `library/public.table`, once and for all.
/// Whether it takes them: they may come over a network.
#[cfg(target_arch = "wasm32")]
pub fn give(table: &'static [u8]) -> bool {
    Table::checked(table).is_some_and(|table| GIVEN.set(table).is_ok())
}

fn number<const SIZE: usize>(of: &[u8], at: usize) -> u64 {
    let mut bytes = [0; 8];
    bytes[..SIZE].copy_from_slice(&of[at * SIZE..][..SIZE]);
    u64::from_le_bytes(bytes)
}

impl<'a> Table<'a> {
    /// A table that is whole: nothing that is looked up in it is outside of it.
    #[cfg(any(target_arch = "wasm32", test))]
    pub fn checked(bytes: &'a [u8]) -> Option<Self> {
        let counts = bytes.get(..16)?;
        let [functions, names, files, words] = [0, 1, 2, 3].map(|at| number::<4>(counts, at));
        let numbers = 14 * functions + 2 * names + 4 * files + 4 * words;
        if (bytes.len() as u64) < (16 + HEADS / 8) as u64 + numbers {
            return None;
        }
        let table = Self::read(bytes);
        let text = std::str::from_utf8(table.words).ok()?;
        let mut last = 0;
        let in_order = (0..words as usize).all(|word| {
            let start = std::mem::replace(&mut last, number::<4>(table.ends, word) as usize);
            start <= last && text.is_char_boundary(last)
        });
        let below = |numbers: &[u8], most: u64| (0..numbers.len() / 2).all(|at| number::<2>(numbers, at) < most);
        (in_order && below(table.names, words) && below(table.libraries, words) && below(table.files, files)).then_some(table)
    }

    pub fn read(bytes: &'a [u8]) -> Self {
        let (counts, mut rest) = bytes.split_at(16);
        let [functions, names, files, words] = [0, 1, 2, 3].map(|at| number::<4>(counts, at) as usize);
        let mut part = |size: usize| {
            let (part, behind) = rest.split_at(size);
            rest = behind;
            part
        };
        Self {
            heads: part(HEADS / 8),
            keys: part(8 * functions),
            files: part(2 * functions),
            starts: part(4 * functions),
            names: part(2 * names),
            libraries: part(2 * files),
            sizes: part(2 * files),
            ends: part(4 * words),
            words: rest,
        }
    }

    fn knows(&self, head: u64) -> bool {
        bits(head).iter().all(|bit| self.heads[bit >> 3] >> (bit & 7) & 1 != 0)
    }

    /// The functions with this key.
    fn same(&self, key: u64) -> Range<usize> {
        let (mut low, mut high) = (0, self.keys.len() / 8);
        while low < high {
            let middle = low.midpoint(high);
            if number::<8>(self.keys, middle) < key { low = middle + 1 } else { high = middle }
        }
        let count = self.keys[8 * low..].chunks_exact(8).take_while(|other| **other == key.to_le_bytes()).count();
        low..low + count
    }

    fn file(&self, function: usize) -> u32 {
        number::<2>(self.files, function) as u32
    }

    fn size(&self, file: u32) -> usize {
        number::<2>(self.sizes, file as usize) as usize
    }

    fn library(&self, file: u32) -> u32 {
        number::<2>(self.libraries, file as usize) as u32
    }

    /// The word for one of the variables of a function.
    fn name(&self, function: usize, variable: usize) -> u32 {
        let at = number::<4>(self.starts, function) as usize + variable;
        // Two functions that only share the hash may differ in how many they have.
        if 2 * at < self.names.len() { number::<2>(self.names, at) as u32 } else { 0 }
    }

    fn word(&self, word: u32) -> &'a str {
        let end = |at: usize| number::<4>(self.ends, at) as usize;
        let start = (word as usize).checked_sub(1).map_or(0, end);
        std::str::from_utf8(&self.words[start..end(word as usize)]).expect("a word of the table")
    }
}

fn mix(hash: u64, with: u64) -> u64 {
    let mixed = (hash ^ with).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    mixed ^ mixed >> 29
}

fn hash(text: &[u8]) -> u64 {
    text.chunks(8).fold(mix(7, text.len() as u64), |hash, part| {
        let mut word = [0; 8];
        word[..part.len()].copy_from_slice(part);
        mix(hash, u64::from_le_bytes(word))
    })
}

/// Storage that goes from script to script.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    steps: Vec<Step>,
    /// Beside [`Tree::locals`]: the last function it was met in, one above its
    /// index, and its number there.
    met: Vec<(u32, u32)>,
    /// By [`Text`]: its hash, once that was asked for.
    hashes: Vec<u64>,
    /// What the functions looked at so far read, each its own variables and then
    /// those of the functions around it.
    order: Vec<Local>,
    outer: Vec<Local>,
}

impl Workspace {
    fn begin(&mut self, tree: &Tree, strings: &[&[u8]]) {
        self.met.clear();
        self.met.resize(tree.locals.len(), (0, 0));
        self.hashes.clear();
        self.hashes.resize(strings.len() + tree.texts.len(), 0);
        self.order.clear();
    }
}

/// What is still to be walked.
#[derive(Clone, Copy)]
enum Step {
    One(Id),
    All(List),
    Names(List),
    Items(List),
    Arms(List),
    Block(List),
    Stmts(List),
}
use Step::{All, Arms, Block, Items, Names, One, Stmts};

/// A function as the walk found it.
struct Walked {
    key: u64,
    /// In tokens.
    size: u32,
    /// Its variables in [`Workspace::order`], as [`Table::names`] has them.
    order: Range<usize>,
}

struct Walk<'a> {
    tree: &'a Tree,
    strings: &'a [&'a [u8]],
    work: &'a mut Workspace,
    /// The function, one above its index, its variables, and where they start in
    /// [`Workspace::order`].
    function: u32,
    own: Range<Local>,
    start: usize,
    /// Of its name, zero without one.
    name: u64,
    hash: u64,
    size: u32,
}

impl<'a> Walk<'a> {
    /// The first token of the function `at`, whose variables are `own`: what it takes.
    fn new(tree: &'a Tree, strings: &'a [&'a [u8]], at: usize, own: (Local, Local), work: &'a mut Workspace) -> Self {
        let Function { name, parameters, vararg, body, .. } = tree.functions[at];
        let name = name.checked_sub(1).map_or(0, |name| hash(tree.text(strings, Text(name))));
        // The one before may have stopped on its way.
        work.steps.clear();
        work.outer.clear();
        let start = work.order.len();
        let mut walk = Walk { tree, strings, work, function: at as u32 + 1, own: own.0..own.1, start, name, hash: 1, size: 0 };
        walk.say(u64::from(parameters.len) << 1 | u64::from(vararg), [Names(parameters), Block(body)]);
        walk
    }

    fn until(&mut self, size: u32) {
        while self.size < size && let Some(step) = self.work.steps.pop() {
            self.step(step);
        }
    }

    /// Of its name and all tokens so far.
    fn key(&self) -> u64 {
        mix(self.hash, self.name)
    }

    fn end(mut self) -> Walked {
        self.until(u32::MAX);
        let key = self.key();
        let Workspace { order, outer, .. } = self.work;
        order.append(outer);
        Walked { key, size: self.size, order: self.start..order.len() }
    }

    /// One token, and what follows it. It says how many parts it has, so no two
    /// programs say the same.
    fn say<const COUNT: usize>(&mut self, token: u64, parts: [Step; COUNT]) {
        self.hash = mix(self.hash, token);
        self.size += 1;
        self.work.steps.extend(parts.into_iter().rev());
    }

    fn text(&mut self, kind: u64, text: Text) -> u64 {
        let known = &mut self.work.hashes[text.index()];
        if *known == 0 {
            *known = hash(self.tree.text(self.strings, text));
        }
        mix(kind, *known)
    }

    fn local(&mut self, local: Local) {
        let own = self.own.contains(&local);
        let (list, start) = if own { (&mut self.work.order, self.start) } else { (&mut self.work.outer, 0) };
        let met = &mut self.work.met[local.index()];
        if met.0 != self.function {
            *met = (self.function, (list.len() - start) as u32);
            list.push(local);
        }
        let token = 1 + u64::from(own) | u64::from(met.1) << 8;
        self.say(token, []);
    }

    fn step(&mut self, step: Step) {
        let tree = self.tree;
        let (list, rest): (List, fn(List) -> Step) = match step {
            One(id) => return self.expr(id),
            Block(list) => return self.say(6 | u64::from(list.len) << 8, [Stmts(list)]),
            All(list) => (list, All),
            Names(list) => (list, Names),
            Items(list) => (list, Items),
            Arms(list) => (list, Arms),
            Stmts(list) => (list, Stmts),
        };
        let Some(first) = list.range().next() else { return };
        self.work.steps.push(rest(List { start: list.start + 1, len: list.len - 1 }));
        match step {
            Names(_) => self.local(tree.bindings[first]),
            Items(_) => {
                let Item { key, value, .. } = tree.items[first];
                match key {
                    Key::Next => self.say(3, [One(value)]),
                    Key::Name(name) => {
                        let token = self.text(4, name);
                        self.say(token, [One(value)]);
                    }
                    Key::Value(key) => self.say(5, [One(key), One(value)]),
                }
            }
            Arms(_) => {
                let Arm { test, body, .. } = tree.arms[first];
                self.say(7, [One(test), Block(body)]);
            }
            Stmts(_) => self.stmt(tree.stmts[first]),
            _ => self.expr(tree.args[first]),
        }
    }

    fn stmt(&mut self, stmt: Stmt) {
        let of = |kind: u64, one: List, other: List| kind | u64::from(one.len) << 8 | u64::from(other.len) << 32;
        match stmt {
            Stmt::Declare { names, values } => self.say(of(10, names, values), [All(values), Names(names)]),
            Stmt::Assign { targets, values } => self.say(of(11, targets, values), [All(targets), All(values)]),
            Stmt::Compound { op, target, value } => self.say(12 | (op as u64) << 8, [One(target), One(value)]),
            Stmt::Call(call) => self.say(13, [One(call)]),
            Stmt::If { arms, other } => self.say(of(14, arms, List::EMPTY), [Arms(arms), Block(other)]),
            Stmt::While { test, body } => self.say(15, [One(test), Block(body)]),
            Stmt::Repeat { body, until } => self.say(16, [Block(body), One(until)]),
            Stmt::Count { local, from, to, step, body } => {
                self.local(local);
                self.say(17, [One(from), One(to), One(step), Block(body)]);
            }
            Stmt::Each { names, values, body } => self.say(of(18, names, values), [All(values), Names(names), Block(body)]),
            Stmt::Return(values) => self.say(of(19, values, List::EMPTY), [All(values)]),
            Stmt::Break => self.say(20, []),
            Stmt::Continue => self.say(21, []),
            Stmt::Do(body) => self.say(22, [Block(body)]),
        }
    }

    fn expr(&mut self, id: Id) {
        if id == NONE {
            return self.say(30, []);
        }
        let of = |kind: u64, count: u32| kind | u64::from(count) << 8;
        match self.tree.expr(id) {
            Expr::Nil => self.say(31, []),
            Expr::True => self.say(32, []),
            Expr::False => self.say(33, []),
            Expr::VarArg => self.say(34, []),
            Expr::Number(number) => self.say(mix(35, number.to_bits()), []),
            Expr::Integer(number) => self.say(mix(36, number as u64), []),
            Expr::String(text) | Expr::Global(text) => {
                let token = self.text(if let Expr::Global(_) = self.tree.expr(id) { 38 } else { 37 }, text);
                self.say(token, []);
            }
            Expr::Vector(at) => {
                let vector = self.tree.vectors[at as usize];
                self.say(vector.iter().fold(39, |hash, part| mix(hash, part.to_bits())), []);
            }
            Expr::Local(local) => self.local(local),
            Expr::Field { base, name } => {
                let token = self.text(40, name);
                self.say(token, [One(base)]);
            }
            Expr::Index { base, key } => self.say(41, [One(base), One(key)]),
            Expr::Call { callee, args, count, .. } => {
                self.say(of(42, count.into()), [One(callee), All(List { start: args, len: count.into() })]);
            }
            Expr::Method { object, name, args, count, .. } => {
                let token = self.text(of(43, count.into()), name);
                self.say(token, [One(object), All(List { start: args, len: count.into() })]);
            }
            // One inside that is another does not make this one another.
            Expr::Function(inner) => {
                let Function { parameters, vararg, .. } = self.tree.functions[inner.index()];
                self.say(of(44, parameters.len << 1 | u32::from(vararg)), []);
            }
            Expr::Class(class) => {
                self.say(45, []);
                self.work.steps.extend(self.tree.methods(class).map(One));
            }
            Expr::Table { items } => self.say(of(46, items.len), [Items(items)]),
            Expr::Unary { op, value } => self.say(47 | (op as u64) << 8, [One(value)]),
            // The compiler writes `x * 2` for `2 * x` where it knows that `x` is a number.
            Expr::Binary { op: op @ (Binary::Add | Binary::Mul), left, right }
                if matches!(self.tree.expr(left), Expr::Number(_)) =>
            {
                self.say(48 | (op as u64) << 8, [One(right), One(left)]);
            }
            Expr::Binary { op, left, right } => self.say(48 | (op as u64) << 8, [One(left), One(right)]),
            Expr::And(values) => self.say(of(49, values.len), [All(values)]),
            Expr::Or(values) => self.say(of(50, values.len), [All(values)]),
            Expr::Select { arms, other } => self.say(of(51, arms.len), [All(arms), One(other)]),
            Expr::One(value) => self.say(52, [One(value)]),
        }
    }
}

/// A function that is in the table.
struct Match {
    function: usize,
    walked: Walked,
    /// Those of the table with its key.
    same: Range<usize>,
}

/// Gives the variables of functions that are one of a library the names they
/// have there, and says so in [`Tree::heading`]. `owned`: of each function its
/// first variable and the one behind its last.
pub(in crate::engine) fn recognize(
    tree: &mut Tree,
    strings: &[&[u8]],
    owned: &[(Local, Local)],
    table: Table<'_>,
    work: &mut Workspace,
) {
    work.begin(tree, strings);
    // The functions that were not looked at yet, the chunk first.
    let mut left: Vec<usize> = (0..tree.functions.len()).collect();
    let known = |&mut at: &mut usize| tree.functions[at].name != 0 && table.knows(Walk::new(tree, strings, at, owned[at], work).key());
    let known: Vec<usize> = left.extract_if(1.., known).collect();
    let mut look = |at: usize, large: &mut Vec<usize>, found: &mut Vec<Match>| {
        let mut walk = Walk::new(tree, strings, at, owned[at], work);
        walk.until(SMALLEST);
        if walk.size < SMALLEST {
            return;
        }
        large.push(at);
        // Few that are not in the table begin like one that is.
        if table.knows(walk.key()) {
            let walked = walk.end();
            let same = table.same(walked.key);
            if !same.is_empty() {
                found.push(Match { function: at, walked, same });
            }
        }
    };
    let (mut large, mut found) = (Vec::new(), Vec::new());
    known.into_iter().for_each(|at| look(at, &mut large, &mut found));
    if large.is_empty() {
        let unnamed = left.extract_if(1.., |&mut at| tree.functions[at].name == 0);
        unnamed.for_each(|at| look(at, &mut large, &mut found));
    }
    // Most scripts end here: what they call their functions is in no library, or
    // these are other ones. The chunk itself was not asked: many load all modules
    // of a folder in the same way.
    if found.is_empty() {
        return;
    }
    left.into_iter().for_each(|at| look(at, &mut large, &mut found));
    large.sort_unstable();
    found.sort_unstable_by_key(|found| found.function);

    // How much of each file is in the script. A function that is there twice
    // counts once.
    let mut weights: Vec<(u32, usize, u32)> = Vec::new();
    for Match { walked, same, .. } in &found {
        weights.extend(same.clone().map(|other| (table.file(other), same.start, walked.size)));
    }
    weights.sort_unstable();
    weights.dedup();
    // The functions of the script, if the table has them all. Without the chunk itself: where the
    // other modules are is another thing in every game.
    let inner = || found.iter().filter(|found| found.function != 0);
    let all = inner().count() == large.iter().filter(|&&at| at != 0).count();
    let mut script: Vec<usize> = inner().filter(|_| all).map(|found| found.same.start).collect();
    script.sort_unstable();
    script.dedup();
    let is_script = |file: &[(u32, usize, u32)]| {
        let has = |function: &usize| file.iter().any(|weight| weight.1 == *function);
        // The chunk says something in both or in none.
        let chunk = usize::from(large.first() == Some(&0));
        !script.is_empty() && script.iter().all(has) && table.size(file[0].0) == script.len() + chunk
    };
    // A file counts if one of its functions has enough of the others beside it.
    let total = |file: &[(u32, usize, u32)]| {
        let (all, least) = file.iter().fold((0, u32::MAX), |(all, least), weight| (all + weight.2, least.min(weight.2)));
        let others = all - least;
        let long = others >= BEYOND + SMALLEST * (file.len() as u32 - 1);
        let third = || 3 * file.len() >= large.len().max(table.size(file[0].0));
        let around = others >= AROUND && (long || third());
        (file[0].0, if around || all >= WHOLE && is_script(file) { all } else { 0 })
    };
    let totals: Vec<(u32, u32)> = weights.chunk_by(|a, b| a.0 == b.0).map(total).collect();
    let total = |other: usize| totals[totals.partition_point(|total| total.0 < table.file(other))].1;

    let mut counts: Vec<(usize, u32)> = Vec::new();
    // The variables, whether a function inside theirs says it, and the word.
    let mut said: Vec<(Local, bool, u32)> = Vec::new();
    found.retain(|Match { function, walked, same }| {
        let best = same.clone().map(total).max().unwrap_or(0);
        if best == 0 {
            return false;
        }
        let mut same = same.clone().filter(|&other| total(other) == best);
        let first = same.next().expect("the best one");
        let library = table.library(table.file(first));
        match counts.iter_mut().find(|count| count.1 == library) {
            Some(count) => count.0 += 1,
            None => counts.push((1, library)),
        }
        let start = said.len();
        for (at, &local) in work.order[walked.order.clone()].iter().enumerate() {
            let own = owned[*function].0 <= local && local < owned[*function].1;
            said.push((local, !own, table.name(first, at)));
        }
        // Where they do not agree, none is right.
        for other in same {
            for (at, said) in said[start..].iter_mut().enumerate() {
                said.2 = if table.name(other, at) == said.2 { said.2 } else { 0 };
            }
        }
        true
    });
    if found.is_empty() {
        return;
    }
    let others = large.iter().copied().filter(|at| found.binary_search_by_key(at, |found| found.function).is_err());
    tree.heading = heading(tree, strings, table, counts, large.len(), others);
    // Its own function knows better than those inside.
    said.sort_unstable();
    tree.borrowed = (strings.len() + tree.texts.len()) as u32 + 1;
    for said in said.chunk_by(|a, b| a.0 == b.0) {
        let (local, inside, word) = said[0];
        let variable = &mut tree.locals[local.index()];
        let named = variable.debug != 0 || variable.exported || variable.class != 0;
        if word != 0 && !named && (!inside || said.iter().all(|other| other.2 == word)) {
            tree.texts.push(table.word(word));
            variable.debug = (strings.len() + tree.texts.len()) as u32;
        }
    }
}

/// What to say of a script with so many functions of so many libraries, of `all`
/// that are large enough to tell.
fn heading(
    tree: &Tree,
    strings: &[&[u8]],
    table: Table<'_>,
    mut counts: Vec<(usize, u32)>,
    all: usize,
    others: impl Iterator<Item = usize>,
) -> String {
    counts.sort_unstable_by_key(|&(count, library)| (std::cmp::Reverse(count), library));
    let mut heading = String::new();
    for &(count, library) in counts.iter().take(LIBRARIES) {
        let (are, take) = if count == 1 { ("is", "takes its") } else { ("are", "take their") };
        let library = table.word(library);
        writeln!(heading, "-- {count} of {all} functions {are} the same as in {library} and {take} names from there").unwrap();
    }
    // The chunk itself is the first of all and is listed last.
    let (mut listed, mut more, mut main) = (Vec::new(), 0, false);
    for other in others {
        let name = tree.functions[other].name.checked_sub(1).map_or(&b""[..], |name| tree.text(strings, Text(name)));
        if other == 0 {
            main = true;
        } else if is_name(name) && !listed.contains(&name) && listed.len() + usize::from(main) < LISTED {
            listed.push(name);
        } else {
            more += 1;
        }
    }
    let mut listed: Vec<&str> = listed.iter().filter_map(|name| std::str::from_utf8(name).ok()).collect();
    listed.extend(main.then_some("the main chunk"));
    heading.pop();
    match (&listed[..], more) {
        ([], 0) => {}
        ([], _) => write!(heading, "; others: {more} without a name").unwrap(),
        (_, 0) => write!(heading, "; others: {}", listed.join(", ")).unwrap(),
        _ => write!(heading, "; others: {} and {more} more", listed.join(", ")).unwrap(),
    }
    heading
}
