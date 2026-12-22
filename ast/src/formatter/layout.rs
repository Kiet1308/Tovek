//! Line layout: which groups print on one line, how much room a call's
//! arguments get, and how a long `and`/`or` condition wraps. Every decision
//! is one flat preview bounded by a line's width and the preview's value
//! budget, so formatting stays linear in the output size.

use std::fmt::{self, Write};

use super::{FlatWidth, Formatter, IndentationMode, PREFERRED_LINE_WIDTH};
use crate::{BinaryOperation, Literal, RValue, Select, Table, UnaryOperation};

/// A table printed on one line by the short-table rule, and a statement body
/// on its header's line, ends by this column.
const ONE_LINE_COLUMN: usize = 100;
/// A call's arguments get at least this many columns wherever it starts, so
/// a short call deep in a UI tree stays on one line.
const MIN_GROUP_WIDTH: usize = 60;
/// A one-line table holds calls at most this long.
const SHORT_CALL_WIDTH: usize = 30;
/// Short-table rule: at most this many keyed entries...
const SHORT_KEYED_ENTRIES: usize = 4;
/// ...or this many array elements, every one atomic.
const SHORT_ARRAY_ENTRIES: usize = 8;

/// How a call lays out its arguments.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Arguments {
    /// On the call's line (a trailing function's body breaks on its own).
    Flat,
    /// On the call's line up to a trailing table constructor, which puts one
    /// entry per line: `f(a, {`.
    Hug,
    /// One argument per line.
    Lines,
}

/// How a flat preview ended.
#[derive(Clone, Copy)]
pub(super) struct Preview {
    /// Everything printed within the room, on one line.
    pub(super) fits: bool,
    /// A line break came before the room ran out.
    pub(super) multiline: bool,
}

/// The operands of a chain of one precedence (`a and b and c`, `a + b - c`,
/// `a .. b .. c`), each with the operator before it and whether it prints
/// parenthesized.
struct Spine<'v> {
    operands: Vec<(Option<BinaryOperation>, &'v RValue, bool)>,
}

impl<'v> Spine<'v> {
    /// The operators a long line breaks before.
    fn chained(operation: BinaryOperation, logical: bool) -> bool {
        matches!(operation, BinaryOperation::And | BinaryOperation::Or)
            || !logical && matches!(operation, BinaryOperation::Add | BinaryOperation::Sub | BinaryOperation::Mul
                | BinaryOperation::Div | BinaryOperation::Mod | BinaryOperation::IDiv | BinaryOperation::Concat)
    }

    /// The chain in the order it prints; a group of another precedence stays
    /// one operand. `logical`: only an `and`/`or` chain, as a condition is.
    fn of(value: &'v RValue, logical: bool) -> Option<Self> {
        let RValue::Binary(top) = value else { return None };
        if !Self::chained(top.operation, logical) {
            return None;
        }
        let precedence = top.precedence();
        let mut operands = Vec::new();
        // Without recursion: a chain can be thousands of operands long.
        let mut pending = vec![(None, value, false)];
        while let Some((operator, value, parenthesized)) = pending.pop() {
            match value {
                RValue::Binary(binary) if !parenthesized
                    && binary.precedence() == precedence && Self::chained(binary.operation, logical) =>
                {
                    pending.push((Some(binary.operation), binary.right.as_ref(), binary.right_group()));
                    pending.push((operator, binary.left.as_ref(), binary.left_group()));
                }
                value => operands.push((operator, value, parenthesized)),
            }
        }
        Some(Self { operands })
    }
}

