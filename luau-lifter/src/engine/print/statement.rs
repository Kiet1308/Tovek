//! Statements, the blank lines between them, and functions.

use super::*;

/// Several short names may share a line up to this width.
const SHORT_NAMES: usize = 88;

/// Statements that print as one.
enum Join {
    /// `local f` and `f = function() ... end`.
    Function,
    /// `local a` and `local b` from one line of the source, or from none.
    Names(usize),
    /// `a = b`, `b = c` and so on, where nothing says that they were apart.
    Shift(usize),
}

/// Where a chosen value goes.
#[derive(Clone, Copy)]
enum Taker {
    Declared(Local),
    /// A name path or a variable.
    Stored(Id),
    Returned,
}

/// A store of two simple values on one line gets this much room.
const STORE: usize = 72;

/// What a function is defined as.
#[derive(Clone, Copy)]
enum Name {
    Local(Local),
    /// A name path, or a variable declared above.
    Target(Id),
}

impl<const SEEN: bool> Printer<'_, SEEN> {
    pub(super) fn block(&mut self, body: List) -> Print {
        let range = body.range();
        let outer = self.at.next;
        let mut at = range.start;
        // The line the statement at `at` starts on.
        let mut line = 0;
        // Whether the statement above became an `if`, and where its text ends.
        let (mut above, mut ended) = (false, (0, 0));
        while at < range.end {
            let mut tight = false;
            if at != range.start {
                self.newline();
                let told = self.blank_before(at, range.end, line);
                if told.unwrap_or_else(|| self.stands_apart(at, above)) {
                    self.newline();
                } else {
                    tight = told.is_none() && !self.leads(at - 1, at);
                }
            }
            let (start, events) = (self.at.line, self.events.len());
            let join = self.join(at..range.end);
            let next = at
                + match join {
                    None => 1,
                    Some(Join::Function) => 2,
                    Some(Join::Names(count) | Join::Shift(count)) => count,
                };
            line = if next < range.end { self.source.first(next) } else { 0 };
            self.at.next = if next < range.end { Next::told(line) } else { outer.inside(1) };
            // A statement in a function stands in the middle of another one.
            let site = std::mem::take(&mut self.at.site);
            self.indent();
            let text = self.out.len();
            match &join {
                None => self.statement(at)?,
                Some(Join::Function) => {
                    let (Stmt::Declare { names, .. }, Stmt::Assign { values, .. }) =
                        (self.tree.stmts[at], self.tree.stmts[at + 1])
                    else {
                        unreachable!("joined as a function")
                    };
                    let name = self.tree.bindings[names.start as usize];
                    self.define(Name::Local(name), self.tree.list(values)[0], false)?;
                }
                &Some(Join::Names(count)) => self.joined_names(at..at + count),
                &Some(Join::Shift(count)) => self.joined_shift(at..at + count),
            }
            self.at.next = outer;
            // Luau would read the bracket as arguments of what stands above.
            let mut start = start;
            if at != range.start && self.out[text] == b'(' && self.may_be_called(at - 1) {
                self.insert(ended, b';');
                start += 1;
            }
            ended = (self.out.len(), self.events.len());
            self.end_site();
            self.at.site = site;
            above = self.tree.stmt_lines[at].sort == Sort::Chosen
                && self.at.line != start
                && self.choice(self.tree.stmts[at]).is_some();
            if above && tight {
                self.insert((start, events), b'\n');
                ended.0 += 1;
            }
            at = next;
        }
        Ok(())
    }

    /// Puts a byte in front of text of this statement that is there already, and
    /// of the events from an index on.
    fn insert(&mut self, (at, events): (usize, usize), byte: u8) {
        self.out.insert(at, byte);
        self.at.line += 1;
        for (what, range) in &mut self.events[events..] {
            *range = range.start + 1..range.end + 1;
            // It has none if it is empty.
            if let What::Function { name, .. } = what
                && name.start < name.end
            {
                *name = name.start + 1..name.end + 1;
            }
        }
    }

    fn nested(&mut self, body: List) -> Print {
        if !body.is_empty() {
            self.at.level += 1;
            self.block(body)?;
            self.at.level -= 1;
            self.newline();
        }
        Ok(())
    }

    // ---- blank lines and joins

    /// What the source has above the statement that starts on `line`.
    fn blank_before(&self, at: usize, end: usize, line: u32) -> Option<bool> {
        // A bare declaration with no line of its own stands above what the
        // block goes on with.
        let row = &self.tree.stmt_lines[at];
        if row.sort == Sort::Bare
            && at + 1 < end
            && self.source.known()
            && !row.own.known()
            && let Some(blank) = self.source.blank_between(at - 1, self.source.first(at + 1), 1)
        {
            return Some(blank);
        }
        self.source.blank_between(at - 1, line, 0)
    }

    /// The same where the source does not tell. `above`: the statement before
    /// became an `if`.
    fn stands_apart(&self, at: usize, above: bool) -> bool {
        // `function T.stop() end` in a row.
        if self.is_stub(at - 1) && self.is_stub(at) {
            return false;
        }
        above
            || self.is_large(at - 1)
            || self.is_large(at) && !self.leads(at - 1, at)
            || self.ends_imports(at - 1, at)
    }

    /// What goes over several lines reads better with blank lines around it:
    /// control flow, functions and larger tables.
    fn is_large(&self, at: usize) -> bool {
        match self.tree.stmts[at] {
            Stmt::If { .. }
            | Stmt::Do(_)
            | Stmt::While { .. }
            | Stmt::Repeat { .. }
            | Stmt::Count { .. }
            | Stmt::Each { .. } => true,
            Stmt::Declare { values, .. } | Stmt::Assign { values, .. } => {
                let defines = |&value: &Id| matches!(self.tree.expr(value), Expr::Function(_)) || self.takes_lines(value);
                self.tree.list(values).iter().any(defines)
            }
            Stmt::Call(call) => self.takes_lines(call),
            _ => false,
        }
    }

    /// A function with nothing in it, stored somewhere.
    fn is_stub(&self, at: usize) -> bool {
        let (Stmt::Declare { values, .. } | Stmt::Assign { values, .. }) = self.tree.stmts[at] else { return false };
        matches!(*self.tree.list(values), [value] if matches!(self.tree.expr(value),
            Expr::Function(function) if self.tree.functions[function.index()].body.is_empty()))
    }

    /// A function, a table of many entries or with such inside, or a call that
    /// is passed one.
    fn takes_lines(&self, id: Id) -> bool {
        const MANY: u32 = 5;
        match self.tree.expr(id) {
            Expr::Function(function) => !self.tree.functions[function.index()].body.is_empty(),
            Expr::Class(_) => true,
            Expr::Table { items } => {
                items.len >= MANY
                    || self.tree.items[items.range()].iter().any(|item| match self.tree.expr(item.value) {
                        Expr::Table { items } => !items.is_empty(),
                        Expr::Function(_) => self.takes_lines(item.value),
                        _ => false,
                    })
            }
            Expr::One(value) => self.takes_lines(value),
            Expr::Call { args, count, .. } | Expr::Method { args, count, .. } => {
                let args = List { start: args, len: u32::from(count) };
                self.tree.list(args).iter().any(|&arg| {
                    matches!(self.tree.expr(arg), Expr::Function(_) | Expr::Table { .. }) && self.takes_lines(arg)
                })
            }
            _ => false,
        }
    }

    /// Whether a statement only prepares the one below it, which starts with
    /// what it stores or, being a loop, fills it.
    fn leads(&self, at: usize, below: usize) -> bool {
        let tree = self.tree;
        let stored = match tree.stmts[at] {
            Stmt::Declare { names, .. } => &tree.bindings[names.range()],
            Stmt::Assign { targets, .. } => match *tree.list(targets) {
                [target] if let Expr::Local(local) = tree.expr(target) => &[local],
                _ => return false,
            },
            Stmt::Compound { target, .. } if let Expr::Local(local) = tree.expr(target) => &[local],
            _ => return false,
        };
        let mut open = Vec::new();
        match tree.stmts[below] {
            Stmt::If { arms, .. } => open.push(tree.arms[arms.start as usize].test),
            Stmt::While { test, .. } => open.push(test),
            Stmt::Count { from, to, .. } => open.extend([from, to]),
            Stmt::Each { values, .. } => open.extend(tree.list(values)),
            Stmt::Assign { values, .. } | Stmt::Declare { values, .. }
                if tree.list(values).iter().any(|&value| matches!(tree.expr(value), Expr::Function(_))) => {}
            Stmt::Assign { targets, values } => {
                open.extend(tree.list(targets));
                open.extend(tree.list(values));
            }
            Stmt::Declare { values, .. } => open.extend(tree.list(values)),
            Stmt::Call(call) => open.push(call),
            _ => {}
        }
        // `local list = {}`, `local count = 0`.
        let starts = match tree.stmts[at] {
            Stmt::Declare { values, .. } => tree.list(values).iter().all(|&value| match tree.expr(tree.bare(value)) {
                Expr::Table { items } => items.is_empty(),
                _ => tree.is_literal(value),
            }),
            _ => false,
        };
        if starts && matches!(tree.stmts[below], Stmt::While { .. } | Stmt::Repeat { .. } | Stmt::Count { .. } | Stmt::Each { .. }) {
            return true;
        }
        while let Some(id) = open.pop() {
            match tree.expr(id) {
                Expr::Local(local) if stored.contains(&local) => return true,
                Expr::Function(function) => {
                    let captures = tree.functions[function.index()].captures;
                    if tree.bindings[captures.range()].iter().any(|capture| stored.contains(capture)) {
                        return true;
                    }
                }
                _ => tree.operands(id, &mut |operand| open.push(operand)),
            }
        }
        false
    }

    /// Whether what a script imports ends between two statements, or a row of
    /// services or of modules in it.
    fn ends_imports(&self, at: usize, below: usize) -> bool {
        let first = self.tree.functions[0].body.start as usize;
        self.at.level == 0
            && self.imports(at).is_some_and(|kind| match self.imports(below) {
                None => true,
                Some(other) => other != kind && (at == first || self.imports(at - 1) == Some(kind)),
            })
    }

    /// `local x = game:GetService(...)`, or `require(...)`.
    fn imports(&self, at: usize) -> Option<bool> {
        let Stmt::Declare { values, .. } = self.tree.stmts[at] else { return None };
        let &[value] = self.tree.list(values) else { return None };
        match self.tree.expr(self.tree.bare(value)) {
            Expr::Method { name, .. } if self.text_of(name) == b"GetService" => Some(true),
            Expr::Call { callee, .. } if matches!(self.tree.expr(callee), Expr::Global(name) if self.text_of(name) == b"require") => {
                Some(false)
            }
            _ => None,
        }
    }

    /// The names of a declaration without a value.
    fn declared_bare(&self, at: usize) -> Option<List> {
        match self.tree.stmts[at] {
            Stmt::Declare { names, .. } if self.tree.stmt_lines[at].sort == Sort::Bare => Some(names),
            _ => None,
        }
    }

    fn join(&self, range: Range<usize>) -> Option<Join> {
        let start = range.start;
        match self.tree.stmt_lines[start].sort {
            Sort::Bare => {
                if self.is_function(start, range.end) {
                    return Some(Join::Function);
                }
                let line = self.tree.lines_at(start).first;
                let mut width = 0;
                let count = range.clone().take_while(|&at| {
                    self.tree.lines_at(at).first == line
                        && self.declared_bare(at).is_some_and(|names| {
                            width += self.tree.bindings[names.range()]
                                .iter()
                                .map(|&name| self.name(name).len() + 2)
                                .sum::<usize>();
                            names.len == 1 && width <= SHORT_NAMES
                        })
                });
                let count = count.count();
                // The last of them may belong to the function after it.
                let count = count - usize::from(count > 1 && self.is_function(start + count - 1, range.end));
                (count > 1).then_some(Join::Names(count))
            }
            Sort::Copy => self.shift(range).map(Join::Shift),
            _ => None,
        }
    }

    /// `local f` and `f = function() ... end`: the function can call itself.
    fn is_function(&self, at: usize, end: usize) -> bool {
        if at + 1 >= end {
            return false;
        }
        let (Some(names), Stmt::Assign { targets, values }) = (self.declared_bare(at), self.tree.stmts[at + 1]) else {
            return false;
        };
        match (&self.tree.bindings[names.range()], self.tree.list(targets), self.tree.list(values)) {
            (&[name], &[target], &[value]) => {
                self.tree.expr(target) == Expr::Local(name) && self.names_its_function(value)
            }
            _ => false,
        }
    }

    pub(super) fn name(&self, local: Local) -> &[u8] {
        self.text_of(self.names.of[local.index()])
    }

    /// How many copies `a = b`, `b = c` in a row read as `a, b = b, c`: every
    /// one reads what the next one writes, and no variable comes back.
    fn shift(&self, range: Range<usize>) -> Option<usize> {
        const LEAST: usize = 4;
        const MOST: usize = 6;
        let copy = |at: usize| {
            let Stmt::Assign { targets, values } = self.tree.stmts[at] else { return None };
            let (&[target], &[value]) = (self.tree.list(targets), self.tree.list(values)) else { return None };
            match (self.tree.expr(target), self.tree.expr(value)) {
                (Expr::Local(to), Expr::Local(from)) if !self.tree.lines_at(at).known() => Some((to, from)),
                _ => None,
            }
        };
        let mut chain = [copy(range.start)?.0; MOST + 1];
        let (mut count, mut width) = (0, 0);
        for at in range.take(MOST) {
            let Some((to, from)) = copy(at) else { break };
            let name = self.name(from);
            width += self.name(to).len() + name.len() + if count == 0 { 3 } else { 4 };
            if to != chain[count]
                || width > SHORT_NAMES
                || chain[..=count].iter().any(|&old| old == from || self.name(old) == name)
            {
                break;
            }
            count += 1;
            chain[count] = from;
        }
        (count >= LEAST).then_some(count)
    }

    fn joined_names(&mut self, range: Range<usize>) {
        self.put("local ");
        for at in range.clone() {
            let Stmt::Declare { names, .. } = self.tree.stmts[at] else { unreachable!("joined as names") };
            self.comma(at != range.start);
            self.declaration(self.tree.bindings[names.start as usize]);
        }
    }

    fn joined_shift(&mut self, range: Range<usize>) {
        for (role, equals) in [(Role::Target, ""), (Role::Read, " = ")] {
            self.put(equals);
            for at in range.clone() {
                let Stmt::Assign { targets, values } = self.tree.stmts[at] else { unreachable!("joined as copies") };
                let side = if role == Role::Target { targets } else { values };
                let Expr::Local(local) = self.tree.expr(self.tree.list(side)[0]) else {
                    unreachable!("joined as copies")
                };
                self.comma(at != range.start);
                self.local(local, role);
            }
        }
    }

    fn comma(&mut self, wanted: bool) {
        if wanted {
            self.put(", ");
        }
    }

    // ---- the semicolon

    /// Whether the statement ends in a name or a closing bracket, not in a
    /// keyword, a literal or `}`.
    fn may_be_called(&self, at: usize) -> bool {
        let mut id = match self.tree.stmts[at] {
            Stmt::Call(_) | Stmt::Continue => return true,
            Stmt::Repeat { until, .. } => until,
            Stmt::Declare { values, .. } | Stmt::Assign { values, .. } | Stmt::Return(values) => match values.last() {
                Some(last) => self.tree.args[last],
                None => return false,
            },
            Stmt::Compound { value, .. } => value,
            _ => return false,
        };
        let mut place = Place::Alone;
        loop {
            id = match self.tree.expr(id) {
                Expr::Number(number) => return self.spelling.of(number, place).may_be_called(number),
                Expr::Nil
                | Expr::True
                | Expr::False
                | Expr::Integer(_)
                | Expr::String(_)
                | Expr::Table { .. }
                | Expr::Function(_)
                | Expr::Class(_)
                | Expr::VarArg => return false,
                Expr::Unary { op, value } if !self.unary_groups(op, value) => {
                    place = Place::Alone;
                    value
                }
                Expr::Binary { op, left, right } if !self.groups(op, left, right).1 => {
                    place = Place::of(op);
                    right
                }
                Expr::And(list) | Expr::Or(list) => {
                    let last = self.tree.args[list.last().expect("operands")];
                    if self.strength_of(last, Place::Alone) <= self.strength_of(id, Place::Alone) {
                        return true;
                    }
                    place = Place::Alone;
                    last
                }
                _ => return true,
            };
        }
    }

    // ---- statements

    /// A statement from here on, on the line that is already begun.
    fn statement(&mut self, at: usize) -> Print {
        let sort = self.tree.stmt_lines[at].sort;
        if sort == Sort::Chosen
            && !self.trying()
            && let Some((taker, arms, other)) = self.choice(self.tree.stmts[at])
        {
            return self.chosen(taker, arms, other);
        }
        match self.tree.stmts[at] {
            Stmt::Declare { names, values } if sort == Sort::Exported => {
                let (name, value) = (self.tree.bindings[names.start as usize], self.tree.list(values)[0]);
                return self.exported(Name::Local(name), value);
            }
            Stmt::Assign { targets, values } if sort == Sort::Exported => {
                if let (&[target], &[value]) = (self.tree.list(targets), self.tree.list(values))
                    && matches!(self.tree.expr(value), Expr::Function(_))
                {
                    return self.exported(Name::Target(target), value);
                }
                self.put("export local ");
                return self.assign(targets, values);
            }
            Stmt::Declare { names, values } => return self.declare(names, values, sort == Sort::Bare),
            Stmt::Assign { targets, values } => return self.assign(targets, values),
            Stmt::Compound { op, target, value } => {
                self.target(target)?;
                return self.compound(op, value);
            }
            Stmt::Call(call) => {
                return match self.tree.expr(call) {
                    // A string is no statement.
                    Expr::Method { .. } => self.method(call, false),
                    _ => self.value(call),
                };
            }
            Stmt::If { arms, other } => return self.branch(arms, other),
            Stmt::Do(body) if self.tree.lost.contains(&at) => return self.lost(body),
            Stmt::Do(body) => {
                self.put("do");
                self.newline();
                self.nested(body)?;
                self.indent();
                self.put("end");
            }
            Stmt::While { test, body } => {
                self.condition("while ", test, " do")?;
                return self.loop_body(body);
            }
            Stmt::Repeat { body, until } => {
                self.put("repeat");
                self.newline();
                self.nested(body)?;
                self.indent();
                return self.condition("until ", until, "");
            }
            Stmt::Count { local, from, to, step, body } => {
                self.put("for ");
                self.local(local, Role::Iteration);
                self.put(" = ");
                self.value(from)?;
                self.put(", ");
                self.value(to)?;
                if step != NONE {
                    self.put(", ");
                    self.value(step)?;
                }
                self.put(" do");
                return self.loop_body(body);
            }
            Stmt::Each { names, values, body } => {
                self.put("for ");
                for (at, &name) in self.tree.bindings[names.range()].iter().enumerate() {
                    self.comma(at != 0);
                    self.local(name, Role::Iteration);
                }
                self.put(" in ");
                self.iterated(values)?;
                self.put(" do");
                return self.loop_body(body);
            }
            Stmt::Return(values) => return self.returned(values),
            Stmt::Break => self.put("break"),
            Stmt::Continue => self.put("continue"),
        }
        Ok(())
    }

    /// ` += value`, behind the target.
    fn compound(&mut self, op: Binary, value: Id) -> Print {
        self.put(Sign::of(op).text().trim_end());
        self.put("= ");
        self.hanging(value)
    }

    /// Functions no code makes, below what they are.
    fn lost(&mut self, body: List) -> Print {
        self.note("-- Functions the bytecode holds but nothing creates:");
        self.newline();
        self.indent();
        self.put("do");
        self.at.level += 1;
        for at in body.range() {
            self.newline();
            if at != body.start as usize && !matches!(self.tree.stmts[at - 1], Stmt::Declare { values, .. } if values.is_empty()) {
                self.newline();
            }
            self.indent();
            self.statement(at)?;
            self.end_site();
            if self.declared_bare(at).is_some() {
                self.byte(b' ');
                self.note("-- captured from code that is gone");
            }
        }
        self.at.level -= 1;
        self.newline();
        self.indent();
        self.put("end");
        Ok(())
    }

    // ---- chosen values

    /// A statement that is all about one `if` expression and could be an `if`
    /// itself.
    fn choice(&self, stmt: Stmt) -> Option<(Taker, List, Id)> {
        if self.spelling.compact {
            return None;
        }
        let tree = self.tree;
        let (taker, values) = match stmt {
            Stmt::Declare { names, values } if names.len == 1 => (Taker::Declared(tree.bindings[names.start as usize]), values),
            Stmt::Assign { targets, values } if targets.len == 1 => {
                let target = tree.list(targets)[0];
                // Nothing of the target is evaluated before the value.
                let simple = |id| matches!(tree.expr(id), Expr::Local(_));
                match tree.expr(target) {
                    Expr::Local(_) => {}
                    Expr::Field { base, .. } if simple(base) => {}
                    _ => return None,
                }
                (Taker::Stored(target), values)
            }
            Stmt::Return(values) => (Taker::Returned, values),
            _ => return None,
        };
        let &[value] = tree.list(values) else { return None };
        let Expr::Select { arms, other } = tree.expr(value) else { return None };
        if let Taker::Declared(local) = taker {
            // Luau may use a closure again that holds what is stored once.
            let Variable { captured, assigned, .. } = tree.locals[local.index()];
            if captured && !assigned || self.names_itself(local, value) {
                return None;
            }
        }
        Some((taker, arms, other))
    }

    /// Whether the name of a variable means another one in its own value.
    fn names_itself(&self, local: Local, value: Id) -> bool {
        let name = self.name(local);
        let mut open = vec![value];
        while let Some(id) = open.pop() {
            match self.tree.expr(id) {
                Expr::Local(other) if self.name(other) == name => return true,
                Expr::Global(other) if self.text_of(other) == name => return true,
                Expr::Function(_) => return true,
                _ => self.tree.operands(id, &mut |operand| open.push(operand)),
            }
        }
        false
    }

    /// On one line if that reads well, else as an `if`.
    fn chosen(&mut self, taker: Taker, arms: List, other: Id) -> Print {
        let values = self.tree.list(arms).iter().skip(1).step_by(2);
        let simple = |id: Id| match self.tree.expr(id) {
            Expr::Binary { left, right, .. } => self.tree.is_leaf(left) && self.tree.is_leaf(right),
            _ => self.tree.is_leaf(id),
        };
        let mut lines = self.source.of(other);
        self.tree.list(arms).iter().for_each(|&part| lines.include(self.source.of(part)));
        let room = match taker {
            // One of two values is read at a glance.
            Taker::Stored(_) if arms.len > 2 && (!lines.known() || lines.first != lines.last) => {
                if values.chain([&other]).all(|&value| simple(value)) { STORE } else { 0 }
            }
            // The source has it so, and two tests are still read at once.
            _ if arms.len <= 4 && lines.known() && lines.first == lines.last => WIDTH,
            _ => ONE_LINE,
        };
        let on_line = |p: &mut Self| {
            match taker {
                Taker::Declared(local) => {
                    p.put("local ");
                    p.declaration(local);
                    p.put(" = ");
                }
                Taker::Stored(target) => {
                    p.target(target)?;
                    p.put(" = ");
                }
                Taker::Returned => p.put("return "),
            }
            p.select(arms, other, false)
        };
        if self.fits(Mode::Strict, self.room(room), 0, on_line)? {
            return Ok(());
        }
        let outer = std::mem::take(&mut self.at.next);
        if let Taker::Declared(local) = taker {
            self.put("local ");
            self.declaration(local);
            self.newline();
            self.indent();
        }
        for (at, arm) in self.tree.list(arms).chunks(2).enumerate() {
            if at != 0 {
                self.indent();
                self.put("else");
            }
            self.condition("if ", arm[0], " then")?;
            self.header_ends();
            self.at.level += 1;
            self.gives(taker, arm[1])?;
            self.at.level -= 1;
        }
        self.indent();
        if let Taker::Returned = taker {
            self.put("end");
            self.newline();
            self.gives(taker, other)?;
        } else if match taker {
            Taker::Declared(_) => self.tree.expr(other) == Expr::Nil,
            // It keeps what it has.
            Taker::Stored(target) => {
                matches!(self.tree.expr(target), Expr::Local(_)) && self.tree.expr(other) == self.tree.expr(target)
            }
            Taker::Returned => false,
        } {
            self.put("end");
            self.newline();
        } else {
            self.put("else");
            self.newline();
            self.at.level += 1;
            self.gives(taker, other)?;
            self.at.level -= 1;
            self.indent();
            self.put("end");
            self.newline();
        }
        // The caller ends the line.
        self.out.pop();
        self.at.next = outer;
        Ok(())
    }

    /// A line that stores one of the values or returns it.
    fn gives(&mut self, taker: Taker, value: Id) -> Print {
        let site = std::mem::take(&mut self.at.site);
        self.indent();
        match taker {
            Taker::Declared(local) => {
                self.local(local, Role::Target);
                self.put(" = ");
                self.hanging(value)?;
            }
            Taker::Stored(target) => {
                self.target(target)?;
                match (self.tree.expr(target), self.tree.expr(value)) {
                    (Expr::Local(local), Expr::Binary { op, left, right })
                        if op >= Binary::Concat && self.tree.expr(left) == Expr::Local(local) =>
                    {
                        self.compound(op, right)?;
                    }
                    _ => {
                        self.put(" = ");
                        self.hanging(value)?;
                    }
                }
            }
            Taker::Returned => {
                self.put("return ");
                // One result, as the whole gives.
                let single = matches!(self.tree.expr(value), Expr::Call { marks, .. } if marks.single);
                if !single && self.gives_many(value) { self.grouped(true, value)? } else { self.hanging(value)? }
            }
        }
        self.end_site();
        self.at.site = site;
        self.newline();
        Ok(())
    }

    /// Ends the header of a block.
    fn header_ends(&mut self) {
        self.end_site();
        self.at.site = Site::default();
        self.newline();
    }

    fn loop_body(&mut self, body: List) -> Print {
        self.header_ends();
        self.nested(body)?;
        self.indent();
        self.put("end");
        Ok(())
    }

    fn branch(&mut self, arms: List, other: List) -> Print {
        let arms = &self.tree.arms[arms.range()];
        if let [arm] = arms
            && other.is_empty()
            && self.source.branch_on_line(arm)
        {
            let on_line = |p: &mut Self| {
                let restored = p.restored;
                p.put("if ");
                p.value(arm.test)?;
                p.put(" then ");
                p.statement(arm.body.start as usize)?;
                p.put(" end");
                // A comment would not say which part it is about.
                if p.restored == restored { Ok(()) } else { Err(Stop::Over) }
            };
            if self.fits(Mode::Strict, self.room(ONE_LINE), 0, on_line)? {
                return Ok(());
            }
        }
        let outer = self.at.next;
        for (at, arm) in arms.iter().enumerate() {
            if at != 0 {
                self.indent();
                self.put("else");
            }
            self.condition("if ", arm.test, " then")?;
            self.header_ends();
            // The other arm follows. An `elseif` has no line above its test.
            self.at.next = match arms.get(at + 1).map(|next| self.source.arm(next)) {
                Some(0) => Next::default(),
                Some(line) => Next::told(line + 1),
                None if other.is_empty() => outer,
                None => Next::told(self.source.first(other.start as usize)),
            };
            self.nested(arm.body)?;
            self.at.next = outer;
        }
        if !other.is_empty() {
            self.indent();
            self.put("else");
            self.newline();
            self.nested(other)?;
        }
        self.indent();
        self.put("end");
        Ok(())
    }

    /// The values a `for` runs over. The VM fills up with nil what is missing. A
    /// call before the nils gives one value, and a nil that has to be said is one.
    fn iterated(&mut self, values: List) -> Print {
        let all = self.tree.list(values);
        let shown =
            all.iter().rposition(|&value| self.tree.expr(value) != Expr::Nil).map_or(1, |last| last + 1).min(all.len());
        for (at, &value) in all[..shown].iter().enumerate() {
            self.comma(at != 0);
            let last = at + 1 == shown;
            if self.tree.expr(self.tree.bare(value)) == Expr::Nil {
                self.put("nil");
            } else if last && shown == all.len() {
                self.last_value(value)?;
            } else {
                let many = matches!(
                    self.tree.expr(self.tree.bare(value)),
                    Expr::Call { .. } | Expr::Method { .. } | Expr::VarArg
                );
                self.grouped(last && many && !self.gives_one_list(value), value)?;
            }
        }
        Ok(())
    }

    /// Roblox's methods that list things give one table, however they are
    /// called.
    fn gives_one_list(&self, id: Id) -> bool {
        matches!(self.tree.expr(self.tree.bare(id)), Expr::Method { name, .. } if matches!(
            self.text_of(name),
            b"GetChildren" | b"GetDescendants" | b"GetPlayers" | b"GetTagged" | b"QueryDescendants"
        ))
    }

    fn returned(&mut self, values: List) -> Print {
        let values = self.tree.list(values);
        self.put("return");
        if let &[value] = values {
            self.byte(b' ');
            return match self.tree.expr(value) {
                Expr::Method { .. } | Expr::One(_) => self.last_value(value),
                _ => self.hanging(value),
            };
        }
        let on_line = |p: &mut Self| {
            for (at, &value) in values.iter().enumerate() {
                p.put(if at == 0 { " " } else { ", " });
                if at + 1 == values.len() { p.last_value(value)? } else { p.value(value)? }
            }
            Ok(())
        };
        // What stands on the line already is measured as well.
        if values.is_empty() || self.trying() {
            return on_line(self);
        }
        if self.fits(Mode::Loose, self.room(WIDTH), 0, on_line)? {
            return Ok(());
        }
        self.at.level += 1;
        for (at, &value) in values.iter().enumerate() {
            if at != 0 {
                self.byte(b',');
            }
            self.line_break()?;
            self.indent();
            if at + 1 == values.len() { self.last_value(value)? } else { self.value(value)? }
        }
        self.at.level -= 1;
        Ok(())
    }

    // ---- assignments

    pub(super) fn target(&mut self, id: Id) -> Print {
        match self.tree.expr(id) {
            Expr::Local(local) => self.local(local, Role::Target),
            _ => return self.value(id),
        }
        Ok(())
    }

    fn declare(&mut self, names: List, values: List, bare: bool) -> Print {
        let names = &self.tree.bindings[names.range()];
        let values = self.tree.list(values);
        if let (&[name], &[value]) = (names, values)
            && let Expr::Class(class) = self.tree.expr(value)
        {
            return self.declare_class(name, class);
        }
        if let (&[name], &[value]) = (names, values)
            && self.names_its_function(value)
        {
            return self.define(Name::Local(name), value, false);
        }
        self.put("local ");
        let mut spans = Vec::new();
        for (at, &name) in names.iter().enumerate() {
            self.comma(at != 0);
            let start = self.out.len();
            self.local(name, Role::Declaration);
            if SEEN {
                spans.push(start..self.out.len());
            }
            self.annotation(self.tree.locals[name.index()].annotation);
        }
        if bare { Ok(()) } else { self.stored(names.len(), values, &spans) }
    }

    fn assign(&mut self, targets: List, values: List) -> Print {
        let targets = self.tree.list(targets);
        let values = self.tree.list(values);
        if let (&[target], &[value]) = (targets, values)
            && let Expr::Class(class) = self.tree.expr(value)
        {
            return self.store_class(target, class);
        }
        if let (&[target], &[value]) = (targets, values)
            && self.names_its_function(value)
            && self.is_name(target, value)
        {
            return self.define(Name::Target(target), value, false);
        }
        let mut spans = Vec::new();
        for (at, &target) in targets.iter().enumerate() {
            self.comma(at != 0);
            let start = self.out.len();
            self.target(target)?;
            if SEEN {
                spans.push(start..self.out.len());
            }
        }
        self.stored(targets.len(), values, &spans)
    }

    /// ` = a, b`, for that many targets, printed at `spans`.
    fn stored(&mut self, targets: usize, values: &[Id], spans: &[Range<usize>]) -> Print {
        self.put(" = ");
        for (at, &value) in values.iter().enumerate() {
            self.comma(at != 0);
            if matches!(self.tree.expr(value), Expr::Function(_)) && at < targets {
                self.function(value, Kind::Assigned, spans.get(at).cloned().unwrap_or_default())?;
            } else if at + 1 == values.len() && targets > values.len() {
                self.last_value(value)?;
            } else if targets == 1 && values.len() == 1 {
                self.hanging(value)?;
            } else {
                self.value(value)?;
            }
        }
        Ok(())
    }

    // ---- functions

    /// A function written as `function name()` gets that name, which a script
    /// that asks for names can tell.
    fn names_its_function(&self, value: Id) -> bool {
        matches!(self.tree.expr(value), Expr::Function(function) if !self.tree.functions[function.index()].unnamed)
    }

    /// Whether a function stored there reads as a definition: a path of names,
    /// or a variable whose function has a name of its own. Fields the engine
    /// calls back through are assigned.
    fn is_name(&self, target: Id, value: Id) -> bool {
        let Expr::Function(function) = self.tree.expr(value) else { return false };
        match self.tree.expr(target) {
            Expr::Local(_) => return self.tree.functions[function.index()].name != 0,
            Expr::Field { name, .. }
                if matches!(self.text_of(name), b"OnClientInvoke" | b"OnServerInvoke" | b"OnIncomingMessage") =>
            {
                return false;
            }
            _ => {}
        }
        let mut id = target;
        loop {
            id = match self.tree.expr(id) {
                Expr::Field { base, name } if self.is_legal(name) => base,
                Expr::Global(name) => return self.is_legal(name),
                Expr::Local(_) => return true,
                _ => return false,
            };
        }
    }

    /// `export function name() ... end` or `export class name ... end`.
    fn exported(&mut self, name: Name, value: Id) -> Print {
        match (self.tree.expr(value), name) {
            (Expr::Class(class), Name::Local(local)) => self.export_class(local, class),
            _ => self.define(name, value, true),
        }
    }

    /// `function name() ... end`, a whole statement.
    fn define(&mut self, name: Name, value: Id, exported: bool) -> Print {
        let Expr::Function(id) = self.tree.expr(value) else { unreachable!("a function") };
        let function = &self.tree.functions[id.index()];
        if function.native {
            self.put("@native ");
        }
        if exported {
            self.put("export ");
        } else if matches!(name, Name::Local(_)) {
            self.put("local ");
        }
        let start = self.out.len();
        self.put("function ");
        let named = self.out.len();
        let mut kind = Kind::Named;
        match name {
            Name::Local(local) => {
                kind = Kind::Local;
                self.local(local, Role::FunctionDeclaration);
            }
            Name::Target(target) => match self.tree.expr(target) {
                Expr::Field { base, name } if function.method => {
                    kind = Kind::Method;
                    self.value(base)?;
                    self.byte(b':');
                    self.plain(name);
                }
                _ => self.target(target)?,
            },
        }
        let named = named..self.out.len();
        self.byte(b'(');
        self.parameters(function, usize::from(kind == Kind::Method))?;
        self.at.site.helper = function.restored;
        self.body(function)?;
        self.seen(What::Function { function: id, kind, name: named }, start);
        Ok(())
    }

    /// `function(...) ... end` in an expression.
    pub(super) fn function(&mut self, id: Id, kind: Kind, name: Range<usize>) -> Print {
        let Expr::Function(function_id) = self.tree.expr(id) else { unreachable!("a function") };
        let function = &self.tree.functions[function_id.index()];
        let start = self.out.len();
        if function.native {
            self.put("@native ");
        }
        self.put("function(");
        self.parameters(function, 0)?;
        self.at.site.helper = function.restored;
        let on_line = function.restored == 0 && function.left_out == 0 && self.source.function_on_line(id, function);
        if !(on_line && self.body_on_line(function)?) {
            self.body(function)?;
        }
        self.seen(What::Function { function: function_id, kind, name }, start);
        Ok(())
    }

    /// ` statement end`, if it fits there. A try takes it to.
    fn body_on_line(&mut self, function: &Function) -> Result<bool, Stop> {
        let restored = self.restored;
        let on_line = |p: &mut Self| {
            p.byte(b' ');
            p.statement(function.body.start as usize)?;
            p.byte(b' ');
            Ok(())
        };
        if self.trying() {
            let mode = std::mem::replace(&mut self.mode, Mode::Strict);
            on_line(self)?;
            self.mode = mode;
            self.steady &= self.column() <= ONE_LINE && self.restored == restored;
        } else {
            // A comment would not say which part it is about.
            let plain = |p: &mut Self| {
                on_line(p)?;
                if p.restored == restored { Ok(()) } else { Err(Stop::Over) }
            };
            if !self.fits(Mode::Strict, self.room(ONE_LINE), 0, plain)? {
                return Ok(false);
            }
        }
        self.put("end");
        Ok(true)
    }

    /// The body on lines of its own, from behind the `)` to the `end`.
    pub(super) fn body(&mut self, function: &Function) -> Print {
        if function.body.is_empty() && function.left_out == 0 {
            self.put(" end");
            return Ok(());
        }
        self.line_break()?;
        let (next, on_line) = (std::mem::take(&mut self.at.next), std::mem::take(&mut self.at.on_line));
        self.at.level += 1;
        self.left_out(function)?;
        self.block(function.body)?;
        self.at.level -= 1;
        self.at.next = next;
        self.at.on_line = on_line;
        self.line_break()?;
        self.indent();
        self.put("end");
        Ok(())
    }

    /// What was taken out of a function because it never runs.
    #[inline]
    pub(super) fn left_out(&mut self, function: &Function) -> Print {
        if function.left_out != 0 {
            let tree = self.tree;
            let text = String::from_utf8_lossy(tree.text(self.strings, Text(function.left_out - 1)));
            self.indent();
            self.note(&format!("-- never runs, left out: {text}"));
            if !function.body.is_empty() {
                self.line_break()?;
            }
        }
        Ok(())
    }

    /// The parameters without the first `skip`, the `)` and the type of the
    /// result.
    pub(super) fn parameters(&mut self, function: &Function, skip: usize) -> Print {
        let parameters = &self.tree.bindings[function.parameters.range()][skip..];
        let on_line = |p: &mut Self| {
            for (at, &parameter) in parameters.iter().enumerate() {
                p.comma(at != 0);
                p.parameter(parameter);
            }
            if function.vararg {
                p.comma(!parameters.is_empty());
                p.put("...");
            }
            p.parameters_end(function);
            Ok(())
        };
        if self.trying() || parameters.len() + usize::from(function.vararg) < 2 {
            return on_line(self);
        }
        if self.fits(Mode::Strict, self.room(WIDTH), 0, on_line)? {
            return Ok(());
        }
        self.at.level += 1;
        for (at, &parameter) in parameters.iter().enumerate() {
            if at != 0 {
                self.byte(b',');
            }
            self.line_break()?;
            self.indent();
            self.parameter(parameter);
        }
        if function.vararg {
            self.byte(b',');
            self.line_break()?;
            self.indent();
            self.put("...");
        }
        self.at.level -= 1;
        self.line_break()?;
        self.indent();
        self.parameters_end(function);
        Ok(())
    }

    fn declaration(&mut self, local: Local) {
        self.local(local, Role::Declaration);
        self.annotation(self.tree.locals[local.index()].annotation);
    }

    fn parameter(&mut self, local: Local) {
        self.local(local, Role::Parameter);
        self.annotation(self.tree.locals[local.index()].annotation);
    }

    fn parameters_end(&mut self, function: &Function) {
        self.byte(b')');
        self.annotation(function.returns);
    }

    /// A type, one above the text's index.
    fn annotation(&mut self, text: u32) {
        if text != 0 {
            self.put(": ");
            self.plain(Text(text - 1));
        }
    }
}
