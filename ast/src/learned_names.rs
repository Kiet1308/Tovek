//! Names open-source Luau gives to locals used a certain way, for locals no
//! rule names. `learned_names.tsv` lists what a local does (`p fn lerp 1`:
//! the second parameter of a function `lerp`), the name most repositories
//! give such a local, and the percentage of them, smoothed. Only names five
//! or more repositories agree on are listed; a name is a guess, never a fact.
use std::{borrow::Cow, sync::OnceLock};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{Assign, Block, Call, Closure, LValue, Literal, MethodCall, RValue, RcLocal, Select, Statement, Traverse};

/// Derived names that say too little to keep when the table knows better.
pub(crate) const WEAK: [&str; 13] = ["callback", "data", "flag", "instance", "items", "list", "number", "object", "options",
    "result", "string", "table", "value"];

const TABLE: &str = include_str!("learned_names.tsv");

/// By the hash of a table line's use: the name and its percentage.
fn table() -> &'static FxHashMap<u64, (&'static str, u8)> {
    static TABLE_BY_USE: OnceLock<FxHashMap<u64, (&'static str, u8)>> = OnceLock::new();
    TABLE_BY_USE.get_or_init(|| TABLE.lines().filter_map(|line| {
        let mut fields = line.split('\t');
        let (usage, name, percentage) = (fields.next()?, fields.next()?, fields.next()?);
        Some((usage.bytes().fold(SEED, step), (name, percentage.parse().ok()?)))
    }).collect())
}

const SEED: u64 = 0xcbf29ce484222325;

fn step(hash: u64, byte: u8) -> u64 {
    (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
}

/// A piece of a use, as the table spells it.
trait Piece {
    fn hash(&self, hash: u64) -> u64;
}

impl Piece for &str {
    fn hash(&self, hash: u64) -> u64 {
        self.bytes().fold(hash, step)
    }
}

impl Piece for usize {
    fn hash(&self, hash: u64) -> u64 {
        self.to_string().as_str().hash(hash)
    }
}

/// `index/count`.
impl Piece for (usize, usize) {
    fn hash(&self, hash: u64) -> u64 {
        self.1.hash("/".hash(self.0.hash(hash)))
    }
}

fn string(value: &RValue) -> Option<Cow<'_, str>> {
    match value {
        RValue::Literal(Literal::String(bytes)) => Some(String::from_utf8_lossy(bytes)),
        _ => None,
    }
}

fn local_name(local: &RcLocal) -> Option<String> {
    let data = local.0.lock();
    let name = data.0.as_deref().filter(|name| *name != "_" && !crate::refine_names::generated(name))?;
    Some(data.namer_stem().map_or(name, |(stem, _)| stem).to_owned())
}

/// The last name of an expression, and the one before it.
fn path(value: &RValue) -> Option<(Option<String>, String)> {
    match value {
        RValue::Local(local) => Some((None, local_name(local)?)),
        RValue::Global(global) => Some((None, String::from_utf8_lossy(&global.0).into_owned())),
        RValue::Index(index) => Some((path(&index.left).map(|(_, name)| name), string(&index.right)?.into_owned())),
        RValue::Call(call) | RValue::Select(Select::Call(call)) => Some((None, path(&call.value)?.1 + "()")),
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => Some((None, match call.arguments.as_slice() {
            [argument] if let Some(argument) = string(argument) => argument.into_owned(),
            _ => format!("{}()", call.method),
        })),
        _ => None,
    }
}

/// `getPlayerData` -> get, Player, Data.
fn words(name: &str) -> impl Iterator<Item = &str> {
    let mut rest = name;
    std::iter::from_fn(move || {
        rest = rest.trim_start_matches('_');
        let bytes = rest.as_bytes();
        let end = (1..bytes.len())
            .find(|&index| bytes[index] == b'_' || bytes[index].is_ascii_uppercase() && !bytes[index - 1].is_ascii_uppercase())
            .unwrap_or(bytes.len());
        let word;
        (word, rest) = rest.split_at_checked(end)?;
        (!word.is_empty()).then_some(word)
    })
}

/// The name the table gives each local of `wanted`, by stable id.
pub(crate) fn names(block: &Block, wanted: FxHashMap<u64, char>) -> FxHashMap<u64, &'static str> {
    if wanted.is_empty() {
        return FxHashMap::default();
    }
    let mut names = Names { table: table(), wanted, found: FxHashMap::default(), seen: FxHashSet::default() };
    names.block(block);
    names.found.into_iter().map(|(id, (_, name))| (id, name)).collect()
}

