//! Expressions: parentheses, calls and their arguments, and chains that hang
//! where they are too long for a line.

use super::lines::PartLines;
use super::*;

/// How a call lays out its arguments.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    /// On the line of the call. The body of a last function goes on below.
    Flat,
    /// So up to a last table, which gets a line for each entry: `f(a, {`.
    Hug,
    /// One to a line.
    Lines,
}

fn alone(value: Id) -> Operand {
    Operand { operator: Sign::NONE, value, grouped: false, place: Place::Alone }
}

/// How strongly the parts of an expression hold together, from [`Expr::Or`]
/// to a name or call. An `if` expression holds less than all.
const OR: u8 = 1;
const AND: u8 = 2;
const COMPARISON: u8 = 3;
const CONCAT: u8 = 4;
const UNARY: u8 = 7;
const POWER: u8 = 8;
const ATOM: u8 = 9;

fn strength(op: Binary) -> u8 {
    match op {
        Binary::Equal
        | Binary::NotEqual
        | Binary::Less
        | Binary::LessEqual
        | Binary::Greater
        | Binary::GreaterEqual => COMPARISON,
        Binary::Concat => CONCAT,
        Binary::Add | Binary::Sub => 5,
        Binary::Mul | Binary::Div | Binary::IDiv | Binary::Mod => 6,
        Binary::Pow => POWER,
    }
}

/// An operator with the spaces around it. All of it is copied at once, and what
/// is too much falls off again: see [`super::literal::write`].
#[derive(Clone, Copy)]
pub(super) struct Sign {
    bytes: [u8; 8],
    length: u8,
}

impl Sign {
    const NONE: Self = Self::new("");
    const AND: Self = Self::new(" and ");
    const OR: Self = Self::new(" or ");

    const fn new(text: &str) -> Self {
        let mut sign = Self { bytes: [b' '; 8], length: text.len() as u8 };
        let mut at = 0;
        while at < text.len() {
            sign.bytes[at] = text.as_bytes()[at];
            at += 1;
        }
        sign
    }

    pub fn of(op: Binary) -> Self {
        // In the order of the operators.
        const ALL: [Sign; 14] = [
            Sign::new(" == "), Sign::new(" ~= "), Sign::new(" < "), Sign::new(" <= "), Sign::new(" > "), Sign::new(" >= "),
            Sign::new(" .. "), Sign::new(" + "), Sign::new(" - "), Sign::new(" * "), Sign::new(" / "), Sign::new(" // "),
            Sign::new(" % "), Sign::new(" ^ "),
        ];
        ALL[op as usize]
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.length)]).expect("plain letters")
    }
}

