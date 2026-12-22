//! Where the source had its line breaks, as far as the lines tell that the
//! compiler left on the instructions. No instruction carries an `end` or a
//! closing bracket: they are taken to stand on a line of their own, below what
//! they close. All lines count from one; zero says that nothing is known.

use crate::engine::tree::*;
use std::cell::Cell;

/// How an entry of a table starts in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Start {
    SameLine,
    Line,
    AfterBlank,
}

pub(super) struct Source<'a> {
    tree: &'a Tree,
    /// Beside the expressions: the lines of each and of all below it. Of a
    /// function only those of its own code. Empty if no line is known.
    spans: Vec<Lines>,
    /// Beside them: where each ends, as told by [`PLAIN`], [`ASK`], or the
    /// line and two for a table whose entries tell it.
    ends: Vec<Cell<u32>>,
}

/// Ends on the last line of [`Source::spans`].
const PLAIN: u32 = 0;
/// Has brackets or a body that may close further below.
const ASK: u32 = 1;

impl<'a> Source<'a> {
    pub fn new(tree: &'a Tree) -> Self {
        let count = tree.expr_lines.len();
        let mut source = Self { tree, spans: Vec::with_capacity(count), ends: Vec::with_capacity(count) };
        if count == 0 {
            return source;
        }
        let mut parts = tree.parts.iter().peekable();
        for (at, expr) in tree.exprs.iter().enumerate() {
            let mut lines = tree.expr_lines[at];
            let mut end = PLAIN;
            match *expr {
                Expr::Nil
                | Expr::True
                | Expr::False
                | Expr::VarArg
                | Expr::Number(_)
                | Expr::Integer(_)
                | Expr::String(_)
                | Expr::Vector(_)
                | Expr::Local(_)
                | Expr::Global(_) => {}
                Expr::Function(function) => {
                    lines.include(from(tree.functions[function.index()].lines, lines.first));
                    end = ASK;
                }
                Expr::Table { items } => {
                    if !items.is_empty() {
                        end = ASK;
                    }
                    for item in &tree.items[items.range()] {
                        if let Key::Value(key) = item.key {
                            lines.include(source.spans[key.index()]);
                        }
                        lines.include(source.spans[item.value.index()]);
                        lines.include(Lines::at(item.line));
                    }
                }
                _ => {
                    tree.operands(Id(at as u32), &mut |operand| {
                        lines.include(source.spans[operand.index()]);
                        end |= source.ends[operand.index()].get().min(ASK);
                    });
                    while let Some(&(_, _, line)) = parts.next_if(|part| part.0.index() == at) {
                        lines.include(Lines::at(line));
                        end = ASK;
                    }
                }
            }
            source.spans.push(lines);
            source.ends.push(Cell::new(end));
        }
        source
    }

    pub fn known(&self) -> bool {
        !self.spans.is_empty()
    }

    /// The lines of a value and all it holds.
    pub fn of(&self, id: Id) -> Lines {
        self.spans.get(id.index()).copied().unwrap_or_default()
    }

    fn of_all(&self, ids: &[Id]) -> Lines {
        let mut lines = Lines::default();
        ids.iter().for_each(|&id| lines.include(self.of(id)));
        lines
    }

    // ---- statements

    /// The line the test of an arm starts on.
    pub fn arm(&self, arm: &Arm) -> u32 {
        let mut lines = self.of(arm.test);
        lines.include(Lines::at(arm.line));
        lines.first
    }

    /// The line a statement starts on. A header without a line stands above
    /// its body.
    pub fn first(&self, statement: usize) -> u32 {
        if !self.known() {
            return 0;
        }
        let tree = self.tree;
        let above = |header: Lines, body: List| match header.first {
            0 if !body.is_empty() => self.first(body.start as usize).saturating_sub(1),
            line => line,
        };
        match tree.stmts[statement] {
            Stmt::If { arms, .. } => {
                let arm = &tree.arms[arms.start as usize];
                above(Lines::at(self.arm(arm)), arm.body)
            }
            Stmt::Do(body) => above(tree.lines_at(statement), body),
            Stmt::While { test, body } => above(self.of(test), body),
            Stmt::Repeat { body, .. } => above(Lines::default(), body),
            Stmt::Count { from, to, step, body, .. } => {
                let mut lines = self.of_all(&[from, to]);
                lines.include(self.of(step));
                above(lines, body)
            }
            Stmt::Each { values, body, .. } => above(self.of_all(tree.list(values)), body),
            _ => self.simple(statement).first,
        }
    }

