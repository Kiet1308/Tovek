//! Small trees and the text they have to give.

mod constants;
mod layout;
mod seen;
mod source;
mod syntax;

use super::*;
use std::{cell::RefCell, collections::HashMap};

/// Builds a tree from the leaves up. A name stands for one variable; `x#2` is
/// another one that is called `x` as well.
#[derive(Default)]
pub(super) struct Build(RefCell<Built>);

#[derive(Default)]
struct Built {
    tree: Tree,
    names: Names,
    strings: Vec<Vec<u8>>,
    texts: HashMap<Vec<u8>, Text>,
    locals: HashMap<String, Local>,
}

/// A statement and the line it carries.
pub(super) type Line = (Stmt, u32);

impl Build {
    pub fn text(&self, text: impl AsRef<[u8]>) -> Text {
        let text = text.as_ref();
        let built = &mut *self.0.borrow_mut();
        *built.texts.entry(text.to_vec()).or_insert_with(|| {
            built.strings.push(text.to_vec());
            Text(built.strings.len() as u32 - 1)
        })
    }

    pub fn variable(&self, name: &str) -> Local {
        let text = self.text(name.split('#').next().unwrap_or_default());
        let built = &mut *self.0.borrow_mut();
        *built.locals.entry(name.to_owned()).or_insert_with(|| {
            built.tree.locals.push(Variable::default());
            built.names.of.push(text);
            Local(built.names.of.len() as u32 - 1)
        })
    }

    fn list(&self, ids: &[Id]) -> List {
        let args = &mut self.0.borrow_mut().tree.args;
        args.extend(ids);
        List { start: (args.len() - ids.len()) as u32, len: ids.len() as u32 }
    }

    fn bindings(&self, names: &[&str]) -> List {
        let locals: Vec<_> = names.iter().map(|name| self.variable(name)).collect();
        let bindings = &mut self.0.borrow_mut().tree.bindings;
        bindings.extend(&locals);
        List { start: (bindings.len() - locals.len()) as u32, len: locals.len() as u32 }
    }

    // ---- values

    pub fn add(&self, expr: Expr) -> Id {
        let tree = &mut self.0.borrow_mut().tree;
        tree.exprs.push(expr);
        tree.expr_lines.push(Lines::default());
        Id(tree.exprs.len() as u32 - 1)
    }

    /// The value again, now from a line of the source.
    pub fn on(&self, line: u32, id: Id) -> Id {
        self.0.borrow_mut().tree.expr_lines[id.index()] = Lines::at(line);
        id
    }

    /// Lines of the arguments of a call that start one.
    pub fn parts(&self, call: Id, parts: &[(u32, u32)]) -> Id {
        self.0.borrow_mut().tree.parts.extend(parts.iter().map(|&(part, line)| (call, part, line)));
        call
    }

    pub fn local(&self, name: &str) -> Id {
        let local = self.variable(name);
        self.add(Expr::Local(local))
    }

    pub fn global(&self, name: &str) -> Id {
        let name = self.text(name);
        self.add(Expr::Global(name))
    }

    pub fn number(&self, number: f64) -> Id {
        self.add(Expr::Number(number))
    }

    pub fn string(&self, text: impl AsRef<[u8]>) -> Id {
        let text = self.text(text);
        self.add(Expr::String(text))
    }

    pub fn field(&self, base: Id, name: &str) -> Id {
        let name = self.text(name);
        self.add(Expr::Field { base, name })
    }

    /// `a.b.c` from a global.
    pub fn path(&self, path: &str) -> Id {
        let mut names = path.split('.');
        let root = self.global(names.next().unwrap_or_default());
        names.fold(root, |base, name| self.field(base, name))
    }

    pub fn index(&self, base: Id, key: Id) -> Id {
        self.add(Expr::Index { base, key })
    }

    pub fn call(&self, callee: Id, args: &[Id]) -> Id {
        self.marked(callee, args, CallMarks::default())
    }

