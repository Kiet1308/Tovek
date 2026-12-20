//! Remove redundant trailing void `return` statements from function bodies.
//!
//! The Luau lifter materialises the implicit return at the end of every function
//! as an explicit value-less `return`. Source code almost never writes that — a
//! function simply falls off its end — so the machine-shaped tail reads worse
//! than the original:
//!
//! ```luau
//! local function onDone()
//!     setState(false)
//!     return        -- <- redundant; the function returns nothing either way
//! end
//! ```
//!
//! This pass strips that trailing value-less return from every closure/function
//! body so the output matches idiomatic source.
//!
//! Scope: only the *function/chunk tail* — the last statement of a body. Returns
//! inside nested branches / loop tails are deliberately left untouched: a `return` there is a real
//!     early exit (it skips the rest of the enclosing function), not a
//!     fall-through no-op, so removing it would change control flow.
//!
//! Dropping a value-less tail return is always semantics-preserving: in Luau a
//! function ending in `return` (no values) returns exactly the same zero values
//! as one that simply runs off its end.

use crate::{Block, Literal, LocalRw, RValue, RcLocal, Return, Statement};

/// Entry point. Falling off the end of a chunk and `return` with zero values are
/// equivalent, so the root tail is cleaned just like every nested function tail.
pub fn cleanup_redundant_returns(block: &mut Block) {
    crate::functions::each(block, |body, _| clean_body(body));
}

pub(crate) fn clean_body(body: &mut Block) {
    clean_same_function_block(body);
    strip_trailing_void_return(body);
}

/// `while true do ... break ... end return x`: the one way out of the loop
/// returns, but nothing follows the RETURN, not the jump back of the loop.
pub fn return_after_loops(block: &mut Block) {
    crate::functions::each(block, |body, _| after_loop(body));
}

pub(crate) fn after_loop(block: &mut Block) {
    for statement in &block.0 {
        crate::functions::child_blocks(statement, &mut |child| after_loop(child));
    }
    let Some(Statement::While(endless)) = block.0.last() else { return };
    if !matches!(endless.condition, RValue::Literal(Literal::Boolean(true))) { return; }
    let body = endless.block.clone();
    let mut exits = Exits::default();
    exits.find(&body.lock(), false);
    let Some(found) = exits.returned.filter(|_| !exits.others) else { return };
    if !found.site.last || found.values.iter().any(|value| value.any_local_read(&mut |read| exits.declared.contains(read))) { return; }
    break_at_returns(&mut body.lock());
    block.0.push(found.into());
}

/// The ways out of a loop.
#[derive(Default)]
struct Exits {
    returned: Option<Return>,
    /// Some other way than the RETURN of `returned`.
    others: bool,
    declared: rustc_hash::FxHashSet<RcLocal>,
}

impl Exits {
    fn find(&mut self, block: &Block, inner: bool) {
        for statement in &block.0 {
            match statement {
                Statement::Return(ret) => match &self.returned {
                    _ if inner || ret.site.address == 0 => self.others = true,
                    Some(known) => self.others |= known.site.address != ret.site.address || known.values != ret.values,
                    None => self.returned = Some(ret.clone()),
                },
                Statement::Break(_) => self.others |= !inner,
                Statement::Goto(_) | Statement::Label(_) => self.others = true,
                _ => {
                    if !matches!(statement, Statement::Assign(assign) if !assign.prefix) {
                        statement.visit_local_writes(&mut |local| { self.declared.insert(local.clone()); true });
                    }
                    let looped = matches!(statement, Statement::While(_) | Statement::Repeat(_) | Statement::NumericFor(_) | Statement::GenericFor(_));
                    crate::functions::child_blocks(statement, &mut |child| self.find(child, inner || looped));
                }
            }
        }
    }
}

