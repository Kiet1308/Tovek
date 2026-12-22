//! Source-informed spacing where compiler line metadata survived rewriting.
//! Missing locations use formatter heuristics; line gaps cannot recover comments.
use crate::{RValue, Select, Statement, Traverse, node_origins};

#[derive(Clone, Copy, Default)]
pub struct SourceLines { first: u32, last: u32 }

impl SourceLines {
    pub fn at(line: u32) -> Self { Self { first: line, last: line } }
    pub fn of(lines: impl IntoIterator<Item = u32>) -> Self {
        let mut result = Self::default();
        for line in lines { result.merge(Self::at(line)); }
        result
    }
    pub fn known(self) -> bool { self.first != 0 }
    pub fn first(self) -> Option<u32> { self.known().then_some(self.first) }
    pub fn last(self) -> Option<u32> { self.known().then_some(self.last) }
    pub fn merge(&mut self, other: Self) {
        if !other.known() { return; }
        if !self.known() { *self = other; }
        else { self.first = self.first.min(other.first); self.last = self.last.max(other.last); }
    }
    pub fn overlaps(self, other: Self) -> bool {
        self.known() && other.known() && self.first <= other.last && other.first <= self.last
    }
    /// `self` without the lines above `start` (both known).
    pub fn starting_at(self, start: Self) -> Self {
        if !self.known() || !start.known() { return self; }
        Self { first: self.first.max(start.first), last: self.last.max(start.first) }
    }
}

impl PartialEq for SourceLines { fn eq(&self, _: &Self) -> bool { true } }
impl Eq for SourceLines {}
impl std::fmt::Debug for SourceLines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("SourceLines") }
}

/// Whether a blank line stands between two statements of a block with `lines`
/// others between them, where the lines they carry tell.
/// `start`: the line the later one starts on.
pub(crate) fn blank_between(previous: &Statement, start: Option<u32>, lines: u32) -> Option<bool> {
    let start = start?.checked_sub(lines)?;
    let end = last_line(previous, start)?;
    (start >= end).then(|| start > end + 1)
}

/// Whether the source ends the `if` `first` on a line before `next`, which is
/// no `elseif` of it then.
pub(crate) fn ended_before(first: &Statement, next: &Statement) -> bool {
    first_line(next).is_some_and(|start| last_line(first, start).is_some_and(|end| end < start))
}

/// Whether one line stands between the `if` `first` without its `end` and
/// `next`: that `end`, or a blank line above an `elseif`.
pub(crate) fn leaves_one_line(first: &Statement, next: &Statement) -> bool {
    first_line(next).is_some_and(|start| last_line(first, start).is_some_and(|end| end + 1 == start))
}

/// Whether the source has `next` where an `end` of the `if` `first` would
/// stand: as its `elseif`.
pub(crate) fn continues(first: &Statement, next: &Statement) -> bool {
    first_line(next).is_some_and(|start| last_line(first, start) == Some(start))
}

/// Whether the source has the `else` arm above the other: the condition is
/// the negation of the one written.
pub(crate) fn else_stands_first(branch: &crate::If) -> bool {
    let start = |body: &crate::Block| body.first().and_then(first_line);
    match (branch_header(branch), start(&branch.then_block.lock()), start(&branch.else_block.lock())) {
        (Some(header), Some(then), Some(otherwise)) => header < otherwise && otherwise < then,
        _ => false,
    }
}

/// The line a statement starts on. A loop's header carries no line: it stands
/// above its body.
pub(crate) fn first_line(item: &Statement) -> Option<u32> {
    let above = |body: &crate::Block| body.first().and_then(first_line).map(|line| line.saturating_sub(1));
    let header = |values: &[&RValue]| values.iter().filter_map(|item| value(item).first()).min();
    match item {
        Statement::If(node) => branch_header(node).or_else(|| above(&node.then_block.lock())),
        Statement::While(node) => header(&[&node.condition]).or_else(|| above(&node.block.lock())),
        Statement::Repeat(node) => above(&node.block.lock()),
        Statement::NumericFor(node) => header(&[&node.initial, &node.limit, &node.step]).or_else(|| above(&node.block.lock())),
        Statement::GenericFor(node) => header(&node.right.iter().collect::<Vec<_>>()).or_else(|| above(&node.block.lock())),
        item => statement(item).first(),
    }
}