    /// The lines of a statement without a body.
    fn simple(&self, statement: usize) -> Lines {
        let mut lines = self.tree.lines_at(statement);
        match self.tree.stmts[statement] {
            Stmt::Declare { values, .. } | Stmt::Return(values) => lines.include(self.of_all(self.tree.list(values))),
            Stmt::Assign { targets, values } => {
                lines.include(self.of_all(self.tree.list(targets)));
                lines.include(self.of_all(self.tree.list(values)));
            }
            Stmt::Compound { target, value, .. } => lines.include(self.of_all(&[target, value])),
            Stmt::Call(call) => lines.include(self.of(call)),
            _ => {}
        }
        lines
    }

    /// The line a statement ends on, given the line `next` a later one starts on.
    fn last(&self, statement: usize, next: u32) -> u32 {
        let tree = self.tree;
        let end_of_all = |values: List, start: u32| {
            tree.list(values).iter().fold(start, |end, &value| end.max(self.end(value, start, next)))
        };
        match tree.stmts[statement] {
            Stmt::If { arms, other } => {
                let arm = &tree.arms[arms.last().expect("an if has an arm")];
                let header = match self.arm(arm) {
                    0 if arm.body.is_empty() => 0,
                    0 => self.first(arm.body.start as usize).saturating_sub(1),
                    line => line,
                };
                let end = self.closed(if other.is_empty() { arm.body } else { other }, header, next);
                // So far below its test a statement stood behind a guard, whose
                // `end` is above it.
                let test = self.of(arm.test).last.max(arm.line);
                let guarded = other.is_empty() && arms.len == 1 && arm.body.len == 1 && test != 0 && {
                    self.first(arm.body.start as usize) > test + 2
                };
                end - u32::from(guarded && end > header)
            }
            Stmt::Do(body) | Stmt::While { body, .. } | Stmt::Count { body, .. } | Stmt::Each { body, .. } => {
                self.closed(body, self.first(statement), next)
            }
            Stmt::Repeat { body, until } => match self.of(until).last {
                0 => self.closed(body, self.first(statement), next),
                line => line,
            },
            simple => {
                let start = self.simple(statement).first;
                // Where a call put back may stand on any of several lines, what
                // it gives belongs to the next statement.
                let own = tree.lines_at(statement).last;
                match simple {
                    _ if start == 0 => 0,
                    Stmt::Declare { .. } if own > start && next == own + 1 => own,
                    Stmt::Call(call) => start.max(self.end(call, start, next)),
                    Stmt::Declare { values, .. } | Stmt::Assign { values, .. } | Stmt::Return(values) => {
                        end_of_all(values, start)
                    }
                    Stmt::Compound { value, .. } => {
                        let start = start.max(tree.lines_at(statement).last);
                        start.max(self.end(value, start, next))
                    }
                    _ => start,
                }
            }
        }
    }

    /// The line of the `end` below a body, which is that of its header if all
    /// of it is.
    fn closed(&self, body: List, header: u32, next: u32) -> u32 {
        let Some(last) = body.last() else { return 0 };
        let below = || match last.checked_sub(1).filter(|&before| before >= body.start as usize) {
            Some(before) => match self.last(before, next) {
                0 => 0,
                line => line + 1,
            },
            None if header == 0 || next <= header + 2 => header,
            None => header + 1,
        };
        let end = match self.tree.stmts[last] {
            // No instruction carries its line.
            Stmt::Break | Stmt::Continue => below(),
            // Nor that of a constant stored where paths meet.
            Stmt::Declare { .. } | Stmt::Assign { .. } | Stmt::Compound { .. } => match self.last(last, next) {
                0 => below(),
                line => line,
            },
            _ => self.last(last, next),
        };
        if end == 0 || end == header { end } else { end + 1 }
    }

