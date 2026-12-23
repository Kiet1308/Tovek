//! Plan a single printed statement at a time. All decisions use the
//! original block: no trial rendering or mutation of expression owners.
//! A group still identifies its final source statement (site comments)
//! and every preceding declaration it represents (source maps).
use crate::{
    Assign, BinaryOperation, Block, Closure, Comment, LValue, Literal, RValue, RcLocal, Select,
    Statement, node_origins::Origin,
};
use itertools::Itertools;

mod table_hints;
pub(crate) use table_hints::TableHints;

#[derive(Clone, Copy)]
pub(crate) struct Definition<'a> {
    pub name: &'a LValue,
    pub closure: &'a Closure,
    pub declaration: &'a Origin,
}

pub(crate) enum Form<'a> {
    Original,
    Trailing(&'a Comment),
    Function(Definition<'a>),
    /// Several statements of the block as one.
    Joined(Assign),
}

pub(crate) struct Item<'a> {
    pub last: &'a Statement,
    pub form: Form<'a>,
    pub breaks: u8,
    pub next_line: Option<u32>,
    pub header: bool,
    /// The next statement starts with `(`.
    pub before_parenthesis: bool,
}

pub(crate) struct Statements<'a> {
    body: &'a Block,
    outer_line: Option<u32>,
    here: usize,
    next_code: usize,
    known: (usize, Option<u32>),
}

impl<'a> Statements<'a> {
    pub fn new(body: &'a Block, outer_line: Option<u32>) -> Self {
        Self {
            body,
            outer_line,
            here: 0,
            next_code: 0,
            known: (usize::MAX, None),
        }
    }

    // Monotone even for a run of thousands of comments. Use the same
    // successor for a group separator and its closing-line hint.
    fn following(&mut self, from: usize) -> usize {
        self.next_code = self.next_code.max(from);
        while matches!(self.body.get(self.next_code), Some(Statement::Comment(_))) {
            self.next_code += 1;
        }
        self.next_code
    }

    fn line(&mut self, at: usize) -> Option<u32> {
        if self.known.0 != at {
            self.known = (at, crate::source_lines::first_line(&self.body[at]));
        }
        self.known.1
    }
}

impl<'a> Iterator for Statements<'a> {
    type Item = Item<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        let start = self.here;
        let body = self.body;
        let statement = body.get(start)?;
        if start != 0
            && let Statement::Comment(comment) = statement
            && comment.trailing
        {
            self.here += 1;
            return Some(Item {
                last: statement,
                form: Form::Trailing(comment),
                breaks: 0,
                next_line: None,
                header: false,
                before_parenthesis: false,
            });
        }
        let breaks = if start == 0 {
            0
        } else {
            let next = self.following(start);
            1 + u8::from(wants_blank_line(body, start, next, &mut |i| self.line(i)))
        };
        let (width, form) = if let Some(definition) = local_function(body, start) {
            (2, Form::Function(definition))
        } else if let Some(shift) = local_shift(&body[start..]) {
            (shift.left.len(), Form::Joined(shift))
        } else if let Some(names) = local_names(&body[start..]) {
            (names.left.len(), Form::Joined(names))
        } else {
            (1, Form::Original)
        };
        self.here += width;
        let last = &body[self.here - 1];
        let next = self.following(self.here);
        let next_line = if next < body.len() {
            self.line(next)
        } else {
            self.outer_line.and_then(|line| line.checked_sub(1))
        };
        let before_parenthesis = !matches!(last, Statement::Comment(_))
            && body
                .get(next)
                .is_some_and(statement_starts_with_parenthesis);
        Some(Item {
            last,
            form,
            breaks,
            next_line,
            header: has_header_line(last),
            before_parenthesis,
        })
    }
}

/// Only the same local can be in scope for a recursive local function.
/// Borrow its existing body and retain the origin of the bare declaration.
fn local_function(block: &[Statement], at: usize) -> Option<Definition<'_>> {
    let Statement::Assign(declaration) = &block[at] else {
        return None;
    };
    let [LValue::Local(local)] = declaration.left.as_slice() else {
        return None;
    };
    let Statement::Assign(store) = block.get(at + 1)? else {
        return None;
    };
    let ([name @ LValue::Local(target)], [RValue::Closure(closure)]) =
        (&store.left[..], &store.right[..])
    else {
        return None;
    };
    (declares_nil(declaration) && !store.prefix && target == local).then_some(Definition {
        name,
        closure,
        declaration: &declaration.node_origin,
    })
}