/// The line a statement ends on, given the line `next` a later one starts on.
/// No instruction carries an `end` or a closing bracket: they stand on a line
/// of their own, below the last line of what they close.
fn last_line(item: &Statement, next: u32) -> Option<u32> {
    // The line the last statement of `body` ends on and `end` follows; a body
    // on its header's line is closed there.
    let closed = |body: &crate::Block, header: Option<u32>| -> Option<u32> {
        let last = body.iter().rposition(|item| !matches!(item, Statement::Comment(_)))?;
        let below = || match last.checked_sub(1) {
            Some(before) => last_line(&body[before], next).map(|line| line + 1),
            None => header.filter(|header| next <= header + 2).or(header.map(|header| header + 1)),
        };
        let end = match &body[last] {
            // No instruction carries its line.
            Statement::Break(_) | Statement::Continue(_) => below()?,
            // Nor that of a constant stored where paths meet.
            item @ Statement::Assign(_) => last_line(item, next).or_else(below)?,
            item => last_line(item, next)?,
        };
        Some(if Some(end) == header { end } else { end + 1 })
    };
    let header = first_line(item);
    match item {
        Statement::If(node) => {
            let (then, otherwise) = (node.then_block.lock(), node.else_block.lock());
            match otherwise.as_slice() {
                [] => closed(&then, header),
                // Printed as `elseif`, under the one `end`.
                [chained @ Statement::If(_)] => last_line(chained, next),
                _ => closed(&otherwise, header),
            }
        }
        Statement::While(node) => closed(&node.block.lock(), header),
        Statement::NumericFor(node) => closed(&node.block.lock(), header),
        Statement::GenericFor(node) => closed(&node.block.lock(), header),
        Statement::Repeat(node) => value(&node.condition).last().or_else(|| closed(&node.block.lock(), header)),
        item => {
            let lines = statement(item);
            let start = lines.first()?;
            let mut end = start;
            let mut include = |item: &RValue, line: u32| end = end.max(end_of(item, line, next));
            match item {
                Statement::Call(call) => {
                    include(&call.value, start);
                    let start = call.node_origin.1.last().unwrap_or(start);
                    end = end.max(end_of_list(call.arguments.iter(), &call.node_origin, start, next));
                }
                Statement::MethodCall(call) => {
                    include(&call.value, start);
                    let start = call.node_origin.1.last().unwrap_or(start);
                    end = end.max(end_of_list(call.arguments.iter(), &call.node_origin, start, next));
                }
                Statement::Assign(assign) => assign.right.iter().for_each(|item| include(item, start)),
                item => { item.visit_rvalues(&mut |item| { include(item, start); true }); }
            }
            Some(end)
        }
    }
}