    /// Whether a blank line stands between a statement and a later one that
    /// starts on `start`, with `others` lines between them, where that tells.
    pub fn blank_between(&self, previous: usize, start: u32, others: u32) -> Option<bool> {
        let start = start.checked_sub(others).filter(|&start| start != 0)?;
        let end = self.last(previous, start);
        (end != 0 && start >= end).then(|| start > end + 1)
    }

    /// Whether a body is one simple statement on the line of its header.
    fn on_line(&self, body: List, header: u32) -> bool {
        let at = body.start as usize;
        header != 0
            && body.len == 1
            && matches!(
                self.tree.stmts[at],
                Stmt::Return(_) | Stmt::Call(_) | Stmt::Declare { .. } | Stmt::Assign { .. } | Stmt::Compound { .. }
            )
            && self.first(at) == header
            && self.last(at, 0) == header
    }

    /// Whether the source has `if ... then statement end` on one line.
    pub fn branch_on_line(&self, arm: &Arm) -> bool {
        self.known() && self.on_line(arm.body, self.arm(arm))
    }

    /// Whether the source has `function(...) statement end` on one line.
    pub fn function_on_line(&self, id: Id, function: &Function) -> bool {
        let header = self.tree.lines_of(id).first;
        header != 0 && function.lines.last == header && self.on_line(function.body, header)
    }

    // ---- values

    /// The line a value that starts on `start` ends on.
    fn end(&self, id: Id, start: u32, next: u32) -> u32 {
        let (mut id, mut start, mut end) = (id, start, 0);
        // A chain goes on in the loop, whichever side it leans to.
        loop {
            id = self.tree.bare(id);
            start = match self.tree.lines_of(id).last {
                0 => start,
                line => line,
            };
            match self.ends[id.index()].get() {
                PLAIN => return end.max(start).max(self.of(id).last),
                ASK => {}
                known => return end.max(known - 2),
            }
            match self.tree.expr(id) {
                Expr::Call { callee: first, args, count, .. } | Expr::Method { object: first, args, count, .. } => {
                    let args = List { start: args, len: u32::from(count) };
                    end = end.max(self.end_of_arguments(id, args, start, next));
                    id = first;
                }
                Expr::Table { items } => return end.max(self.end_of_table(id, items, start, next)),
                Expr::Function(function) => {
                    return end.max(self.end_of_function(&self.tree.functions[function.index()], start, next));
                }
                Expr::Field { base: value, .. } | Expr::Unary { value, .. } | Expr::One(value) => id = value,
                Expr::Binary { op: Binary::Concat, left, right } => {
                    end = end.max(self.end(left, start, next));
                    id = right;
                }
                Expr::Binary { left, right, .. } | Expr::Index { base: left, key: right } => {
                    end = end.max(self.end(right, start, next));
                    id = left;
                }
                _ => {
                    end = end.max(start);
                    self.tree.operands(id, &mut |operand| end = end.max(self.end(operand, start, next)));
                    return end;
                }
            }
        }
    }

    fn end_of_function(&self, function: &Function, start: u32, next: u32) -> u32 {
        let last = from(function.lines, start).last;
        if last == 0 {
            return start;
        }
        if function.ends {
            return last;
        }
        let body = match function.body.last().map_or(0, |statement| self.last(statement, next)) {
            0 => last,
            line => line,
        };
        if body >= last && last != start { body + 1 } else { last }
    }

    fn end_of_table(&self, id: Id, items: List, start: u32, next: u32) -> u32 {
        if let Some((end, apart)) = self.entries(id, items, next, |_| {}) {
            let end = end + u32::from(apart);
            self.ends[id.index()].set(end + 2);
            return end;
        }
        let items = &self.tree.items[items.range()];
        let end = items.iter().fold(start, |end, item| end.max(self.end(item.value, start, next)));
        // Entries that carry no line may each have one of their own.
        let count = items.len() as u32;
        let spread = start + count + 1;
        let tells = count > 1 && next > spread || next == spread + 1;
        if end == start && tells && items.iter().all(|item| self.tree.is_leaf(item.value)) { spread } else { end }
    }