/// The Luau compound-assignment operator for a binary operation, or `None` for
/// operations that have no compound form (the comparisons and `and`/`or`).
pub(crate) fn compound_assignment_operator(operation: BinaryOperation) -> Option<&'static str> {
    Some(match operation {
        BinaryOperation::Add => "+=",
        BinaryOperation::Sub => "-=",
        BinaryOperation::Mul => "*=",
        BinaryOperation::Div => "/=",
        BinaryOperation::IDiv => "//=",
        BinaryOperation::Mod => "%=",
        BinaryOperation::Pow => "^=",
        BinaryOperation::Concat => "..=",
        BinaryOperation::Equal
        | BinaryOperation::NotEqual
        | BinaryOperation::LessThanOrEqual
        | BinaryOperation::GreaterThanOrEqual
        | BinaryOperation::LessThan
        | BinaryOperation::GreaterThan
        | BinaryOperation::And
        | BinaryOperation::Or => return None,
    })
}

/// True when the assignment LHS and the binary's left operand denote the SAME
/// storage location and can be safely collapsed into a compound assignment.
///
/// * `LValue::Local(t)` matches `RValue::Local(t)` by id-based handle equality —
///   no re-evaluation is possible, so this is unconditionally safe.
/// * `LValue::Global(g)` matches `RValue::Global(g)`: both spellings read the
///   global once, before the right operand, and write it once.
/// * `LValue::Index(i)` matches `RValue::Index(j)` when the two indexes are
///   structurally identical AND both the base and key are [`pure_repeatable`].
///   Compound `t.k op= e` evaluates base+key once; the expanded form evaluates
///   them twice, so they coincide only when re-evaluation is unobservable.
fn compound_assign_target_matches(target: &LValue, binary_left: &RValue) -> bool {
    match (target, binary_left) {
        (LValue::Local(t), RValue::Local(l)) => t == l,
        // Both spellings read the global once before the right operand and
        // write it once (GETGLOBAL, op, SETGLOBAL).
        (LValue::Global(t), RValue::Global(g)) => t == g,
        (LValue::Index(lhs), RValue::Index(rhs)) => {
            pure_repeatable(&lhs.left) && pure_repeatable(&lhs.right) && lhs == rhs
        }
        _ => false,
    }
}

/// Whether `assign` prints as `target op= value` (see `format_assign`).
pub(crate) fn prints_as_compound(assign: &Assign) -> bool {
    !assign.prefix
        && !assign.parallel
        && assign.left.len() == 1
        && assign.right.len() == 1
        && matches!(&assign.right[0], RValue::Binary(binary)
            if compound_assignment_operator(binary.operation).is_some()
                // A `compound` assignment's base is evaluated once and must
                // never be expanded (`compound_bases`).
                && (assign.compound || compound_assign_target_matches(&assign.left[0], binary.left.as_ref())))
}

/// Whether an index base/key can be repeated without observing any operation
/// between its evaluations. A field read can invoke __index; arithmetic, length
/// and unary operators can invoke metamethods or throw. Bytecode type hints are
/// not proofs that either evaluation is pure, so only local/literal leaves are
/// accepted here. This predicate does not classify general expression purity.
fn pure_repeatable(rvalue: &RValue) -> bool {
    matches!(rvalue, RValue::Local(_) | RValue::Literal(_))
}

/// Locals without a value that the source declares on one line.
fn local_names(statements: &[Statement]) -> Option<Assign> {
    let bare = |statement: &Statement| match statement {
        Statement::Assign(assign) if assign.left.len() == 1 && declares_nil(assign) => assign.node_origin.1.first(),
        _ => None,
    };
    let line = bare(statements.first()?)?;
    let mut width = 0;
    let count = statements
        .iter()
        .take_while(|statement| {
            let Statement::Assign(assign) = statement else { return false };
            width += assign.left.iter().map(|name| name.to_string().len() + 2).sum::<usize>();
            width <= 88 && bare(statement) == Some(line)
        })
        .count();
    // The last of them may belong to the function after it.
    let count = count - usize::from(count > 1 && local_function(statements, count - 1).is_some());
    if count < 2 {
        return None;
    }
    let mut names = Assign::new(Vec::new(), Vec::new());
    names.prefix = true;
    for statement in &statements[..count] {
        if let Statement::Assign(assign) = statement {
            names.left.extend(assign.left.iter().cloned());
            names.node_origin.merge(&assign.node_origin);
        }
    }
    Some(names)
}