/// The line a value that starts on `start` ends on.
fn end_of(item: &RValue, start: u32, next: u32) -> u32 {
    let origin = node_origins::value(item);
    let start = origin.and_then(|origin| origin.1.last()).unwrap_or(start);
    match item {
        RValue::Call(call) | RValue::Select(Select::Call(call)) =>
            end_of(&call.value, start, next).max(end_of_list(call.arguments.iter(), &call.node_origin, start, next)),
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) =>
            end_of(&call.value, start, next).max(end_of_list(call.arguments.iter(), &call.node_origin, start, next)),
        RValue::Table(table) => {
            if let Some((entries, end)) = entry_lines(table) {
                return end + u32::from(entries.starts.iter().any(|start| *start != Start::SameLine));
            }
            let end = end_of_list(table.0.iter().map(|(_, value)| value), &table.1, start, next);
            // Entries that carry no line may each have one of their own.
            let count = table.0.len() as u32;
            let spread = start + count + 1;
            if end == start && count > 0 && (count > 1 && next > spread || next == spread + 1) && table.0.iter().all(|(_, value)| leaf(value))
            { spread } else { end }
        }
        RValue::Closure(closure) => {
            let function = closure.function.lock();
            let lines = function.source_lines.starting_at(SourceLines::at(start));
            let Some(last) = lines.last() else { return start };
            let body = function.body.iter().rev().find(|item| !matches!(item, Statement::Comment(_)))
                .and_then(|item| last_line(item, next)).unwrap_or(last);
            // A function that falls off its end returns on its `end`.
            if body >= last && last != start { body + 1 } else { last }
        }
        item => {
            let mut end = start;
            item.visit_rvalues(&mut |item| { end = end.max(end_of(item, start, next)); true });
            end
        }
    }
}

/// How a part of a list starts in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    SameLine,
    Line,
    AfterBlank,
}

/// How the entries of a constructor the source wrote on several lines start,
/// and the lines their stores carry.
pub(crate) struct Entries {
    pub starts: Vec<Start>,
    pub lines: Vec<Option<u32>>,
}

pub(crate) fn entries(table: &crate::Table) -> Option<Entries> {
    let (mut entries, _) = entry_lines(table)?;
    if entries.starts.iter().all(|start| *start == Start::SameLine) { return None; }
    // Entries on several lines stand apart from the brackets.
    entries.starts[0] = Start::Line;
    Some(entries)
}

/// Whether the source puts a constructor's entries on lines of their own,
/// given the line `next` what follows it starts on.
pub(crate) fn spans_lines(table: &crate::Table, entries: Option<&Entries>, next: Option<u32>) -> Option<bool> {
    if entries.is_some() { return Some(true); }
    let start = table.1.1.first()?;
    // The stores of entries below the first line carry theirs.
    let stored = |value: &RValue| matches!(value, RValue::Local(_) | RValue::Global(_) | RValue::Index(_) | RValue::Unary(_));
    if table.0.iter().any(|(_, value)| stored(value)) { return Some(false); }
    // Constants are part of the constructor's template.
    fn constant(value: &RValue) -> bool {
        match value {
            RValue::Table(table) => table.0.iter().all(|(_, value)| constant(value)),
            value => matches!(value, RValue::Literal(_)),
        }
    }
    let next = next.filter(|next| *next > start && table.0.iter().all(|(_, value)| constant(value)))?;
    // A blank line or a comment below is all that tells one entry apart.
    let spread = table.0.len() > 1 && next - start >= table.0.len() as u32 + 2;
    // A table inside may take the lines as well.
    (!spread || table.0.iter().all(|(_, value)| matches!(value, RValue::Literal(_)))).then_some(spread)
}

/// [`entries`], and the line the last entry ends on.
fn entry_lines(table: &crate::Table) -> Option<(Entries, u32)> {
    if table.1.parts().is_empty() { return None; }
    let lines: rustc_hash::FxHashMap<u32, u32> = table.1.parts().iter().copied().collect();
    let mut items = 0;
    let lines: Vec<Option<u32>> = table.0.iter().map(|(key, _)| {
        let tag = match key {
            Some(key) => crate::Table::key_tag(key)?,
            None => {
                items += 1;
                crate::Table::item_tag(items - 1)
            }
        };
        lines.get(&tag).copied()
    }).collect();
    let mut end = table.1.1.first()?;
    // Where the entries without a line end, and whether they share one.
    let mut run = (0, false);
    let starts = table.0.iter().enumerate().map(|(index, (_, item))| {
        let next = lines.get(index + 1).copied().flatten().unwrap_or(0);
        // An entry whose store carries no line has one of its own, where the
        // lines up to the next known one are enough for that.
        let line = lines[index].or_else(|| value(item).first().filter(|line| *line >= end)).unwrap_or_else(|| {
            if index >= run.0 {
                let at = (index..lines.len()).find(|&at| lines[at].is_some());
                let next = at.and_then(|at| lines[at]);
                run = (at.unwrap_or(lines.len()), next.is_some_and(|line| line <= end + (at.unwrap_or(index) - index) as u32));
            }
            if run.1 { end } else { end + 1 }
        });
        // Below an entry that is now a local, the lines up to this one held
        // the code that computes it, moved above the constructor: no blank.
        let start = if line <= end { Start::SameLine }
            else if index > 0 && line > end + 1 && !matches!(table.0[index - 1].1, RValue::Local(_)) { Start::AfterBlank }
            else { Start::Line };
        end = end_of(item, line, next).max(end);
        start
    }).collect();
    Some((Entries { starts, lines }, end))
}