fn break_at_returns(block: &mut Block) {
    for statement in &mut block.0 {
        if matches!(statement, Statement::Return(_)) {
            *statement = crate::Break {}.into();
        } else {
            crate::functions::child_blocks(statement, &mut |child| break_at_returns(child));
        }
    }
}

/// Recurse through control-flow blocks belonging to one function without
/// mistaking a branch tail for the function tail.
fn clean_same_function_block(block: &mut Block) {
    truncate_after_unconditional_transfer(block);
    for statement in &mut block.0 {
        clean_nested_in_statement(statement);
    }
}

/// Luau's grammar requires `return` to be the last statement in its block, and
/// anything after an unconditional return/break/continue is unreachable anyway.
/// Preserve legacy low-level blocks containing labels: an external goto may
/// enter their suffix, so ordinary fallthrough reasoning is insufficient there.
fn truncate_after_unconditional_transfer(block: &mut Block) {
    let Some(terminal) = block.0.iter().position(|statement| {
        matches!(
            statement,
            Statement::Return(_) | Statement::Break(_) | Statement::Continue(_)
        )
    }) else {
        return;
    };
    if block.0[terminal + 1..]
        .iter()
        .any(|statement| matches!(statement, Statement::Label(_)))
    {
        return;
    }
    block.0.truncate(terminal + 1);
}