/// Read each source before its first write, so a chain of local copies
/// can print as a short tuple assignment. Reject cycles and shadowing.
pub(crate) fn local_shift(statements: &[Statement]) -> Option<Assign> {
    const MIN: usize = 4;
    const MAX: usize = 6;
    if statements.len() < MIN {
        return None;
    }

    fn copy(statement: &Statement) -> Option<(&RcLocal, &RcLocal)> {
        let Statement::Assign(a) = statement else {
            return None;
        };
        if a.prefix || a.compound || a.parallel || a.node_origin.1.known() {
            return None;
        }
        let ([LValue::Local(dst)], [RValue::Local(src)]) = (&a.left[..], &a.right[..]) else {
            return None;
        };
        Some((dst, src))
    }

    let (first, _) = copy(&statements[0])?;
    let mut chain = [first; MAX + 1];
    let mut count = 0;
    for stmt in statements.iter().take(MAX) {
        let Some((dst, src)) = copy(stmt) else { break };
        if dst != chain[count] || chain[..=count].contains(&src) {
            break;
        }
        count += 1;
        chain[count] = src;
    }
    if count < MIN {
        return None;
    }
    let names = chain[..=count].iter().map(|l| l.to_string()).collect_vec();
    let mut width = 0;
    for i in 1..=count {
        width += names[i - 1].len() + names[i].len() + if i == 1 { 3 } else { 4 };
        if width > 88 || names[..i].contains(&names[i]) {
            count = i - 1;
            break;
        }
    }
    if count < MIN {
        return None;
    }
    let mut combined = Assign::new(
        chain[..count]
            .iter()
            .map(|l| LValue::Local((*l).clone()))
            .collect(),
        chain[1..=count]
            .iter()
            .map(|l| RValue::Local((*l).clone()))
            .collect(),
    );
    for stmt in &statements[..count] {
        if let Statement::Assign(a) = stmt {
            combined.node_origin.merge(&a.node_origin);
        }
    }
    Some(combined)
}

// (function() end)()
// (function() end)[1]
pub(crate) fn should_wrap_left_rvalue(value: &RValue) -> bool {
    // A format call can be printed as a backtick literal, which is not a
    // prefix expression in Luau. Classify the emitted syntax, not just
    // the original Select::MethodCall node.
    if matches!(value, RValue::Select(Select::MethodCall(call))
        if call.method == "format" && matches!(call.value.as_ref(), RValue::Literal(Literal::String(_))))
    {
        return true;
    }
    !matches!(
        value,
        RValue::Local(_)
            | RValue::Global(_)
            | RValue::Index(_)
            | RValue::Select(Select::Call(_) | Select::MethodCall(_))
    )
}

/// Whether this expression, printed as the prefix a statement starts
/// with (a callee, a method receiver, an assigned table), begins with
/// `(`: it is wrapped itself, or so is the expression it indexes or
/// calls (`(a or b).x.y = 3`). Luau would read such a line as arguments
/// to the line before.
fn prefix_starts_with_parenthesis(value: &RValue) -> bool {
    should_wrap_left_rvalue(value)
        || match value {
            RValue::Index(index) => prefix_starts_with_parenthesis(&index.left),
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                call.group_callee || prefix_starts_with_parenthesis(&call.value)
            }
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                prefix_starts_with_parenthesis(&method_call.value)
            }
            _ => false,
        }
}

fn statement_starts_with_parenthesis(statement: &Statement) -> bool {
    match statement {
        Statement::Call(call) => call.group_callee || prefix_starts_with_parenthesis(&call.value),
        Statement::MethodCall(method_call) => prefix_starts_with_parenthesis(&method_call.value),
        Statement::Assign(assign) if !assign.prefix => assign
            .left
            .first()
            .and_then(LValue::as_index)
            .is_some_and(|index| prefix_starts_with_parenthesis(&index.left)),
        _ => false,
    }
}

