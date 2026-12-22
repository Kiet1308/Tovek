//! `--style compact`: write a scalar select as a Luau if-expression.
//!
//! ```lua
//! local mode                          local mode = if flag then "a" else "b"
//! if flag then mode = "a" else    =>
//!     mode = "b" end
//! ```
//!
//! Every arm of the `if` chain must be exactly one assignment of one value to
//! the same local. A select with a value-exact boolean idiom is written as that
//! idiom (`c and t`, `not c or t`) instead. The expression evaluates the conditions in the same order
//! and then exactly one arm, which the assignment truncates to one value just
//! like each arm's own assignment did, so `false`/`nil` and every effect keep
//! their order. A chain without a final `else` only folds into the local's
//! declaration, where the missing arm is the declared `nil`.
//!
//! Arms stay statements when a value is a function or table literal, or when
//! the expression would not fit on one readable line.

use crate::{Block, LValue, Literal, LocalRw, RValue, RcLocal, Statement, Traverse};
use crate::deinline_safety::CaptureSafety;
use crate::functions::Marked;
mod return_chain;

/// Longest one-line if-expression (condition and arms) this style writes.
const MAX_WIDTH: usize = 90;
/// Longest declaration any select with an `else` becomes.
const ONE_LINE: usize = 100;
/// Longest `if ... elseif ...` chain folded into one expression.
const MAX_ARMS: usize = 4;

pub fn compact_conditionals(block: &mut Block) {
    let safety = CaptureSafety::captures(block);
    rewrite(block, true, Place::default(), Some(&safety), None);
}

/// Default presentation: two atomic arms in a value position, at most 72
/// columns including the assignment/return and four columns per indent.
pub fn readable_conditionals(block: &mut Block) {
    // Only a select among the statements makes another.
    let marked = crate::functions::marked(block, holds_select);
    if marked.is_empty() {
        return;
    }
    // A shared function is told by its owners.
    crate::functions::unowned(block, |block| {
        let safety = CaptureSafety::captures(block);
        rewrite(block, false, Place::default(), Some(&safety), Some(&marked));
    });
}

/// Whether [`compact_block`] finds a select in one function's statements.
fn holds_select(block: &Block) -> bool {
    block.0.iter().enumerate().any(|(index, statement)| {
        let mut found = matches!(statement, Statement::If(_)) && (return_chain::candidate(&block[index..])
            || returned_select(statement, block.0.get(index + 1)).is_some()
            || block.0.get(index + 1).is_some_and(|next| returned_choice(statement, next).is_some()) || {
            let declared = index.checked_sub(1).and_then(|previous| bare_declaration(&block.0[previous]));
            let target = declared.clone().or_else(|| first_assigned_local(statement));
            target.is_some_and(|target| select_value(statement, &target, declared.is_some(), 0, declared.is_some()).is_some())
        });
        crate::functions::child_blocks(statement, &mut |child| found = found || holds_select(child));
        found
    })
}

/// Where a block stands.
#[derive(Clone, Copy, Default)]
struct Place {
    depth: usize,
    /// In a function or a loop. Luau shares a closure among the runs of its
    /// literal only where all it captures is made once, outside of both.
    again: bool,
}

impl Place {
    fn deeper(self, by: usize) -> Self {
        Self { depth: self.depth + by, ..self }
    }

    fn repeated(self) -> Self {
        Self { again: true, ..self }
    }
}

/// `marked`: the functions to rewrite; all of them unless given.
fn rewrite(block: &mut Block, compact: bool, place: Place, safety: Option<&CaptureSafety>, marked: Option<&Marked>) {
    for statement in &mut block.0 {
        compact_nested(statement, compact, place, safety, marked);
    }
    compact_block(block, compact, place, safety);
}

