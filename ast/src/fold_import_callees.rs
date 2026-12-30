//! Luau may fetch the callee before evaluating its arguments. In a
//! replaceable environment those arguments can change what the same
//! lookup returns. Reassemble calls in evaluation order. Only the stable
//! library profile may move a lookup across unrelated statements.
use crate::{Block, LValue, RValue, RcLocal, Select, Statement, Traverse};

mod argument;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Imports {
    Stable,
    Ordered,
    OrderedUngrouped,
    LiteralNumbers,
}

/// For callers with the historical, fixed-library environment contract.
pub fn fold_import_callees(body: &mut Block) {
    fold(body, Imports::Stable)
}

/// The caller can replace a global outside this module. Its lookup must
/// stay before every argument and every intervening effect.
pub fn fold_ordered_import_callees(body: &mut Block) {
    fold(body, Imports::Ordered)
}

/// Readability opt-in: fold single-use constant import aliases without wrapping
/// call targets in `(fn)(...)` grouping parens.
pub fn fold_ordered_import_callees_ungrouped(body: &mut Block) {
    fold(body, Imports::OrderedUngrouped)
}

fn fold(body: &mut Block, imports: Imports) {
    // Every fold starts at an alias read once.
    if !crate::functions::any(body, |body| holds_alias(&body.0)) {
        return;
    }
    let census = crate::deinline_safety::CaptureSafety::new(body);
    if census.dynamic_environment() {
        return;
    }
    crate::functions::each_inner_first(body, |body| { block(&mut body.0, &census, false, imports); });
}

/// Whether [`block`] finds an alias to fold in one function's statements.
fn holds_alias(stmts: &[Statement]) -> bool {
    stmts.iter().enumerate().any(|(index, statement)| {
        let mut found = import_alias(statement).is_some_and(|(alias, _)| {
            crate::deinline::reads_once(&stmts[index + 1..], alias) && !crate::deinline::block_writes_local(&stmts[index + 1..], alias)
        });
        crate::functions::child_blocks(statement, &mut |child| found = found || holds_alias(&child.0));
        found
    })
}

/// Normalize only imports newly admitted by the caller's exact-number spelling
/// proof before helper patterns and candidate window lengths are cached.
pub(crate) fn fold_literal_number_import_callees(body: &mut Block,
    census: &crate::deinline_safety::CaptureSafety) -> bool {
    if !census.literal_numbers() || !census.unique_function_bodies() || census.dynamic_environment() {
        return false;
    }
    block(&mut body.0, census, true, Imports::LiteralNumbers)
}

/// A specialized matching pattern owns its statement blocks, but closure
/// literals still share their Function bodies with the real tree. Keep those
/// untouched, and use the full module census for its remaining captured reads.
pub(crate) fn fold_specialized_import_callees(stmts: &mut Vec<Statement>, census: &crate::deinline_safety::CaptureSafety) -> bool {
    if census.dynamic_environment() { return false; }
    block(stmts, census, false, Imports::Ordered)
}

fn block(stmts: &mut Vec<Statement>, census: &crate::deinline_safety::CaptureSafety,
    descend_functions: bool, imports: Imports) -> bool {
    let mut changed = false;
    for statement in stmts.iter_mut() {
        nested_blocks(statement, &mut |nested| { changed |= block(nested, census, descend_functions, imports); });
        if descend_functions {
            statement.traverse_rvalues(&mut |value| {
                if let RValue::Closure(closure) = value {
                    changed |= block(&mut closure.function.0.lock().body.0, census, true, imports);
                }
            });
        }
    }
    let mut i = 0;
    while i < stmts.len() {
        let (head, rest) = stmts.split_at_mut(i + 1);
        let removed = fold_at(&head[i], rest, census, imports);
        if removed == 0 {
            i += 1;
        } else {
            stmts.drain(i..i + removed);
            changed = true;
        }
    }
    changed
}

/// Number of declarations the rewritten call has absorbed. A refusal
/// must leave the entire suffix untouched.
fn fold_at(statement: &Statement, rest: &mut [Statement], census: &crate::deinline_safety::CaptureSafety,
    imports: Imports) -> usize {
    let Some((alias, path)) = import_alias(statement) else { return 0 };
    let literal_only = imports == Imports::LiteralNumbers;
    if (literal_only && alias.preserve_binding()) || alias.has_source_binding()
        || !crate::deinline::reads_once(rest, alias) || crate::deinline::block_writes_local(rest, alias) {
        return 0;
    }
    if !literal_only && argument::restore(rest, alias, path, census, imports == Imports::Ordered) {
        return 2;
    }
    if matches!(imports, Imports::Stable | Imports::OrderedUngrouped) && census.constant_import(path) {
        return usize::from(rest.iter_mut().any(|next| name_callee(next, alias, path)));
    }
    let Some(next) = rest.iter_mut().find(|s| !matches!(s, Statement::Comment(_) | Statement::Empty(_)))
        else { return 0 };
    if can_fold(next, alias, path, census, literal_only) {
        usize::from(name_callee(next, alias, path))
    } else {
        usize::from(imports == Imports::Ordered && argument::grouped(next, alias, path))
    }
}