// Statements that span multiple lines read better with blank lines around
// them. Control-flow blocks and function definitions qualify.
fn is_block_statement(statement: &Statement) -> bool {
    match statement {
        Statement::If(_)
        | Statement::While(_)
        | Statement::Repeat(_)
        | Statement::NumericFor(_)
        | Statement::GenericFor(_) => true,
        Statement::Assign(assign) => assign.right.iter().any(|r| matches!(r, RValue::Closure(_))),
        _ => false,
    }
}

// Separate large statements from their neighbours with a blank line, but
// keep comments attached to the statement they document: a leading
// comment takes the blank line that statement would get, and nothing
// separates it from the statement.
fn wants_blank_line(
    block: &Block,
    index: usize,
    next: usize,
    start: &mut impl FnMut(usize) -> Option<u32>,
) -> bool {
    // A trailing comment sits on the line of the statement before it.
    let mut at = index - 1;
    while at > 0 && matches!(&block[at], Statement::Comment(comment) if comment.trailing) {
        at -= 1;
    }
    let prev = &block[at];
    if matches!(prev, Statement::Comment(_)) {
        return false;
    }
    next < block.len() && {
        // A bare declaration with no line of its own stands above what
        // the block goes on with.
        let bare = |at: usize| {
            matches!(&block[at], Statement::Assign(assign)
            if declares_nil(assign) && !assign.node_origin.1.known())
        };
        if bare(next)
            && next + 1 < block.len()
            && !bare(next + 1)
            && let Some(blank) = crate::source_lines::blank_between(prev, start(next + 1), 1)
        {
            return blank;
        }
        crate::source_lines::blank_between(prev, start(next), 0)
            .unwrap_or_else(|| is_block_statement(prev) || is_block_statement(&block[next]))
    }
}

/// A statement whose own values print on a header line (`if ... then`,
/// `while ... do`, `for ... do`) ahead of its block.
fn has_header_line(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::If(_)
            | Statement::While(_)
            | Statement::NumericFor(_)
            | Statement::GenericFor(_)
    )
}

/// Luau compiles `local x = nil` as `local x`, the usual spelling.
pub(crate) fn declares_nil(assign: &Assign) -> bool {
    assign.prefix
        && assign.right.len() <= assign.left.len()
        && assign
            .right
            .iter()
            .all(|value| matches!(value, RValue::Literal(Literal::Nil)))
}

/// Whether `statement`, as printed, ends in a token a following `(`
/// would continue as a call: a name (`continue` too, which Luau may read
/// as one), `)` or `]`; not a keyword, a number, a string, `}`. Read off
/// the tree, never by printing it: a block ends in `end` however deep.
pub(crate) fn statement_may_continue(statement: &Statement) -> bool {
    match statement {
        Statement::If(_)
        | Statement::While(_)
        | Statement::NumericFor(_)
        | Statement::GenericFor(_) => false,
        Statement::Repeat(repeat) => rvalue_may_continue(&repeat.condition),
        // `local a, b` ends a name list, which no call continues.
        Statement::Assign(assign) => assign.right.last().is_some_and(rvalue_may_continue),
        Statement::Return(r#return) => r#return.values.last().is_some_and(rvalue_may_continue),
        Statement::Break(_) | Statement::Label(_) | Statement::Comment(_) | Statement::Empty(_) => {
            false
        }
        _ => true,
    }
}

/// [`statement_may_continue`] for the expression a statement ends
/// with; an operand the formatter parenthesizes ends in `)`.
fn rvalue_may_continue(value: &RValue) -> bool {
    match value {
        // `(0 / 0)`, `-(0 / 0)`; other numbers end in a digit.
        RValue::Literal(Literal::Number(number)) => number.is_nan(),
        RValue::Literal(Literal::Vector(..) | Literal::VectorD(..)) => true,
        RValue::Literal(_) | RValue::Table(_) | RValue::Closure(_) | RValue::VarArg(_) => false,
        RValue::Unary(unary) => unary.group() || rvalue_may_continue(&unary.value),
        RValue::Binary(binary) => binary.right_group() || rvalue_may_continue(&binary.right),
        _ => true,
    }
}
