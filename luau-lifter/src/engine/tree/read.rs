//! Reads a small Luau program into a [`Tree`], so that a test can show the
//! program it is about. Every node gets its line, but for those no instruction
//! would carry one for. `x!` is a variable with a recorded name, `f!(...)` a
//! call that was put back, `x: vector3` a variable whose recorded type is
//! called so.

use crate::engine::tree::*;

pub(in crate::engine) struct Parsed {
    pub tree: Tree,
    pub strings: Vec<&'static [u8]>,
    /// Beside [`Tree::locals`].
    pub names: Vec<Text>,
}

pub(in crate::engine) fn parse(source: &'static str) -> Parsed {
    let mut parser = Parser { source, rest: source, tree: Tree::default(), strings: Vec::new(), names: Vec::new(), scope: Vec::new() };
    parser.tree.functions.push(Function {
        proto: u32::MAX, parent: FnId(0), pc: 0, method: false, native: false, unnamed: false, parameters: List::EMPTY,
        captures: List::EMPTY, returns: 0, vararg: true, body: List::EMPTY, name: 0, lines: Lines::default(), ends: false, restored: 0,
    });
    let body = parser.block();
    parser.space();
    assert!(parser.rest.is_empty(), "left over: {}", parser.rest);
    parser.tree.functions[0].body = body;
    Parsed { tree: parser.tree, strings: parser.strings, names: parser.names }
}

struct Parser {
    source: &'static str,
    rest: &'static str,
    tree: Tree,
    strings: Vec<&'static [u8]>,
    names: Vec<Text>,
    scope: Vec<(&'static str, Local)>,
}

const KEYWORDS: [&str; 21] = ["and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while"];

impl Parser {
    fn space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn word(&mut self) -> &'static str {
        self.space();
        let end = self.rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(self.rest.len());
        &self.rest[..end]
    }

    fn at(&mut self, token: &str) -> bool {
        self.space();
        if token.starts_with(|c: char| c.is_ascii_alphabetic()) { self.word() == token } else { self.rest.starts_with(token) }
    }

    fn eat(&mut self, token: &str) -> bool {
        let found = self.at(token);
        if found {
            self.rest = &self.rest[token.len()..];
        }
        found
    }

    fn want(&mut self, token: &str) {
        assert!(self.eat(token), "no {token} at {}", self.rest);
    }