fn can_fold(statement: &Statement, alias: &RcLocal, path: &RValue,
    census: &crate::deinline_safety::CaptureSafety, literal_only: bool) -> bool {
    let captured = |local: &RcLocal| !census.uncaptured(local);
    let ordinary = crate::evaluation_order::can_sink(statement, alias, path, &captured);
    if literal_only {
        !ordinary && crate::evaluation_order::can_sink_with_literal_numbers(statement, alias, path, &captured)
    } else { ordinary }
}

/// Restrict this presentation pass to builtin names; this is no purity proof.
fn import_alias(statement: &Statement) -> Option<(&RcLocal, &RValue)> {
    let Statement::Assign(assign) = statement else { return None };
    let ([LValue::Local(alias)], [path]) = (assign.left.as_slice(), assign.right.as_slice()) else {
        return None;
    };
    (assign.prefix && !assign.compound && !assign.parallel && crate::deinline_safety::library_import(path)).then_some((alias, path))
}

/// Replaces the call of `alias` outside closures with a call of `path`;
/// false if `alias` is not called there.
fn name_callee(statement: &mut Statement, alias: &RcLocal, path: &RValue) -> bool {
    let rename = |call: &mut crate::Call| {
        let calls_alias = matches!(&*call.value, RValue::Local(local) if local == alias);
        if calls_alias {
            *call.value = path.clone();
        }
        calls_alias
    };
    let mut done = match statement {
        Statement::Call(call) => rename(call),
        _ => false,
    };
    if !done {
        statement.traverse_rvalues(&mut |value| {
            if !done && let RValue::Call(call) | RValue::Select(Select::Call(call)) = value {
                done = rename(call);
            }
        });
    }
    done
}