/// Whether the source writes the `return` without values ending `body`: Luau
/// also returns, on the line before, where a branch would jump to the end.
pub(crate) fn ends_in_written_return(body: &crate::Block) -> bool {
    let mut items = body.iter().rev().filter(|item| !matches!(item, Statement::Empty(_) | Statement::Comment(_)));
    let (Some(Statement::Return(ret)), Some(before)) = (items.next(), items.next()) else { return false };
    // The last one may be the function's end.
    ret.values.is_empty() && !ret.site.last && ret.node_origin.1.first()
        .is_some_and(|line| last_line(before, line).is_some_and(|end| end < line))
}

/// [`ends_in_written_return`] for a `return` with values or without: a
/// branch Luau folded into a RETURN keeps the line of the code before it.
pub(crate) fn ends_in_written_returns(body: &crate::Block) -> bool {
    let mut items = body.iter().rev().filter(|item| !matches!(item, Statement::Empty(_) | Statement::Comment(_)));
    let (Some(Statement::Return(ret)), Some(before)) = (items.next(), items.next()) else { return false };
    !ret.site.last && ret.node_origin.1.first().is_some_and(|line| last_line(before, line).is_some_and(|end| end < line))
}

/// Whether the lines tell that the `return` ending `body` is a copy of a later
/// one: one the source writes there stands below the statement before it.
pub(crate) fn ends_in_copied_return(body: &[Statement]) -> bool {
    let mut items = body.iter().rev().filter(|item| !matches!(item, Statement::Empty(_) | Statement::Comment(_)));
    let (Some(Statement::Return(ret)), Some(before)) = (items.next(), items.next()) else { return false };
    ret.node_origin.1.first().is_some_and(|line| last_line(before, line).is_some_and(|end| line <= end))
}

/// Whether a body is one simple statement on the line of its header.
fn on_line(body: &crate::Block, header: Option<u32>) -> bool {
    let [item @ (Statement::Return(_) | Statement::Call(_) | Statement::MethodCall(_) | Statement::Assign(_))] = body.as_slice()
        else { return false };
    header.is_some() && first_line(item) == header && last_line(item, 0) == header
}

/// Whether the source has `if ... then statement end` on one line.
pub(crate) fn branch_on_line(branch: &crate::If) -> bool {
    branch.else_block.lock().is_empty() && on_line(&branch.then_block.lock(), branch_header(branch))
}

/// Whether the source has `function(...) statement end` on one line.
pub(crate) fn function_on_line(closure: &crate::Closure) -> bool {
    let function = closure.function.lock();
    let header = closure.node_origin.1.first();
    header.is_some() && function.source_lines.last() == header && on_line(&function.body, header)
}

/// Whether the source starts a method call of a call's result on a line below it.
pub(crate) fn method_on_next_line(call: &crate::MethodCall) -> bool {
    let arguments = match &*call.value {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => &call.arguments,
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => &call.arguments,
        _ => return false,
    };
    // Entries without lines hide where a constructor ends.
    if !is_chained(call) || matches!(arguments.last(), Some(RValue::Table(_))) { return false; }
    let (Some(start), Some(line)) = (value(&call.value).first(), call.node_origin.1.first()) else { return false };
    line > end_of(&call.value, start, line)
}