impl<W: fmt::Write> Formatter<'_, W> {
    /// The display column the next character prints at: a tab of
    /// indentation counts four, as in an editor.
    pub(super) fn column(&self) -> usize {
        let indentation_width = match self.indentation_mode {
            IndentationMode::Spaces(n) => usize::from(n),
            IndentationMode::Tab => 4,
        };
        self.position_query.map_or(self.indentation_level * indentation_width, |query| {
            let column = query(self.output).column_one_based.saturating_sub(1);
            // Source positions count a tab as one character.
            column + if matches!(self.indentation_mode, IndentationMode::Tab) { self.indentation_level * 3 } else { 0 }
        })
    }

    /// Renders `render` flat into `room` columns, stopping at the first line
    /// break or the edge. A preview never asks for another preview.
    pub(super) fn preview(
        &self,
        room: usize,
        render: impl FnOnce(&mut Formatter<'_, FlatWidth>) -> fmt::Result,
    ) -> Preview {
        let mut width = FlatWidth { remaining: room, already_multiline: false };
        let mut preview = Formatter {
            indentation_level: self.indentation_level,
            indentation_mode: match self.indentation_mode {
                IndentationMode::Spaces(n) => IndentationMode::Spaces(n),
                IndentationMode::Tab => IndentationMode::Tab,
            },
            output: &mut width,
            colon_method_calls: Default::default(),
            position_query: None,
            closure_observer: None,
            emission_map: None,
            layout_budget: Some(256),
            next_line: self.next_line,
            compact_annotations: self.compact_annotations,
            output_plan: Default::default(),
        };
        let fits = render(&mut preview).is_ok();
        Preview { fits, multiline: width.already_multiline }
    }

    /// The group fits the line, or an existing constructor or callback layout
    /// breaks it after an opening line that fits: nested groups get their own
    /// room during real emission, literal payload lines stay untouched.
    pub(super) fn fits_flat(&self, render: impl FnOnce(&mut Formatter<'_, FlatWidth>) -> fmt::Result) -> bool {
        let preview = self.preview(PREFERRED_LINE_WIDTH.saturating_sub(self.column()), render);
        preview.fits || preview.multiline
    }

    /// A statement body the source has on its header's line fits it here too.
    pub(super) fn fits_line(&self, render: impl FnOnce(&mut Formatter<'_, FlatWidth>) -> fmt::Result) -> bool {
        self.layout_budget.is_some()
            || self.preview(ONE_LINE_COLUMN.saturating_sub(self.column()), render).fits
    }

    /// How a call of `arguments` lays them out, with `max(120 - column, 60)`
    /// columns for the call: on its line when they fit, or when the line up to
    /// a trailing function's first break does (`f(a, function(...)`); else
    /// hugging a trailing table when the line up to its `{` fits; else one
    /// argument per line. `render` prints the call laid out as asked.
    pub(super) fn argument_layout(
        &self,
        arguments: &[RValue],
        origin: &crate::node_origins::Origin,
        render: impl Fn(&mut Formatter<'_, FlatWidth>, Arguments) -> fmt::Result,
    ) -> Arguments {
        if crate::source_lines::arguments_on_lines(arguments, origin) {
            // One argument below the call reads as well beside it.
            let beside = arguments.len() == 1 && self.layout_budget.is_none()
                && self.preview(ONE_LINE_COLUMN.saturating_sub(self.column()), |preview| render(preview, Arguments::Flat)).fits;
            return if beside { Arguments::Flat } else { Arguments::Lines };
        }
        // One argument stays on the call's line, but for a long chain, which
        // gets a line of its own to hang from.
        let chain = matches!(arguments, [RValue::Binary(binary)] if Spine::chained(binary.operation, false));
        if self.layout_budget.is_some() || arguments.len() < 2 && !chain {
            return Arguments::Flat;
        }
        let room = PREFERRED_LINE_WIDTH.saturating_sub(self.column()).max(MIN_GROUP_WIDTH);
        let fits = |layout| {
            let preview = self.preview(room, |preview| render(preview, layout));
            preview.fits || preview.multiline
        };
        if fits(Arguments::Flat) {
            Arguments::Flat
        } else if matches!(arguments.last(), Some(RValue::Table(table)) if !table.0.is_empty()) && fits(Arguments::Hug) {
            Arguments::Hug
        } else {
            Arguments::Lines
        }
    }

    /// Whether a constructor prints one entry per line. A short table of
    /// atomic entries (at most 4 keyed or 8 array entries) stays on one line
    /// when it ends by column 100. Up to three array elements share a line
    /// when they fit it, one element always hugs (`{ X({`), and two or more
    /// go one per line once any of them spans lines.
    pub(super) fn table_spans_lines(&self, table: &Table, layout: Option<&crate::source_lines::Entries>, sequential_keys: bool) -> bool {
        let entries = table.0.len();
        if entries == 0 {
            return false;
        }
        match crate::source_lines::spans_lines(table, layout, self.next_line) {
            Some(true) => return true,
            Some(false) if self.layout_budget.is_some() => return false,
            Some(false) if self.preview(PREFERRED_LINE_WIDTH.saturating_sub(self.column()), |preview| preview.format_table(table)).fits =>
                return false,
            _ => {}
        }
        let short = Self::short_table_shape(table, sequential_keys);
        let few = sequential_keys && entries <= 3 && !Self::contains_table(table);
        if self.layout_budget.is_some() {
            // A preview measures the shapes that may stay flat as flat.
            return !(short || few);
        }
        if short
            && self.preview(ONE_LINE_COLUMN.saturating_sub(self.column()), |preview| preview.format_table(table)).fits
            && table.0.iter().all(|(_, value)| self.short_enough(value))
        {
            return false;
        }
        if few {
            return entries > 1
                && !self.preview(PREFERRED_LINE_WIDTH.saturating_sub(self.column()), |preview| preview.format_table(table)).fits;
        }
        true
    }

    /// All keyed entries (at most 4, not a renumbered array) or all array
    /// elements (at most 8), keys and values atomic.
    fn short_table_shape(table: &Table, sequential_keys: bool) -> bool {
        let limit = if sequential_keys { SHORT_ARRAY_ENTRIES } else { SHORT_KEYED_ENTRIES };
        table.0.len() + table.hash_padding().map_or(0, |(count, _)| count) <= limit
            && table.0.iter().all(|(key, value)| {
                Self::atomic(value)
                    && match key {
                        None => sequential_keys,
                        Some(key) => sequential_keys || Self::atomic(key),
                    }
            })
    }

    /// A literal, a name, a field chain, a negated number, an empty table, or
    /// a call of atomic arguments (its length is checked in emission).
    fn atomic(value: &RValue) -> bool {
        match value {
            RValue::Literal(_) | RValue::Local(_) | RValue::Global(_) => true,
            RValue::Index(index) => Self::atomic(&index.left) && Self::atomic(&index.right),
            RValue::Unary(unary) => {
                unary.operation == UnaryOperation::Negate
                    && matches!(unary.value.as_ref(), RValue::Literal(Literal::Number(_) | Literal::Integer(_)))
            }
            RValue::Table(table) => table.0.is_empty(),
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                Self::atomic(&call.value) && call.arguments.iter().all(Self::atomic)
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
                Self::atomic(&call.value) && call.arguments.iter().all(Self::atomic)
            }
            _ => false,
        }
    }

    /// A call in a one-line table is at most 30 characters long.
    fn short_enough(&self, value: &RValue) -> bool {
        !matches!(value, RValue::Call(_) | RValue::MethodCall(_) | RValue::Select(_))
            || self.preview(SHORT_CALL_WIDTH, |preview| preview.format_rvalue(value)).fits
    }

    /// `keyword condition closer` on one line, or, when that overflows the
    /// line and the condition is an `and`/`or` chain, StyLua's layout: the
    /// keyword alone, one operand per indented line led by its operator, the
    /// closer alone (`until` has none). The token sequence never changes.
    pub(super) fn format_condition_header(
        &mut self,
        keyword: &str,
        condition: &RValue,
        closer: Option<&str>,
    ) -> fmt::Result {
        // `not (a or b ...)` too long for the line stands on one of its own,
        // where its group can open.
        let spine = self.overflowing_spine(condition, keyword, closer.unwrap_or(""), true).or_else(|| {
            let group = matches!(condition, RValue::Unary(unary) if unary.operation == UnaryOperation::Not
                && unary.group() && Spine::of(&unary.value, false).is_some());
            (group && self.overflows(condition, keyword, closer.unwrap_or("")))
                .then(|| Spine { operands: vec![(None, condition, false)] })
        });
        let Some(spine) = spine else {
            write!(self.output, "{keyword} ")?;
            self.format_rvalue(condition)?;
            if let Some(closer) = closer {
                write!(self.output, " {closer}")?;
            }
            return Ok(());
        };
        write!(self.output, "{keyword}")?;
        self.indentation_level += 1;
        for &(operator, operand, parenthesized) in &spine.operands {
            self.line_break()?;
            self.indent()?;
            if let Some(operator) = operator {
                write!(self.output, "{operator} ")?;
            }
            self.format_chain_operand(operand, parenthesized)?;
        }
        self.indentation_level -= 1;
        if let Some(closer) = closer {
            self.line_break()?;
            self.indent()?;
            write!(self.output, "{closer}")?;
        }
        Ok(())
    }

    /// An assigned or returned `and`/`or` chain that overflows the line
    /// hangs one operand per line, each led by its operator one level deeper;
    /// an `if` expression that does or spans lines, one keyword per line.
    pub(super) fn format_hanging_value(&mut self, value: &RValue) -> fmt::Result {
        if let RValue::IfExpression(selected) = value && self.layout_budget.is_none() {
            let preview = self.preview(PREFERRED_LINE_WIDTH.saturating_sub(self.column()), |preview| preview.format_rvalue(value));
            if !preview.fits || preview.multiline {
                self.indentation_level += 1;
                let result = self.format_if_expression_parts(selected, true);
                self.indentation_level -= 1;
                return result;
            }
        }
        if self.overflowing_spine(value, "", "", false).is_none() {
            return self.format_rvalue(value);
        }
        self.indentation_level += 1;
        let result = self.format_chain_operand(value, false);
        self.indentation_level -= 1;
        result
    }

    /// An operand that starts the current line of a wrapped chain. When it is
    /// itself a chain (an `and` chain under an `or`, which needs no
    /// parentheses) and runs past the line, its operands continue on lines of
    /// their own at the same depth, each led by its operator.
    fn format_chain_operand(&mut self, operand: &RValue, parenthesized: bool) -> fmt::Result {
        // A group too long for its line opens, hangs its operands one level
        // deeper and closes on a line of its own: `(`, or `not (`.
        let group = match operand {
            RValue::Unary(unary) if !parenthesized && unary.operation == UnaryOperation::Not && unary.group() =>
                Some(("not (", unary.value.as_ref())),
            _ if parenthesized => Some(("(", operand)),
            _ => None,
        };
        if let Some((opener, group)) = group
            && let Some(spine) = self.overflowing_spine(group, opener, ")", false)
        {
            write!(self.output, "{opener}")?;
            self.indentation_level += 1;
            for &(operator, operand, parenthesized) in &spine.operands {
                self.line_break()?;
                self.indent()?;
                if let Some(operator) = operator {
                    write!(self.output, "{operator} ")?;
                }
                self.format_chain_operand(operand, parenthesized)?;
            }
            self.indentation_level -= 1;
            self.line_break()?;
            self.indent()?;
            return self.output.write_char(')');
        }
        let spine = (!parenthesized).then(|| self.overflowing_spine(operand, "", "", false)).flatten();
        let Some(spine) = spine else {
            return self.format_operand(operand, parenthesized);
        };
        for &(operator, operand, parenthesized) in &spine.operands {
            if let Some(operator) = operator {
                self.line_break()?;
                self.indent()?;
                write!(self.output, "{operator} ")?;
            }
            self.format_chain_operand(operand, parenthesized)?;
        }
        Ok(())
    }

    /// The chain `value` is, when `keyword value closer` (either may be
    /// empty) runs past the line. One already broken by a function or table
    /// keeps its layout.
    fn overflowing_spine<'v>(&self, value: &'v RValue, keyword: &str, closer: &str, logical: bool) -> Option<Spine<'v>> {
        let RValue::Binary(binary) = value else { return None };
        if !Spine::chained(binary.operation, logical) {
            return None;
        }
        self.overflows(value, keyword, closer).then(|| Spine::of(value, logical)).flatten()
    }

    /// Whether `keyword value closer` (either may be empty) runs past the
    /// line; never in a preview.
    fn overflows(&self, value: &RValue, keyword: &str, closer: &str) -> bool {
        if self.layout_budget.is_some() {
            return false;
        }
        let preview = self.preview(PREFERRED_LINE_WIDTH.saturating_sub(self.column()), |preview| {
            if !keyword.is_empty() {
                write!(preview.output, "{keyword} ")?;
            }
            preview.format_rvalue(value)?;
            if !closer.is_empty() {
                write!(preview.output, " {closer}")?;
            }
            Ok(())
        });
        !preview.fits && !preview.multiline
    }

    fn format_operand(&mut self, operand: &RValue, parenthesized: bool) -> fmt::Result {
        if parenthesized {
            self.output.write_char('(')?;
        }
        self.format_rvalue(operand)?;
        if parenthesized {
            self.output.write_char(')')?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    use crate::{
        Assign, Binary, BinaryOperation, Block, Call, Closure, Comment, Function, Global, If, Index, LValue,
        Literal, Local, MethodCall, RValue, RcLocal, Return, Select, Statement, Table, While,
    };

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    #[test]
    fn a_wide_if_expression_hangs_its_keywords() {
        let select = |width: usize, rest: RValue| -> RValue {
            crate::IfExpression::new(global("condition"), string(&"a".repeat(width)), rest).into()
        };
        let declare = |value| Block(vec![Assign::new(vec![local("value").into()], vec![value]).into()]).to_string();
        assert_eq!(declare(select(10, string("b"))), "value = if condition then \"aaaaaaaaaa\" else \"b\"");
        let wide = "a".repeat(80);
        assert_eq!(declare(select(80, select(80, string("b")))),
            format!("value = if condition\n\tthen \"{wide}\"\n\telseif condition then \"{wide}\"\n\telse \"b\""));
    }

    fn string(value: &str) -> RValue {
        Literal::String(value.as_bytes().to_vec()).into()
    }

    fn number(value: f64) -> RValue {
        Literal::Number(value).into()
    }

    fn field(base: RValue, name: &str) -> RValue {
        Index::new(base, string(name)).into()
    }

    /// `callee` may be a dotted path (`UDim2.fromScale`).
    fn call(callee: &str, arguments: Vec<RValue>) -> RValue {
        let mut names = callee.split('.');
        let root = global(names.next().unwrap());
        Call::new(names.fold(root, field), arguments).into()
    }

    fn binary(left: RValue, operation: BinaryOperation, right: RValue) -> RValue {
        Binary::new(left, right, operation).into()
    }

    fn keyed(entries: &[(&str, RValue)]) -> RValue {
        Table::new(entries.iter().map(|(key, value)| (Some(string(key)), value.clone())).collect()).into()
    }

    fn array(values: Vec<RValue>) -> RValue {
        Table::new(values.into_iter().map(|value| (None, value)).collect()).into()
    }

    fn declare(name: &str, value: RValue) -> Statement {
        Assign { prefix: true, ..Assign::new(vec![LValue::Local(local(name))], vec![value]) }.into()
    }

    fn closure(body: Vec<Statement>, native: bool) -> RValue {
        let function = Function { body: Block(body), native, ..Default::default() };
        RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: Vec::new(),
        })
    }

    /// `statement` inside `depth` loops, so it prints `depth` tabs deep.
    fn nested(statement: Statement, depth: usize) -> Block {
        let mut block = Block(vec![statement]);
        for _ in 0..depth {
            block = Block(vec![While::new(global("running"), block).into()]);
        }
        block
    }

    fn returned(value: RValue) -> String {
        Block(vec![Return::new(vec![value]).into()]).to_string()
    }

    /// Short tables of atomic entries print on one line, never past column 100.
    #[test]
    fn short_tables_stay_on_one_line() {
        let gem = keyed(&[("Asset", string("Gem")), ("Amount", number(500.0))]);
        assert_eq!(returned(gem), r#"return { Asset = "Gem", Amount = 500 }"#);
        let four = keyed(&[("a", number(1.0)), ("b", number(2.0)), ("c", number(3.0)), ("d", number(4.0))]);
        assert_eq!(returned(four), "return { a = 1, b = 2, c = 3, d = 4 }");
        let five = keyed(&[("a", number(1.0)), ("b", number(2.0)), ("c", number(3.0)), ("d", number(4.0)), ("e", number(5.0))]);
        assert!(returned(five).starts_with("return {\n\ta = 1,"));
        let eight = array((1..=8).map(|n| number(n as f64)).collect());
        assert_eq!(returned(eight), "return { 1, 2, 3, 4, 5, 6, 7, 8 }");
        let nine = array((1..=9).map(|n| number(n as f64)).collect());
        assert!(returned(nine).starts_with("return {\n\t1,"));
        let calls = keyed(&[("Size", call("UDim2.fromScale", vec![number(1.0), number(0.0)])), ("Empty", array(vec![]))]);
        assert_eq!(returned(calls), "return { Size = UDim2.fromScale(1, 0), Empty = {} }");
        // A nested table, a function or a mixed table keeps one entry per line.
        let nested_table = keyed(&[("inner", keyed(&[("x", number(1.0))]))]);
        assert!(returned(nested_table).starts_with("return {\n"));
        let callback = keyed(&[("run", closure(vec![], false))]);
        assert!(returned(callback).starts_with("return {\n"));
        let mixed = RValue::Table(Table::new(vec![(None, number(1.0)), (Some(string("x")), number(2.0))]));
        assert!(returned(mixed).starts_with("return {\n"));
        // A line that would end past column 100 does not stay one line.
        let long = keyed(&[("Message", string(&"m".repeat(70))), ("Code", number(404.0))]);
        assert!(returned(long).starts_with("return {\n"));
        // 48 columns of indentation: the 56-column table would end at 104.
        let message = || keyed(&[("Message", string(&"m".repeat(40)))]);
        let deep = nested(Return::new(vec![message()]).into(), 12).to_string();
        assert!(deep.contains("return {\n"), "{deep}");
        let shallow = nested(Return::new(vec![message()]).into(), 9).to_string();
        assert!(shallow.contains("return { Message = "), "{shallow}");
    }

    /// Two or more elements go one per line once any spans lines; a single
    /// element keeps hugging its braces.
    #[test]
    fn a_multi_line_element_puts_every_element_on_its_own_line() {
        let child = |name: &str| -> RValue {
            let mut entries: Vec<(&str, RValue)> = vec![("Name", string(name))];
            entries.extend([("A", number(1.0)), ("B", number(2.0)), ("C", number(3.0)), ("D", number(4.0))]);
            call("New", vec![keyed(&entries)])
        };
        let two = returned(array(vec![child("first"), child("second")]));
        assert!(two.starts_with("return {\n\tNew({\n"), "{two}");
        assert!(two.contains("\n\t}),\n\tNew({\n"), "{two}");
        assert!(two.ends_with("\n\t}),\n}"), "{two}");
        let one = returned(array(vec![child("only")]));
        assert!(one.starts_with("return { New({\n"), "{one}");
    }

    /// A call short enough for 60 columns stays on one line however deep it
    /// starts; a trailing function hugs; an overlong call still breaks.
    #[test]
    fn call_arguments_get_sixty_columns_and_hug_a_trailing_function() {
        let weight = field(field(global("Enum"), "FontWeight"), "ExtraBold");
        let font = declare("font", call("Font.fromName", vec![string("Montserrat"), weight]));
        let deep = nested(font, 22).to_string();
        assert!(deep.contains(r#"local font = Font.fromName("Montserrat", Enum.FontWeight.ExtraBold)"#), "{deep}");
        let hug = Statement::from(Call::new(global("ForPairs"), vec![
            field(global("shopDataProcessor"), "ItemSet"),
            closure(vec![Call::new(global("print"), vec![number(1.0)]).into()], false),
        ]));
        let text = nested(hug, 10).to_string();
        assert_eq!(text.lines().nth(10).unwrap().trim(), "ForPairs(shopDataProcessor.ItemSet, function()", "{text}");
        let wide = Statement::from(Call::new(global("report"), vec![string(&"x".repeat(100)), string(&"y".repeat(100))]));
        assert!(Block(vec![wide]).to_string().starts_with("report(\n\t\""));
    }

    /// A long `and`/`or` condition wraps StyLua-style, one operand per line;
    /// a short one does not; a lower-precedence group stays parenthesized, and
    /// opens over lines of its own where it is too long for one.
    #[test]
    fn long_conditions_wrap_one_operand_per_line() {
        let state = |name: &str| {
            binary(global("state"), BinaryOperation::Equal, field(field(global("Enum"), "HumanoidStateType"), name))
        };
        let any = binary(binary(state("FallingDown"), BinaryOperation::Or, state("Freefall")), BinaryOperation::Or, state("Jumping"));
        let branch = If::new(any.clone(), Block(vec![Call::new(global("jump"), vec![]).into()]), Block::default());
        assert_eq!(
            Block(vec![branch.into()]).to_string(),
            "if\n\tstate == Enum.HumanoidStateType.FallingDown\n\tor state == Enum.HumanoidStateType.Freefall\n\
             \tor state == Enum.HumanoidStateType.Jumping\nthen\n\tjump()\nend"
        );
        let short = If::new(binary(global("a"), BinaryOperation::Or, global("b")), Block::default(), Block::default());
        assert_eq!(Block(vec![short.into()]).to_string(), "if a or b then\nend");
        // `ready and (long or chain)`: the group is one operand.
        let grouped = binary(global("ready"), BinaryOperation::And, any);
        let looped = While::new(grouped, Block(vec![Call::new(global("step"), vec![]).into()]));
        assert_eq!(
            Block(vec![looped.into()]).to_string(),
            "while\n\tready\n\tand (\n\t\tstate == Enum.HumanoidStateType.FallingDown\n\
             \t\tor state == Enum.HumanoidStateType.Freefall\n\t\tor state == Enum.HumanoidStateType.Jumping\n\t)\ndo\n\tstep()\nend"
        );
        let fits = binary(global("ready"), BinaryOperation::And, binary(global("a"), BinaryOperation::Or, global("b")));
        assert_eq!(Block(vec![If::new(fits, Block::default(), Block::default()).into()]).to_string(), "if ready and (a or b) then\nend");
    }

    /// A sum, a product or a concatenation too long for its line hangs like
    /// an `and`/`or` chain: where it is assigned or returned, in a table, and
    /// as the one argument of a call. A chain of method calls hangs every call
    /// after the first.
    #[test]
    fn long_arithmetic_and_call_chains_hang() {
        let long = |name: &str| call(name, vec![string(&"v".repeat(40))]);
        let wide = "v".repeat(40);
        let sum = binary(binary(long("first"), BinaryOperation::Add, long("second")), BinaryOperation::Sub, long("third"));
        assert_eq!(
            Block(vec![declare("total", sum.clone())]).to_string(),
            format!("local total = first(\"{wide}\")\n\t+ second(\"{wide}\")\n\t- third(\"{wide}\")")
        );
        // A product inside the sum is one operand of it.
        let product = binary(global("scale"), BinaryOperation::Mul, long("second"));
        let mixed = binary(binary(long("first"), BinaryOperation::Add, product), BinaryOperation::Add, long("third"));
        assert_eq!(
            returned(mixed),
            format!("return first(\"{wide}\")\n\t+ scale * second(\"{wide}\")\n\t+ third(\"{wide}\")")
        );
        // `..` nests to the right, as it parses.
        let text = binary(long("first"), BinaryOperation::Concat, binary(string(": "), BinaryOperation::Concat,
            binary(long("second"), BinaryOperation::Concat, long("third"))));
        assert_eq!(
            Block(vec![declare("label", text)]).to_string(),
            format!("local label = first(\"{wide}\")\n\t.. \": \"\n\t.. second(\"{wide}\")\n\t.. third(\"{wide}\")")
        );
        assert_eq!(Block(vec![declare("short", binary(global("a"), BinaryOperation::Add, global("b")))]).to_string(), "local short = a + b");
        // The one argument of a call takes a line of its own to hang from.
        assert_eq!(
            returned(call("apply", vec![sum.clone()])),
            format!("return apply(\n\tfirst(\"{wide}\")\n\t\t+ second(\"{wide}\")\n\t\t- third(\"{wide}\")\n)")
        );
        assert_eq!(
            returned(keyed(&[("Total", sum), ("Count", number(1.0))])),
            format!("return {{\n\tTotal = first(\"{wide}\")\n\t\t+ second(\"{wide}\")\n\t\t- third(\"{wide}\"),\n\tCount = 1,\n}}")
        );
        // A receiver gives one value; the call declared may give several.
        let one = |value: RValue| match value {
            RValue::MethodCall(call) => RValue::Select(Select::MethodCall(call)),
            value => value,
        };
        let child = |receiver: RValue, name: &str| -> RValue {
            MethodCall::new(one(receiver), "WaitForChild".into(), vec![string(name)]).into()
        };
        let names = ["ScreenInterface", "LoginBoardFrame", "LoginWindowFrame", "LoginButtonFrame", "TitleLabelText"];
        let chain = names.iter().fold(global("gui"), |receiver, name| child(receiver, name));
        assert_eq!(
            Block(vec![declare("title", chain)]).to_string(),
            "local title = gui:WaitForChild(\"ScreenInterface\")\n\t:WaitForChild(\"LoginBoardFrame\")\n\
             \t:WaitForChild(\"LoginWindowFrame\")\n\t:WaitForChild(\"LoginButtonFrame\")\n\t:WaitForChild(\"TitleLabelText\")"
        );
        let short = child(child(global("gui"), "A"), "B");
        assert_eq!(Block(vec![declare("b", short)]).to_string(), "local b = gui:WaitForChild(\"A\"):WaitForChild(\"B\")");
    }

    /// An assigned or returned chain hangs; an `and` chain under an `or` that
    /// still overflows continues one operand per line at the same depth.
    #[test]
    fn assigned_chains_hang_their_operators() {
        let long = |name: &str| call(name, vec![string(&"v".repeat(40))]);
        let value = binary(
            binary(binary(global("enabled"), BinaryOperation::And, long("first")), BinaryOperation::And, long("second")),
            BinaryOperation::Or,
            string("0"),
        );
        let text = Block(vec![declare("label", value.clone())]).to_string();
        assert_eq!(text, format!(
            "local label = enabled\n\tand first(\"{0}\")\n\tand second(\"{0}\")\n\tor \"0\"",
            "v".repeat(40)
        ));
        let text = returned(value);
        assert!(text.starts_with("return enabled\n\tand first("), "{text}");
    }

    /// A header too long for its line puts one parameter on each line.
    #[test]
    fn parameters_too_many_for_the_line_go_one_to_a_line() {
        let header = |count: usize, variadic: bool| {
            let function = Function {
                parameters: (0..count).map(|index| local(&format!("parameterNumber{index}"))).collect(),
                parameter_annotations: (0..count).map(|index| (index % 2 == 0).then(|| "number".to_string())).collect(),
                return_annotation: Some("boolean".to_string()),
                is_variadic: variadic,
                ..Default::default()
            };
            let closure = RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: Vec::new(),
            });
            Block(vec![declare("check", closure)]).to_string()
        };
        assert_eq!(header(2, false), "local function check(parameterNumber0: number, parameterNumber1): boolean end");
        assert_eq!(
            header(6, true),
            "local function check(\n\tparameterNumber0: number,\n\tparameterNumber1,\n\tparameterNumber2: number,\n\
             \tparameterNumber3,\n\tparameterNumber4: number,\n\tparameterNumber5,\n\t...\n): boolean end"
        );
    }

    /// Printing fixes: no truncation parentheses around a backtick string, a
    /// comparison inside a comparison parenthesized, `@native` and
    /// `--!native` from the prototype flags.
    #[test]
    fn printing_fixes() {
        let interpolated = |format: &str| -> RValue {
            Select::MethodCall(MethodCall::new(string(format), "format".into(), vec![global("p")])).into()
        };
        assert_eq!(returned(interpolated("Secret %*")), "return `Secret {p}`");
        assert_eq!(returned(call("warn", vec![interpolated("Unable %*")])), "return warn(`Unable {p}`)");
        assert_eq!(returned(array(vec![interpolated("x%*")])), "return { `x{p}` }");
        assert_eq!(returned(interpolated("count: %d")), r#"return (("count: %d"):format(p))"#);
        let chained = binary(binary(global("a"), BinaryOperation::Equal, global("b")), BinaryOperation::Equal, Literal::Boolean(true).into());
        assert_eq!(returned(chained), "return (a == b) == true");
        let block = Block(vec![
            Comment::hot("native").into(),
            declare("f", closure(vec![], true)),
            declare("g", closure(vec![Return::new(vec![number(1.0)]).into()], true)),
        ]);
        assert_eq!(block.to_string(), "--!native\n@native local function f() end\n\n@native local function g()\n\treturn 1\nend");
        assert_eq!(returned(closure(vec![], true)), "return @native function() end");
    }
}