impl<const SEEN: bool> Printer<'_, SEEN> {
    fn sign(&mut self, sign: Sign) {
        let end = self.out.len() + usize::from(sign.length);
        self.out.extend_from_slice(&sign.bytes);
        self.out.truncate(end);
    }

    pub(super) fn value(&mut self, id: Id) -> Print {
        if self.out.len() > self.limit {
            return Err(Stop::Over);
        }
        match self.tree.expr(id) {
            Expr::Nil => self.put("nil"),
            Expr::True => self.put("true"),
            Expr::False => self.put("false"),
            Expr::VarArg => self.put("..."),
            Expr::Number(number) => self.number(number, Place::Alone),
            Expr::Integer(number) => self.integer(number),
            Expr::String(text) => return self.string(self.text_of(text)),
            Expr::Vector(vector) => self.vector(vector),
            Expr::Local(local) => self.local(local, Role::Read),
            Expr::Global(name) => return self.global(name),
            Expr::Field { .. } | Expr::Index { .. } => return self.path(id),
            Expr::Call { args, marks: CallMarks { constructs: true, restored: false, .. }, count: 1, .. }
                if let table = self.tree.args[args as usize]
                    && let Expr::Table { items } = self.tree.expr(table) =>
            {
                return self.construct(id, table, items);
            }
            Expr::Call { callee, args, count, .. } => return self.call(id, Some(callee), List { start: args, len: count.into() }, Self::call_as),
            Expr::Method { .. } => return self.method(id, true),
            Expr::Function(_) => return self.function(id, Kind::Anonymous, 0..0),
            Expr::Class(class) => return self.class(class, None),
            Expr::Table { items } => return self.table(id, items),
            Expr::Unary { op, value } => {
                self.put(match op {
                    Unary::Not => "not ",
                    Unary::Minus => "-",
                    Unary::Length => "#",
                });
                return self.grouped(self.unary_groups(op, value), value);
            }
            Expr::Binary { .. } | Expr::And(_) | Expr::Or(_) => return self.flat_chain(id),
            Expr::Select { arms, other } => return self.select(arms, other, false),
            Expr::One(value) => return self.grouped(!self.gives_many(value), value),
        }
        Ok(())
    }

    pub(super) fn grouped(&mut self, grouped: bool, value: Id) -> Print {
        if !grouped {
            return self.value(value);
        }
        self.byte(b'(');
        self.value(value)?;
        self.byte(b')');
        Ok(())
    }

    // ---- parentheses

    /// A call, a method call or `...`.
    pub(super) fn gives_many(&self, id: Id) -> bool {
        matches!(self.tree.expr(id), Expr::Call { .. } | Expr::Method { .. } | Expr::VarArg)
    }

    pub(super) fn strength_of(&self, id: Id, place: Place) -> u8 {
        match self.tree.expr(id) {
            Expr::Select { .. } => 0,
            Expr::Or(_) => OR,
            Expr::And(_) => AND,
            Expr::Binary { op, .. } => strength(op),
            Expr::Unary { .. } => UNARY,
            Expr::Number(number) => self.spelling.of(number, place).strength(number),
            Expr::Integer(number) if number < 0 && number != i64::MIN => UNARY,
            Expr::Vector(vector) if self.is_negated(vector) => UNARY,
            _ => ATOM,
        }
    }

    pub(super) fn unary_groups(&self, op: Unary, value: Id) -> bool {
        let strength = self.strength_of(value, Place::Alone);
        strength < UNARY
            // `-(-a)`, and a number that prints with its own sign.
            || strength == UNARY && op == Unary::Minus && !matches!(self.tree.expr(value), Expr::Unary { op: Unary::Not | Unary::Length, .. })
    }

    /// Whether the operands of a binary operator need parentheses.
    pub(super) fn groups(&self, op: Binary, left: Id, right: Id) -> (bool, bool) {
        let own = strength(op);
        let place = Place::of(op);
        let (a, b) = (self.strength_of(left, place), self.strength_of(right, place));
        let from_right = matches!(op, Binary::Concat | Binary::Pow);
        // `(a == b) == c` and `(not a) == b` need none, but the reader does.
        let unclear = own == COMPARISON
            && (a == COMPARISON || matches!(self.tree.expr(left), Expr::Unary { op: Unary::Not, .. }));
        (a < own || a == own && from_right || unclear, b < own || b == own && !from_right)
    }

    /// Whether what is called, indexed or asked for a method needs parentheses
    /// that it does not print itself.
    pub(super) fn prefix_groups(&self, id: Id) -> bool {
        match self.tree.expr(id) {
            Expr::Local(_) | Expr::Global(_) | Expr::Field { .. } | Expr::Index { .. } => false,
            // A call or a path: `Vector3.yAxis:Cross(side)`.
            Expr::Vector(vector) => self.is_negated(vector),
            // A call of `format` may print as a string.
            Expr::One(value) => match self.tree.expr(value) {
                Expr::Method { object, name, .. } => self.is_string_format(object, name),
                Expr::VarArg => true,
                _ => false,
            },
            _ => true,
        }
    }

    /// `behind`: the columns of what stands on its last line for certain.
    fn prefix(&mut self, id: Id, behind: impl Fn(&Self) -> usize) -> Print {
        let groups = self.prefix_groups(id);
        if !groups || !self.is_chain(id) || self.trying() {
            return self.grouped(groups, id);
        }
        if self.fits(Mode::Loose, self.room(WIDTH), behind(self), |p| p.grouped(true, id))? {
            return Ok(());
        }
        self.byte(b'(');
        self.below(id)?;
        self.line_break()?;
        self.indent();
        self.byte(b')');
        Ok(())
    }

    /// Fields and indexes.
    fn path(&mut self, id: Id) -> Print {
        let start = self.steps.len();
        let mut at = id;
        while let Expr::Field { base, .. } | Expr::Index { base, .. } = self.tree.expr(at) {
            self.steps.push(at);
            at = base;
        }
        match self.tree.expr(at) {
            Expr::Local(local) => self.local(local, Role::Read),
            Expr::Global(name) => self.global(name)?,
            _ => self.prefix(at, |p| {
                let step = |&step: &Id| if let Expr::Field { name, .. } = p.tree.expr(step) { p.text_of(name).len() + 1 } else { 1 };
                p.steps[start..].iter().map(step).sum()
            })?,
        }
        while self.steps.len() > start
            && let Some(step) = self.steps.pop()
        {
            match self.tree.expr(step) {
                Expr::Field { name, .. } if self.is_legal(name) => {
                    self.byte(b'.');
                    self.plain(name);
                }
                Expr::Field { name, .. } => self.bracketed_name(name)?,
                Expr::Index { key, .. } => self.bracketed(key)?,
                _ => unreachable!("only these were collected"),
            }
        }
        Ok(())
    }

    /// `[key]`.
    pub(super) fn bracketed(&mut self, key: Id) -> Print {
        let long = self.starts_long(key);
        self.put(if long { "[ " } else { "[" });
        match self.tree.expr(key) {
            Expr::Number(number) => self.number(number, Place::Key),
            _ => self.value(key)?,
        }
        self.put(if long { " ]" } else { "]" });
        Ok(())
    }

    // ---- calls

    /// Prints a call with its arguments laid out the first way that fits. A
    /// call gets [`GROUP`] columns wherever it starts. `before`: what `print`
    /// writes in front of the arguments, if that is more than a name.
    fn call(
        &mut self,
        id: Id,
        before: Option<Id>,
        args: List,
        print: fn(&mut Self, Id, Layout) -> Print,
    ) -> Print {
        let count = args.len;
        // What a type stood behind in the source was written on a line of its own.
        // Without it a table or function reads best beside the words around it:
        // `setmetatable({ ... }, Class)`.
        let opens = count > 1 && count <= WORDS && {
            let &[first, .., last] = self.tree.list(args) else { unreachable!("two or more") };
            let words = self.tree.list(args).iter().filter(|&&arg| self.is_word(arg)).count();
            words + 1 == count as usize && (self.is_block(first) || self.is_block(last))
        };
        if !opens && self.source.arguments_on_lines(id, args) {
            let numbers = self.tree.list(args).iter().all(|&arg| self.is_number(arg));
            let words = count <= WORDS && self.tree.list(args).iter().all(|&arg| self.is_short(arg));
            if count == 1 || numbers || words {
                // One argument below the call reads as well beside it, and so
                // do numbers and a few short ones.
                let room = self.room(if count == 1 || numbers { ONE_LINE } else { WORDS_WIDTH });
                if !self.trying() && self.fits(Mode::Strict, room, 0, |p| print(p, id, Layout::Flat))? {
                    return Ok(());
                }
                self.steady = false;
            }
            return print(self, id, Layout::Lines);
        }
        let last = args.last().map(|last| self.tree.args[last]);
        // A long chain gets a line of its own to hang from.
        let breaks = count > 1 || last.is_some_and(|last| self.is_chain(last) || self.is_method_chain(last));
        if self.trying() || !breaks {
            return print(self, id, Layout::Flat);
        }
        if before.is_some_and(|before| self.outgrows(before)) {
            return print(self, id, Layout::Lines);
        }
        let room = self.room(WIDTH).max(GROUP);
        if self.fits(Mode::Loose, room, 0, |p| print(p, id, Layout::Flat))? {
            return Ok(());
        }
        let hugs = last.is_some_and(|last| matches!(self.tree.expr(last), Expr::Table { items } if !items.is_empty()));
        if hugs && self.fits(Mode::Loose, room, 0, |p| print(p, id, Layout::Hug))? {
            return Ok(());
        }
        print(self, id, Layout::Lines)
    }

    /// A function, or a table with something in it.
    fn is_block(&self, id: Id) -> bool {
        match self.tree.expr(id) {
            Expr::Table { items } => !items.is_empty(),
            Expr::Function(_) => true,
            _ => false,
        }
    }

    /// A word, a call of such with nothing but words, or a table of one of these.
    fn is_short(&self, id: Id) -> bool {
        match self.tree.expr(id) {
            Expr::Table { items } => match self.tree.items[items.range()] {
                [item] => !matches!(self.tree.expr(item.value), Expr::Table { .. }) && self.is_short(item.value),
                _ => false,
            },
            Expr::One(call) => self.is_short(call),
            Expr::Call { callee: base, args, count, .. } | Expr::Method { object: base, args, count, .. } => {
                let args = self.tree.list(List { start: args, len: u32::from(count) });
                self.is_word(base) && args.iter().all(|&arg| self.is_word(arg))
            }
            _ => self.is_word(id),
        }
    }

    /// A name, a literal or a path: `Enum.EasingStyle.Sine`, `list[1]`, `#list`.
    fn is_word(&self, mut id: Id) -> bool {
        loop {
            id = match self.tree.expr(id) {
                Expr::Field { base, .. } | Expr::Unary { op: Unary::Length, value: base } => base,
                Expr::Index { base, key } if self.tree.is_leaf(key) => base,
                _ => return self.tree.is_leaf(id),
            }
        }
    }

    /// Whether more calls, fields and indexes follow each other than a line has
    /// columns. Every try would go down all of them to fail.
    fn outgrows(&self, mut id: Id) -> bool {
        (0..WIDTH).all(|_| {
            id = match self.tree.expr(id) {
                Expr::One(before)
                | Expr::Field { base: before, .. }
                | Expr::Index { base: before, .. }
                | Expr::Call { callee: before, .. }
                | Expr::Method { object: before, .. } => before,
                _ => return false,
            };
            true
        })
    }

    fn call_as(&mut self, id: Id, layout: Layout) -> Print {
        let Expr::Call { callee, args, count, marks } = self.tree.expr(id) else { unreachable!("a call") };
        if marks.restored {
            self.restored += 1;
            self.at.site.due = true;
        }
        let start = self.out.len();
        self.grouped(marks.grouped || self.prefix_groups(callee), callee)?;
        let place = if self.spelling.masks && self.takes_bits(callee) { Place::Mask } else { Place::Alone };
        self.arguments(id, List { start: args, len: u32::from(count) }, layout, place)?;
        if marks.restored {
            self.seen(What::Call(id), start);
        }
        Ok(())
    }

    /// `bit32.band` and the others whose arguments are masks.
    fn takes_bits(&self, callee: Id) -> bool {
        matches!(self.tree.expr(callee), Expr::Field { base, name }
            if matches!(self.tree.expr(base), Expr::Global(library) if self.text_of(library) == b"bit32")
                && matches!(self.text_of(name), b"band" | b"bor" | b"bxor" | b"btest" | b"bnot"))
    }

    /// `(a, b)`.
    fn arguments(&mut self, call: Id, args: List, layout: Layout, place: Place) -> Print {
        self.byte(b'(');
        let lines = layout == Layout::Lines;
        let outer = self.at.next;
        // The bracket below took a line, also where it now stands beside the last one.
        let below = lines || self.source.arguments_on_lines(call, args);
        let mut starts = PartLines(self.source.parts(call));
        if lines {
            self.line_break()?;
            self.at.level += 1;
        }
        let list = args;
        let args = self.tree.list(args);
        // Rows of numbers: a position and three axes, if there are twelve.
        let columns = match args.len() {
            12 if lines && args.iter().all(|&arg| self.is_number(arg)) => 3,
            4.. if lines && place != Place::Mask => self.columns(args).unwrap_or(1),
            _ => 1,
        };
        // Many short ones fill their lines, if the source says nothing else.
        let fills = lines && columns == 1 && args.len() > WORDS as usize && {
            !self.source.arguments_on_lines(call, list)
                && args.iter().all(|&arg| self.is_short(arg))
        };
        for (at, &arg) in args.iter().enumerate() {
            let last = at + 1 == args.len();
            if fills && at != 0 {
                let filled = self.fits(Mode::Strict, self.room(WIDTH).saturating_sub(1), 0, |p| {
                    p.byte(b' ');
                    if last { p.last_value(arg) } else { p.value(arg) }
                })?;
                if filled {
                    if !last {
                        self.byte(b',');
                    }
                    continue;
                }
                self.line_break()?;
            }
            if lines && at % columns == 0 {
                self.indent();
            }
            self.at.next = match starts.at(at + 1) {
                0 if last => outer.inside(u32::from(below)),
                0 => Next::default(),
                // It may follow on the line this one ends on.
                line => Next::told(line + u32::from(!lines)),
            };
            match self.tree.expr(arg) {
                Expr::Number(number) if place == Place::Mask => self.number(number, place),
                Expr::Table { items } if last && layout == Layout::Hug => self.open_table(arg, items)?,
                Expr::Binary { .. } | Expr::And(_) | Expr::Or(_) if lines => self.hanging(arg)?,
                _ if last => self.last_value(arg)?,
                _ => self.value(arg)?,
            }
            if !last {
                self.byte(b',');
                match (at + 1) % columns {
                    _ if fills => {}
                    0 if lines => self.line_break()?,
                    _ => self.byte(b' '),
                }
            }
        }
        self.at.next = outer;
        if lines {
            self.at.level -= 1;
            self.line_break()?;
            self.indent();
        }
        self.byte(b')');
        Ok(())
    }

    /// The last argument, list entry, returned value or value for more targets
    /// than there are values: where a call gives all its results. A hooked
    /// `string.format` may give several there, which a backtick string would
    /// not.
    pub(super) fn last_value(&mut self, id: Id) -> Print {
        match self.tree.expr(id) {
            Expr::Method { .. } => self.method(id, false),
            Expr::One(value) => self.grouped(!self.gives_many(value) || !self.is_backtick(value), value),
            _ => self.value(id),
        }
    }

    /// `text`: one value is wanted, which a backtick string can stand for.
    pub(super) fn method(&mut self, id: Id, text: bool) -> Print {
        if text && self.is_backtick(id) {
            return self.backtick(id);
        }
        if !self.trying() && self.is_method_chain(id) {
            if self.outgrows(id) {
                return self.method_lines(id);
            }
            let (room, line) = (self.room(WIDTH), |p: &mut Self| p.method(id, false));
            match self.attempt(Mode::Loose, room, 0, line)? {
                Tried::Kept => return Ok(()),
                Tried::Again => {}
                Tried::Over if self.opens => return self.method_lines(id),
                Tried::Over => {
                    // `a:Create(b, {` and `}):Play()` read better than two calls
                    // on lines of their own.
                    self.opens = true;
                    let done = self.method(id, false);
                    self.opens = false;
                    return done;
                }
            }
        }
        let Expr::Method { object, args, count, .. } = self.tree.expr(id) else { unreachable!("a method call") };
        self.call(id, Some(object), List { start: args, len: count.into() }, Self::method_as)
    }

    fn method_as(&mut self, id: Id, layout: Layout) -> Print {
        let Expr::Method { object, name, .. } = self.tree.expr(id) else { unreachable!("a method call") };
        self.prefix(object, |p| p.text_of(name).len() + 2)?;
        let below = self.source.method_below(id, object);
        if below {
            self.line_break()?;
            self.at.level += 1;
            self.indent();
        }
        self.method_end(id, layout)?;
        self.at.level -= usize::from(below);
        Ok(())
    }

    /// `:name(a, b)`.
    fn method_end(&mut self, id: Id, layout: Layout) -> Print {
        let Expr::Method { name, args, count, restored, .. } = self.tree.expr(id) else { unreachable!("a method call") };
        if restored {
            self.restored += 1;
            self.at.site.due = true;
        }
        self.byte(b':');
        let start = self.out.len();
        self.plain(name);
        self.arguments(id, List { start: args, len: u32::from(count) }, layout, Place::Alone)?;
        if restored {
            self.seen(What::Call(id), start);
        }
        Ok(())
    }

    /// Whether it is called on the result of another method call, and so
    /// on, with none of them on a line of its own in the source, as far as one
    /// line could go.
    fn is_method_chain(&self, id: Id) -> bool {
        let mut at = id;
        for _ in 0..WIDTH {
            let Expr::Method { object, name, .. } = self.tree.expr(at) else { break };
            if self.is_string_format(object, name) || self.source.method_below(at, object) {
                return false;
            }
            let Expr::One(inner) = self.tree.expr(object) else { break };
            if !matches!(self.tree.expr(inner), Expr::Method { .. }) {
                break;
            }
            at = inner;
        }
        at != id
    }

    /// `a:B()`, and every further call on a line of its own. Below a longer
    /// path the first one has a line as well.
    fn method_lines(&mut self, id: Id) -> Print {
        let base = self.steps.len();
        self.steps.push(id);
        let mut receiver = id;
        while let Expr::Method { object, .. } = self.tree.expr(self.steps[self.steps.len() - 1]) {
            receiver = object;
            match self.tree.expr(object) {
                Expr::One(inner) if matches!(self.tree.expr(inner), Expr::Method { .. }) => self.steps.push(inner),
                _ => break,
            }
        }
        let mut attached = matches!(self.tree.expr(receiver), Expr::Local(_) | Expr::Global(_));
        self.prefix(receiver, |_| 0)?;
        let level = self.at.level;
        for step in (base..self.steps.len()).rev() {
            // Behind the bracket of arguments that took lines: `):Play()`.
            let closed = self.out[self.at.line..].iter().find(|&&byte| byte != b'\t').is_some_and(|byte| b")}".contains(byte));
            if !std::mem::take(&mut attached) && !closed {
                self.at.level = level + 1;
                self.line_break()?;
                self.indent();
            }
            let call = self.steps[step];
            let Expr::Method { args, count, .. } = self.tree.expr(call) else { unreachable!("a method call") };
            self.call(call, None, List { start: args, len: count.into() }, Self::method_end)?;
        }
        self.steps.truncate(base);
        self.at.level = level;
        Ok(())
    }

    // ---- backtick strings

    fn is_string_format(&self, object: Id, name: Text) -> bool {
        is_string_format(self.tree, self.strings, object, name)
    }

    fn is_backtick(&self, id: Id) -> bool {
        is_backtick(self.tree, self.strings, id)
    }

    fn backtick(&mut self, id: Id) -> Print {
        let Expr::Method { object, args, count, .. } = self.tree.expr(id) else { unreachable!("a method call") };
        let Expr::String(text) = self.tree.expr(object) else { unreachable!("a format") };
        let mut args = self.tree.list(List { start: args, len: u32::from(count) }).iter();
        let next = std::mem::take(&mut self.at.next);
        let quoted = std::mem::replace(&mut self.at.site.quoted, true);
        self.byte(b'`');
        let text = self.text_of(text);
        let mut at = 0;
        while at < text.len() {
            let byte = text[at];
            at += 1;
            match byte {
                b'%' => {
                    at += 1;
                    if text[at - 1] == b'%' {
                        self.byte(b'%');
                        continue;
                    }
                    let arg = *args.next().expect("a value for every place");
                    // `{{` is no token.
                    let table = self.starts_with_table(arg);
                    self.byte(b'{');
                    self.at.next = Next::default();
                    self.grouped(table, arg)?;
                    self.byte(b'}');
                }
                b'`' => self.put("\\`"),
                b'{' => self.put("\\{"),
                b'\\' => self.put("\\\\"),
                b'\n' => self.put("\\n"),
                b'\r' => self.put("\\r"),
                b'\t' => self.put("\\t"),
                0x0C => self.put("\\f"),
                _ => {
                    self.byte(byte);
                    if continues(byte) {
                        self.at.wide += 1;
                        self.limit += usize::from(self.trying());
                    }
                }
            }
        }
        self.byte(b'`');
        self.at.next = next;
        self.at.site.quoted = quoted;
        Ok(())
    }

    fn starts_with_table(&self, mut id: Id) -> bool {
        loop {
            id = match self.tree.expr(id) {
                Expr::Table { .. } => return true,
                Expr::Binary { op, left, right } if !self.groups(op, left, right).0 => left,
                Expr::And(list) | Expr::Or(list) => {
                    let first = self.tree.list(list)[0];
                    if self.strength_of(first, Place::Alone) <= self.strength_of(id, Place::Alone) {
                        return false;
                    }
                    first
                }
                _ => return false,
            }
        }
    }

    // ---- chains

    /// Puts the operands of a chain on [`Self::work`], the last one first.
    /// `alike`: only if it holds together as `strength` says.
    fn unfold(&mut self, operand: Operand, alike: Option<u8>) -> bool {
        if operand.grouped || alike.is_some_and(|strength| strength != self.strength_of(operand.value, Place::Alone)) {
            return false;
        }
        let tree = self.tree;
        let own = match tree.expr(operand.value) {
            Expr::Binary { op, left, right } => {
                let (a, b) = self.groups(op, left, right);
                let place = Place::of(op);
                self.work.push(Operand { operator: Sign::of(op), value: right, grouped: b, place });
                self.work.push(Operand { operator: operand.operator, value: left, grouped: a, place });
                return true;
            }
            Expr::And(_) => AND,
            Expr::Or(_) => OR,
            _ => return false,
        };
        let (Expr::And(list) | Expr::Or(list)) = tree.expr(operand.value) else { unreachable!("matched above") };
        for (at, &value) in tree.list(list).iter().enumerate().rev() {
            let operator = match own {
                _ if at == 0 => operand.operator,
                AND => Sign::AND,
                _ => Sign::OR,
            };
            let grouped = self.strength_of(value, Place::Alone) <= own;
            self.work.push(Operand { operator, value, grouped, place: Place::Alone });
        }
        true
    }

    /// A chain on one line, with every chain in it that needs no parentheses.
    fn flat_chain(&mut self, id: Id) -> Print {
        // Most have two operands that are none.
        if let Expr::Binary { op, left, right } = self.tree.expr(id)
            && !self.unfolds(left)
            && !self.unfolds(right)
        {
            let ((a, b), place) = (self.groups(op, left, right), Place::of(op));
            self.single(Operand { operator: Sign::NONE, value: left, grouped: a, place })?;
            self.sign(Sign::of(op));
            return self.single(Operand { operator: Sign::NONE, value: right, grouped: b, place });
        }
        let base = self.work.len();
        self.work.push(alone(id));
        while self.work.len() > base
            && let Some(operand) = self.work.pop()
        {
            if !self.unfold(operand, None) {
                self.sign(operand.operator);
                self.single(operand)?;
            }
        }
        Ok(())
    }

    fn unfolds(&self, id: Id) -> bool {
        matches!(self.tree.expr(id), Expr::Binary { .. } | Expr::And(_) | Expr::Or(_))
    }

    /// An operand on one line, without its operator.
    fn single(&mut self, operand: Operand) -> Print {
        let Expr::Number(number) = self.tree.expr(operand.value) else {
            return self.grouped(operand.grouped, operand.value);
        };
        if operand.grouped {
            self.byte(b'(');
        }
        self.number(number, operand.place);
        if operand.grouped {
            self.byte(b')');
        }
        Ok(())
    }

    /// Whether a line breaks before the operators of this value.
    pub(super) fn is_chain(&self, id: Id) -> bool {
        match self.tree.expr(id) {
            Expr::And(_) | Expr::Or(_) => true,
            Expr::Binary { op, .. } => !matches!(strength(op), COMPARISON | POWER),
            _ => false,
        }
    }

    /// The operands of one strength, on [`Self::chain`] from the returned index
    /// on. What holds together more or less stays one operand.
    fn spine(&mut self, id: Id) -> usize {
        let (base, start) = (self.work.len(), self.chain.len());
        let strength = self.strength_of(id, Place::Alone);
        self.work.push(alone(id));
        while self.work.len() > base
            && let Some(operand) = self.work.pop()
        {
            if !self.unfold(operand, Some(strength)) {
                self.chain.push(operand);
            }
        }
        start
    }

    /// The value of an assignment or `return`, or an entry on a line of its
    /// own. One that is too long goes on below, a level deeper, every line led
    /// by its operator or keyword.
    pub(super) fn hanging(&mut self, id: Id) -> Print {
        if self.trying() {
            return self.value(id);
        }
        let room = self.room(WIDTH);
        let level = self.at.level;
        match self.tree.expr(id) {
            Expr::Select { arms, other } => {
                if self.fits(Mode::Strict, room, 0, |p| p.value(id))? || arms.len == 2 && self.below_whole(id)? {
                    return Ok(());
                }
                self.at.level += 1;
                self.select(arms, other, true)?;
            }
            _ if self.is_chain(id) => {
                if self.fits(Mode::Loose, room, 0, |p| p.value(id))? {
                    return Ok(());
                }
                self.hang(id, 1)?;
            }
            _ => return self.value(id),
        }
        self.at.level = level;
        Ok(())
    }

    /// The value of an assignment on the next line, if all of it fits there.
    fn below_whole(&mut self, id: Id) -> Result<bool, Stop> {
        if !self.out.ends_with(b"= ") {
            return Ok(false);
        }
        let (at, out, events) = (self.at, self.out.len(), self.events.len());
        self.out.pop();
        self.at.level += 1;
        self.line_break()?;
        self.indent();
        let fits = self.fits(Mode::Strict, self.room(WIDTH), 0, |p| p.value(id))?;
        self.at.level = at.level;
        if !fits {
            self.at = at;
            self.out.truncate(out - 1);
            self.out.push(b' ');
            self.events.truncate(events);
        }
        Ok(fits)
    }

    /// The operands of a chain that is too long: the first one here, the
    /// others on lines of their own, so much deeper.
    fn hang(&mut self, id: Id, deeper: usize) -> Print {
        let start = self.spine(id);
        self.led(start, false, deeper)?;
        self.at.level += deeper;
        self.follow(start)?;
        self.at.level -= deeper;
        self.chain.truncate(start);
        Ok(())
    }

    /// The operands of [`Self::chain`] behind the one at `start`, each on a new
    /// line. But the pieces of a text fill their lines, and so does a sum of
    /// words: they are read one after the other, and not compared. Between two
    /// strings the source had a line break.
    fn follow(&mut self, start: usize) -> Print {
        let operands = &self.chain[start..];
        let tests = operands.last().is_some_and(|last| [Sign::AND.bytes, Sign::OR.bytes].contains(&last.operator.bytes));
        let words = !tests && operands.iter().all(|operand| self.is_word(operand.value));
        let string = |p: &Self, at: usize| matches!(p.tree.expr(p.chain[at].value), Expr::String(_));
        for at in start + 1..self.chain.len() {
            let operand = self.chain[at];
            let text = operand.operator.bytes == Sign::of(Binary::Concat).bytes;
            let fills = if text { !(string(self, at) && string(self, at - 1)) } else { words };
            let done = fills
                && self.fits(Mode::Strict, self.room(WIDTH), 0, |p| {
                    p.sign(operand.operator);
                    p.single(operand)
                })?;
            if !done {
                self.led(at, true, 0)?;
            }
        }
        Ok(())
    }

    /// An operand of [`Self::chain`], on a new line behind its operator.
    fn led(&mut self, at: usize, below: bool, deeper: usize) -> Print {
        let operand = self.chain[at];
        if below {
            self.line_break()?;
            self.indent();
            self.put(operand.operator.text().trim_start());
        }
        self.operand(operand, deeper)
    }

    /// An operand that starts a line. When it is a chain itself and too long,
    /// it goes on below, a level deeper unless it is the first one; a group
    /// opens like a block, with its operands a level deeper: `(`, or `not (`.
    fn operand(&mut self, operand: Operand, deeper: usize) -> Print {
        let id = operand.value;
        let (opener, inner) = match self.tree.expr(id) {
            _ if operand.grouped => ("(", id),
            Expr::Unary { op: Unary::Not, value } if self.unary_groups(Unary::Not, value) => ("not (", value),
            _ => ("", id),
        };
        if !self.is_chain(inner) {
            return self.single(operand);
        }
        // A group is measured with a space inside each parenthesis.
        let inside = usize::from(!opener.is_empty());
        let room = self.room(WIDTH).saturating_sub(inside);
        if self.fits(Mode::Loose, room, inside, |p| p.single(operand))? {
            return Ok(());
        }
        if opener.is_empty() {
            // The first one goes on where those behind it stand.
            return self.hang(id, if operand.operator.length == 0 { deeper } else { 1 });
        }
        self.put(opener);
        self.below(inner)?;
        self.line_break()?;
        self.indent();
        self.byte(b')');
        Ok(())
    }

    /// Every operand on a line of its own, a level deeper.
    fn below(&mut self, id: Id) -> Print {
        self.at.level += 1;
        let start = self.spine(id);
        self.led(start, true, 0)?;
        self.follow(start)?;
        self.chain.truncate(start);
        self.at.level -= 1;
        Ok(())
    }

    /// `if a then` and the like. A chain too long for the line stands below the
    /// keyword, and the closer below that.
    pub(super) fn condition(&mut self, keyword: &str, test: Id, closer: &str) -> Print {
        let on_line = |p: &mut Self| {
            p.put(keyword);
            p.value(test)?;
            p.put(closer);
            Ok(())
        };
        let breaks = match self.tree.expr(test) {
            Expr::And(_) | Expr::Or(_) => true,
            // It gets a line of its own, where the group can open.
            Expr::Unary { op: Unary::Not, value } => self.unary_groups(Unary::Not, value) && self.is_chain(value),
            _ => false,
        };
        if !breaks || self.trying() {
            return on_line(self);
        }
        if self.fits(Mode::Loose, self.room(WIDTH), 0, on_line)? {
            return Ok(());
        }
        self.put(keyword.trim_end());
        self.below(test)?;
        if !closer.is_empty() {
            self.line_break()?;
            self.indent();
            self.put(closer.trim_start());
        }
        Ok(())
    }

    // ---- if expressions

    /// `lines`: every keyword starts a line, but the tests of a chain keep a
    /// short value beside them unless the source had it below.
    pub(super) fn select(&mut self, arms: List, other: Id, lines: bool) -> Print {
        self.put("if ");
        for (at, arm) in self.tree.list(arms).chunks(2).enumerate() {
            let (test, value) = (arm[0], arm[1]);
            if at != 0 {
                self.keyword(" elseif ", lines)?;
            }
            let mut split = lines
                && (arms.len == 2 || {
                    let (test, value) = (self.source.of(test).last, self.source.of(value).first);
                    test != 0 && test < value
                });
            if lines && !split {
                let beside = |p: &mut Self| {
                    p.part(test)?;
                    p.put(" then ");
                    p.part(value)
                };
                if self.fits(Mode::Loose, self.room(WIDTH), 0, beside)? {
                    continue;
                }
                split = true;
            }
            self.part(test)?;
            self.keyword(" then ", split)?;
            self.part(value)?;
        }
        self.keyword(" else ", lines)?;
        self.part(other)
    }

    fn keyword(&mut self, keyword: &str, below: bool) -> Print {
        if !below {
            self.put(keyword);
            return Ok(());
        }
        self.line_break()?;
        self.indent();
        self.put(keyword.trim_start());
        Ok(())
    }

    fn part(&mut self, id: Id) -> Print {
        self.grouped(matches!(self.tree.expr(id), Expr::Select { .. }), id)
    }
}