    /// The line the arguments of a call are closed on.
    fn end_of_arguments(&self, call: Id, args: List, start: u32, next: u32) -> u32 {
        let parts = self.parts(call);
        let mut lines = PartLines(parts);
        let mut end = start;
        let mut first = 0;
        for (at, &value) in self.tree.list(args).iter().enumerate() {
            let line = lines.at(at);
            if at == 0 {
                first = line;
            }
            end = end.max(self.end(value, if line == 0 { start } else { line }, next));
        }
        let last = parts.iter().map(|part| part.2).max().unwrap_or(0);
        // Broken after the opening bracket, it closes on a line of its own.
        end.max(last) + u32::from(if first == 0 { last } else { first } > start)
    }

    /// The lines of the arguments of a call that start one.
    pub fn parts(&self, call: Id) -> &'a [(Id, u32, u32)] {
        let parts = &self.tree.parts;
        if parts.is_empty() || self.ends.get(call.index()).is_none_or(|end| end.get() == PLAIN) {
            return &[];
        }
        let start = parts.partition_point(|part| part.0 < call);
        let count = parts[start..].iter().take_while(|part| part.0 == call).count();
        &parts[start..start + count]
    }

    /// Whether the source starts an argument of a call below where the one
    /// before it ends.
    pub fn arguments_on_lines(&self, call: Id, args: List) -> bool {
        let parts = self.parts(call);
        let mut end = self.tree.lines_of(call).first;
        if parts.is_empty() || end == 0 {
            return false;
        }
        let mut lines = PartLines(parts);
        for (at, &value) in self.tree.list(args).iter().enumerate() {
            let line = lines.at(at);
            if line > end {
                return true;
            }
            let start = if line == 0 { end } else { line };
            end = self.end(value, start, lines.at(at + 1)).max(start);
        }
        false
    }

    /// Whether the source starts a method call of a call's result on a line
    /// below it.
    pub fn method_below(&self, call: Id, object: Id) -> bool {
        if self.parts(call).last().is_none_or(|part| part.1 != RECEIVER) {
            return false;
        }
        let object = self.tree.bare(object);
        let (Expr::Call { args, count, .. } | Expr::Method { args, count, .. }) = self.tree.expr(object) else {
            return false;
        };
        // Entries without lines hide where a constructor ends.
        let args = List { start: args, len: u32::from(count) };
        if args.last().is_some_and(|last| matches!(self.tree.expr(self.tree.args[last]), Expr::Table { .. })) {
            return false;
        }
        let (start, line) = (self.tree.lines_of(object).last, self.tree.lines_of(call).first);
        // What the object is called on ends above it.
        start != 0 && line != 0 && line > self.end_of_arguments(object, args, start, line)
    }

    // ---- tables

    /// Tells how each entry of a table starts, where the lines of their stores
    /// do. The line the last one ends on, and whether any starts a line.
    /// `below`: the line of what follows the table.
    fn entries(&self, id: Id, items: List, below: u32, mut each: impl FnMut(Start)) -> Option<(u32, bool)> {
        let items = &self.tree.items[items.range()];
        let mut end = self.tree.lines_of(id).first;
        if end == 0 || items.iter().all(|item| item.line == 0) {
            return None;
        }
        // Entries the source does not have, for the size of the table alone.
        let padding = self.padding(items);
        (0..padding).for_each(|_| each(Start::Line));
        let items = &items[padding..];
        let mut apart = false;
        // Where the entries without a line end, and whether they share one.
        let mut run = (0, false);
        for (at, item) in items.iter().enumerate() {
            let next = items.get(at + 1).map_or(below, |next| next.line);
            // An entry whose store carries no line has one of its own, where
            // the lines up to the next known one are enough for that.
            let line = match (item.line, self.of(item.value).first) {
                (0, own) if own >= end => own,
                (0, _) => {
                    if at >= run.0 {
                        run = match (at..items.len()).find(|&known| items[known].line != 0) {
                            Some(known) => (known, items[known].line <= end + (known - at) as u32),
                            // The bracket would stand below them, or they go
                            // on where all before them is.
                            None => (items.len(), below != 0 && below <= end + 1 || at > 0 && !apart),
                        };
                    }
                    if run.1 { end } else { end + 1 }
                }
                (line, _) => line,
            };
            // Below an entry that is now a local, the lines up to this one held
            // the code that computes it, moved above the constructor: no blank.
            let start = if line <= end {
                Start::SameLine
            } else if at > 0 && line > end + 1 && !matches!(self.tree.expr(items[at - 1].value), Expr::Local(_)) {
                Start::AfterBlank
            } else {
                Start::Line
            };
            each(start);
            apart |= start != Start::SameLine;
            end = self.end(item.value, line, next).max(end);
        }
        Some((end, apart))
    }

    /// How many `[key] = nil` stand before the entries of a table whose stores
    /// all have lines but theirs.
    fn padding(&self, items: &[Item]) -> usize {
        let pads = |item: &&Item| {
            matches!(item.key, Key::Value(_)) && item.line == 0 && self.tree.expr(item.value) == Expr::Nil
        };
        items.iter().take_while(pads).count()
    }

    /// Whether the source has the entries on several lines, if that is known.
    /// Then how each of them starts is added. `next`: the line of what follows.
    pub fn rows(&self, id: Id, items: List, next: u32, rows: &mut Vec<Start>) -> Option<bool> {
        if !self.known() {
            return None;
        }
        let base = rows.len();
        let apart = self.entries(id, items, next, |start| rows.push(start)).map(|(_, apart)| apart);
        if apart == Some(true) {
            // Entries on several lines stand apart from the brackets.
            rows[base + self.padding(&self.tree.items[items.range()])] = Start::Line;
        } else {
            rows.truncate(base);
        }
        apart
    }

    /// Whether a constructor without [`Self::rows`] stood on several lines in
    /// the source, given the line of what follows it.
    pub fn spreads(&self, id: Id, items: List, next: u32) -> Option<bool> {
        let start = self.tree.lines_of(id).first;
        if start == 0 {
            return None;
        }
        let items = &self.tree.items[items.range()];
        let mut constant = true;
        for item in items {
            match self.tree.expr(item.value) {
                // The store of an entry below the first line carries its own.
                Expr::Local(_) | Expr::Global(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Unary { .. } => {
                    return Some(false);
                }
                _ => constant = constant && next > start && self.tree.is_constant(item.value),
            }
        }
        if next <= start || !constant {
            return None;
        }
        // Constants are part of the constructor's template: only a blank line
        // or a comment below would tell one entry apart. A table inside may
        // take the lines as well.
        let spread = items.len() > 1 && next - start >= items.len() as u32 + 2;
        (!spread || items.iter().all(|item| self.tree.is_literal(item.value))).then_some(spread)
    }
}

