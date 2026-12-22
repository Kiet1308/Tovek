//! Table constructors: `{ a, b }`, or a line for each entry or row of them.

use super::*;

/// This many entries of single words may share a line without the source
/// saying so: list items, or fields.
const SHORT_LIST: usize = 8;
const SHORT_FIELDS: usize = 4;
/// So many list items may, whatever they are.
const FEW: usize = 3;
/// A table on one line holds no call longer than this.
const SHORT_CALL: usize = 30;
/// More entries than this in one row do not read well.
const LONG_ROW: usize = 40;
/// A list of so many plain numbers is data, and goes in even rows.
const DATA: usize = 32;

impl<const SEEN: bool> Printer<'_, SEEN> {
    pub(super) fn table(&mut self, id: Id, items: List) -> Print {
        if items.is_empty() {
            self.put("{}");
            return Ok(());
        }
        let source = self.rows.len();
        let spread = match self.source.rows(id, items, self.told(), &mut self.rows) {
            Some(true) => return self.open(items, Some(source)),
            None => self.source.spreads(id, items, self.at.next.line),
            on_line => on_line,
        };
        if spread == Some(true) {
            return self.open(items, None);
        }
        let on_line = (spread == Some(false) || self.at.on_line) && !self.opens;
        let outer = std::mem::replace(&mut self.at.on_line, on_line);
        let done = self.laid_out(items, on_line);
        self.at.on_line = outer;
        done
    }

    /// `on_line`: as the source has it.
    fn laid_out(&mut self, items: List, on_line: bool) -> Print {
        let entries = &self.tree.items[items.range()];
        let list = entries.iter().all(|item| item.key == Key::Next);
        let short = entries.len() <= if list { SHORT_LIST } else { SHORT_FIELDS }
            && entries.iter().all(|item| {
                (match item.key {
                    Key::Next => list,
                    Key::Name(_) => true,
                    Key::Value(key) => self.is_atomic(key),
                }) && self.is_atomic(item.value)
            });
        let few = list
            && entries.len() <= FEW
            && !entries.iter().any(|item| matches!(self.tree.expr(item.value), Expr::Table { .. }));
        // One item always keeps its brackets: `{ f({`.
        let hugs = few && entries.len() == 1;
        if self.trying() {
            if self.opens || !(on_line || short || few) {
                return self.open(items, None);
            }
            let mode = self.mode;
            if !hugs {
                self.mode = Mode::Strict;
            }
            let start = self.out.len();
            let short_calls = match self.flat(items) {
                // Too long for the line it had in the source: it opens here.
                Err(Stop::Over) if on_line && mode == Mode::Loose && start < self.limit => return Err(Stop::Break),
                done => done?,
            };
            if self.trying() {
                self.mode = mode;
                let column = self.column();
                self.steady &=
                    column <= WIDTH - 3 && (hugs || on_line || few || short && short_calls && column <= ONE_LINE);
            }
            return Ok(());
        }
        let flat = |p: &mut Self| p.flat(items).map(drop);
        let flat_calls = |p: &mut Self| if p.flat(items)? { Ok(()) } else { Err(Stop::Over) };
        if on_line && self.fits(Mode::Strict, self.room(WIDTH), 0, flat)?
            || short && self.fits(Mode::Strict, self.room(ONE_LINE), 0, flat_calls)?
        {
            return Ok(());
        }
        if hugs {
            return flat(self);
        }
        if few && self.fits(Mode::Strict, self.room(WIDTH), 0, flat)? {
            return Ok(());
        }
        self.open(items, None)
    }

    /// The table that ends a call and opens although the call does not.
    pub(super) fn open_table(&mut self, id: Id, items: List) -> Print {
        let source = self.rows.len();
        let rows = self.source.rows(id, items, self.told(), &mut self.rows);
        self.open(items, (rows == Some(true)).then_some(source))
    }

    /// The line of what follows, or zero.
    fn told(&self) -> u32 {
        if self.at.next.told { self.at.next.line } else { 0 }
    }

    /// A single word, or a call, index or field of such.
    fn is_atomic(&self, mut id: Id) -> bool {
        loop {
            id = match self.tree.expr(id) {
                Expr::Nil
                | Expr::True
                | Expr::False
                | Expr::Integer(_)
                | Expr::String(_)
                | Expr::Vector(_)
                | Expr::Local(_)
                | Expr::Global(_) => return true,
                Expr::Number(number) => return self.spelling.of(number, Place::Alone).is_atomic(number),
                Expr::Field { base, .. } => base,
                Expr::Index { base, key } if self.is_atomic(key) => base,
                Expr::Unary { op: Unary::Minus, value } => {
                    return matches!(self.tree.expr(value), Expr::Number(_) | Expr::Integer(_));
                }
                Expr::Table { items } => return items.is_empty(),
                Expr::One(value) if !matches!(self.tree.expr(value), Expr::VarArg) => value,
                Expr::Call { callee: first, args, count, .. } | Expr::Method { object: first, args, count, .. } => {
                    let args = List { start: args, len: u32::from(count) };
                    if !self.tree.list(args).iter().all(|&arg| self.is_atomic(arg)) {
                        return false;
                    }
                    first
                }
                _ => return false,
            }
        }
    }

    /// `{ a, b }`. Whether every call in it is short.
    fn flat(&mut self, items: List) -> Result<bool, Stop> {
        let outer = self.at.next;
        let mut short = true;
        self.put("{ ");
        self.at.level += 1;
        let items = &self.tree.items[items.range()];
        for (at, item) in items.iter().enumerate() {
            let last = at + 1 == items.len();
            self.at.next = if last { outer } else { Next::default() };
            self.key(item)?;
            let start = self.column();
            self.entry(item, last)?;
            let call = matches!(
                self.tree.expr(item.value),
                Expr::Call { .. } | Expr::Method { .. } | Expr::One(_) | Expr::Vector(_)
            );
            short &= !call || self.column() - start <= SHORT_CALL;
            self.put(if last { " }" } else { ", " });
        }
        self.at.next = outer;
        self.at.level -= 1;
        Ok(short)
    }

    /// An entry or a row of them to a line. `rows`: where [`Self::rows`] tells
    /// what the source did.
    fn open(&mut self, items: List, rows: Option<usize>) -> Print {
        let base = rows.unwrap_or(self.rows.len());
        let items = &self.tree.items[items.range()];
        let mut rows = rows;
        // Whether the lines of the entries tell where the next one stands.
        let mut told = rows.is_some();
        let readable = |rows: &[Start]| rows.split(|start| *start != Start::SameLine).all(|row| row.len() < LONG_ROW);
        if items.len() >= DATA && !(told && readable(&self.rows[base..])) {
            let even = self.rows.len();
            if self.even_rows(items) {
                (rows, told) = (Some(even), false);
            }
        }
        let (outer, on_line) = (self.at.next, std::mem::take(&mut self.at.on_line));
        self.byte(b'{');
        self.line_break()?;
        self.at.level += 1;
        self.indent();
        for (at, item) in items.iter().enumerate() {
            let last = at + 1 == items.len();
            let line = self.at.line;
            self.at.next = if last {
                outer.inside(1)
            } else if told {
                Next::told(items[at + 1].line)
            } else {
                Next::default()
            };
            self.key(item)?;
            // On a line of its own, a chain too long for it hangs.
            match self.tree.expr(item.value) {
                Expr::Binary { .. } | Expr::And(_) | Expr::Or(_) | Expr::Select { .. }
                    if !last || item.key != Key::Next =>
                {
                    self.hanging(item.value)?;
                }
                _ => self.entry(item, last)?,
            }
            self.byte(b',');
            if last {
                break;
            }
            // Nobody looks for an entry behind the `end` of the one before.
            let ended = self.at.line != line && !matches!(self.tree.expr(item.value), Expr::Table { .. });
            match rows.map_or(Start::Line, |rows| self.rows[rows + at + 1]) {
                Start::SameLine if ended => self.line_break()?,
                // Rows may be longer in the source than reads well. Nobody
                // writes a name behind the bracket of the entry before it.
                Start::SameLine
                    if self.column() <= WIDTH + 20
                        && (items[at + 1].key == Key::Next || self.at.line == line && !self.is_open(&items[at + 1])) =>
                {
                    self.byte(b' ');
                    continue;
                }
                Start::AfterBlank => {
                    self.line_break()?;
                    self.newline();
                }
                _ => self.line_break()?,
            }
            self.indent();
        }
        self.at.next = outer;
        self.at.on_line = on_line;
        self.at.level -= 1;
        self.rows.truncate(base);
        self.line_break()?;
        self.indent();
        self.byte(b'}');
        Ok(())
    }

    /// Whether an entry goes over several lines in the source.
    fn is_open(&self, item: &Item) -> bool {
        let lines = self.source.of(item.value);
        lines.first != lines.last
    }

    /// `name = `, or nothing for a list item.
    fn key(&mut self, item: &Item) -> Print {
        match item.key {
            Key::Next => return Ok(()),
            Key::Name(name) if self.is_legal(name) => self.plain(name),
            Key::Name(name) => self.bracketed_name(name)?,
            Key::Value(key) => self.bracketed(key)?,
        }
        self.put(" = ");
        Ok(())
    }

    fn entry(&mut self, item: &Item, last: bool) -> Print {
        match self.tree.expr(item.value) {
            _ if last && item.key == Key::Next => self.last_value(item.value),
            // Luau names the function of a field after it.
            Expr::Function(function) if item.key != Key::Next => {
                self.grouped(self.tree.functions[function.index()].unnamed, item.value)
            }
            _ => self.value(item.value),
        }
    }

    /// The most columns every row of a list of plain numbers fits in.
    fn even_rows(&mut self, items: &[Item]) -> bool {
        if !items.iter().all(|item| {
            item.key == Key::Next && matches!(self.tree.expr(item.value), Expr::Number(_) | Expr::Integer(_))
        }) {
            return false;
        }
        let mut widths = Vec::with_capacity(items.len());
        let start = self.out.len();
        for item in items {
            match self.tree.expr(item.value) {
                Expr::Number(number) => self.number(number, Place::Alone),
                Expr::Integer(number) => self.integer(number),
                _ => unreachable!("a list of numbers"),
            }
            widths.push(self.out.len() - start + ", ".len());
            self.out.truncate(start);
        }
        let room = (WIDTH + 1).saturating_sub(4 * (self.at.level + 1));
        let columns = [16, 12, 8, 6, 4, 3, 2]
            .into_iter()
            .find(|&columns| widths.chunks(columns).all(|row| row.iter().sum::<usize>() <= room));
        let Some(columns) = columns else { return false };
        self.rows.extend((0..items.len()).map(|at| if at % columns == 0 { Start::Line } else { Start::SameLine }));
        true
    }
}