fn clean_nested_in_statement(statement: &mut Statement) {
    match statement {
        Statement::If(r#if) => {
            clean_same_function_block(&mut r#if.then_block.lock());
            clean_same_function_block(&mut r#if.else_block.lock());
        }
        Statement::While(r#while) => clean_same_function_block(&mut r#while.block.lock()),
        Statement::Repeat(repeat) => clean_same_function_block(&mut repeat.block.lock()),
        Statement::NumericFor(numeric_for) => {
            clean_same_function_block(&mut numeric_for.block.lock())
        }
        Statement::GenericFor(generic_for) => {
            clean_same_function_block(&mut generic_for.block.lock())
        }
        _ => {}
    }
}

fn strip_trailing_void_return(body: &mut Block) {
    strip_tail(body, true);
}

/// Drop a value-less return that ends a block in tail position: the function
/// body, and every arm of an `if` that is itself in tail position, where the
/// return skips nothing either. A then-arm keeps its only statement so no
/// empty arm is left behind (`if c then return end` is a real guard shape).
fn strip_tail(block: &mut Block, may_empty: bool) {
    // Skip trailing `Empty` placeholders (they render to nothing) to find the
    // real last statement.
    let Some(pos) = block.0.iter().rposition(|s| !matches!(s, Statement::Empty(_))) else {
        return;
    };
    if matches!(&block.0[pos], Statement::Return(r) if r.values.is_empty()) {
        if !may_empty && block.0[..pos].iter().all(|s| matches!(s, Statement::Empty(_))) {
            return;
        }
        block.0.remove(pos);
    }
    merge_tail_guards(block);
    lift_after_written_return(block);
    if let Some(pos) = block.0.iter().rposition(|s| !matches!(s, Statement::Empty(_)))
        && let Statement::If(r#if) = &block.0[pos]
    {
        strip_if_arms(r#if);
    }
}

/// `local _ = a == b`, which kept the test of an `if` with nothing in it
/// ([`crate::local::BindingRoles::condition`]), as that `if`. Not where the
/// local now shares its storage with a variable used later: the statement
/// declares that one.
pub fn restore_empty_branches(block: &mut Block) {
    fn within(block: &mut Block, usage: &crate::inline_temps::Usages) {
        for statement in &mut block.0 {
            crate::functions::child_blocks(statement, &mut |child| within(child, usage));
            if let Statement::Assign(assign) = statement
                && assign.prefix
                && let ([crate::LValue::Local(local)], [_]) = (&assign.left[..], &assign.right[..])
                && local.0.lock().4.condition
                && usage.get(local).is_some_and(|usage| usage.reads == 0 && usage.writes == 1)
            {
                let mut branch = crate::If::new(assign.right.pop().unwrap(), Block::default(), Block::default());
                branch.node_origin = std::mem::take(&mut assign.node_origin);
                *statement = branch.into();
            }
        }
    }
    let conditions = |body: &Block| body.any_statement(&mut |statement| matches!(statement, Statement::Assign(assign)
        if assign.prefix && matches!(&assign.left[..], [crate::LValue::Local(local)] if local.0.lock().4.condition)));
    if crate::functions::any(block, conditions) {
        let usage = crate::inline_temps::collect_usage(block);
        crate::functions::each(block, |body, _| within(body, &usage));
    }
}

/// `if c then A else B end return x`: instead of a jump to the one `return`,
/// Luau leaves a copy of it at the end of `A`, on the line of what stands above.
pub fn share_copied_returns(block: &mut Block) {
    crate::functions::each(block, |body, _| {
        if let Some(Statement::Return(ret)) = body.0.last()
            && !ret.values.is_empty()
            && ret.values.iter().all(|value| matches!(value, RValue::Local(_) | RValue::Literal(_)))
            && let Some(ret) = body.0.pop()
        {
            share_copies(&mut body.0, &ret.as_return().unwrap().values);
            body.0.push(ret);
        }
    });
}

/// `body` goes on to a `return` of `values`.
fn share_copies(body: &mut Vec<Statement>, values: &[RValue]) {
    let copied = |body: &[Statement]| matches!(body.last(), Some(Statement::Return(ret)) if ret.values == values)
        && crate::source_lines::ends_in_copied_return(body);
    if copied(body) {
        body.pop();
    }
    while let Some(at) = body.iter().rposition(|statement| matches!(statement, Statement::If(branch)
        if !branch.is_scope() && branch.else_block.lock().0.is_empty() && copied(&branch.then_block.lock().0)))
    {
        let rest = body.split_off(at + 1);
        let Statement::If(branch) = &body[at] else { unreachable!() };
        branch.then_block.lock().0.pop();
        branch.else_block.lock().0 = rest;
    }
    if let Some(Statement::If(branch)) = body.last() {
        share_copies(&mut branch.then_block.lock().0, values);
        share_copies(&mut branch.else_block.lock().0, values);
    }
}

/// In tail position, `if c then A return end` followed only by an `if` is
/// that `if` as the guard's `elseif`: the return merely skipped it
/// (`if c then A elseif d then B end`). A value return stays a guard, and so
/// does a guard with no other statement.
fn merge_tail_guards(block: &mut Block) {
    loop {
        let mut real = (0..block.0.len()).rev().filter(|&i| !matches!(block.0[i], Statement::Empty(_)));
        let (Some(tail_at), Some(guard_at)) = (real.next(), real.next()) else { return };
        if !matches!(block.0[tail_at], Statement::If(_)) {
            return;
        }
        let Statement::If(guard) = &block.0[guard_at] else { return };
        if !guard.else_block.lock().0.is_empty() {
            return;
        }
        let then = {
            let then = guard.then_block.lock();
            let mut body = then.0.iter().filter(|s| !matches!(s, Statement::Empty(_)));
            let (Some(_), Some(Statement::Return(r))) = (body.next(), body.last()) else { return };
            if !r.values.is_empty() || crate::source_lines::ends_in_written_return(&then) {
                return;
            }
            then.0.clone()
        };
        let (condition, origin) = (guard.condition.clone(), guard.node_origin.clone());
        let tail = block.0.remove(tail_at);
        block.0[guard_at] = crate::If::new(condition, Block(then), Block(vec![tail])).from_branch(origin).into();
    }
}

/// `if c then A else B return end` in tail position, whose return the source
/// writes, is the guard `if not c then B return end A`; the same the other
/// way around.
fn lift_after_written_return(block: &mut Block) {
    let Some(pos) = block.0.iter().rposition(|s| !matches!(s, Statement::Empty(_))) else { return };
    let Statement::If(branch) = &mut block.0[pos] else { return };
    let [then, otherwise] = [&branch.then_block, &branch.else_block].map(|arm| {
        let arm = arm.lock();
        (arm.0.is_empty(), crate::source_lines::ends_in_written_return(&arm))
    });
    if branch.is_scope() || then.0 || otherwise.0 || then.1 == otherwise.1 { return; }
    if otherwise.1 {
        std::mem::swap(&mut branch.then_block, &mut branch.else_block);
        let condition = std::mem::replace(&mut branch.condition, crate::Literal::Nil.into());
        branch.condition = crate::flatten_guards::negate(condition);
    }
    let lifted = std::mem::take(&mut branch.else_block.lock().0);
    block.0.truncate(pos + 1);
    block.0.extend(lifted);
    strip_tail(block, false);
}

/// [`strip_tail`], unless the source writes the return.
fn strip_arm(block: &mut Block, may_empty: bool) {
    if !crate::source_lines::ends_in_written_return(block) {
        strip_tail(block, may_empty);
    }
}

fn strip_if_arms(r#if: &crate::If) {
    strip_arm(&mut r#if.then_block.lock(), false);
    strip_arm(&mut r#if.else_block.lock(), true);
}

#[cfg(test)]
mod tests {
    use super::cleanup_redundant_returns;
    use crate::{
        Assign, Block, Call, Closure, Empty, Function, Global, If, Index, LValue, Label, Literal,
        RValue, Return, Statement,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn global(name: &str) -> RValue {
        RValue::Global(Global(name.as_bytes().to_vec()))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn call(name: &str) -> Statement {
        Call::new(global(name), vec![]).into()
    }

    fn void_return() -> Statement {
        Return::new(vec![]).into()
    }

    /// The local that keeps the test of an empty `if` may share its storage
    /// with a variable assigned later, as functions near the local limit do:
    /// its statement is that variable's declaration, which stays.
    #[test]
    fn a_kept_condition_shared_with_a_later_variable_stays_declared() {
        let local = crate::RcLocal::new(crate::Local::new(Some("v".into())));
        local.0.lock().4.condition = true;
        let mut declare = Assign::new(vec![local.clone().into()], vec![global("ready")]);
        declare.prefix = true;
        let mut block = Block(vec![
            declare.clone().into(),
            Assign::new(vec![local.clone().into()], vec![global("out")]).into(),
            Call::new(local.clone().into(), vec![string("x")]).into(),
        ]);
        super::restore_empty_branches(&mut block);
        assert_eq!(block.to_string(), "local v = ready\nv = out\nv(\"x\")");
        // Alone, it is the test of the `if` again.
        let mut block = Block(vec![declare.into()]);
        super::restore_empty_branches(&mut block);
        assert_eq!(block.to_string(), "if ready then\nend");
    }

    fn function(body: Vec<Statement>) -> Arc<Mutex<Function>> {
        Arc::new(Mutex::new(Function {
            body: Block(body),
            ..Function::default()
        }))
    }

    fn closure(function: &Arc<Mutex<Function>>) -> RValue {
        RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(function.clone()),
            upvalues: vec![],
        })
    }

    #[test]
    fn strips_trailing_void_return_in_closure() {
        let f = function(vec![call("setState"), void_return()]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(f.lock().body.to_string(), "setState()");
    }

    #[test]
    fn keeps_value_return_in_closure() {
        let f = function(vec![Return::new(vec![string("x")]).into()]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(f.lock().body.to_string(), "return \"x\"");
    }

    #[test]
    fn strips_void_returns_ending_tail_if_arms() {
        // `if c then a() return elseif d then return else b() return end`
        // at the function tail: no arm return skips anything.
        let inner = If::new(
            global("d"),
            Block(vec![void_return()]),
            Block(vec![call("b"), void_return()]),
        );
        let outer = If::new(
            global("c"),
            Block(vec![call("a"), void_return()]),
            Block(vec![inner.into()]),
        );
        let f = function(vec![outer.into()]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        // A then-arm keeps its only `return`: dropping it would leave an
        // empty arm (`if d then return end` is a real guard).
        assert_eq!(
            f.lock().body.to_string(),
            "if c then\n\ta()\nelseif d then\n\treturn\nelse\n\tb()\nend"
        );
    }

    #[test]
    fn tail_guards_before_a_final_if_become_an_elseif_chain() {
        // `if a then x() return end if b then y() return end if c then z() end`
        let guard = |name: &str, action: &str| {
            If::new(global(name), Block(vec![call(action), void_return()]), Block::default()).into()
        };
        let last = If::new(global("c"), Block(vec![call("z")]), Block::default());
        let f = function(vec![guard("a", "x"), guard("b", "y"), last.into()]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(
            f.lock().body.to_string(),
            "if a then\n\tx()\nelseif b then\n\ty()\nelseif c then\n\tz()\nend"
        );
    }

    #[test]
    fn keeps_guards_that_return_a_value_or_do_nothing_else() {
        let value_guard = If::new(global("a"), Block(vec![call("x"), Return::new(vec![string("v")]).into()]), Block::default());
        let bare_guard = If::new(global("b"), Block(vec![void_return()]), Block::default());
        let last = If::new(global("c"), Block(vec![call("z")]), Block::default());
        let f = function(vec![value_guard.into(), bare_guard.into(), last.into()]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);
        let before = f.lock().body.to_string();

        cleanup_redundant_returns(&mut block);

        assert_eq!(f.lock().body.to_string(), before);
    }

    #[test]
    fn keeps_void_returns_in_arms_followed_by_code() {
        let r#if = If::new(global("c"), Block(vec![call("a"), void_return()]), Block::default());
        let f = function(vec![r#if.into(), call("b")]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(f.lock().body.to_string(), "if c then\n\ta()\n\treturn\nend\n\nb()");
    }

    #[test]
    fn strips_main_chunk_tail_void_return() {
        let mut block = Block(vec![call("init"), void_return()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(block.to_string(), "init()");
    }

    #[test]
    fn preserves_return_inside_nested_branch() {
        // The early `return` inside the `if` is a real exit, not a tail no-op.
        let f = function(vec![
            If::new(global("cond"), Block(vec![void_return()]), Block(vec![])).into(),
            call("after"),
        ]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(
            f.lock().body.to_string(),
            "if cond then\n\treturn\nend\n\nafter()"
        );
    }

    #[test]
    fn strips_function_tail_but_keeps_inner_branch_return() {
        let f = function(vec![
            If::new(global("cond"), Block(vec![void_return()]), Block(vec![])).into(),
            call("after"),
            void_return(),
        ]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        // tail `return` gone; the early `return` inside the `if` is preserved.
        assert_eq!(
            f.lock().body.to_string(),
            "if cond then\n\treturn\nend\n\nafter()"
        );
    }

    #[test]
    fn cleans_nested_closures() {
        let inner = function(vec![call("inner"), void_return()]);
        let outer = function(vec![
            Call::new(global("use"), vec![closure(&inner)]).into(),
            void_return(),
        ]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&outer)]).into()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(
            outer.lock().body.to_string(),
            "use(function()\n\tinner()\nend)"
        );
        assert_eq!(inner.lock().body.to_string(), "inner()");
    }

    #[test]
    fn strips_void_return_before_trailing_empty_placeholder() {
        let f = function(vec![
            call("setState"),
            void_return(),
            Statement::Empty(Empty {}),
        ]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        // The value-less return before the trailing `Empty` placeholder is gone.
        let body = f.lock();
        assert!(!body
            .body
            .0
            .iter()
            .any(|s| matches!(s, Statement::Return(_))));
        assert!(matches!(&body.body.0[0], Statement::Call(_)));
    }

    #[test]
    fn strips_void_return_leaving_empty_function_body() {
        let f = function(vec![void_return()]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        assert!(f.lock().body.0.is_empty());
    }

    #[test]
    fn cleans_closure_defined_inside_if_body() {
        // The closure lives inside an `if` block of the *current* function, so it
        // is reached only by the control-flow recursion (case 2), not by the
        // top-level rvalue scan — its own tail return must still be stripped.
        let f = function(vec![call("inner"), void_return()]);
        let mut block = Block(vec![If::new(
            global("cond"),
            Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]),
            Block(vec![]),
        )
        .into()]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(f.lock().body.to_string(), "inner()");
    }

    #[test]
    fn keeps_void_return_followed_by_trailing_label() {
        // A `::label::` after the tail return may be a backward-`goto` target, so
        // the void return is not actually the tail — the pass conservatively
        // refuses to strip when the last non-`Empty` statement is not the return.
        let f = function(vec![
            call("step"),
            void_return(),
            Statement::Label(Label::from("done")),
        ]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&f)]).into()]);

        cleanup_redundant_returns(&mut block);

        let body = f.lock();
        assert_eq!(body.body.0.len(), 3);
        assert!(body
            .body
            .0
            .iter()
            .any(|s| matches!(s, Statement::Return(r) if r.values.is_empty())));
    }

    #[test]
    fn cleans_closure_in_return_value_position() {
        // The closure is reached through a `return <closure>` rvalue — verifies
        // `post_traverse_rvalues` covers return-value position.
        let inner = function(vec![call("inner"), void_return()]);
        let outer = function(vec![Return::new(vec![closure(&inner)]).into()]);
        let mut block = Block(vec![Call::new(global("use"), vec![closure(&outer)]).into()]);

        cleanup_redundant_returns(&mut block);

        // outer's tail `return <closure>` is a value return -> preserved;
        // the returned closure's own void tail -> stripped.
        assert!(matches!(&outer.lock().body.0[0], Statement::Return(r) if r.values.len() == 1));
        assert_eq!(inner.lock().body.to_string(), "inner()");
    }

    #[test]
    fn cleans_main_chunk_tail_and_nested_closure() {
        let f = function(vec![call("setState"), void_return()]);
        let mut block = Block(vec![
            Call::new(global("use"), vec![closure(&f)]).into(),
            void_return(),
        ]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(f.lock().body.to_string(), "setState()");
        assert_eq!(block.to_string(), "use(function()\n\tsetState()\nend)");
    }

    #[test]
    fn removes_unreachable_statements_after_value_return() {
        let mut block = Block(vec![Return::new(vec![string("done")]).into(), call("dead")]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(block.0.len(), 1);
        assert_eq!(block.to_string(), "return \"done\"");
    }

    #[test]
    fn removes_unreachable_return_after_return_in_nested_branch() {
        let mut block = Block(vec![If::new(
            global("cond"),
            Block(vec![
                Return::new(vec![string("done")]).into(),
                void_return(),
            ]),
            Block::default(),
        )
        .into()]);

        cleanup_redundant_returns(&mut block);

        let Statement::If(node) = &block.0[0] else {
            panic!()
        };
        assert_eq!(node.then_block.lock().0.len(), 1);
    }

    #[test]
    fn cleans_closure_nested_in_indexed_lhs() {
        let inner = function(vec![Return::new(vec![string("done")]).into(), call("dead")]);
        let mut block = Block(vec![Statement::Assign(Assign {
            node_origin: Default::default(),
            left: vec![LValue::Index(Index::new(
                global("targets"),
                closure(&inner),
            ))],
            right: vec![string("value")],
            prefix: false,
            parallel: false, compound: false,
        })]);

        cleanup_redundant_returns(&mut block);

        assert_eq!(inner.lock().body.0.len(), 1);
    }
}