/// The part of a method call's origin that says its receiver was a temporary
/// of a line above.
pub const RECEIVER: u32 = u32::MAX;

/// Whether the receiver of a method call was no variable.
pub fn is_chained(call: &crate::MethodCall) -> bool {
    call.node_origin.parts().iter().any(|(part, _)| *part == RECEIVER)
}

fn branch_header(branch: &crate::If) -> Option<u32> {
    condition(branch).first()
}

/// Whether a call of `item` is rebuilt.
pub(crate) fn rebuilt(item: &RValue) -> bool {
    matches!(item, RValue::Call(call) | RValue::Select(crate::Select::Call(call)) if call.is_inferred())
        || !item.visit_rvalues(&mut |child| !rebuilt(child))
}

/// The lines of a branch's condition. Those of one that is a rebuilt call are
/// its helper's.
pub(crate) fn condition(branch: &crate::If) -> SourceLines {
    let mut lines = value(&branch.condition);
    if !rebuilt(&branch.condition) {
        lines.merge(branch.node_origin.1);
    }
    lines
}

/// Lists ask for positions monotonically, sometimes repeating the
/// previous lookahead. Leave an equal key in place so duplicates always
/// resolve to the first occurrence. A table's hashed tags or merged
/// metadata may be unordered. Preserve the same rule in that case.
pub(crate) fn positions(origin: &node_origins::Origin) -> impl FnMut(usize) -> Option<u32> + '_ {
    let mut parts = origin.parts();
    let ordered = parts.is_sorted_by_key(|&(key, _)| key);
    move |index| {
        if !ordered {
            return parts.iter().find(|&&(key, _)| key as usize == index).map(|&(_, line)| line);
        }
        while let Some((&(key, line), rest)) = parts.split_first() {
            if key as usize >= index {
                return (key as usize == index).then_some(line);
            }
            parts = rest;
        }
        None
    }
}

/// Whether the source starts an argument of a call on a line of its own.
pub(crate) fn arguments_on_lines(arguments: &[RValue], origin: &node_origins::Origin) -> bool {
    let (false, Some(mut end)) = (origin.parts().is_empty(), origin.1.first()) else { return false };
    let mut line = positions(origin);
    arguments.iter().enumerate().any(|(index, argument)| {
        let start = line(index);
        let apart = start.is_some_and(|line| line > end);
        end = end_of(argument, start.unwrap_or(end), line(index + 1).unwrap_or(0)).max(start.unwrap_or(end));
        apart
    })
}

/// The line a parenthesized or bracketed list ends on.
fn end_of_list<'a>(items: impl Iterator<Item = &'a RValue>, origin: &node_origins::Origin, start: u32, next: u32) -> u32 {
    let mut first = None;
    let mut end = start;
    let mut lookup = positions(origin);
    for (index, item) in items.enumerate() {
        let line = lookup(index);
        if index == 0 { first = line; }
        end = end.max(end_of(item, line.unwrap_or(start), next));
    }
    let last = origin.parts().iter().map(|(_, line)| *line).max();
    if let Some(last) = last { end = end.max(last); }
    // Broken after the opening bracket, it closes on a line of its own.
    let broken = match first {
        Some(first) => first > start,
        None => last.is_some_and(|line| line > start),
    };
    end + u32::from(broken)
}

/// Seed new syntax only. A pending multret call keeps its earlier CALL line.
pub fn seed_value(value: &mut RValue, lines: SourceLines) {
    if leaf(value) { return; }
    if let Some(origin) = crate::node_origins::value_mut(value) {
        if !origin.1.known() { origin.1 = lines; }
    }
    value.visit_rvalues_mut(&mut |child| { seed_value(child, lines); true });
}