    pub fn marked(&self, callee: Id, args: &[Id], marks: CallMarks) -> Id {
        let args = self.list(args);
        self.add(Expr::Call { callee, args: args.start, count: args.len as u16, marks })
    }

    /// A restored call.
    pub fn restored(&self, callee: &str, args: &[Id]) -> Id {
        self.marked(self.local(callee), args, CallMarks { restored: true, ..Default::default() })
    }

    pub fn method(&self, object: Id, name: &str, args: &[Id]) -> Id {
        let (args, name) = (self.list(args), self.text(name));
        self.add(Expr::Method { object, name, args: args.start, count: args.len as u16 })
    }

    pub fn one(&self, value: Id) -> Id {
        self.add(Expr::One(value))
    }

    pub fn unary(&self, op: Unary, value: Id) -> Id {
        self.add(Expr::Unary { op, value })
    }

    pub fn not(&self, value: Id) -> Id {
        self.unary(Unary::Not, value)
    }

    pub fn binary(&self, left: Id, op: Binary, right: Id) -> Id {
        self.add(Expr::Binary { op, left, right })
    }

    pub fn and(&self, operands: &[Id]) -> Id {
        let list = self.list(operands);
        self.add(Expr::And(list))
    }

    pub fn or(&self, operands: &[Id]) -> Id {
        let list = self.list(operands);
        self.add(Expr::Or(list))
    }

    pub fn select(&self, arms: &[Id], other: Id) -> Id {
        let arms = self.list(arms);
        self.add(Expr::Select { arms, other })
    }

    pub fn items(&self, items: &[Item]) -> Id {
        let start = {
            let all = &mut self.0.borrow_mut().tree.items;
            all.extend(items);
            all.len() - items.len()
        };
        self.add(Expr::Table { items: List { start: start as u32, len: items.len() as u32 } })
    }

    pub fn array(&self, values: &[Id]) -> Id {
        self.items(&values.iter().map(|&value| Item { key: Key::Next, value, line: 0 }).collect::<Vec<_>>())
    }

    pub fn record(&self, entries: &[(&str, Id)]) -> Id {
        self.items(
            &entries
                .iter()
                .map(|&(name, value)| Item { key: Key::Name(self.text(name)), value, line: 0 })
                .collect::<Vec<_>>(),
        )
    }

    /// The last parameter may be `...`.
    pub fn function(&self, parameters: &[&str], body: &[Line]) -> Id {
        self.function_as(parameters, body, |_| {})
    }

    pub fn function_as(&self, parameters: &[&str], body: &[Line], change: impl FnOnce(&mut Function)) -> Id {
        let (vararg, named) = match parameters {
            [named @ .., "..."] => (true, named),
            named => (false, named),
        };
        let mut function = Function { parameters: self.bindings(named), body: self.body(body), vararg, ..FUNCTION };
        change(&mut function);
        let id = {
            let functions = &mut self.0.borrow_mut().tree.functions;
            // The first one is the program.
            if functions.is_empty() {
                functions.push(FUNCTION);
            }
            functions.push(function);
            FnId(functions.len() as u32 - 1)
        };
        self.add(Expr::Function(id))
    }

    // ---- statements

    pub fn body(&self, lines: &[Line]) -> List {
        let tree = &mut self.0.borrow_mut().tree;
        for &(statement, line) in lines {
            tree.stmts.push(statement);
            tree.stmt_lines.push(Lines::at(line));
        }
        List { start: (tree.stmts.len() - lines.len()) as u32, len: lines.len() as u32 }
    }

    pub fn declare(&self, names: &[&str], values: &[Id]) -> Line {
        (Stmt::Declare { names: self.bindings(names), values: self.list(values) }, 0)
    }

    pub fn assign(&self, targets: &[Id], values: &[Id]) -> Line {
        (Stmt::Assign { targets: self.list(targets), values: self.list(values) }, 0)
    }