/// `lines` without what stands above `start`: a copy the compiler put into a
/// function keeps the lines of the function it comes from.
fn from(lines: Lines, start: u32) -> Lines {
    if lines.known() { Lines { first: lines.first.max(start), last: lines.last.max(start) } } else { lines }
}

/// Looks up the lines of arguments, asked for in order.
pub(super) struct PartLines<'a>(pub &'a [(Id, u32, u32)]);

impl PartLines<'_> {
    pub fn at(&mut self, argument: usize) -> u32 {
        while let Some(&(_, part, line)) = self.0.first()
            && part as usize <= argument
        {
            if part as usize == argument {
                return line;
            }
            self.0 = &self.0[1..];
        }
        0
    }
}

impl Tree {
    /// A call without the parentheses that cut it to one result.
    pub(super) fn bare(&self, id: Id) -> Id {
        match self.expr(id) {
            Expr::One(value) => value,
            _ => id,
        }
    }

    /// `nil`, a boolean, number, string or vector.
    pub(super) fn is_literal(&self, id: Id) -> bool {
        matches!(
            self.expr(id),
            Expr::Nil
                | Expr::True
                | Expr::False
                | Expr::Number(_)
                | Expr::Integer(_)
                | Expr::String(_)
                | Expr::Vector(_)
        )
    }

    pub(super) fn is_leaf(&self, id: Id) -> bool {
        self.is_literal(id) || matches!(self.expr(id), Expr::Local(_) | Expr::Global(_) | Expr::VarArg)
    }

    /// A literal, or a table of them.
    fn is_constant(&self, id: Id) -> bool {
        match self.expr(id) {
            Expr::Table { items } => self.items[items.range()].iter().all(|item| self.is_constant(item.value)),
            _ => self.is_literal(id),
        }
    }
}