pub fn seed_statement(statement: &mut Statement, lines: SourceLines) {
    if let Some(origin) = crate::node_origins::statement_mut(statement) { origin.1 = lines; }
    statement.visit_lvalues_mut(&mut |left| {
        left.visit_rvalues_mut(&mut |value| { seed_value(value, lines); true })
    });
    statement.visit_rvalues_mut(&mut |value| { seed_value(value, lines); true });
}

/// A value that carries no lines and holds none that does.
fn leaf(value: &RValue) -> bool {
    matches!(value, RValue::Local(_) | RValue::Global(_) | RValue::Literal(_) | RValue::VarArg(_))
}

pub(crate) fn compound(statement: &Statement) -> bool {
    matches!(statement, Statement::If(_) | Statement::While(_) | Statement::Repeat(_)
        | Statement::NumericFor(_) | Statement::GenericFor(_))
}

pub fn statement(statement: &Statement) -> SourceLines {
    // Fresh control syntax has no reliable header/closing location. Its body
    // cannot establish where the surrounding source statement began or ended.
    if compound(statement) { return SourceLines::default(); }
    let mut result = crate::node_origins::statement(statement).map_or(SourceLines::default(), |origin| origin.1);
    statement.visit_lvalues(&mut |left| left.visit_rvalues(&mut |item| { result.merge(value(item)); true }));
    statement.visit_rvalues(&mut |item| { result.merge(value(item)); true });
    result
}