struct Names {
    table: &'static FxHashMap<u64, (&'static str, u8)>,
    /// What each local is: a parameter, a local, an iteration variable; in
    /// upper case where a weak name stands.
    wanted: FxHashMap<u64, char>,
    found: FxHashMap<u64, (u8, &'static str)>,
    seen: FxHashSet<usize>,
}

impl Names {
    fn note(&mut self, local: &RcLocal, kind: &str, pieces: &[&dyn Piece]) {
        let id = local.stable_id();
        let Some(what) = self.wanted.get(&id) else { return };
        let mut hash = kind.hash(step(step(SEED, *what as u8), b' '));
        for piece in pieces {
            hash = piece.hash(step(hash, b' '));
        }
        if let Some(&(name, percentage)) = self.table.get(&hash) {
            let best = self.found.entry(id).or_insert((percentage, name));
            // Equal evidence: whichever comes first in the alphabet.
            if (percentage, std::cmp::Reverse(name)) > (best.0, std::cmp::Reverse(best.1)) {
                *best = (percentage, name);
            }
        }
    }

    /// How `local` is bound; `with`: `=` for a later store, `#n` for a result's position.
    fn bound(&mut self, local: &RcLocal, value: &RValue, with: &str) {
        match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                if let Some((_, callee)) = path(&call.value) {
                    self.note(local, "ic", &[&callee.as_str(), &with]);
                    if let Some((_, argument)) = call.arguments.first().and_then(path) {
                        self.note(local, "ica", &[&callee.as_str(), &format!("{argument}{with}").as_str()]);
                    }
                }
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => self.note(local, "im", &[&call.method.as_str(), &with]),
            RValue::Binary(binary) if matches!(binary.operation, crate::BinaryOperation::And | crate::BinaryOperation::Or) => {
                if binary.operation == crate::BinaryOperation::Or { self.bound(local, &binary.left, with); }
                self.bound(local, &binary.right, with);
            }
            RValue::IfExpression(value) => {
                self.bound(local, &value.then_value, with);
                self.bound(local, &value.else_value, with);
            }
            _ => {}
        }
    }

    /// `binder`: the name the function is stored under; `contexts`: the call it is an argument of.
    fn closure(&mut self, closure: &Closure, binder: Option<&str>, contexts: &[(&str, String)]) {
        if !self.seen.insert(triomphe::Arc::as_ptr(&closure.function.0).addr()) { return; }
        let function = closure.function.lock();
        let name = function.name.as_deref().or(binder).map(|name| name.rsplit(['.', ':']).next().unwrap_or(name));
        let method = function.parameters.first().is_some_and(|first| first.0.lock().0.as_deref() == Some("self"));
        let parameters = &function.parameters[usize::from(method)..];
        for (index, parameter) in parameters.iter().enumerate() {
            if !self.wanted.contains_key(&parameter.stable_id()) { continue; }
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                self.note(parameter, "fn", &[&name, &index]);
                for word in words(name) { self.note(parameter, "fnw", &[&word.to_lowercase().as_str(), &index]); }
                if let Some(last) = words(name).last() {
                    self.note(parameter, "fnl", &[&last.to_lowercase().as_str(), &(index, parameters.len())]);
                }
            }
            for (kind, context) in contexts { self.note(parameter, kind, &[&context.as_str(), &index]); }
        }
        self.block(&function.body);
    }

    fn arguments(&mut self, callee: Option<(Option<String>, String)>, arguments: &[RValue], method: bool) {
        for (index, argument) in arguments.iter().enumerate() {
            match argument {
                RValue::Local(local) if !method => if let Some((before, name)) = &callee {
                    self.note(local, "a", &[&name.as_str(), &index]);
                    if let Some(before) = before { self.note(local, "ap", &[&format!("{before}.{name}").as_str(), &index]); }
                },
                RValue::Closure(closure) => {
                    let mut contexts = Vec::new();
                    if let Some((before, name)) = &callee {
                        contexts.push(("cb", format!("{name}#{index}")));
                        if let Some(before) = before {
                            contexts.push(("cbp", format!("{before}{}{name}#{index}", if method { ':' } else { '.' })));
                        }
                    }
                    self.closure(closure, None, &contexts);
                }
                argument => self.value(argument),
            }
        }
    }

    /// Whether the callee names something of an argument.
    fn names_argument(&self, arguments: &[RValue]) -> bool {
        arguments.iter().any(|argument| match argument {
            RValue::Local(local) => self.wanted.contains_key(&local.stable_id()),
            RValue::Closure(_) => true,
            _ => false,
        })
    }

    fn call(&mut self, call: &Call) {
        self.value(&call.value);
        let callee = if self.names_argument(&call.arguments) { path(&call.value) } else { None };
        self.arguments(callee, &call.arguments, false);
    }

    fn method(&mut self, call: &MethodCall) {
        if let RValue::Local(local) = &*call.value { self.note(local, "m", &[&call.method.as_str(), &""]); }
        self.value(&call.value);
        let callee = self.names_argument(&call.arguments)
            .then(|| (path(&call.value).map(|(_, name)| name), call.method.clone()));
        self.arguments(callee, &call.arguments, true);
    }

    fn value(&mut self, value: &RValue) {
        match value {
            RValue::Index(index) => {
                if let (RValue::Local(local), Some(key)) = (&*index.left, string(&index.right)) { self.note(local, "r", &[&&*key, &""]); }
                self.value(&index.left);
                self.value(&index.right);
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) => self.call(call),
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => self.method(call),
            RValue::Binary(binary) => {
                for (side, other) in [(&binary.left, &binary.right), (&binary.right, &binary.left)] {
                    if let RValue::Local(local) = &**side && self.wanted.contains_key(&local.stable_id()) && let Some((_, other)) = path(other) {
                        self.note(local, "opn", &[&binary.operation.to_string().as_str(), &other.as_str()]);
                    }
                }
                self.value(&binary.left);
                self.value(&binary.right);
            }
            RValue::Table(table) => for (key, value) in &table.0 {
                let name = key.as_ref().and_then(string);
                if let Some(key) = key { self.value(key); }
                match value {
                    RValue::Local(local) => if let Some(name) = &name { self.note(local, "st", &[&&**name, &"t"]); },
                    RValue::Closure(closure) => self.closure(closure, name.as_deref(), &[]),
                    value => self.value(value),
                }
            },
            RValue::Closure(closure) => self.closure(closure, None, &[]),
            value => { value.visit_rvalues(&mut |child| { self.value(child); true }); }
        }
    }

    fn assign(&mut self, assign: &Assign) {
        for (index, left) in assign.left.iter().enumerate() {
            let value = assign.right.get(index).or_else(|| assign.right.last());
            match left {
                LValue::Local(local) => if let Some(value) = value && self.wanted.contains_key(&local.stable_id()) {
                    let position = if assign.right.len() < assign.left.len() { format!("#{index}") } else { String::new() };
                    self.bound(local, value, &format!("{}{position}", if assign.prefix { "" } else { "=" }));
                },
                LValue::Index(target) => {
                    if let Some(key) = string(&target.right) {
                        if let RValue::Local(local) = &*target.left { self.note(local, "w", &[&&*key, &""]); }
                        if let Some(RValue::Local(local)) = value { self.note(local, "st", &[&&*key, &""]); }
                    }
                    self.value(&target.left);
                    self.value(&target.right);
                }
                LValue::Global(_) => {}
            }
        }
        for (index, value) in assign.right.iter().enumerate() {
            if let RValue::Closure(closure) = value {
                let binder = match assign.left.get(index) {
                    Some(LValue::Local(local)) => local_name(local),
                    Some(LValue::Index(target)) => string(&target.right).map(Cow::into_owned),
                    Some(LValue::Global(global)) => Some(String::from_utf8_lossy(&global.0).into_owned()),
                    None => None,
                };
                self.closure(closure, binder.as_deref(), &[]);
            } else {
                self.value(value);
            }
        }
    }

    fn block(&mut self, block: &Block) {
        for statement in block.iter() {
            match statement {
                Statement::Assign(assign) => self.assign(assign),
                Statement::Call(call) => self.call(call),
                Statement::MethodCall(call) => self.method(call),
                statement => {
                    if let Statement::GenericFor(node) = statement { self.iteration(node); }
                    statement.visit_rvalues(&mut |value| { self.value(value); true });
                }
            }
            crate::functions::child_blocks(statement, &mut |block| self.block(block));
        }
    }

    fn iteration(&mut self, node: &crate::GenericFor) {
        let collection = match node.right.first() {
            Some(RValue::Call(call) | RValue::Select(Select::Call(call)))
                if matches!(&*call.value, RValue::Global(name) if matches!(name.0.as_slice(), b"pairs" | b"ipairs" | b"next")) =>
                call.arguments.first(),
            Some(RValue::Global(name)) if name.0 == b"next" => node.right.get(1),
            first => first,
        };
        if let Some((_, name)) = collection.and_then(path) && let Some(last) = words(&name).last() {
            for (index, local) in node.res_locals.iter().enumerate() {
                self.note(local, "gfw", &[&last.to_lowercase().as_str(), &index]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Local;

    #[test]
    fn generic_words_do_not_imply_specific_parameter_types() {
        for (name, expected) in [
            ("OnServerInvoke", Some("player")),
            ("OnClientInvoke", None),
            ("OnInvoke", None),
            ("Calculate", None),
            ("unsafe", None),
        ] {
            for arity in 1..=4 {
                let parameters: Vec<_> =
                    (0..arity).map(|_| RcLocal::new(Local::new(None))).collect();
                let first = parameters[0].stable_id();
                let function = crate::Function {
                    name: Some(name.to_owned()),
                    parameters,
                    ..Default::default()
                };
                let closure = Closure {
                    node_origin: Default::default(),
                    function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(
                        function,
                    ))),
                    upvalues: Vec::new(),
                };
                let block = Block(vec![crate::Return::new(vec![closure.into()]).into()]);
                let found = names(&block, [(first, 'p')].into_iter().collect());
                assert_eq!(found.get(&first).copied(), expected, "{name}/{arity}");
            }
        }
    }

    #[test]
    fn the_table_is_well_formed_and_names_what_it_lists() {
        assert_eq!(table().len(), TABLE.lines().count());
        assert!(table().values().all(|(name, percentage)| crate::valid_source_name(name) && *percentage >= 25));
        let parameters = [RcLocal::new(Local::new(Some("p".into()))), RcLocal::new(Local::new(Some("value".into())))];
        let function = crate::Function { name: Some("IsA".into()), parameters: parameters.to_vec(), ..Default::default() };
        let closure = Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(function))),
            upvalues: Vec::new(),
        };
        let block = Block(vec![crate::Return::new(vec![closure.into()]).into()]);
        let wanted = |what: [char; 2]| parameters.iter().map(RcLocal::stable_id).zip(what).collect::<FxHashMap<_, _>>();
        let found = names(&block, wanted(['p', 'P']));
        assert_eq!(found.get(&parameters[0].stable_id()), Some(&"className"));
        // Only names known to say little are replaced, and by lines of their own.
        assert_eq!(found.get(&parameters[1].stable_id()), None);
        assert_eq!(words("getPlayer_data").collect::<Vec<_>>(), ["get", "Player", "data"]);
    }
}