    fn name(&mut self) -> &'static str {
        let name = self.word();
        assert!(!name.is_empty() && !KEYWORDS.contains(&name), "no name at {}", self.rest);
        self.rest = &self.rest[name.len()..];
        name
    }

    fn text(&mut self, text: &'static str) -> Text {
        let known = self.strings.iter().position(|string| *string == text.as_bytes());
        Text(known.unwrap_or_else(|| {
            self.strings.push(text.as_bytes());
            self.strings.len() - 1
        }) as u32)
    }

    fn declare(&mut self) -> (&'static str, Local) {
        let name = self.name();
        let recorded = self.eat("!");
        let mut variable = Variable { debug: if recorded { self.text(name).0 + 1 } else { 0 }, ..Variable::default() };
        if self.eat(":") {
            let hint = self.name();
            variable.hint = self.text(hint).0 + 1;
        }
        self.tree.locals.push(variable);
        let text = self.text(name);
        self.names.push(text);
        (name, Local(self.tree.locals.len() as u32 - 1))
    }

    fn bindings(&mut self, names: &[(&'static str, Local)]) -> List {
        let start = self.tree.bindings.len() as u32;
        self.tree.bindings.extend(names.iter().map(|(_, local)| *local));
        List { start, len: names.len() as u32 }
    }

    /// The line of the last token read.
    fn line(&self) -> u32 {
        let read = &self.source[..self.source.len() - self.rest.len()];
        1 + read.trim_end().matches('\n').count() as u32
    }

    fn push(&mut self, expr: Expr) -> Id {
        let line = match expr {
            Expr::Local(_) | Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::String(_) | Expr::VarArg | Expr::One(_)
            | Expr::And(_) | Expr::Or(_) | Expr::Select { .. } => 0,
            _ => self.line(),
        };
        self.tree.expr_lines.push(Lines::at(line));
        self.tree.exprs.push(expr);
        Id(self.tree.exprs.len() as u32 - 1)
    }

    fn list(&mut self, ids: &[Id]) -> List {
        let start = self.tree.args.len() as u32;
        self.tree.args.extend(ids);
        List { start, len: ids.len() as u32 }
    }

    // ---- statements

    fn block(&mut self) -> List {
        let depth = self.scope.len();
        let list = self.open_block();
        self.scope.truncate(depth);
        list
    }

    fn open_block(&mut self) -> List {
        let mut own = Vec::new();
        let mut lines = Vec::new();
        while !matches!(self.word(), "end" | "else" | "elseif" | "until") && !self.rest.is_empty() {
            let line = self.source[..self.source.len() - self.rest.len()].matches('\n').count() as u32 + 1;
            let stmt = self.statement();
            let none = match stmt {
                Stmt::Break | Stmt::Continue => true,
                Stmt::Declare { values, .. } => values.is_empty(),
                _ => false,
            };
            lines.push(Lines::at(if none { 0 } else { line }));
            own.push(stmt);
            self.eat(";");
        }
        let start = self.tree.stmts.len() as u32;
        self.tree.stmts.extend(&own);
        self.tree.stmt_lines.extend(&lines);
        List { start, len: own.len() as u32 }
    }

    fn body(&mut self) -> List {
        let body = self.block();
        self.want("end");
        body
    }

    fn statement(&mut self) -> Stmt {
        if self.eat("local") {
            if self.eat("function") {
                let (name, local) = self.declare();
                self.scope.push((name, local));
                let value = self.function(Some(name), false);
                let names = self.bindings(&[(name, local)]);
                return Stmt::Declare { names, values: self.list(&[value]) };
            }
            let mut names = vec![self.declare()];
            while self.eat(",") {
                names.push(self.declare());
            }
            let values = if self.eat("=") { self.values() } else { List::EMPTY };
            self.scope.extend(&names);
            return Stmt::Declare { names: self.bindings(&names), values };
        }
        if self.eat("function") {
            let first = self.name();
            let mut target = self.variable(first);
            let (mut name, mut method) = (first, false);
            while !method && (self.eat(".") || self.at(":")) {
                method = self.eat(":");
                name = self.name();
                let text = self.text(name);
                target = self.push(Expr::Field { base: target, name: text });
            }
            let value = self.function(Some(name), method);
            let targets = self.list(&[target]);
            return Stmt::Assign { targets, values: self.list(&[value]) };
        }
        if self.eat("if") {
            let mut arms = Vec::new();
            loop {
                let test = self.expression(0);
                let line = self.line();
                self.want("then");
                arms.push(Arm { test, body: self.block(), line });
                if !self.eat("elseif") {
                    break;
                }
            }
            let other = if self.eat("else") { self.block() } else { List::EMPTY };
            self.want("end");
            let start = self.tree.arms.len() as u32;
            self.tree.arms.extend(&arms);
            return Stmt::If { arms: List { start, len: arms.len() as u32 }, other };
        }
        if self.eat("while") {
            let test = self.expression(0);
            self.want("do");
            return Stmt::While { test, body: self.body() };
        }
        if self.eat("repeat") {
            let depth = self.scope.len();
            let body = self.open_block();
            self.want("until");
            let until = self.expression(0);
            self.scope.truncate(depth);
            return Stmt::Repeat { body, until };
        }
        if self.eat("for") {
            let depth = self.scope.len();
            let mut names = vec![self.declare()];
            let statement = if self.eat("=") {
                let from = self.expression(0);
                self.want(",");
                let to = self.expression(0);
                let step = if self.eat(",") { self.expression(0) } else { NONE };
                self.want("do");
                self.scope.extend(&names);
                Stmt::Count { local: names[0].1, from, to, step, body: self.body() }
            } else {
                while self.eat(",") {
                    names.push(self.declare());
                }
                self.want("in");
                let values = self.values();
                self.want("do");
                self.scope.extend(&names);
                let names = self.bindings(&names);
                Stmt::Each { names, values, body: self.body() }
            };
            self.scope.truncate(depth);
            return statement;
        }
        if self.eat("return") {
            let none = matches!(self.word(), "end" | "else" | "elseif" | "until") || self.rest.is_empty() || self.at(";");
            return Stmt::Return(if none { List::EMPTY } else { self.values() });
        }
        if self.eat("break") {
            return Stmt::Break;
        }
        if self.eat("continue") {
            return Stmt::Continue;
        }
        if self.eat("do") {
            return Stmt::Do(self.body());
        }
        let mut targets = vec![self.suffixed()];
        while self.eat(",") {
            targets.push(self.suffixed());
        }
        for (token, op) in [("+=", Binary::Add), ("-=", Binary::Sub), ("..=", Binary::Concat), ("*=", Binary::Mul)] {
            if self.eat(token) {
                return Stmt::Compound { op, target: targets[0], value: self.expression(0) };
            }
        }
        if self.eat("=") {
            let targets = self.list(&targets);
            return Stmt::Assign { targets, values: self.values() };
        }
        Stmt::Call(targets[0])
    }

    // ---- values

    fn values(&mut self) -> List {
        let mut values = vec![self.expression(0)];
        while self.eat(",") {
            values.push(self.expression(0));
        }
        self.list(&values)
    }

    fn expression(&mut self, above: u8) -> Id {
        let mut left = if self.eat("not") {
            let value = self.expression(7);
            self.push(Expr::Unary { op: Unary::Not, value })
        } else if self.eat("#") {
            let value = self.expression(7);
            self.push(Expr::Unary { op: Unary::Length, value })
        } else if self.eat("-") {
            let value = self.expression(7);
            self.push(Expr::Unary { op: Unary::Minus, value })
        } else {
            self.suffixed()
        };
        const OPERATORS: [(&str, u8, Binary); 14] = [
            ("==", 3, Binary::Equal), ("~=", 3, Binary::NotEqual), ("<=", 3, Binary::LessEqual), (">=", 3, Binary::GreaterEqual),
            ("<", 3, Binary::Less), (">", 3, Binary::Greater), ("..", 4, Binary::Concat), ("+", 5, Binary::Add),
            ("-", 5, Binary::Sub), ("*", 6, Binary::Mul), ("//", 6, Binary::IDiv), ("/", 6, Binary::Div), ("%", 6, Binary::Mod),
            ("^", 8, Binary::Pow),
        ];
        loop {
            if let Some((word, rank)) = [("or", 1), ("and", 2)].into_iter().find(|&(word, rank)| rank > above && self.at(word)) {
                let mut values = vec![left];
                while self.eat(word) {
                    values.push(self.expression(rank));
                }
                let list = self.list(&values);
                left = self.push(if word == "or" { Expr::Or(list) } else { Expr::And(list) });
                continue;
            }
            let Some(&(token, rank, op)) = OPERATORS.iter().find(|&&(token, rank, _)| rank > above && self.at(token)
                && !self.at("..=") && !self.at("+=") && !self.at("-=") && !self.at("*=")) else { return left };
            self.want(token);
            let right = self.expression(rank);
            left = self.push(Expr::Binary { op, left, right });
        }
    }

    fn variable(&mut self, name: &'static str) -> Id {
        let known = self.scope.iter().rev().find(|(known, _)| *known == name).map(|(_, local)| *local);
        let expr = match known {
            Some(local) => Expr::Local(local),
            None => Expr::Global(self.text(name)),
        };
        self.push(expr)
    }

    fn suffixed(&mut self) -> Id {
        let mut value = self.primary();
        loop {
            if self.at("..") {
                return value;
            } else if self.eat(".") {
                let name = self.name();
                let name = self.text(name);
                value = self.push(Expr::Field { base: value, name });
            } else if self.eat("[") {
                let key = self.expression(0);
                self.want("]");
                value = self.push(Expr::Index { base: value, key });
            } else if self.eat(":") {
                let name = self.name();
                let name = self.text(name);
                let args = self.arguments();
                value = self.push(Expr::Method { object: value, name, args: args.start, count: args.len as u16 });
            } else if self.at("(") || self.at("!(") || self.at("{") && matches!(self.tree.expr(value), Expr::Method { .. }) {
                let marks = CallMarks { restored: self.eat("!"), ..CallMarks::default() };
                let args = self.arguments();
                value = self.push(Expr::Call { callee: value, args: args.start, count: args.len as u16, marks });
            } else {
                return value;
            }
        }
    }

    fn arguments(&mut self) -> List {
        if self.at("{") {
            let table = self.primary();
            return self.list(&[table]);
        }
        self.want("(");
        if self.eat(")") {
            return List::EMPTY;
        }
        let values = self.values();
        self.want(")");
        values
    }

    fn primary(&mut self) -> Id {
        self.space();
        for (word, expr) in [("nil", Expr::Nil), ("true", Expr::True), ("false", Expr::False), ("...", Expr::VarArg)] {
            if self.eat(word) {
                return self.push(expr);
            }
        }
        if self.eat("function") {
            return self.function(None, false);
        }
        if self.eat("if") {
            let mut arms = Vec::new();
            loop {
                arms.push(self.expression(0));
                self.want("then");
                arms.push(self.expression(0));
                if !self.eat("elseif") {
                    break;
                }
            }
            self.want("else");
            let other = self.expression(0);
            let arms = self.list(&arms);
            return self.push(Expr::Select { arms, other });
        }
        if self.eat("(") {
            let value = self.expression(0);
            self.want(")");
            return if matches!(self.tree.expr(value), Expr::Call { .. } | Expr::Method { .. }) { self.push(Expr::One(value)) } else { value };
        }
        if self.eat("\"") {
            let end = self.rest.find('"').expect("a closing quote");
            let text = self.text(&self.rest[..end]);
            self.rest = &self.rest[end + 1..];
            return self.push(Expr::String(text));
        }
        if self.eat("{") {
            return self.table();
        }
        if self.rest.starts_with(|c: char| c.is_ascii_digit()) {
            let end = self.rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(self.rest.len());
            let number = self.rest[..end].parse().expect("a number");
            self.rest = &self.rest[end..];
            return self.push(Expr::Number(number));
        }
        let name = self.name();
        self.variable(name)
    }

    fn table(&mut self) -> Id {
        let mut items = Vec::new();
        while !self.eat("}") {
            let start = self.rest;
            let key = if self.eat("[") {
                let key = self.expression(0);
                self.want("]");
                self.want("=");
                Key::Value(key)
            } else if self.rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && !KEYWORDS.contains(&self.word()) && {
                self.name();
                self.at("=") && !self.at("==")
            } {
                let end = start.len() - self.rest.trim_start().len();
                let name = self.text(start[..end].trim());
                self.want("=");
                Key::Name(name)
            } else {
                self.rest = start;
                Key::Next
            };
            let value = self.expression(0);
            items.push(Item { key, value, line: 0 });
            self.eat(",");
        }
        let start = self.tree.items.len() as u32;
        self.tree.items.extend(&items);
        self.push(Expr::Table { items: List { start, len: items.len() as u32 } })
    }

    fn function(&mut self, name: Option<&'static str>, method: bool) -> Id {
        let id = FnId(self.tree.functions.len() as u32);
        self.tree.functions.push(self.tree.functions[0]);
        let depth = self.scope.len();
        let mut parameters = Vec::new();
        if method {
            self.tree.locals.push(Variable::default());
            let text = self.text("self");
            self.names.push(text);
            parameters.push(("self", Local(self.tree.locals.len() as u32 - 1)));
        }
        let mut vararg = false;
        self.want("(");
        while !self.eat(")") {
            if self.eat("...") {
                vararg = true;
            } else {
                parameters.push(self.declare());
            }
            self.eat(",");
        }
        self.scope.extend(&parameters);
        let name = name.map_or(0, |name| self.text(name).0 + 1);
        let parameters = self.bindings(&parameters);
        let body = self.block();
        self.want("end");
        self.scope.truncate(depth);
        self.tree.functions[id.index()] = Function { parameters, vararg, body, name, ..self.tree.functions[0] };
        self.push(Expr::Function(id))
    }
}