/// The lines `item` and the values inside it carry.
pub fn value(item: &RValue) -> SourceLines {
    fn visit(item: &RValue, result: &mut SourceLines) {
        if leaf(item) { return; }
        let origin = node_origins::value(item).map_or(SourceLines::default(), |origin| origin.1);
        result.merge(origin);
        if let Some(parts) = node_origins::value(item).map(node_origins::Origin::parts) {
            parts.iter().for_each(|&(_, line)| result.merge(SourceLines::at(line)));
        }
        // A function starts where it is defined (its closure's line): the
        // copies Luau inlined into it keep their helpers' lines, above it.
        if let RValue::Closure(closure) = item { result.merge(closure.function.lock().source_lines.starting_at(origin)); }
        item.visit_rvalues(&mut |child| { visit(child, result); true });
    }
    let mut result = SourceLines::default();
    visit(item, &mut result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, Call, Global};

    #[test]
    fn sparse_operand_cursor_keeps_first_hits_and_repeated_lookahead() {
        for order in [
            vec![(0, 0), (0, 7), (2, 4), (2, 1), (5, 2), (RECEIVER, 7)],
            vec![(RECEIVER, 9), (5, 2), (1, 4), (1, 9), (0, 5)],
            Vec::new(),
            (0..4000).map(|i| (2 * i, i + 1)).collect(),
        ] {
            let mut origin = node_origins::Origin::default();
            for &(key, line) in &order { origin.add_part(key, line); }
            let mut line = positions(&origin);
            for index in (0..order.len() * 2 + 6).chain([RECEIVER as usize]) {
                let expected = order.iter().find(|&&(part, _)| part as usize == index).map(|&(_, line)| line);
                assert_eq!(line(index), expected);
                assert_eq!(line(index), expected);
            }
        }
    }

    #[test]
    fn gaps_survive_copies_without_changing_semantic_equality() {
        let mut first: Statement = Call::new(Global::from("first").into(), vec![]).into();
        let original = first.clone();
        seed_statement(&mut first, SourceLines::at(2));
        assert_eq!(first, original);
        assert_eq!(format!("{first:?}"), format!("{original:?}"));
        let mut next: Statement = Call::new(Global::from("next").into(), vec![]).into();
        seed_statement(&mut next, SourceLines::at(5));
        let block = Block(vec![first.clone(), next.clone()]);
        assert_eq!(block.to_string(), "first()\n\nnext()");
        seed_statement(&mut next, SourceLines::at(3));
        assert_eq!(Block(vec![first, next]).to_string(), "first()\nnext()");
    }

    #[test]
    fn entries_without_a_line_of_their_own_share_the_one_above() {
        use crate::{Literal, Table};
        let rows = |lines: [u32; 4]| {
            let mut table = Table::new((0..4).map(|n| (None, RValue::Literal(Literal::Number(f64::from(n))))).collect());
            table.1.1 = SourceLines::at(1);
            for (index, line) in lines.into_iter().enumerate().filter(|(_, line)| *line != 0) {
                table.1.add_part(Table::item_tag(index), line);
            }
            entries(&table).unwrap().starts.iter().map(|start| if *start == Start::SameLine { ' ' } else { '/' }).collect::<String>()
        };
        assert_eq!(rows([0, 0, 2, 2]), "/ / ");
        assert_eq!(rows([0, 0, 0, 4]), "/  /");
        assert_eq!(rows([0, 0, 4, 4]), "/// ");
        assert_eq!(rows([2, 0, 0, 3]), "/  /");
    }

    #[test]
    fn locals_declared_on_one_line_stay_together() {
        use crate::{Assign, LValue, Local, RcLocal};
        let declare = |name: &str, line: u32| -> Statement {
            let local = RcLocal::new(Local::new(Some(name.to_string())));
            let mut assign = Assign::new(vec![LValue::Local(local)], vec![]);
            assign.prefix = true;
            if line != 0 { assign.node_origin.1 = SourceLines::at(line); }
            assign.into()
        };
        let body = Block(vec![declare("a", 2), declare("b", 2), declare("c", 3), declare("d", 0), declare("e", 0)]);
        assert_eq!(body.to_string(), "local a, b\nlocal c\nlocal d\nlocal e");
    }

    #[test]
    fn a_table_that_ends_an_arm_is_measured_to_the_other_arm() {
        use crate::{Literal, Return, Table};
        let number = |value| RValue::Literal(Literal::Number(value));
        let pair = || RValue::Table(Table::new(vec![(None, number(1.0)), (None, number(2.0))]));
        let text = |value: RValue, line, other, after| {
            let mut value = value;
            seed_value(&mut value, SourceLines::at(line));
            let mut last: Statement = Return::new(vec![value]).into();
            seed_statement(&mut last, SourceLines::at(line));
            let at = |name: &str, line| {
                let mut call: Statement = Call::new(Global::from(name).into(), vec![]).into();
                seed_statement(&mut call, SourceLines::at(line));
                call
            };
            let branch = crate::If::new(Global::from("c").into(), Block(vec![last]), Block(vec![at("other", other)]));
            Block(vec![branch.into(), at("after", after)]).to_string()
        };
        assert!(text(pair(), 2, 4, 20).contains("\treturn { 1, 2 }\n"));
        assert!(text(pair(), 2, 7, 20).contains("\treturn {\n\t\t1,\n"));
        // Constants on one line stay there, however deep they are.
        let nested = || RValue::Table(Table::new(vec![(None, pair()), (None, pair()), (None, pair())]));
        assert!(text(nested(), 2, 4, 20).contains("\treturn { { 1, 2 }, { 1, 2 }, { 1, 2 } }\n"));
        assert!(text(nested(), 2, 9, 20).contains("\treturn {\n"));
    }

    #[test]
    fn origin_merge_keeps_lines_even_without_diagnostic_ancestry() {
        let mut origin = crate::node_origins::Origin::default();
        origin.1 = SourceLines::at(2);
        let mut other = crate::node_origins::Origin::default();
        other.1 = SourceLines::at(8);
        origin.merge(&other);
        assert_eq!((origin.1.first(), origin.1.last()), (Some(2), Some(8)));
        assert_eq!(SourceLines::default().first(), None);
        origin.add_part(1, 9);
        origin.set_input(crate::node_origins::Input { function: "p0".into(), block: 0, statement: 0, value: None });
        assert_eq!((origin.clone().1.last(), origin.parts()), (Some(8), [(1, 9)].as_slice()));
    }
}