fn is_string_format(tree: &Tree, strings: &[&[u8]], object: Id, name: Text) -> bool {
    matches!(tree.expr(object), Expr::String(_)) && tree.text(strings, name) == b"format"
}

/// Whether `("a%*"):format(b)` can be written `` `a{b}` ``: every
/// placeholder takes any value, and every one has its argument.
pub(in crate::engine) fn is_backtick(tree: &Tree, strings: &[&[u8]], id: Id) -> bool {
    let Expr::Method { object, name, args, count, .. } = tree.expr(id) else { return false };
    if !is_string_format(tree, strings, object, name) {
        return false;
    }
    let args = tree.list(List { start: args, len: u32::from(count) });
    // An open last argument may give no value, which `format` refuses.
    if args.last().is_some_and(|&last| match tree.expr(last) {
        Expr::Call { marks, .. } => !marks.single,
        Expr::Method { .. } | Expr::VarArg => true,
        _ => false,
    }) {
        return false;
    }
    let Expr::String(text) = tree.expr(object) else { return false };
    let mut rest = tree.text(strings, text);
    if std::str::from_utf8(rest).is_err() {
        return false;
    }
    let mut places = 0;
    while !rest.is_empty() {
        let taken = match *rest {
            [b'%', b'%', ..] => 2,
            [b'%', b'*', ..] => {
                places += 1;
                2
            }
            [b'%', ..] => return false,
            [b'\n' | b'\r' | b'\t' | b'\x0C', ..] => 1,
            _ if super::literal::hides(rest) => return false,
            _ => 1,
        };
        rest = &rest[taken..];
    }
    places == args.len()
}
