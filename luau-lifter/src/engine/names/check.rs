//! Whether every name a finished tree prints means what the tree says: a
//! variable is in scope where it stands and no other one hides it, and none
//! takes the name of a global used where it is in scope. Written without a
//! look at how names are chosen.

use rustc_hash::FxHashMap;

use super::Names;
use crate::engine::tree::{Expr, FnId, Id, Key, List, Local, NONE, Stmt, Tree};

/// What is wrong with the names of a tree, one line for each kind and name.
pub(in crate::engine) fn misread(tree: &Tree, names: &Names, strings: &[&[u8]]) -> Vec<String> {
    let mut scopes =
        Scopes { tree, names, strings, bound: FxHashMap::default(), declared: Vec::new(), apart: Vec::new(), found: Vec::new() };
    if !tree.functions.is_empty() {
        scopes.function(FnId(0));
    }
    scopes.found.sort_unstable();
    scopes.found.dedup();
    scopes.found
}

struct Scopes<'a> {
    tree: &'a Tree,
    names: &'a Names,
    strings: &'a [&'a [u8]],
    /// The variables in scope by name, the innermost last.
    bound: FxHashMap<&'a [u8], Vec<Local>>,
    declared: Vec<&'a [u8]>,
    /// The names of the classes around that stand apart from their variables.
    apart: Vec<&'a [u8]>,
    found: Vec<String>,
}

impl<'a> Scopes<'a> {
    fn say(&mut self, name: &[u8], what: &str) {
        self.found.push(format!("{} {what}", String::from_utf8_lossy(name)));
    }

    fn declare(&mut self, list: List) {
        for at in list.range() {
            self.declare_one(self.tree.bindings[at]);
        }
    }

    fn declare_one(&mut self, local: Local) {
        let name = self.tree.text(self.strings, self.names.of[local.index()]);
        if !super::words::legal(name) {
            self.say(name, "is no name");
        }
        self.bound.entry(name).or_default().push(local);
        self.declared.push(name);
    }

    fn scope(&mut self, within: impl FnOnce(&mut Self)) {
        let outer = self.declared.len();
        within(self);
        for name in self.declared.drain(outer..) {
            self.bound.get_mut(name).expect("declared above").pop();
        }
    }

    fn global(&mut self, name: &[u8]) {
        // What Luau reads from the table of an exporting module is that variable.
        let other = |local: &Local| !self.tree.locals[local.index()].exported;
        if self.apart.contains(&name) || self.bound.get(name).and_then(|bound| bound.last()).is_some_and(other) {
            self.say(name, "is a global behind a variable");
        }
    }

    fn function(&mut self, id: FnId) {
        let function = &self.tree.functions[id.index()];
        self.scope(|scopes| {
            if function.method {
                let own = scopes.tree.bindings[function.parameters.start as usize];
                if scopes.tree.text(scopes.strings, scopes.names.of[own.index()]) != b"self" {
                    scopes.say(b"self", "is not what a method calls its object");
                }
            }
            scopes.declare(function.parameters);
            if id.0 == 0 {
                scopes.tree.hoisted().for_each(|local| scopes.declare_one(local));
            }
            scopes.statements(function.body);
        });
    }

    /// Where the variable is called otherwise, the class has a name of its own
    /// within that nothing else can mean there.
    fn class(&mut self, class: u32, declared: Option<List>) {
        let tree = self.tree;
        let of = &tree.classes[class as usize];
        if let Some(base) = of.base() {
            self.value(base);
        }
        if let Some(names) = declared.filter(|_| !tree.first_classes) {
            self.declare(names);
        }
        let name = tree.text(self.strings, of.name);
        let own = |scopes: &Self, local: Local| tree.text(scopes.strings, scopes.names.of[local.index()]) == name;
        let apart = declared.is_some_and(|names| !tree.bindings[names.range()].iter().any(|&local| own(self, local)));
        let outer = self.apart.len();
        if apart {
            self.apart.push(name);
        }
        for method in tree.methods(class) {
            self.value(method);
        }
        self.apart.truncate(outer);
    }

    fn values(&mut self, list: List) {
        for at in list.range() {
            self.value(self.tree.args[at]);
        }
    }

    fn value(&mut self, id: Id) {
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            match self.tree.expr(id) {
                Expr::Local(local) => {
                    let name = self.tree.text(self.strings, self.names.of[local.index()]);
                    if self.apart.contains(&name) {
                        self.say(name, "stands behind a class");
                    }
                    match self.bound.get(name).and_then(|bound| bound.last()) {
                        Some(&bound) if bound == local => {}
                        Some(_) => self.say(name, "stands behind another"),
                        None => self.say(name, "stands outside its scope"),
                    }
                }
                Expr::Global(name) => {
                    let name = self.tree.text(self.strings, name);
                    self.global(if super::words::legal(name) { name } else { b"getfenv" });
                }
                Expr::Vector(vector) => {
                    let three = self.tree.vectors[vector as usize][3] == 0.0;
                    self.global(if self.names.vector3 && three { b"Vector3" } else { b"vector" });
                }
                Expr::Function(function) => self.function(function),
                Expr::Class(class) => self.class(class, None),
                Expr::Table { items } => {
                    for item in &self.tree.items[items.range()] {
                        if let Key::Value(key) = item.key {
                            stack.push(key);
                        }
                        stack.push(item.value);
                    }
                }
                _ => self.tree.operands(id, &mut |operand| stack.push(operand)),
            }
        }
    }

    fn block(&mut self, body: List) {
        self.scope(|scopes| scopes.statements(body));
    }

    fn statements(&mut self, body: List) {
        for at in body.range() {
            self.statement(self.tree.stmts[at]);
        }
    }

    fn statement(&mut self, statement: Stmt) {
        match statement {
            Stmt::Declare { names, values } => {
                // `local function f` has its name within.
                let function = names.len == 1
                    && matches!(self.tree.list(values), [value]
                    if matches!(self.tree.expr(*value), Expr::Function(_)));
                if let &[value] = self.tree.list(values)
                    && let Expr::Class(class) = self.tree.expr(value)
                {
                    // Its name is there for the methods, but not for what it extends.
                    self.class(class, Some(names));
                    return;
                }
                if function {
                    self.declare(names);
                }
                self.values(values);
                if !function {
                    self.declare(names);
                }
            }
            Stmt::Assign { targets, values } => {
                self.values(values);
                self.values(targets);
            }
            Stmt::Compound { target, value, .. } => {
                self.value(value);
                self.value(target);
            }
            Stmt::Call(call) => self.value(call),
            Stmt::If { arms, other } => {
                for arm in &self.tree.arms[arms.range()] {
                    self.value(arm.test);
                    self.block(arm.body);
                }
                self.block(other);
            }
            Stmt::While { test, body } => {
                self.value(test);
                self.block(body);
            }
            // `until` still sees the variables of the body.
            Stmt::Repeat { body, until } => self.scope(|scopes| {
                scopes.statements(body);
                scopes.value(until);
            }),
            Stmt::Count { local, from, to, step, body } => {
                for value in [from, to, step] {
                    if value != NONE {
                        self.value(value);
                    }
                }
                self.scope(|scopes| {
                    scopes.declare_one(local);
                    scopes.statements(body);
                });
            }
            Stmt::Each { names, values, body } => {
                self.values(values);
                self.scope(|scopes| {
                    scopes.declare(names);
                    scopes.statements(body);
                });
            }
            Stmt::Return(values) => self.values(values),
            Stmt::Break | Stmt::Continue => {}
            Stmt::Do(body) => self.block(body),
        }
    }
}