fn nested_blocks(statement: &mut Statement, visit: &mut impl FnMut(&mut Vec<Statement>)) {
    match statement {
        Statement::If(branch) => {
            visit(&mut branch.then_block.lock().0);
            visit(&mut branch.else_block.lock().0);
        }
        Statement::While(node) => visit(&mut node.block.lock().0),
        Statement::Repeat(node) => visit(&mut node.block.lock().0),
        Statement::NumericFor(node) => visit(&mut node.block.lock().0),
        Statement::GenericFor(node) => visit(&mut node.block.lock().0),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, Call, Closure, Function, Global, Index, Literal, Local, Return};
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn alias(name: &str) -> (RcLocal, Statement) {
        let local = RcLocal::new(Local::new(Some(name.to_string())));
        let path = Index::new(Global::from("Vector2").into(), Literal::String(b"new".to_vec()).into());
        let mut declaration = Assign::new(vec![LValue::Local(local.clone())], vec![path.into()]);
        declaration.prefix = true;
        (local, declaration.into())
    }

    fn call(local: &RcLocal) -> RValue {
        RValue::Call(Call::new(RValue::Local(local.clone()), vec![RValue::Call(Call::new(Global::from("f").into(), Vec::new()))]))
    }

    fn run(statements: Vec<Statement>) -> String {
        let mut block = Block(statements);
        fold_import_callees(&mut block);
        block.to_string()
    }

    #[test]
    fn an_import_read_once_as_a_callee_is_named_in_place() {
        let (new, declaration) = alias("new");
        let value = Call::new(new.into(), vec![Literal::Number(1.0).into()]).into();
        let output = run(vec![declaration, Return::new(vec![value]).into()]);
        assert_eq!(output, "return Vector2.new(1)");
    }

    #[test]
    fn a_second_read_ends_the_count_wherever_it_is() {
        let (new, _) = alias("new");
        let read: Statement = Return::new(vec![new.clone().into()]).into();
        let function = Function { body: Block(vec![read.clone()]), ..Function::default() };
        let closure = |upvalues| -> Statement {
            let function = ByAddress(Arc::new(Mutex::new(function.clone())));
            Return::new(vec![Closure { node_origin: Default::default(), function, upvalues }.into()]).into()
        };
        let nested = crate::If::new(new.clone().into(), Block(vec![read.clone()]), Block::default()).into();
        for statements in [vec![], vec![read.clone()], vec![read.clone(), read], vec![nested], vec![closure(vec![])],
            vec![closure(vec![crate::Upvalue::Ref(new.clone())])]] {
            assert_eq!(crate::deinline::reads_once(&statements, &new), crate::deinline::count_local_reads(&statements, &new) == 1, "{statements:?}");
        }
    }

    #[test]
    fn literal_number_import_normalization_is_explicit_and_narrow() {
        for literal_numbers in [false, true] {
            for number in [1.0, std::f64::consts::PI, -std::f64::consts::PI, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
                let saved = RcLocal::default();
                let path = Index::new(Global::from("math").into(), Literal::String(b"max".to_vec()).into()).into();
                let mut declaration = Assign::new(vec![saved.clone().into()], vec![path]);
                declaration.prefix = true;
                let mut body = Block(vec![declaration.into(),
                    Return::new(vec![Call::new(saved.into(), vec![Literal::Number(number).into()]).into()]).into()]);
                let before = body.to_string();
                let census = crate::deinline_safety::CaptureSafety::new(&body).with_literal_numbers(literal_numbers);
                let expected = literal_numbers && number != 1.0;
                assert_eq!(fold_literal_number_import_callees(&mut body, &census), expected);
                if expected {
                    assert_eq!(body.len(), 1);
                    assert!(body.to_string().contains("return math.max("));
                } else { assert_eq!(body.to_string(), before); }
            }
        }
    }

    #[test]
    fn literal_number_import_normalization_keeps_unproved_snapshots() {
        for mode in ["key_error", "effect", "protected", "reused", "written", "environment", "shared", "budget"] {
            let saved = RcLocal::default();
            if mode == "protected" { saved.0.0.lock().4.conditional_result = true; }
            let path = Index::new(Global::from("string").into(), Literal::String(b"format".to_vec()).into()).into();
            let mut declaration = Assign::new(vec![saved.clone().into()], vec![path]);
            declaration.prefix = true;
            let argument = match mode {
                "key_error" => crate::Table::new(vec![(Some(Literal::Number(f64::NAN).into()), Literal::Nil.into())]).into(),
                "effect" => Call::new(Global::from("change").into(), vec![]).into(),
                _ => Literal::Number(std::f64::consts::PI).into(),
            };
            let mut body = Block(vec![declaration.into(),
                Return::new(vec![Call::new(saved.clone().into(), vec![argument]).into()]).into()]);
            match mode {
                "reused" => body.0.push(Return::new(vec![saved.clone().into()]).into()),
                "written" => body.0.push(Assign::new(vec![saved.into()], vec![Literal::Nil.into()]).into()),
                "environment" => body.0.push(Call::new(Global::from("getfenv").into(), vec![]).into()),
                "shared" => {
                    let closure = Closure { node_origin: Default::default(),
                        function: ByAddress(Arc::new(Mutex::new(Function::default()))), upvalues: vec![] };
                    body.0.push(Return::new(vec![closure.clone().into(), closure.into()]).into());
                }
                _ => {}
            }
            let before = body.to_string();
            let census = if mode == "budget" { crate::deinline_safety::CaptureSafety::exhausted_for_tests() }
                else { crate::deinline_safety::CaptureSafety::new(&body) }.with_literal_numbers(true);
            assert!(!fold_literal_number_import_callees(&mut body, &census), "{mode}");
            assert_eq!(body.to_string(), before, "{mode}");
        }
    }

    #[test]
    fn a_constant_import_is_named_past_effectful_or_captured_arguments() {
        // Resolved when the script loads, the callee reads the same value after them.
        let (new, declaration) = alias("new");
        let output = run(vec![declaration, Return::new(vec![call(&new)]).into()]);
        assert!(output.starts_with("return Vector2.new("), "{output}");

        let (new, declaration) = alias("new");
        let cell = RcLocal::new(Local::new(Some("cell".into())));
        let writer = Function { body: Block(vec![
            Assign::new(vec![cell.clone().into()], vec![Literal::Number(20.0).into()]).into(),
        ]), ..Default::default() };
        let closure = Closure { node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(writer))), upvalues: vec![crate::Upvalue::Ref(cell.clone())] };
        let value = Call::new(new.into(), vec![cell.into()]).into();
        let output = run(vec![declaration, Return::new(vec![value, closure.into()]).into()]);
        assert!(output.starts_with("return Vector2.new(cell)"), "{output}");
    }

    #[test]
    fn specialized_import_folding_uses_the_full_capture_census() {
        let cell = RcLocal::new(Local::new(Some("cell".into())));
        let writer = Closure { node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function {
                body: Block(vec![Assign::new(vec![cell.clone().into()], vec![Literal::Number(20.0).into()]).into()]),
                ..Default::default()
            }))), upvalues: vec![crate::Upvalue::Ref(cell.clone())] };
        let module = Block(vec![Return::new(vec![writer.into()]).into()]);
        let census = crate::deinline_safety::CaptureSafety::new(&module);
        // A constant import reads the same value past any argument.
        for (argument, allowed) in [
            (Literal::Number(1.0).into(), true),
            (cell.into(), true),
            (Global::from("external").into(), true),
            (Call::new(Global::from("change").into(), vec![]).into(), true),
        ] {
            let (new, declaration) = alias("new");
            let mut pattern = vec![declaration, Return::new(vec![Call::new(new.into(), vec![argument]).into()]).into()];
            let before = format!("{pattern:?}");
            assert_eq!(fold_specialized_import_callees(&mut pattern, &census), allowed);
            if !allowed { assert_eq!(format!("{pattern:?}"), before); }
        }
        let (new, declaration) = alias("new");
        let mut pattern = vec![declaration, Return::new(vec![Call::new(new.into(), vec![Literal::Number(1.0).into()]).into()]).into()];
        assert!(!fold_specialized_import_callees(&mut pattern,
            &crate::deinline_safety::CaptureSafety::exhausted_for_tests()));
        assert_eq!(pattern.len(), 2);
    }

    #[test]
    fn specialized_import_folding_owns_blocks_but_never_changes_shared_functions() {
        let make_body = || {
            let (new, declaration) = alias("new");
            Block(vec![declaration, Return::new(vec![Call::new(new.into(), vec![Literal::Number(1.0).into()]).into()]).into()])
        };
        let function = ByAddress(Arc::new(Mutex::new(Function { body: make_body(), ..Default::default() })));
        let closure = Closure { node_origin: Default::default(), function: function.clone(), upvalues: vec![] };
        let original = Block(vec![crate::If::new(Global::from("condition").into(),
            make_body(), Block(vec![Return::new(vec![closure.into()]).into()])).into()]);
        let census = crate::deinline_safety::CaptureSafety::new(&original);
        let before = original.to_string();
        let function_before = function.lock().body.to_string();
        let mut pattern = crate::deinline::canon(&original.0);
        assert!(fold_specialized_import_callees(&mut pattern, &census));
        assert_eq!(original.to_string(), before);
        assert_eq!(function.lock().body.to_string(), function_before);
        assert!(Block(pattern).to_string().contains("return Vector2.new(1)"));
    }

    #[test]
    fn a_constant_import_crosses_statements_but_not_into_blocks_or_past_a_module_write() {
        for mode in ["lookup", "mutation", "branch"] {
            let (new, declaration) = alias("new");
            let result = Return::new(vec![Call::new(new.into(), vec![Literal::Number(1.0).into()]).into()]).into();
            let statements = match mode {
                "branch" => vec![declaration, crate::If::new(Global::from("flag").into(), Block(vec![result]), Block::default()).into()],
                "mutation" => {
                    let path = Index::new(Global::from("Vector2").into(), Literal::String(b"new".to_vec()).into());
                    vec![declaration, Assign::new(vec![path.into()], vec![Literal::Nil.into()]).into(), result]
                }
                _ => vec![declaration, Call::new(Global::from("observe").into(), vec![]).into(), result],
            };
            let output = run(statements);
            // shortcut: a call inside a nested block keeps its alias; fold there when it shows up in output.
            assert_eq!(output.starts_with("local new = Vector2.new"), mode != "lookup", "{output}");
        }
    }

    #[test]
    fn an_alias_stays_where_its_value_could_differ_or_is_reused() {
        // Read twice.
        let (new, declaration) = alias("new");
        let output = run(vec![declaration, Return::new(vec![call(&new), call(&new)]).into()]);
        assert!(output.starts_with("local new = Vector2.new"), "{output}");

        // The script assigns `Vector2`.
        let (new, declaration) = alias("new");
        let assignment = Assign::new(vec![LValue::Global(Global::from("Vector2"))], vec![Literal::Nil.into()]);
        let output = run(vec![declaration, assignment.into(), Return::new(vec![call(&new)]).into()]);
        assert!(output.starts_with("local new = Vector2.new"), "{output}");

        // Called only inside a closure, which reads the alias as an upvalue.
        let (new, declaration) = alias("new");
        let function = Function { body: Block(vec![Return::new(vec![call(&new)]).into()]), ..Function::default() };
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: vec![crate::Upvalue::Copy(new.clone())],
        });
        let output = run(vec![declaration, Return::new(vec![closure]).into()]);
        assert!(output.starts_with("local new = Vector2.new"), "{output}");
    }
}