    pub fn run(&self, call: Id) -> Line {
        (Stmt::Call(call), 0)
    }

    /// `name()`.
    pub fn step(&self, name: &str) -> Line {
        self.run(self.call(self.global(name), &[]))
    }

    pub fn give(&self, values: &[Id]) -> Line {
        (Stmt::Return(self.list(values)), 0)
    }

    /// Tests with their bodies, then the `else`.
    pub fn branch(&self, arms: &[(Id, &[Line])], other: &[Line]) -> Line {
        let arms: Vec<_> = arms.iter().map(|&(test, body)| Arm { test, body: self.body(body), line: 0 }).collect();
        let other = self.body(other);
        let all = &mut self.0.borrow_mut().tree.arms;
        all.extend(&arms);
        (Stmt::If { arms: List { start: (all.len() - arms.len()) as u32, len: arms.len() as u32 }, other }, 0)
    }

    pub fn repeat_while(&self, test: Id, body: &[Line]) -> Line {
        (Stmt::While { test, body: self.body(body) }, 0)
    }

    // ---- text

    pub fn finish(&self, body: &[Line]) {
        let body = self.body(body);
        let tree = &mut self.0.borrow_mut().tree;
        if tree.functions.is_empty() {
            tree.functions.push(FUNCTION);
        }
        tree.functions[0].body = body;
        // As a chunk without line information comes.
        let known = tree.expr_lines.iter().chain(&tree.stmt_lines).any(|lines| lines.known());
        if !known && tree.arms.iter().all(|arm| arm.line == 0) {
            tree.expr_lines.clear();
            tree.stmt_lines.clear();
        }
    }

    pub fn with<T>(&self, use_it: impl FnOnce(&Tree, &Names, &[&[u8]]) -> T) -> T {
        let built = self.0.borrow();
        let strings: Vec<_> = built.strings.iter().map(Vec::as_slice).collect();
        use_it(&built.tree, &built.names, &strings)
    }

    /// The text of a program, once: the tree is done then.
    pub fn print(&self, body: &[Line]) -> String {
        self.spelled(body, &Spelling::default())
    }

    pub fn spelled(&self, body: &[Line], spelling: &Spelling) -> String {
        self.finish(body);
        let plain =
            self.with(|tree, names, strings| print(tree, names, strings, spelling, usize::MAX)).expect("no limit");
        let seen = self
            .with(|tree, names, strings| print_seen(tree, names, strings, spelling, usize::MAX, false))
            .expect("no limit");
        assert_eq!(plain, seen.0, "an observer changes nothing");
        plain
    }
}

const FUNCTION: Function = Function {
    proto: 0,
    parent: FnId(0),
    pc: 0,
    method: false,
    native: false,
    unnamed: false,
    parameters: List::EMPTY,
    captures: List::EMPTY,
    returns: 0,
    vararg: false,
    body: List::EMPTY,
    name: 0,
    lines: Lines { first: 0, last: 0 },
    ends: false,
    restored: 0,
};

/// The text of one value behind `return `, in the style that leaves a chosen
/// one there.
pub(super) fn value(build: impl FnOnce(&Build) -> Id) -> String {
    let b = Build::default();
    let value = build(&b);
    let mut spelling = Spelling::default();
    spelling.compact = true;
    let text = b.spelled(&[b.give(&[value])], &spelling);
    text.strip_prefix("return ").expect("a return").to_owned()
}

/// The text of one value as an entry of a table, without the tabs of it.
pub(super) fn entry(build: impl FnOnce(&Build) -> Id) -> String {
    let text = value(|b| b.record(&[("x", build(b))]));
    let text = text.strip_prefix("{\n\tx = ").and_then(|text| text.strip_suffix(",\n}")).expect("one entry");
    text.replace("\n\t", "\n")
}

/// The text of a program.
pub(super) fn program(build: impl FnOnce(&Build) -> Vec<Line>) -> String {
    let b = Build::default();
    let body = build(&b);
    b.print(&body)
}
