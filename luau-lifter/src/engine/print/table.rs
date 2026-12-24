//! Table constructors: `{ a, b }`, or a line for each entry or row of them.

use super::*;

/// This many entries of single words may share a line without the source
/// saying so: list items, or fields.
const SHORT_LIST: usize = 8;
const SHORT_FIELDS: usize = 7;
/// So many list items may, whatever they are.
const FEW: usize = 3;
/// A table on one line holds no call longer than this.
const SHORT_CALL: usize = 30;
/// More entries than this in one row do not read well.
const LONG_ROW: usize = 40;
/// So many plain numbers may share the line, one below the other in the source
/// or not: nobody reads down a column of them.
const NUMBERS: usize = 16;
/// A string of so many bytes is a word that others may stand beside.
const WORD: usize = 16;

impl<const SEEN: bool> Printer<'_, SEEN> {
    pub(super) fn table(&mut self, id: Id, items: List) -> Print {
        if items.is_empty() {
            self.put("{}");
            return Ok(());
        }
        let source = self.rows.len();
        let numbers = self.is_numbers(items);
        // One short entry is not worth three lines, whatever the source had.
        let single = matches!(self.tree.items[items.range()], [item] if !self.opens && self.is_atomic(item.value));
        let spread = match self.source.rows(id, items, self.told(), &mut self.rows) {
            Some(true) if single => {
                self.rows.truncate(source);
                None
            }
            Some(true) if !(numbers && self.is_column(source)) => return self.open(items, Some(source)),
            Some(true) => None,
            None => self.source.spreads(id, items, self.at.next.line).filter(|&spread| !(spread && numbers)),
            on_line => on_line,
        };
        if spread == Some(true) && !single {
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
        let numbers = list && self.is_numbers(items);
        let short = numbers && entries.len() <= NUMBERS
            || entries.len() <= if list { SHORT_LIST } else { SHORT_FIELDS }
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
                // Whoever has it on the line of the source sees the end of that.
                let ends = if on_line { WIDTH } else { WIDTH - 3 };
                self.steady &= column <= ends && (hugs || on_line || few || short && short_calls && column <= ONE_LINE);
            }
            return Ok(());
        }
        let flat = |p: &mut Self| p.flat(items).map(drop);
        let flat_calls = |p: &mut Self| if p.flat(items)? { Ok(()) } else { Err(Stop::Over) };
        // What would open on a second look (a long function) opens the table.
        if on_line && self.attempt(Mode::Strict, self.room(WIDTH), 0, flat)? == Tried::Kept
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
                Expr::Unary { op: Unary::Length, value } => value,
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
        let amounts = self.amounts(items);
        let amounts = std::mem::replace(&mut self.at.amounts, amounts);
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
            // One of several lines may end left of where it begins.
            short &= !call || self.column().checked_sub(start).is_some_and(|width| width <= SHORT_CALL);
            self.put(if last { " }" } else { ", " });
        }
        (self.at.next, self.at.amounts) = (outer, amounts);
        self.at.level -= 1;
        Ok(short)
    }

    fn amounts(&self, items: List) -> Amounts {
        let number = |item: &Item| if let Expr::Number(number) = self.tree.expr(item.value) { Some(number) } else { None };
        if !self.is_numbers(items) {
            return Amounts::Each;
        }
        Amounts::of(self.tree.items[items.range()].iter().filter_map(number))
    }

    /// An entry or a row of them to a line. `rows`: where [`Self::rows`] tells
    /// what the source did.
    fn open(&mut self, items: List, rows: Option<usize>) -> Print {
        let base = rows.unwrap_or(self.rows.len());
        let amounts = self.amounts(items);
        let amounts = std::mem::replace(&mut self.at.amounts, amounts);
        let items = &self.tree.items[items.range()];
        let mut rows = rows;
        // Whether the lines of the entries tell where the next one stands.
        let mut told = rows.is_some();
        let readable = |rows: &[Start]| rows.split(|start| *start != Start::SameLine).all(|row| row.len() < LONG_ROW);
        if items.len() > FEW && !(told && readable(&self.rows[base..])) {
            let even = self.rows.len();
            let values = items.iter().map(|item| (item.key == Key::Next).then_some(item.value));
            let values = values.collect::<Option<Vec<_>>>();
            if let Some(columns) = values.and_then(|values| self.columns(&values)) {
                let start = |at| if at % columns == 0 { Start::Line } else { Start::SameLine };
                self.rows.extend((0..items.len()).map(start));
                (rows, told) = (Some(even), false);
            }
        }
        let (outer, on_line) = (self.at.next, std::mem::take(&mut self.at.on_line));
        self.byte(b'{');
        self.line_break()?;
        self.at.level += 1;
        self.indent();
        let mut in_row = false;
        for (at, item) in items.iter().enumerate() {
            let last = at + 1 == items.len();
            self.at.next = if last {
                outer.inside(1)
            } else if told {
                Next::told(items[at + 1].line)
            } else {
                Next::default()
            };
            // A table the source has on one line does not open at the end of a
            // row that is too long: the row goes on below.
            let whole = in_row && !self.is_open(item) && matches!(self.tree.expr(item.value), Expr::Table { .. });
            if in_row && !whole {
                self.byte(b' ');
            }
            let room = self.room(WIDTH).saturating_sub(1);
            let done = whole
                && self.fits(Mode::Strict, room, 0, |p| {
                    p.byte(b' ');
                    p.key(item)?;
                    p.entry(item, last)
                })?;
            if whole && !done {
                self.line_break()?;
                self.indent();
            }
            let line = self.at.line;
            if !done {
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
                    in_row = true;
                    continue;
                }
                Start::AfterBlank => {
                    self.line_break()?;
                    self.newline();
                }
                _ => self.line_break()?,
            }
            in_row = false;
            self.indent();
        }
        (self.at.next, self.at.amounts) = (outer, amounts);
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

    /// Whether a list holds plain numbers and nothing else.
    fn is_numbers(&self, items: List) -> bool {
        self.tree.items[items.range()].iter().all(|item| item.key == Key::Next && self.is_number(item.value))
    }

    pub(super) fn is_number(&self, id: Id) -> bool {
        matches!(self.tree.expr(id), Expr::Number(_) | Expr::Integer(_))
    }

    /// Whether every entry starts a line. If so nothing is left of `rows`.
    fn is_column(&mut self, rows: usize) -> bool {
        let column = self.rows[rows..].iter().all(|start| *start != Start::SameLine);
        if column {
            self.rows.truncate(rows);
        }
        column
    }

    /// The most columns that plain numbers, or words, stand in below each other
    /// a level deeper: as many in every row if there are such.
    pub(super) fn columns(&mut self, values: &[Id]) -> Option<usize> {
        let words = |id: &Id| matches!(self.tree.expr(*id), Expr::String(text) if self.text_of(text).len() <= WORD);
        if !values.iter().all(|&id| self.is_number(id)) && !values.iter().all(words) {
            return None;
        }
        let mut widths = Vec::with_capacity(values.len());
        let (at, limit, start) = (self.at, self.limit, self.out.len());
        let column = self.column();
        for &value in values {
            // A word and nothing that could break.
            let _ = self.value(value);
            widths.push(self.column() - column + ", ".len());
            self.out.truncate(start);
            (self.at, self.limit) = (at, limit);
        }
        let room = (WIDTH + 1).saturating_sub(4 * (self.at.level + 1));
        let fits = |columns: usize| widths.chunks(columns).all(|row| row.iter().sum::<usize>() <= room);
        let most = [16, 12, 10, 8, 6, 5, 4, 3, 2].into_iter().find(|&columns| fits(columns))?;
        let even = (most.div_ceil(2)..=most).rev().find(|columns| values.len() % columns == 0);
        Some(even.unwrap_or(most))
    }
}