fn compact_nested(statement: &Statement, compact: bool, place: Place, safety: Option<&CaptureSafety>, marked: Option<&Marked>) {
    // shortcut: charge possible multiline groups even when they stay flat;
    // use the formatter's exact layout if these conservative skips matter.
    let value_place = place.deeper(usize::from(!compact && match statement {
        Statement::Call(call) => call.arguments.len() > 1,
        Statement::MethodCall(call) => call.arguments.len() > 1,
        Statement::Return(ret) => ret.values.len() > 1,
        _ => false,
    }));
    statement.visit_rvalues(&mut |value| { compact_nested_value(value, compact, value_place, safety, marked); true });
    statement.visit_lvalues(&mut |left| left.visit_rvalues(&mut |value| {
        compact_nested_value(value, compact, value_place, safety, marked); true
    }));
    // Shared blocks can print at different depths, just like shared function bodies.
    let rewrite_child = |child: &triomphe::Arc<parking_lot::Mutex<Block>>, place: Place| {
        if compact || triomphe::Arc::strong_count(child) == 1 {
            rewrite(&mut child.lock(), compact, place.deeper(1), safety, marked);
        }
    };
    match statement {
        Statement::If(r#if) => {
            rewrite_child(&r#if.then_block, place);
            // An `elseif` that assigns what the arm above does is one select
            // with it, or stays the statement it is.
            let chained = !compact && first_assigned_local(statement).is_some_and(|target| {
                matches!(&r#if.else_block.lock().0[..], [nested @ Statement::If(_)]
                    if first_assigned_local(nested).is_some_and(|other| other == target))
            });
            if chained {
                let otherwise = r#if.else_block.lock();
                compact_nested(&otherwise.0[0], compact, place, safety, marked);
            } else {
                rewrite_child(&r#if.else_block, place);
            }
        }
        Statement::While(r#while) => rewrite_child(&r#while.block, place.repeated()),
        Statement::Repeat(repeat) => rewrite_child(&repeat.block, place.repeated()),
        Statement::NumericFor(numeric_for) => rewrite_child(&numeric_for.block, place.repeated()),
        Statement::GenericFor(generic_for) => rewrite_child(&generic_for.block, place.repeated()),
        _ => {}
    }
}

fn compact_nested_value(value: &RValue, compact: bool, place: Place, safety: Option<&CaptureSafety>, marked: Option<&Marked>) {
    if let RValue::Closure(closure) = value {
        if marked.is_some_and(|marked| marked.get(&closure.function.0).is_none()) { return; }
        // shortcut: shared bodies keep statements; use a maximum-depth census if more compaction is needed.
        if !compact && triomphe::Arc::strong_count(&closure.function.0) > 1 { return; }
        rewrite(&mut closure.function.lock().body, compact, place.deeper(1).repeated(), safety, marked);
        return;
    }
    let child_place = place.deeper(usize::from(!compact && match value {
        // Tables increase the formatter's indentation even when their fields stay flat.
        RValue::Table(_) => true,
        RValue::Call(call) | RValue::Select(crate::Select::Call(call)) => call.arguments.len() > 1,
        RValue::MethodCall(call) | RValue::Select(crate::Select::MethodCall(call)) => call.arguments.len() > 1,
        RValue::Binary(binary) => matches!(binary.operation, crate::BinaryOperation::And | crate::BinaryOperation::Or),
        _ => false,
    }));
    value.visit_rvalues(&mut |child| { compact_nested_value(child, compact, child_place, safety, marked); true });
}

fn compact_block(block: &mut Block, compact: bool, place: Place, safety: Option<&CaptureSafety>) {
    let depth = place.depth;
    let mut index = 0;
    while index < block.0.len() {
        let Statement::If(_) = &block.0[index] else {
            index += 1;
            continue;
        };
        if !compact && let Some(choice) = return_chain::choice(&block[index..])
            && lays_out(&choice, depth) {
            block.truncate(index);
            block.push(choice);
            break;
        }
        if !compact && let Some((value, consumes_next, truncates)) = returned_select(&block.0[index], block.0.get(index + 1)) {
            let replacement: Statement = value.into();
            if readable_width(&replacement, depth) || truncates && lays_out(&replacement, depth) {
                block.0[index] = replacement;
                if consumes_next { block.0.remove(index + 1); }
                // It may be the last arm of another.
                index = index.saturating_sub(1);
                if !matches!(block.0[index], Statement::If(_)) { index += 1; }
                continue;
            }
        }
        if !compact && index + 2 == block.0.len()
            && let Some(choice) = returned_choice(&block.0[index], &block.0[index + 1])
            && readable_width(&choice, depth)
        {
            block.truncate(index);
            block.push(choice);
            break;
        }
        // `local x` directly before the chain: the missing arm is its `nil`.
        let declared = index
            .checked_sub(1)
            .and_then(|previous| bare_declaration(&block.0[previous]));
        // A single assignment can make a captured binding look immutable.
        // Keep the stores where Luau may then share the closure, unless
        // another write in this function survives the fold, e.g. a swap in
        // the following loop.
        let captured = declared.as_ref().zip(safety).is_some_and(|(target, safety)| !safety.uncaptured(target));
        if let (Some(target), Some(safety)) = (declared.as_ref(), safety)
            && captured && (compact || !place.again)
        {
            let targets = rustc_hash::FxHashSet::from_iter([target.clone()]);
            if !safety.complete() || !block.0[index + 1..].iter().any(|stmt| {
                crate::inline_temps::statement_writes_any_local(stmt, &targets)
            }) {
                index += 1;
                continue;
            }
        }
        // Luau loads the nil of a `local x`; where none is loaded, the source
        // had an `if` expression. One of two arms that fits a line says in one
        // what the statement says in six.
        let loads_nil = declared.as_ref().is_some_and(|local| local.0.lock().4.declared_nil
            || !block.0[index - 1].as_assign().unwrap().right.is_empty());
        let one_line = !compact && loads_nil;
        if one_line && !has_else(&block.0[index]) { index += 1; continue; }
        let target = declared.clone().or_else(|| first_assigned_local(&block.0[index]));
        let Some(target) = target else {
            index += 1;
            continue;
        };
        let Some(value) = select_value(&block.0[index], &target, declared.is_some(), 0, compact || declared.is_some()) else {
            index += 1;
            continue;
        };
        if let (Some(local), Some(safety)) = (declared.as_ref(), safety)
            && index > 0 && !loads_nil
            && let Some(store) = direct_field_store(&block.0, index, local, &value, safety, depth)
        {
            block.0[index - 1] = store;
            block.0.drain(index..=index + 1);
            continue;
        }
        let readable = readable_select(&value, declared.is_some())
            || declared.is_some() && guarded_callback(&block[index], &value);
        let complete = !compact && declared.as_ref().is_some_and(|local| !local.0.lock().4.lowered)
            && has_else(&block.0[index]);
        let mut assign = crate::Assign::new(vec![LValue::Local(target)], vec![value]);
        assign.prefix = declared.is_some();
        let fits = if compact { fits_one_line(&assign.right[0]) }
            else if complete && width(&assign.clone().into(), depth).is_some_and(|width| width <= ONE_LINE) { true }
            else if one_line || !readable { false }
            else if declared.is_some() { lays_out(&assign.clone().into(), depth) }
            else { readable_width(&assign.clone().into(), depth) };
        if !fits {
            index += 1;
            continue;
        }
        if declared.is_some() {
            let declaration = block.0[index - 1].as_assign_mut().unwrap();
            declaration.right = assign.right;
            block.0.remove(index);
            if captured { continue; }
            if one_line && returned_at_once(block, index - 1) { break; }
            let stored = stored_at_once(block, index - 1, safety);
            index -= if stored == 0 { taken_where_read(block, index - 1, depth, safety) } else { stored };
        } else {
            block.0[index] = assign.into();
            index += 1;
        }
    }
}

fn stable_address(index: &crate::Index, safety: &CaptureSafety) -> bool {
    let stable = |value: &RValue| match value {
        RValue::Local(local) => safety.stable_register(local),
        RValue::Literal(_) => true,
        _ => false,
    };
    stable(&index.left) && stable(&index.right)
}

/// A single-line selection can be written directly to a field if every
/// operand of the target address is stable across the test and both arms.
/// Moving a getter, a computed key or a mutable cell here would evaluate
/// it before the branch and could change the destination.
fn direct_field_store(
    stmts: &[Statement], at: usize, local: &RcLocal, value: &RValue,
    safety: &CaptureSafety, depth: usize,
) -> Option<Statement> {
    let RValue::IfExpression(select) = value else { return None };
    let Statement::Assign(store) = stmts.get(at + 1)? else { return None };
    let ([LValue::Index(index)], [RValue::Local(read)]) = (&store.left[..], &store.right[..]) else { return None };
    if read != local || store.parallel || store.prefix || store.compound || local.has_source_binding()
        || !safety.uncaptured(local) || !stable_address(index, safety)
        || !matches!(&*index.right, RValue::Literal(Literal::String(_)))
        || index.left.as_local() == Some(local) {
        return None;
    }
    let line = store.node_origin.1.first()?;
    let Statement::If(branch) = &stmts[at] else { return None };
    let mut aligned = false;
    for arm in [&branch.then_block, &branch.else_block] {
        let arm = arm.lock();
        let [only] = arm.0.as_slice() else { return None };
        let source = crate::source_lines::statement(only);
        if source.known() {
            if source.first() != Some(line) || source.last() != Some(line) { return None; }
            aligned = true;
        } else if !matches!(only, Statement::Assign(assign) if matches!(&assign.right[..], [RValue::Literal(_)])) {
            return None;
        }
    }
    if !aligned { return None; }
    let method = |arm: &RValue| matches!(arm, RValue::MethodCall(_) | RValue::Select(crate::Select::MethodCall(_)));
    if !(method(&select.then_value) && atomic(&select.else_value)
        || atomic(&select.then_value) && method(&select.else_value)) { return None; }
    let mentions = |s: &Statement| s.any_local_read(&mut |v| v == local)
        || s.any_local_write(&mut |v| v == local);
    for stmt in &stmts[at + 2..] {
        if mentions(stmt) { return None; }
        let mut found = false;
        crate::functions::child_blocks(stmt, &mut |child| found |= child.any_statement(&mut |s| mentions(s)));
        if found { return None; }
    }
    let mut replacement = store.clone();
    replacement.right[0] = value.clone();
    let replacement: Statement = replacement.into();
    lays_out(&replacement, depth).then_some(replacement)
}

/// `local v = if ...` and `return v`, where `v` says nothing: the value is
/// what returns.
fn returned_at_once(block: &mut Block, at: usize) -> bool {
    let [Statement::Assign(declaration), Statement::Return(ret)] = &mut block.0[at..] else { return false };
    let Some(local) = declaration.left[0].as_local() else { return false };
    if !crate::inline_temps::is_numbered(&local.0.lock())
        || !matches!(&ret.values[..], [RValue::Local(read)] if read == local)
    {
        return false;
    }
    ret.values = std::mem::take(&mut declaration.right);
    block.0.remove(at);
    true
}

/// How often `statements` read `local`, for a declaration that goes where the
/// one read is. What else needs it counts as two: a read that may run again or
/// not at all, and an assignment, which without it is one to a global.
fn uses(statements: &[Statement], local: &RcLocal) -> usize {
    let mentions = |statement: &Statement| statement.any_local_read(&mut |read| read == local)
        || statement.any_local_write(&mut |written| written == local);
    statements.iter().map(|statement| {
        let mut uses = 0;
        statement.any_local_read(&mut |read| { uses += usize::from(read == local); false });
        if statement.any_local_write(&mut |written| written == local) { uses += 2; }
        crate::functions::child_blocks(statement, &mut |child| if child.any_statement(&mut |statement| mentions(statement)) { uses += 2; });
        uses
    }).sum()
}

/// `local k = #t + 1; local v = if ...; t[k] = v` on the line of the store is
/// `t[#t + 1] = if ...`: Luau evaluates the key before the value. How many
/// declarations went.
fn stored_at_once(block: &mut Block, at: usize, safety: Option<&CaptureSafety>) -> usize {
    let generated = |local: &RcLocal| !local.has_source_binding() && !local.preserve_binding();
    let declared = |statement: &Statement| match statement {
        Statement::Assign(assign) if assign.prefix && !assign.parallel => match (&assign.left[..], &assign.right[..]) {
            ([LValue::Local(local)], [value]) if generated(local) => Some((local.clone(), value.clone(), assign.node_origin.1)),
            _ => None,
        },
        _ => None,
    };
    let Some((value_local, value, _)) = declared(&block.0[at]) else { return 0 };
    let Some(Statement::Assign(store)) = block.0.get(at + 1) else { return 0 };
    let ([LValue::Index(index)], [RValue::Local(stored)]) = (&store.left[..], &store.right[..]) else { return 0 };
    if !safety.is_some_and(|safety| stable_address(index, safety)) { return 0; }
    let key = at.checked_sub(1).and_then(|before| declared(&block.0[before]))
        .filter(|(key, _, lines)| matches!(&*index.right, RValue::Local(read) if read == key)
            && lines.first().is_some_and(|line| store.node_origin.1.first() == Some(line)));
    let used_once = |local: &RcLocal| uses(&block.0[at + 1..], local) == 1;
    if *stored != value_local || !used_once(&value_local) || index.left.any_local_read(&mut |read| *read == value_local) {
        return 0;
    }
    let mut store = store.clone();
    store.right = vec![value];
    let mut removed = 1;
    if let Some((key, key_value, _)) = key && used_once(&key) {
        let LValue::Index(index) = &mut store.left[0] else { unreachable!() };
        *index.right = key_value;
        removed += 1;
    }
    block.0[at + 1] = store.into();
    block.0.drain(at + 1 - removed..at + 1);
    removed
}

/// `local v = if ...` read once by the next statement, after values that run
/// no code, on the lines of that statement: the value goes where it is read
/// (`UDim2.new(0, if c then a else b, 0, 0)`). How many declarations went.
fn taken_where_read(block: &mut Block, at: usize, depth: usize, safety: Option<&CaptureSafety>) -> usize {
    let Some(Statement::Assign(declaration)) = block.0.get(at) else { return 0 };
    let ([LValue::Local(local)], [value @ RValue::IfExpression(_)]) = (&declaration.left[..], &declaration.right[..]) else { return 0 };
    if local.has_source_binding() || local.preserve_binding() { return 0; }
    let Some(next) = block.0.get(at + 1) else { return 0 };
    // This walk reasons about RHS operands only. An indexed store has an
    // earlier address evaluation and belongs to stored_at_once.
    if matches!(next, Statement::Assign(a) if a.left.iter().any(|t| matches!(t, LValue::Index(_)))) {
        return 0;
    }
    let lines = crate::source_lines::value(value);
    let statement_lines = crate::source_lines::statement(next);
    let within = lines.first().zip(statement_lines.first()).zip(statement_lines.last())
        .is_some_and(|((line, first), last)| first <= line && line <= last);
    if !within || uses(&block.0[at + 1..], local) != 1 { return 0; }
    let value = value.clone();
    // What is read before a value that runs code must read the same after it:
    // `v + (if c then 0 else f())`, where `f` stores into `v`, does not.
    // shortcut: a metamethod that does so is not looked for.
    let runs = calls(&value);
    let fixed = |operand: &RValue| !runs || match operand {
        RValue::Literal(_) => true,
        RValue::Local(read) => safety.is_some_and(|safety| safety.stable_register(read)),
        operand => crate::deinline_safety::library_import(operand),
    };
    let mut replaced = next.clone();
    let mut reads = 0;
    let mut pure = true;
    let mut found = false;
    replaced.visit_rvalues_mut(&mut |operand| {
        evaluated(operand, local, &value, &fixed, &mut reads, &mut pure, &mut found);
        true
    });
    let text = Block(vec![replaced.clone()]).to_string();
    let fits = text.lines().all(|line| line.trim_start().chars().count() + (depth + line.len() - line.trim_start_matches('\t').len()) * 4 <= 120);
    if reads != 1 || !pure || !fits { return 0; }
    block.0[at + 1] = replaced;
    block.0.remove(at);
    1
}

/// Whether `value` calls what may store into a variable: any function but
/// `typeof` and those of `math`.
fn calls(value: &RValue) -> bool {
    use crate::Select;
    let pure = |callee: &RValue| match callee {
        RValue::Global(global) => matches!(&global.0[..], b"typeof" | b"type"),
        RValue::Index(index) => matches!(&*index.left, RValue::Global(library) if library.0 == b"math"),
        _ => false,
    };
    match value {
        RValue::Closure(_) => false,
        RValue::Call(call) | RValue::Select(Select::Call(call)) if !pure(&call.value) => true,
        RValue::MethodCall(_) | RValue::Select(Select::MethodCall(_)) => true,
        value => !value.visit_rvalues(&mut |child| !calls(child)),
    }
}

/// Visits `operand` in the order Luau evaluates it, putting `value` where it
/// reads `local`; `pure` while what runs before reads nothing that may run
/// code, and is `fixed` whatever the value runs.
fn evaluated(operand: &mut RValue, local: &RcLocal, value: &RValue, fixed: &dyn Fn(&RValue) -> bool, reads: &mut usize, pure: &mut bool, found: &mut bool) {
    if let RValue::Local(read) = operand && read == local {
        *reads += 1;
        *found = true;
        *operand = value.clone();
        return;
    }
    let simple = match operand {
        RValue::Literal(_) | RValue::Local(_) | RValue::Global(_) => true,
        RValue::Index(index) => matches!(*index.left, RValue::Global(_) | RValue::Local(_)) && matches!(*index.right, RValue::Literal(_)),
        _ => false,
    };
    if !*found && !simple && !matches!(operand, RValue::Call(_) | RValue::MethodCall(_) | RValue::Select(_) | RValue::Table(_)) {
        // Its operands first, then the operation itself.
        operand.visit_rvalues_mut(&mut |inner| { evaluated(inner, local, value, fixed, reads, pure, found); true });
        if !*found { *pure = false; }
        return;
    }
    if simple {
        if !*found && !fixed(operand) { *pure = false; }
        return;
    }
    operand.visit_rvalues_mut(&mut |inner| { evaluated(inner, local, value, fixed, reads, pure, found); true });
    // A call runs after its operands.
    if !*found && matches!(operand, RValue::Call(_) | RValue::MethodCall(_) | RValue::Select(_)) { *pure = false; }
}

/// `local x` or `local x = nil`, one target.
fn bare_declaration(statement: &Statement) -> Option<RcLocal> {
    let Statement::Assign(assign) = statement else { return None };
    if !assign.prefix || assign.parallel || assign.left.len() != 1 {
        return None;
    }
    if !(assign.right.is_empty() || matches!(assign.right.as_slice(), [RValue::Literal(Literal::Nil)])) {
        return None;
    }
    assign.left[0].as_local().cloned()
}

fn first_assigned_local(statement: &Statement) -> Option<RcLocal> {
    let Statement::If(r#if) = statement else { return None };
    let then_block = r#if.then_block.lock();
    let [Statement::Assign(assign)] = then_block.0.as_slice() else { return None };
    assign.left.first().and_then(LValue::as_local).cloned()
}

/// The if-expression equivalent to this `if` chain assigning `target`, or
/// `None` when any arm is not exactly `target = value`.
fn select_value(statement: &Statement, target: &RcLocal, else_is_nil: bool, depth: usize, compact: bool) -> Option<RValue> {
    let Statement::If(r#if) = statement else { return None };
    if depth >= if compact { MAX_ARMS } else { 1 }
        || else_is_nil && r#if.condition.values_read().contains(&target)
    {
        return None;
    }
    // `else_is_nil`: the chain folds into the target's declaration.
    let then_value = arm_value(&r#if.then_block.lock(), target, else_is_nil, compact)?;
    let else_block = r#if.else_block.lock();
    let else_value = match else_block.0.as_slice() {
        [] if else_is_nil && compact => RValue::Literal(Literal::Nil),
        [] => return None,
        [nested @ Statement::If(_)] => select_value(nested, target, else_is_nil, depth + 1, compact)?,
        _ => arm_value(&else_block, target, else_is_nil, compact)?,
    };
    Some(crate::conditional_expressions::select_expression(r#if.condition.clone(), then_value, else_value))
}

/// The value of an arm that is exactly `target = value`. Folded into the
/// declaration `local target = ...`, a value reading `target` would read an
/// outer binding instead (`Assign::reads_own_target`).
fn arm_value(block: &Block, target: &RcLocal, into_declaration: bool, compact: bool) -> Option<RValue> {
    let [Statement::Assign(assign)] = block.0.as_slice() else { return None };
    if assign.prefix || assign.parallel || assign.left.len() != 1 || assign.right.len() != 1 {
        return None;
    }
    if assign.left[0].as_local() != Some(target) || into_declaration && assign.reads_own_target() {
        return None;
    }
    let value = &assign.right[0];
    (if compact { !contains_closure(value) } else { atomic(value) }).then(|| value.clone())
}

/// A single-line optional transformation in a fresh scalar declaration.
/// The local used as fallback is also the callback's first argument.
fn guarded_callback(statement: &Statement, value: &RValue) -> bool {
    let (Statement::If(branch), RValue::IfExpression(node)) = (statement, value) else { return false };
    let (RValue::Local(callback), RValue::Local(input)) = (&*node.condition, &*node.else_value) else { return false };
    let (RValue::Call(call) | RValue::Select(crate::Select::Call(call))) = &*node.then_value else { return false };
    if call.value.as_local() != Some(callback)
        || !matches!(call.arguments.first(), Some(RValue::Local(arg)) if arg == input) {
        return false;
    }
    let test = crate::source_lines::condition(branch);
    let result = crate::source_lines::value(value);
    test.known() && test.first() == test.last()
        && test.first() == result.first() && test.last() == result.last()
}

/// Keep ordinary calls in their branches. Preserve the layout of arithmetic,
/// builtin calls and recovered helpers in declarations. A recovered call
/// carries its annotation on the declaration. Short circuits are separate.
fn readable_select(value: &RValue, declaration: bool) -> bool {
    let RValue::IfExpression(node) = value else { return true };
    let readable_arm = |arm: &RValue| {
        atomic(arm) || match arm {
            RValue::Binary(binary) => declaration || binary.operation.is_comparator(),
            RValue::Call(call) | RValue::Select(crate::Select::Call(call)) => {
                declaration && (call.rebuilt.is_some() || call.builtin_fastcall.is_some())
            }
            _ => false,
        }
    };
    readable_arm(&node.then_value) && readable_arm(&node.else_value)
}

fn atomic(value: &RValue) -> bool {
    match value {
        RValue::Literal(_) | RValue::Local(_) | RValue::Global(_) => true,
        RValue::Index(index) => atomic(&index.left) && matches!(*index.right, RValue::Literal(_)),
        _ => false,
    }
}

/// Whether a `return` gives one value, whatever its value gives.
fn one_value(ret: &crate::Return) -> bool {
    matches!(ret.values.as_slice(), [value] if !matches!(value, RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_)))
}

/// The `return` of one value that `statement` and perhaps the one `following`
/// are, whether it is, and whether a call in them shows it.
fn returned_select(statement: &Statement, following: Option<&Statement>) -> Option<(crate::Return, bool, bool)> {
    let Statement::If(branch) = statement else { return None; };
    let arm = |block: &Block| {
        let [Statement::Return(ret)] = block.0.as_slice() else { return None; };
        one_value(ret).then(|| ret.clone())
    };
    let yes = arm(&branch.then_block.lock())?;
    let otherwise = branch.else_block.lock();
    let (no, consumes_next, chained) = if otherwise.0.is_empty() {
        let Statement::Return(ret) = following? else { return None; };
        if !one_value(ret) { return None; }
        (ret.clone(), true, matches!(ret.values[..], [RValue::IfExpression(_)]))
    } else if let [nested @ Statement::If(_)] = otherwise.0.as_slice() {
        returned_select(nested, following)?
    } else { (arm(&otherwise)?, false, false) };
    // The arms of one `return if` load the same register.
    if yes.site.differs(no.site) && yes.site.register != no.site.register { return None; }
    // `return f()` hands on every result: one of a call is a value's.
    let truncated = yes.site.differs(no.site) && [&yes, &no].iter().any(|ret| matches!(ret.values[..], [RValue::Select(_)]));
    // They share its line, or have one each below the condition's.
    let lines = (yes.node_origin.1.first(), no.node_origin.1.first());
    if let (Some(first), Some(second)) = lines
        && !truncated && first != second && !(second == first + 1 && branch.node_origin.1.last().is_some_and(|line| line < first))
    {
        return None;
    }
    let written = yes.site.differs(no.site);
    let one_line = written && lines.0.is_some() && lines.0 == lines.1 && branch.node_origin.1.last().is_none_or(|line| Some(line) == lines.0);
    if !one_line && !truncated && !chained && !(atomic(&yes.values[0]) && atomic(&no.values[0])) { return None; }
    // `return p < 1` returns once.
    let boolean = |ret: &crate::Return| matches!(ret.values[..], [RValue::Literal(Literal::Boolean(_))]);
    if written && !one_line && boolean(&yes) && boolean(&no) && crate::is_boolean(&branch.condition) { return None; }
    let (site, [yes, no]) = (yes.site, [yes, no].map(|mut ret| crate::untruncated(ret.values.remove(0))));
    // `and` and `or` return once.
    let value = if written {
        crate::IfExpression::new(branch.condition.clone(), yes, no).into()
    } else {
        crate::conditional_expressions::select_expression(branch.condition.clone(), yes, no)
    };
    if !truncated && !chained && !readable_select(&value, false) { return None; }
    Some((crate::Return { site, ..crate::Return::new(vec![value]) }, consumes_next, truncated || chained || one_line))
}

/// Whether evaluating `value` runs no code and raises nothing: `x == nil` asks
/// no `__eq`, which takes two tables.
fn runs_nothing(value: &RValue) -> bool {
    use crate::{BinaryOperation::*, UnaryOperation};
    let plain = |value: &RValue| matches!(value, RValue::Literal(Literal::Nil | Literal::Boolean(_) | Literal::Number(_) | Literal::String(_)));
    match value {
        RValue::Binary(binary) => match binary.operation {
            Equal | NotEqual if !plain(&binary.left) && !plain(&binary.right) => false,
            Equal | NotEqual | And | Or => runs_nothing(&binary.left) && runs_nothing(&binary.right),
            _ => crate::is_total_pure(value),
        },
        RValue::Unary(unary) if unary.operation == UnaryOperation::Not => runs_nothing(&unary.value),
        value => crate::is_total_pure(value),
    }
}

/// `local list = if wrap then { item } else item` and `return id, list`: Luau
/// returns from each arm. The one `return` is on a line below the test, or on
/// its line; where it stands for a jump there, it has the line of the test.
fn returned_choice(statement: &Statement, following: &Statement) -> Option<Statement> {
    let (Statement::If(branch), Statement::Return(no)) = (statement, following) else { return None };
    let then_block = branch.then_block.lock();
    let [Statement::Return(yes)] = then_block.0.as_slice() else { return None };
    let (test, jumped, line) = (branch.node_origin.1.last()?, yes.node_origin.1.last()?, no.node_origin.1.last()?);
    if !branch.else_block.lock().0.is_empty() || test > line || jumped != line && (jumped != test || line != test + 1)
        || yes.values.len() != no.values.len() || yes.values.len() < 2
        || [yes, no].iter().any(|ret| matches!(ret.values.last(), Some(RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_))))
        || !runs_nothing(&branch.condition)
    {
        return None;
    }
    let mut differs = yes.values.iter().zip(&no.values).enumerate().filter(|(_, (yes, no))| yes != no);
    let (at, (first, second)) = differs.next()?;
    // The others are read before the test now.
    if differs.next().is_some() || yes.values.iter().enumerate().any(|(index, value)| index != at && !matches!(value, RValue::Local(_) | RValue::Literal(_))) {
        return None;
    }
    let mut values = yes.values.clone();
    values[at] = crate::IfExpression::from_scalar_arms(branch.condition.clone(), first.clone(), second.clone()).into();
    Some(crate::Return { node_origin: yes.node_origin.clone(), site: yes.site, ..crate::Return::new(values) }.into())
}

/// One line, or one per keyword of the `if` expression, and those of a
/// value it spans.
fn lays_out(statement: &Statement, depth: usize) -> bool {
    let mut text = String::new();
    let preview = Block(vec![statement.clone()]);
    if crate::formatter::Formatter::format_at_depth(&preview, &mut text, Default::default(), depth).is_err() {
        return false;
    }
    text.lines().enumerate().all(|(index, line)| {
        let indent = line.len() - line.trim_start_matches('\t').len();
        let line = line.trim_start();
        line.chars().count() + indent * 4 <= 120
            && (index == 0 || indent > depth + 1 || line.starts_with([')', '}', ']'])
                || ["then ", "elseif ", "else "].iter().any(|keyword| line.starts_with(keyword)))
    })
}

fn readable_width(statement: &Statement, depth: usize) -> bool {
    width(statement, depth).is_some_and(|width| width <= 72)
}

/// The columns a statement of one line takes.
fn width(statement: &Statement, depth: usize) -> Option<usize> {
    // A block preview also emits the mandatory inferred-call site comment.
    let text = Block(vec![statement.clone()]).to_string();
    (!text.contains('\n')).then(|| text.chars().count() + depth * 4)
}

/// Whether an `if` ends in an `else`.
fn has_else(statement: &Statement) -> bool {
    matches!(statement, Statement::If(branch) if matches!(branch.else_block.lock().0.as_slice(),
        [only] if !matches!(only, Statement::If(_)) || has_else(only)))
}

fn contains_closure(value: &RValue) -> bool {
    match value {
        RValue::Closure(_) => true,
        _ => !value.visit_rvalues(&mut |child| !contains_closure(child)),
    }
}

fn fits_one_line(value: &RValue) -> bool {
    let text = value.to_string();
    text.len() <= MAX_WIDTH && !text.contains('\n')
}

#[cfg(test)]
mod tests {
    use super::compact_conditionals;
    use crate::{Assign, Binary, BinaryOperation, Block, Call, Global, If, LValue, Literal, Local, RValue, RcLocal};

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn value(local: &RcLocal) -> RValue {
        RValue::Local(local.clone())
    }

    fn string(text: &str) -> RValue {
        RValue::Literal(Literal::String(text.as_bytes().to_vec()))
    }

    fn assign(target: &RcLocal, value: RValue) -> crate::Statement {
        Assign::new(vec![LValue::Local(target.clone())], vec![value]).into()
    }

    fn declare(target: &RcLocal) -> crate::Statement {
        let mut declaration = Assign::new(vec![LValue::Local(target.clone())], vec![]);
        declaration.prefix = true;
        declaration.into()
    }

    fn selector_callback(field_width: usize) -> RValue {
        let parameter = local("c");
        let condition = crate::Index::new(value(&parameter), string(&"x".repeat(field_width))).into();
        crate::Closure { node_origin: Default::default(), upvalues: vec![],
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                parameters: vec![parameter],
                body: Block(vec![If::new(condition,
                    Block(vec![crate::Return::new(vec![Literal::Boolean(false).into()]).into()]),
                    Block(vec![crate::Return::new(vec![Literal::Nil.into()]).into()])).into()]),
                ..Default::default()
            }))) }.into()
    }

    /// `local key = "count"`, `t[key] = v` and `key = {}` in a function that
    /// shares its variables: without the declaration the last is a global's.
    #[test]
    fn a_declaration_stays_for_a_later_assignment_however_deep() {
        let key = local("key");
        let read = || crate::Return::new(vec![value(&key)]).into();
        let nested = |statement: crate::Statement| crate::Statement::from(If::new(Global::from("a").into(),
            Block(vec![If::new(Global::from("b").into(), Block(vec![statement]), Block::default()).into()]), Block::default()));
        assert_eq!(super::uses(&[read()], &key), 1);
        for other in [assign(&key, string("x")), nested(assign(&key, string("x"))), nested(read())] {
            assert!(super::uses(&[read(), other], &key) > 1);
        }
        assert_eq!(super::uses(&[nested(assign(&local("other"), string("x")))], &key), 0);
    }

    #[test]
    fn moving_a_select_never_overtakes_a_dynamic_store_address() {
        for getter_in_key in [false, true] {
            let result = local("v");
            let object = local("object");
            let call = || RValue::Call(Call::new(Global::from("effect").into(), vec![]));
            let (base, key) = if getter_in_key { (value(&object), call()) } else { (call(), string("field")) };
            let target = crate::Index::new(base, key);
            let mut block = Block(vec![
                declare(&result),
                If::new(Global::from("choose").into(), Block(vec![assign(&result, call())]),
                    Block(vec![assign(&result, string("fallback"))])).into(),
                Assign::new(vec![target.into()], vec![value(&result)]).into(),
            ]);
            compact_conditionals(&mut block);
            assert_eq!(block.len(), 2, "{block}");
            assert!(matches!(block[1], crate::Statement::Assign(ref a)
                if a.right[0].as_local() == Some(&result)), "{block}");
        }
    }

    #[test]
    fn captured_result_of_a_select_stays_mutable_when_assigned_again() {
        let mode = local("mode");
        let closure = crate::Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                body: Block(vec![crate::Return::new(vec![value(&mode)]).into()]),
                ..Default::default()
            }))),
            upvalues: vec![crate::Upvalue::Ref(mode.clone())],
        };
        let mut block = Block(vec![
            declare(&mode),
            If::new(
                Global::from("flag").into(),
                Block(vec![assign(&mode, string("a"))]),
                Block(vec![assign(&mode, string("b"))]),
            ).into(),
            If::new(
                Global::from("replace").into(),
                Block(vec![assign(&mode, string("later"))]),
                Block::default(),
            ).into(),
            crate::Return::new(vec![closure.into()]).into(),
        ]);
        super::readable_conditionals(&mut block);
        assert_eq!(block.0.len(), 3, "{block}");
        assert_eq!(block.0[0].as_assign().unwrap().right.len(), 1);
        assert!(matches!(block.0[1], crate::Statement::If(_)));
    }

    #[test]
    fn declaration_and_chain_become_one_if_expression() {
        let flag = local("flag");
        let other = local("other");
        let mode = local("mode");
        let mut block = Block(vec![
            declare(&mode),
            If::new(value(&flag), Block(vec![assign(&mode, string("a"))]), Block(vec![
                If::new(value(&other), Block(vec![assign(&mode, string("b"))]), Block::default()).into(),
            ])).into(),
        ]);
        compact_conditionals(&mut block);
        assert_eq!(block.to_string(), "local mode = if flag then \"a\" elseif other then \"b\" else nil");
    }

    #[test]
    fn reassignment_with_calls_keeps_order_in_one_expression() {
        let flag = local("flag");
        let total = local("total");
        let call = |name: &str| -> RValue {
            Call::new(RValue::Global(Global(name.as_bytes().to_vec())),
                vec![Binary::new(value(&total), RValue::Literal(Literal::Number(2.0)), BinaryOperation::Mul).into()]).into()
        };
        let mut block = Block(vec![
            If::new(value(&flag), Block(vec![assign(&total, call("double"))]),
                Block(vec![assign(&total, call("halve"))])).into(),
        ]);
        compact_conditionals(&mut block);
        assert_eq!(block.to_string(), "total = if flag then double(total * 2) else halve(total * 2)");
    }

    /// `local mode; if flag then mode = describe(mode) ...`: in `local mode =
    /// if flag then describe(mode) ...` the read would name an outer `mode`.
    /// As a reassignment the read keeps its variable and the chain folds.
    #[test]
    fn value_reading_the_declared_target_stays_a_statement() {
        let flag = local("flag");
        let mode = local("mode");
        let describe = || -> RValue { Call::new(RValue::Global(Global(b"describe".to_vec())), vec![value(&mode)]).into() };
        let chain = || -> crate::Statement {
            If::new(value(&flag), Block(vec![assign(&mode, describe())]), Block(vec![assign(&mode, string("b"))])).into()
        };
        let mut block = Block(vec![declare(&mode), chain()]);
        compact_conditionals(&mut block);
        assert_eq!(block.0.len(), 2, "{block}");
        let mut block = Block(vec![chain()]);
        compact_conditionals(&mut block);
        assert_eq!(block.to_string(), "mode = if flag then describe(mode) else \"b\"");
    }

    #[test]
    fn missing_else_without_declaration_stays_a_statement() {
        let flag = local("flag");
        let mode = local("mode");
        let mut block = Block(vec![
            If::new(value(&flag), Block(vec![assign(&mode, string("a"))]), Block::default()).into(),
        ]);
        compact_conditionals(&mut block);
        assert!(block.to_string().starts_with("if flag then"));
    }

    /// A select with an `else` that fits a line is one value, whatever its
    /// arms call and whichever lines its source had.
    #[test]
    fn a_short_select_is_one_value_whatever_its_lines() {
        use crate::source_lines::SourceLines;
        for case in ["same", "changed_callback", "other_input", "no_lines", "split", "nil_decl"] {
            let (check, input, dest) = (local("transform"), local("item"), local("id"));
            let callee = if case == "changed_callback" { Global::from("f").into() } else { value(&check) };
            let arg = if case == "other_input" { Global::from("x").into() } else { value(&input) };
            let mut call = Call::new(callee, vec![arg]);
            call.node_origin.1 = SourceLines::at(if case == "split" { 43 } else { 42 });
            let mut choice = If::new(value(&check), Block(vec![assign(&dest, call.into())]),
                Block(vec![assign(&dest, value(&input))]));
            if case != "no_lines" { choice.node_origin.1 = SourceLines::at(42); }
            if case == "nil_decl" { dest.0.lock().4.declared_nil = true; }
            let mut block = Block(vec![declare(&dest), choice.into()]);
            super::readable_conditionals(&mut block);
            assert_eq!(block.0.len(), 1, "{case}: {block}");
            assert_eq!(block.to_string().contains("local id = if transform then transform(item) else item"),
                !matches!(case, "changed_callback" | "other_input"), "{case}: {block}");
        }
    }

    #[test]
    fn a_declared_select_of_one_line_is_one_value() {
        for (name, after) in [
            ("v2", "return if flag then first() else \"b\""),
            ("size", "local size = if flag then first() else \"b\"\nreturn size"),
        ] {
            let dest = local(name);
            dest.0.lock().4.declared_nil = true;
            let select = |other: crate::Statement| If::new(Global::from("flag").into(),
                Block(vec![assign(&dest, Call::new(Global::from("first").into(), vec![]).into())]), Block(vec![other])).into();
            let returned = || crate::Return::new(vec![value(&dest)]).into();
            let mut block = Block(vec![declare(&dest), select(assign(&dest, string("b"))), returned()]);
            super::readable_conditionals(&mut block);
            assert_eq!(block.to_string(), after);
            // An `elseif` that fits is one value too; one too long for the
            // line stays statements.
            let mut block = Block(vec![declare(&dest), select(select(assign(&dest, string("b")))), returned()]);
            super::readable_conditionals(&mut block);
            assert!(block.to_string().contains(" = if flag then first() elseif flag then first() else \"b\"")
                || block.to_string().starts_with("return if flag then first() elseif"), "{block}");
            let mut block = Block(vec![declare(&dest), select(assign(&dest, string(&"b".repeat(90)))), returned()]);
            super::readable_conditionals(&mut block);
            assert_eq!(block.0.len(), 3, "{block}");
        }
    }

    #[test]
    fn default_selects_only_two_atomic_arms() {
        let flag = local("flag");
        let mode = local("mode");
        let chain = |right| If::new(value(&flag), Block(vec![assign(&mode, string("a"))]),
            Block(vec![assign(&mode, right)])).into();
        let mut block = Block(vec![declare(&mode), chain(string("b"))]);
        super::readable_conditionals(&mut block);
        assert_eq!(block.to_string(), "local mode = if flag then \"a\" else \"b\"");
        let mut block = Block(vec![chain(Call::new(Global::from("effect").into(), vec![]).into())]);
        super::readable_conditionals(&mut block);
        assert!(matches!(block.0[0], crate::Statement::If(_)));
    }

    #[test]
    fn a_short_select_of_calls_is_one_value_before_a_constructor() {
        let choice = local("choice");
        let side = |name: &str| assign(&choice, Call::new(Global::from(name).into(), vec![]).into());
        let make = || Block(vec![
            declare(&choice),
            If::new(Global::from("flag").into(), Block(vec![side("first")]), Block(vec![side("second")])).into(),
            crate::Return::new(vec![crate::Table::new(vec![(None, value(&choice))]).into()]).into(),
        ]);
        let mut branches = make();
        super::readable_conditionals(&mut branches);
        assert_eq!(branches.to_string(), "local choice = if flag then first() else second()\nreturn { choice }");

        let mut compact = make();
        compact_conditionals(&mut compact);
        assert!(compact.to_string().contains("if flag then first() else second()"));
    }

    #[test]
    fn shared_source_line_does_not_force_arithmetic_into_a_return_select() {
        let arm = |address, n| {
            let ratio = Binary::new(Literal::Number(n).into(), Literal::Number(0.0).into(), BinaryOperation::Div);
            let mut ret = crate::Return::new(vec![ratio.into()]);
            ret.site.address = address;
            ret.node_origin.1 = crate::source_lines::SourceLines::at(1);
            Block(vec![ret.into()])
        };
        let mut block = Block(vec![If::new(Global::from("flag").into(), arm(1, 1.0), arm(2, -1.0)).into()]);
        super::readable_conditionals(&mut block);
        assert!(matches!(block.0[0], crate::Statement::If(_)));
    }

    #[test]
    fn default_width_includes_target_and_indentation() {
        let flag = local("flag");
        let mode = local("mode");
        let chain = || If::new(value(&flag), Block(vec![assign(&mode, string("a"))]),
            Block(vec![assign(&mode, string(&"b".repeat(107)))])).into();
        let mut root = Block(vec![declare(&mode), chain()]);
        super::readable_conditionals(&mut root);
        assert_eq!(root.to_string().lines().count(), 3);
        assert_eq!(root.0.len(), 1);
        let mut nested = Block(vec![declare(&mode), chain()]);
        let safety = super::CaptureSafety::captures(&nested);
        super::rewrite(&mut nested, false, super::Place { depth: 2, ..Default::default() }, Some(&safety), None);
        assert_eq!(nested.0.len(), 2, "indentation counts toward the line budget");
        // The source declared it before the branches.
        mode.0.lock().4.declared_nil = true;
        let mut declared = Block(vec![declare(&mode), chain()]);
        super::readable_conditionals(&mut declared);
        assert_eq!(declared.0.len(), 2);
    }

    #[test]
    fn default_width_includes_rebuilt_call_comments() {
        let mut condition = Call::new(Global::from("predicate").into(), vec![]);
        condition.rebuilt = Some(crate::call_origins::Kind::StatementDeinline);
        let mut block = Block(vec![If::new(condition.into(),
            Block(vec![crate::Return::new(vec![string("accepted")]).into()]),
            Block(vec![crate::Return::new(vec![string("refused")]).into()])).into()]);
        super::readable_conditionals(&mut block);
        assert!(matches!(block.0[0], crate::Statement::If(_)));
        assert!(block.to_string().contains("-- inferred equivalent call"));
    }

    #[test]
    fn default_width_includes_expression_indentation_around_closures() {
        for context in 0..8 {
            for short in [false, true] {
                let width = if short { 1 } else if context == 0 { 29 } else { 33 };
                let callback = selector_callback(width);
                let long = || string(&"p".repeat(150));
                let table = |name: &str, value| crate::Table::new(vec![(Some(string(name)), value)]).into();
                let statement = match context {
                    0 => crate::Return::new(vec![table("outer", table("callback", callback))]).into(),
                    1 => Call::new(Global::from("consume").into(), vec![long(), callback]).into(),
                    2 => crate::MethodCall::new(Global::from("receiver").into(), "consume".into(), vec![long(), callback]).into(),
                    3 => assign(&local("result"), crate::Select::Call(Call::new(Global::from("consume").into(), vec![long(), callback])).into()),
                    4 => assign(&local("result"), crate::Select::MethodCall(crate::MethodCall::new(
                        Global::from("receiver").into(), "consume".into(), vec![long(), callback])).into()),
                    5 => crate::Return::new(vec![long(), callback]).into(),
                    6 => Assign::new(vec![crate::Index::new(Global::from("registry").into(), table("callback", callback)).into()],
                        vec![Literal::Nil.into()]).into(),
                    _ => crate::Return::new(vec![Binary::new(Global::from("p".repeat(150).as_str()).into(),
                        callback, BinaryOperation::Or).into()]).into(),
                };
                let mut block = Block(vec![statement]);
                super::readable_conditionals(&mut block);
                crate::inline_temps::collect_closures_in_statement(&block.0[0], &mut |closure| {
                    let folded = matches!(closure.function.lock().body.0[0], crate::Statement::Return(_));
                    assert_eq!(folded, short, "context {context}: {block}");
                });
                let text = block.to_string();
                for line in text.lines().filter(|line| line.contains("return if ")) {
                    let columns: usize = line.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
                    assert!(columns <= 72, "context {context}: {columns} columns: {line}");
                }
            }
        }
    }

    #[test]
    fn default_shared_callback_does_not_commit_to_its_shallowest_indentation() {
        for shared in [false, true] {
            let shallow = selector_callback(29);
            let deep = if shared { shallow.clone() } else { selector_callback(29) };
            let table = |value| crate::Table::new(vec![(Some(string("nested")), value)]).into();
            let mut block = Block(vec![crate::Return::new(vec![
                Call::new(shallow, vec![]).into(), table(table(deep)),
            ]).into()]);
            super::readable_conditionals(&mut block);
            let mut folded = Vec::new();
            crate::inline_temps::collect_closures_in_statement(&block.0[0], &mut |closure| {
                folded.push(matches!(closure.function.lock().body.0[0], crate::Statement::Return(_)));
            });
            assert_eq!(folded, [!shared, false], "{block}");
        }
    }

    #[test]
    fn default_shared_block_does_not_commit_to_its_shallowest_indentation() {
        for shared in [false, true] {
            let selector = || Block(vec![If::new(
                crate::Index::new(Global::from("c").into(), string(&"x".repeat(33))).into(),
                Block(vec![crate::Return::new(vec![Literal::Boolean(false).into()]).into()]),
                Block(vec![crate::Return::new(vec![Literal::Nil.into()]).into()])).into()]);
            let shallow = If::new(Global::from("first").into(), selector(), Block::default());
            let mut deep = If::new(Global::from("second").into(), Block::default(), Block::default());
            deep.then_block = if shared { shallow.then_block.clone() }
                else { triomphe::Arc::new(parking_lot::Mutex::new(selector())) };
            let mut block = Block(vec![shallow.into(), crate::While::new(Global::from("loop").into(),
                Block(vec![deep.into(), crate::Break {}.into()])).into()]);
            super::readable_conditionals(&mut block);
            let shallow_folded = matches!(block.0[0].as_if().unwrap().then_block.lock().0[0], crate::Statement::Return(_));
            assert_eq!(shallow_folded, !shared, "{block}");
            let deep_folded = matches!(block.0[1].as_while().unwrap().block.lock().0[0]
                .as_if().unwrap().then_block.lock().0[0], crate::Statement::Return(_));
            assert!(!deep_folded, "{block}");
            for line in block.to_string().lines().filter(|line| line.contains("return if ")) {
                let columns: usize = line.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
                assert!(columns <= 72, "{columns} columns: {line}");
            }
        }
    }

    #[test]
    fn default_returns_preserve_false_nil_and_multret_arity() {
        let ret = |value| crate::Return::new(vec![value]).into();
        let mut block = Block(vec![If::new(Global::from("flag").into(),
            Block(vec![ret(Literal::Boolean(false).into())]), Block::default()).into(), ret(Literal::Nil.into())]);
        super::readable_conditionals(&mut block);
        assert_eq!(block.to_string(), "return if flag then false else nil");
        let mut block = Block(vec![If::new(Global::from("flag").into(),
            Block(vec![ret(Call::new(Global::from("many").into(), vec![]).into())]),
            Block(vec![ret(Literal::Nil.into())])).into()]);
        super::readable_conditionals(&mut block);
        assert!(matches!(block.0[0], crate::Statement::If(_)), "a call can return multiple values");
    }

    #[test]
    fn declaration_condition_must_not_read_the_new_binding() {
        for compact in [false, true] {
            let mode = local("mode");
            let mut block = Block(vec![declare(&mode), If::new(value(&mode),
                Block(vec![assign(&mode, string("a"))]), Block(vec![assign(&mode, string("b"))])).into()]);
            let safety = (!compact).then(|| super::CaptureSafety::captures(&block));
            super::rewrite(&mut block, compact, super::Place::default(), safety.as_ref(), None);
            assert_eq!(block.0.len(), 2, "folding would bind the condition to an outer mode");
        }
    }

    #[test]
    fn default_keeps_captured_declaration_writes_after_freshness_repair() {
        for by_reference in [false, true] {
            for captured_target in [false, true] {
                let mode = local("mode");
                let captured = if captured_target { mode.clone() } else { local("other") };
                let closure = crate::Closure {
                    node_origin: Default::default(),
                    function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                        body: Block(vec![crate::Return::new(vec![value(&captured)]).into()]),
                        ..Default::default()
                    }))),
                    upvalues: vec![if by_reference { crate::Upvalue::Ref(captured) } else { crate::Upvalue::Copy(captured) }],
                };
                let mut block = Block(vec![declare(&mode), If::new(Global::from("flag").into(),
                    Block(vec![assign(&mode, string("a"))]), Block(vec![assign(&mode, string("b"))])).into(),
                    crate::Return::new(vec![closure.into()]).into()]);
                super::readable_conditionals(&mut block);
                assert_eq!(block.0.len(), if captured_target { 3 } else { 2 });
                assert_eq!(block.0[0].as_assign().unwrap().right.is_empty(), captured_target,
                    "a captured branch result must keep its writes: {block}");
            }
        }
    }

    #[test]
    fn incomplete_capture_census_keeps_declaration_writes() {
        let mode = local("mode");
        let mut block = Block(vec![declare(&mode), If::new(Global::from("flag").into(),
            Block(vec![assign(&mode, string("a"))]), Block(vec![assign(&mode, string("b"))])).into()]);
        let safety = super::CaptureSafety::exhausted_for_tests();
        super::rewrite(&mut block, false, super::Place::default(), Some(&safety), None);
        assert_eq!(block.0.len(), 2);
        assert!(block.0[0].as_assign().unwrap().right.is_empty());
    }
}
