//! Normalizes boolean / condition shapes into idiomatic, source-like Luau
//! (proposal §10 and §2.4). Three independent, value-exact rewrites applied
//! bottom-up over every expression in the module (a post-order rewrite walk per
//! statement, plus a separate descent into closure bodies and nested statement
//! blocks):
//!
//! ## Part A — collapse reconstructed `IfExpression` ternaries
//!
//! ```text
//! if C then false else true   ->  not C            (always)
//! if C then true  else false  ->  C                (only if C is boolean)
//! if C then V     else false  ->  C and V          (only if C is boolean)
//! if C then true  else V      ->  C or V           (only if C is boolean)
//! ```
//!
//! The `if C then V else false` case is the §10 flagship: `return if
//! typeof(lock) == "table" then lock.IsBlocked == true else false` becomes
//! `return typeof(lock) == "table" and lock.IsBlocked == true`.
//!
//! ## Part B — value-safe `not (...)` normalization
//!
//! ```text
//! not (a == b)   ->  a ~= b                         (always — comparators are boolean)
//! not (a ~= b)   ->  a == b
//! not (not X)    ->  X                              (only if X is boolean)
//! not (a and b)  ->  not a or not b                 (De Morgan, gated for readability)
//! not (a or b)   ->  not a and not b
//! ```
//!
//! This realizes the other §10 flagship: `if not (typeof(p) == "table" and
//! #p ~= 0) then` becomes `if typeof(p) ~= "table" or #p == 0 then`.
//!
//! ## Part C — left-reassociate same-operator `and`/`or` spines (§2.4)
//!
//! ```text
//! a or (b or (c or d))   ->  ((a or b) or c) or d   (printed `a or b or c or d`)
//! ```
//!
//! Luau parses `a or b or c` left-associatively, but the decompiler builds the
//! spine right-leaning, so the formatter's right-group rule emits redundant
//! parens (`a or (b or c)`). Rotating the maximal same-operator spine leftward
//! drops those parens while reusing its storage. `and`/`or` are fully
//! associative in Lua including short-circuit and side-effect order, so this is
//! value-exact; operators are never mixed (those parens are required).
//!
//! ## Why this is correct (and why it does NOT use `flatten_guards::negate`)
//!
//! Every rewrite preserves the concrete *value*, not merely truthiness, so it is
//! safe in value context as well as condition context:
//!
//! * The `and`/`or` collapses are gated on `C` being provably boolean
//!   ([`crate::binary::is_boolean`]). With `C ∈ {true, false}`, `if C then V else
//!   false` and `C and V` agree on both branches (the falsy branch yields the
//!   literal `false` either way); a non-boolean `C` could make `C and V` surface
//!   `C`'s own falsy value (e.g. `nil`) where the ternary yields `false`, so we
//!   refuse it. `if C then false else true -> not C` needs no gate because `not`
//!   already booleanizes.
//! * De Morgan `not (a and b) ≡ not a or not b` is an exact Lua identity (both
//!   sides are always boolean). We build the negated operands with literal `not`
//!   wrapping via the recursive [`normalize_not`] — NOT via
//!   `flatten_guards::negate`, which strips `not (not X) -> X` *unconditionally*
//!   and would de-booleanize a non-boolean `X` in value context (`not (not 0)` is
//!   `true`, but `0` is not). The double-`not` strip here is gated on
//!   `is_boolean(X)` for exactly that reason.
//! * Relational operators (`< <= > >=`) are flipped only when both operands are
//!   proven non-NaN, because `a >= b` differs from `not (a < b)` if either side
//!   is NaN. The opt-in `assume_no_nan` mode deliberately relaxes that gate for
//!   source-like output when callers accept the semantic tradeoff. This pass
//!   still avoids `reduce`/`reduce_condition`, whose unconditional flips are not
//!   safe in the default mode, and runs before `recover_guard_continue`.
//!
//! Rewrites are positional (operands keep their order; `and`/`or` short-circuit
//! exactly like the ternary), so no side-effect / evaluation-order analysis is
//! needed. Each Part A collapse removes an `IfExpression`; Part B strips one
//! boolean-operator level per recursion — so a single post-order pass converges
//! with no fixpoint loop.

use rustc_hash::FxHashSet;

mod writes;
use writes::{FunctionWrites, WriteIndex};

use crate::{
    binary::is_boolean, Binary, BinaryOperation, Block, IfExpression,
    LValue, Literal, RValue, RcLocal, Statement, Traverse, Unary, UnaryOperation,
};

#[derive(Clone, Default)]
struct NonNanFacts {
    locals: FxHashSet<RcLocal>,
    allow_if_expressions: bool,
}

impl NonNanFacts {
    fn proves(&self, value: &RValue) -> bool {
        proves_non_nan(value, &self.locals)
    }
}

fn record_non_nan_assignments(
    statement: &Statement,
    facts: &mut NonNanFacts,
    usage: &FunctionWrites<'_>,
) {
    let Statement::Assign(assign) = statement else {
        return;
    };
    // Evaluate every RHS against the facts that existed before this parallel
    // assignment, then publish the proven destinations together. This mirrors
    // Luau's simultaneous-assignment semantics.
    let additions: Vec<_> = assign
        .left
        .iter()
        .zip(&assign.right)
        .filter_map(|(left, right)| {
            let LValue::Local(local) = left else {
                return None;
            };
            (usage.single(local) && facts.proves(right))
                .then(|| local.clone())
        })
        .collect();
    for left in &assign.left {
        if let LValue::Local(local) = left {
            facts.locals.remove(local);
        }
    }
    for local in additions {
        facts.locals.insert(local);
    }
}

fn proves_non_nan(value: &RValue, locals: &FxHashSet<RcLocal>) -> bool {
    match value {
        RValue::Literal(Literal::Number(number)) => !number.is_nan(),
        RValue::Local(local) => locals.contains(local),
        RValue::Unary(unary) if unary.operation == UnaryOperation::Negate => {
            proves_non_nan(&unary.value, locals)
        }
        _ => false,
    }
}

/// One spelling for a local or what stands in for it, whatever the jumps Luau
/// made of it came out as:
///
/// ```text
/// x == nil or not x             ->  not x
/// x ~= nil and x or V           ->  x or V
/// not x and V or x              ->  x or V           (only if V is truthy)
/// if x then x else V            ->  x or V
/// if not x then V else x        ->  x or V
/// ```
///
/// Each reads the local first and evaluates `V` only where it is falsy. A
/// helper `return v ~= nil and v or default` and its copy with a constant
/// default, which tests the other way round, compare equal only so.
pub fn fold_self_tests(block: &mut Block) {
    fn in_block(block: &mut Block) {
        for statement in &mut block.0 {
            roots(statement);
            crate::functions::child_blocks(statement, &mut in_block);
        }
    }
    fn roots(owner: &mut impl Traverse) {
        owner.visit_lvalues_mut(&mut |value| { roots(value); true });
        owner.visit_rvalues_mut(&mut |value| { roots(value); fold_self_test(value); true });
    }
    crate::functions::each(block, |body, _| in_block(body));
}

fn negated_local(value: &RValue) -> Option<&RcLocal> {
    let RValue::Unary(unary) = value else { return None };
    if unary.operation != UnaryOperation::Not { return None; }
    unary.value.as_local()
}

/// The local `x` of `x == nil` or `x ~= nil`, as `operation` is.
fn compared_with_nil(value: &RValue, operation: BinaryOperation) -> Option<&RcLocal> {
    let RValue::Binary(test) = value else { return None };
    if test.operation != operation || !matches!(&*test.right, RValue::Literal(Literal::Nil)) { return None; }
    test.left.as_local()
}

fn fold_self_test(value: &mut RValue) {
    let nothing = || RValue::Literal(Literal::Nil);
    match value {
        RValue::IfExpression(select) => {
            let (local, default) = if let Some(local) = negated_local(&select.condition) {
                if select.else_value.as_local() != Some(local) { return; }
                (local.clone(), &mut select.then_value)
            } else {
                let Some(local) = select.condition.as_local() else { return };
                if select.then_value.as_local() != Some(local) { return; }
                (local.clone(), &mut select.else_value)
            };
            let default = std::mem::replace(&mut **default, nothing());
            *value = Binary::new(local.into(), default, BinaryOperation::Or).into();
        }
        RValue::Binary(or) if or.operation == BinaryOperation::Or => {
            // `x == nil or not x`, either way round.
            let tested = negated_local(&or.right).is_some_and(|local| compared_with_nil(&or.left, BinaryOperation::Equal) == Some(local));
            if tested || negated_local(&or.left).is_some_and(|local| compared_with_nil(&or.right, BinaryOperation::Equal) == Some(local)) {
                *value = std::mem::replace(if tested { &mut *or.right } else { &mut *or.left }, nothing());
                return;
            }
            let RValue::Binary(and) = &mut *or.left else { return };
            if and.operation != BinaryOperation::And { return; }
            if let Some(local) = negated_local(&and.left) {
                // Only a truthy value gets past the second operand.
                if or.right.as_local() != Some(local) || !is_guaranteed_truthy(&and.right) { return; }
                let local = local.clone();
                *or.right = std::mem::replace(&mut *and.right, nothing());
                *or.left = local.into();
            } else if let Some(local) = compared_with_nil(&and.left, BinaryOperation::NotEqual)
                && and.right.as_local() == Some(local)
            {
                let local = local.clone();
                *or.left = local.into();
            }
        }
        _ => {}
    }
}

/// See module docs. Walks `block`, every nested block, and every closure body.
pub fn normalize_conditions(block: &mut Block) {
    normalize_conditions_with_options(block, false);
}

pub fn normalize_conditions_with_options(block: &mut Block, assume_no_nan: bool) {
    normalize_with_style(block, assume_no_nan, true);
}

/// Normalize value/boolean semantics without introducing expression-form
/// conditionals. Existing IfExpression nodes still retain their exact semantics.
pub fn normalize_for_statement_output(block: &mut Block, assume_no_nan: bool) {
    fold_self_tests(block);
    normalize_with_style(block, assume_no_nan, false);
}

fn normalize_with_style(block: &mut Block, assume_no_nan: bool, allow_if_expressions: bool) {
    let mut works = Vec::new();
    crate::functions::each_ref(block, |body| works.push(Work::of(body)));
    if !works.iter().any(|work| work.rewrites) {
        return;
    }
    let asks = works.iter().any(|work| work.asks);
    let index = if asks { WriteIndex::new(block) } else { None };
    let normalize = |body: &mut Block| {
        let usage = if asks { FunctionWrites::new(body, index.as_ref()) } else { FunctionWrites::Unasked };
        normalize_block(body, assume_no_nan, &NonNanFacts { allow_if_expressions, ..Default::default() }, &usage);
    };
    if crate::functions::unshared(block) {
        let mut works = works.iter();
        crate::functions::each(block, |body, _| if works.next().is_some_and(|work| work.rewrites) { normalize(body) });
    } else {
        // One created in two places is normalized at each.
        crate::functions::marked(block, |_| true).each_inner_first(block, |body, _| normalize(body));
    }
}

/// What normalization finds in a function's own code.
#[derive(Default)]
struct Work {
    /// Something to rewrite, were it only an origin to reset.
    rewrites: bool,
    /// A negated comparison of what may be proven not to be NaN.
    asks: bool,
}

impl Work {
    fn of(body: &Block) -> Self {
        // `value` negated, once its operands are normalized.
        fn asks(value: &RValue) -> bool {
            let operand = |value: &RValue| matches!(value, RValue::Literal(_) | RValue::Local(_) | RValue::Unary(_) | RValue::IfExpression(_));
            match value {
                RValue::Unary(unary) => unary.operation == UnaryOperation::Not && asks(&unary.value),
                RValue::IfExpression(select) => asks(&select.condition) || asks(&select.then_value) || asks(&select.else_value),
                RValue::Binary(binary) if is_relational(binary.operation) => operand(&binary.left) && operand(&binary.right),
                RValue::Binary(binary) => matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or)
                    && (asks(&binary.left) || asks(&binary.right)),
                _ => false,
            }
        }
        let mut work = Self::default();
        body.any_statement(&mut |statement| {
            crate::functions::values(statement, &mut |value| match value {
                RValue::IfExpression(select) => {
                    work.rewrites = true;
                    work.asks |= asks(&select.condition);
                }
                RValue::Unary(unary) if unary.operation == UnaryOperation::Not => {
                    work.rewrites = true;
                    work.asks |= asks(&unary.value);
                }
                RValue::Binary(binary) => {
                    work.rewrites |= matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or)
                        || matches!(&*binary.left, RValue::Literal(_));
                }
                _ => {}
            });
            work.asks
        });
        work
    }
}

fn normalize_block(
    block: &mut Block,
    assume_no_nan: bool,
    incoming_facts: &NonNanFacts,
    usage: &FunctionWrites<'_>,
) {
    let mut facts = incoming_facts.clone();
    for statement in &mut block.0 {
        normalize_in_statement(statement, assume_no_nan, &facts, usage);
        record_non_nan_assignments(statement, &mut facts, usage);
    }
}

fn normalize_in_statement(
    statement: &mut Statement,
    assume_no_nan: bool,
    facts: &NonNanFacts,
    usage: &FunctionWrites<'_>,
) {
    // Closures are independent scopes, normalized on their own.
    match statement {
        Statement::If(r#if) => {
            normalize_block(&mut r#if.then_block.lock(), assume_no_nan, facts, usage);
            normalize_block(&mut r#if.else_block.lock(), assume_no_nan, facts, usage);
        }
        Statement::While(r#while) => {
            normalize_block(&mut r#while.block.lock(), assume_no_nan, facts, usage)
        }
        Statement::Repeat(repeat) => {
            normalize_block(&mut repeat.block.lock(), assume_no_nan, facts, usage)
        }
        Statement::NumericFor(numeric_for) => {
            let mut body_facts = facts.clone();
            if usage.single(&numeric_for.counter) {
                body_facts.locals.insert(numeric_for.counter.clone());
            }
            normalize_block(
                &mut numeric_for.block.lock(),
                assume_no_nan,
                &body_facts,
                usage,
            )
        }
        Statement::GenericFor(generic_for) => {
            normalize_block(&mut generic_for.block.lock(), assume_no_nan, facts, usage)
        }
        _ => {}
    }

    // Rewrite every RValue in this statement's own expressions — including the
    // if/while/repeat header condition (which is an rvalue of the statement) and
    // any IfExpression/`not` nested arbitrarily deep. Post-order guarantees
    // children are normalized before their parent, so cascades resolve in one
    // pass.
    normalize_expression_roots(statement, assume_no_nan, facts);
    if let Statement::If(branch) = statement { positive_first(branch); }
}

/// `if not c then a else b end` is `if c then b else a end`, unless `b` goes
/// on as an `elseif` or is long ([`crate::flatten_guards::positive_stands_first`]).
fn positive_first(branch: &mut crate::If) {
    if matches!(&branch.condition, RValue::Unary(unary) if unary.operation == UnaryOperation::Not)
        && !branch.then_block.lock().is_empty()
        && !matches!(branch.else_block.lock().0.as_slice(), [] | [Statement::If(_)])
        && crate::flatten_guards::positive_stands_first(&branch.else_block, &branch.then_block)
    {
        let RValue::Unary(negated) = std::mem::replace(&mut branch.condition, Literal::Nil.into()) else { unreachable!() };
        branch.condition = *negated.value;
        std::mem::swap(&mut branch.then_block, &mut branch.else_block);
    }
}

/// Part C alone, for one expression.
pub(crate) fn group_spine(value: &mut RValue) {
    if let RValue::Binary(binary) = value
        && matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or)
    {
        let operation = binary.operation;
        finish_spine(value, Some(operation));
    }
}

/// Keep reassociation pending while a parent will flatten the same spine anyway.
/// Other rewrites still run in their original postorder. At an operator boundary
/// (or a special ternary/boolean rule), materialize the child first so that the
/// rule sees exactly the normalized shape it saw in the original traversal.
fn normalize_expression(
    value: &mut RValue,
    assume_no_nan: bool,
    facts: &NonNanFacts,
) -> Option<BinaryOperation> {
    if let RValue::Binary(binary) = value
        && matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or)
    {
        let operation = binary.operation;
        let left = normalize_expression(&mut binary.left, assume_no_nan, facts);
        let right = normalize_expression(&mut binary.right, assume_no_nan, facts);
        if left != Some(operation) {
            finish_spine(&mut binary.left, left);
        }
        if right != Some(operation) {
            finish_spine(&mut binary.right, right);
        }
        if !is_boolean_and_true_or(binary)
            && !(facts.allow_if_expressions && is_exact_inverted_ternary(binary))
        {
            return Some(operation);
        }
        // These earlier match arms do not reassociate the newly created root.
        // Finish their children, then retain that behavior and output shape.
        if left == Some(operation) {
            finish_spine(&mut binary.left, left);
        }
        if right == Some(operation) {
            finish_spine(&mut binary.right, right);
        }
    } else {
        normalize_expression_roots(value, assume_no_nan, facts);
    }
    normalize_node(value, assume_no_nan, facts);
    None
}

fn normalize_expression_roots(
    owner: &mut impl Traverse,
    assume_no_nan: bool,
    facts: &NonNanFacts,
) {
    owner.visit_lvalues_mut(&mut |lvalue| {
        normalize_expression_roots(lvalue, assume_no_nan, facts);
        true
    });
    owner.visit_rvalues_mut(&mut |value| {
        let pending = normalize_expression(value, assume_no_nan, facts);
        finish_spine(value, pending);
        true
    });
}

fn finish_spine(value: &mut RValue, operation: Option<BinaryOperation>) {
    let Some(operation) = operation else { return; };
    let RValue::Binary(binary) = std::mem::replace(value, RValue::Literal(Literal::Nil)) else {
        unreachable!("only logical binary spines are deferred");
    };
    *value = reassociate_left(binary, operation);
}

/// Apply the single-node rewrites. Children are already normalized (post-order).
fn normalize_node(rvalue: &mut RValue, assume_no_nan: bool, facts: &NonNanFacts) {
    match rvalue {
        RValue::IfExpression(_) => {
            let RValue::IfExpression(if_expr) =
                std::mem::replace(rvalue, RValue::Literal(Literal::Nil))
            else {
                unreachable!()
            };
            *rvalue = collapse_if_expression(if_expr, assume_no_nan, facts);
        }
        RValue::Unary(unary) if unary.operation == UnaryOperation::Not => {
            let RValue::Unary(unary) = std::mem::replace(rvalue, RValue::Literal(Literal::Nil))
            else {
                unreachable!()
            };
            *rvalue = normalize_not(*unary.value, assume_no_nan, facts);
        }
        RValue::Binary(binary) if is_boolean_and_true_or(binary) => {
            let RValue::Binary(binary) = std::mem::replace(rvalue, RValue::Literal(Literal::Nil))
            else {
                unreachable!()
            };
            *rvalue = collapse_boolean_and_true_or(binary);
        }
        RValue::Binary(binary) if facts.allow_if_expressions && is_exact_inverted_ternary(binary) => {
            let RValue::Binary(binary) = std::mem::replace(rvalue, RValue::Literal(Literal::Nil))
            else {
                unreachable!()
            };
            *rvalue = inverted_ternary(binary);
        }
        // Part C (§2.4) — left-reassociate a same-operator `and`/`or` spine.
        RValue::Binary(binary)
            if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or) =>
        {
            let operation = binary.operation;
            let RValue::Binary(binary) = std::mem::replace(rvalue, RValue::Literal(Literal::Nil))
            else {
                unreachable!()
            };
            *rvalue = reassociate_left(binary, operation);
        }
        _ => {}
    }
    normalize_comparison_order(rvalue);
}

/// `(X and true) or Y -> X or Y` is value-exact only when `X` is `true` where it
/// is truthy. Both forms evaluate `X` first and evaluate `Y` iff `X` is falsy.
fn is_boolean_and_true_or(binary: &Binary) -> bool {
    if binary.operation != BinaryOperation::Or {
        return false;
    }
    let RValue::Binary(and) = &*binary.left else {
        return false;
    };
    and.operation == BinaryOperation::And
        && matches!(&*and.right, RValue::Literal(Literal::Boolean(true)))
        && gives_true(&and.left)
}

/// Whether `value` is `true` where it is truthy.
fn gives_true(value: &RValue) -> bool {
    is_boolean(value) || match value {
        RValue::Binary(Binary { operation: BinaryOperation::And, right, .. }) => gives_true(right),
        RValue::Binary(Binary { operation: BinaryOperation::Or, left, right, .. }) => gives_true(left) && gives_true(right),
        _ => false,
    }
}

fn collapse_boolean_and_true_or(binary: Binary) -> RValue {
    let RValue::Binary(and) = *binary.left else {
        unreachable!()
    };
    Binary::new(*and.left, *binary.right, BinaryOperation::Or).into()
}

fn is_guaranteed_truthy(value: &RValue) -> bool {
    matches!(
        value,
        RValue::Literal(
            Literal::Boolean(true)
            | Literal::Number(_)
            | Literal::String(_)
            | Literal::Vector(..)
            | Literal::VectorD(..),
        ) | RValue::Table(_)
            | RValue::Closure(_)
    )
}

fn is_exact_inverted_ternary(binary: &Binary) -> bool {
    if binary.operation != BinaryOperation::Or {
        return false;
    }
    let RValue::Binary(and) = &*binary.left else {
        return false;
    };
    and.operation == BinaryOperation::And
        && matches!(&*and.left, RValue::Unary(unary) if unary.operation == UnaryOperation::Not)
        && is_guaranteed_truthy(&and.right)
}

fn inverted_ternary(binary: Binary) -> RValue {
    let RValue::Binary(and) = *binary.left else {
        unreachable!()
    };
    let RValue::Unary(not) = *and.left else {
        unreachable!()
    };
    IfExpression::new(*not.value, *binary.right, *and.right).into()
}

/// Part C (§2.4). Flatten the maximal contiguous same-operator (`and`/`or`)
/// spine rooted at `binary` into its operands in left-to-right evaluation order,
/// then rebuild it LEFT-leaning: `((o0 OP o1) OP o2) OP o3 ...`.
///
/// Luau parses `a or b or c` left-associatively as `(a or b) or c`, but the
/// decompiler reconstructs the spine right-leaning (`a or (b or c)`), which the
/// formatter then prints with redundant parens (`a or (b or c)`) because its
/// right-group rule parenthesizes a same-precedence right child. Rebuilding the
/// spine left-leaning matches the parse and drops those parens.
///
/// SOUNDNESS: `and`/`or` are fully associative in Lua *including* short-circuit
/// and side-effect order — `(a or b) or c` and `a or (b or c)` both evaluate
/// `a`, then `b`, then `c`, yielding the identical concrete value (the first
/// truthy operand for `or` / first falsy for `and`, else the last). This is a
/// pure structural move: it never crosses an `and`/`or` boundary (those parens
/// are semantically required), never compares (no NaN concern), and does not
/// call `reduce`/`reduce_condition`. A tree-to-vine walk rotates every same-op
/// right child, then advances left once the current right child is an operand.
/// Each advance completes one binary and each rotation adds one binary to the
/// left spine: O(nodes) work, with no auxiliary allocations or recursive stack.
/// Existing operand boxes are reused, including for already normalized spines.
fn reassociate_left(binary: Binary, operation: BinaryOperation) -> RValue {
    let mut result = RValue::Binary(binary);
    let mut cursor = &mut result;
    loop {
        let rotate = match cursor {
            RValue::Binary(node) if node.operation == operation => {
                matches!(&*node.right, RValue::Binary(right) if right.operation == operation)
            }
            _ => break,
        };
        if rotate {
            let RValue::Binary(mut parent) = std::mem::replace(cursor, Literal::Nil.into()) else {
                unreachable!()
            };
            let RValue::Binary(mut child) = std::mem::replace(&mut *parent.right, Literal::Nil.into()) else {
                unreachable!()
            };
            // (left OP (middle OP right)) -> ((left OP middle) OP right).
            // The emptied right box becomes the child's new left box.
            std::mem::swap(&mut parent.right, &mut child.left);
            *child.left = RValue::Binary(parent);
            *cursor = RValue::Binary(child);
        } else {
            let RValue::Binary(node) = cursor else { unreachable!() };
            // The former flatten/fold rebuilt every logical operator. Preserve
            // that diagnostic policy without discarding its operand storage.
            node.node_origin = Default::default();
            cursor = &mut node.left;
        }
    }
    result
}

#[cfg(test)]
fn reassociate_left_reference(binary: Binary, operation: BinaryOperation) -> RValue {
    let mut operands = Vec::new();
    collect_spine(RValue::Binary(binary), operation, &mut operands);

    let mut iter = operands.into_iter();
    // The spine always has at least two operands (it started as a `Binary`).
    let first = iter.next().expect("spine has at least one operand");
    iter.fold(first, |acc, next| Binary::new(acc, next, operation).into())
}

/// Append the operands of the maximal same-operator spine of `rvalue` to
/// `operands`, in left-to-right order. Operands that are themselves a `Binary`
/// with the SAME `operation` are recursed into (flattened); any other shape —
/// including an `and`/`or` of the *other* operator — is pushed as a single leaf.
/// Children were already normalized by the post-order walk, so this neither
/// re-normalizes them nor needs a fixpoint.
#[cfg(test)]
fn collect_spine(rvalue: RValue, operation: BinaryOperation, operands: &mut Vec<RValue>) {
    let mut pending = vec![rvalue];
    while let Some(value) = pending.pop() {
        match value {
            RValue::Binary(binary) if binary.operation == operation => {
                pending.push(*binary.right);
                pending.push(*binary.left);
            }
            other => operands.push(other),
        }
    }
}

/// Keep all three boxes and the branch origin when no boolean rule applies.
/// Later layout decisions rely on the original single-line span.
fn collapse_if_expression(
    if_expr: IfExpression,
    assume_no_nan: bool,
    facts: &NonNanFacts,
) -> RValue {
    let then_true = is_bool_lit(&if_expr.then_value, true);
    let then_false = is_bool_lit(&if_expr.then_value, false);
    let else_true = is_bool_lit(&if_expr.else_value, true);
    let else_false = is_bool_lit(&if_expr.else_value, false);

    // `if C then false else true` -> `not C`  (unconditional; `not` booleanizes).
    if then_false && else_true {
        return normalize_not(*if_expr.condition, assume_no_nan, facts);
    }
    // `if C then true else false` -> `C`  (only when C is already boolean;
    // checked before the `else false` rule so we emit `C`, not `C and true`).
    if then_true && else_false && is_boolean(&if_expr.condition) {
        return *if_expr.condition;
    }
    // `if C then V else false` -> `C and V`  (only when C is boolean).
    if else_false && is_boolean(&if_expr.condition) {
        return Binary::new(*if_expr.condition, *if_expr.then_value, BinaryOperation::And).into();
    }
    // `if C then true else V` -> `C or V`  (only when C is boolean).
    if then_true && is_boolean(&if_expr.condition) {
        return Binary::new(*if_expr.condition, *if_expr.else_value, BinaryOperation::Or).into();
    }

    if_expr.into()
}

/// Part B. Returns the value-exact, simplified form of `not inner`. `inner` is
/// already normalized.
fn normalize_not(inner: RValue, assume_no_nan: bool, facts: &NonNanFacts) -> RValue {
    match inner {
        // not (a == b) -> a ~= b ; not (a ~= b) -> a == b. Always exact:
        // `==`/`~=` are total booleans and exact complements (even for NaN).
        RValue::Binary(binary) if binary.operation == BinaryOperation::Equal => {
            Binary::new(*binary.left, *binary.right, BinaryOperation::NotEqual).into()
        }
        RValue::Binary(binary) if binary.operation == BinaryOperation::NotEqual => {
            Binary::new(*binary.left, *binary.right, BinaryOperation::Equal).into()
        }
        RValue::Binary(binary)
            if is_relational(binary.operation)
                && (assume_no_nan
                    || (facts.proves(&binary.left) && facts.proves(&binary.right))) =>
        {
            Binary::new(
                *binary.left,
                *binary.right,
                relational_complement(binary.operation),
            )
            .into()
        }
        // not true -> false, not false -> true. Exact, and avoids leaving a
        // `not true` behind when De Morgan negates a boolean-literal operand.
        RValue::Literal(Literal::Boolean(b)) => RValue::Literal(Literal::Boolean(!b)),
        // not (not X) -> X, only when X is provably boolean (else `X` would drop
        // the booleanization the double `not` performs).
        RValue::Unary(unary)
            if unary.operation == UnaryOperation::Not && is_boolean(&unary.value) =>
        {
            *unary.value
        }
        // Decide each logical subtree's readability gate in one bottom-up
        // traversal. Rechecking a leading comparator at every ancestor would
        // make a long left-associated logical spine quadratic.
        RValue::Binary(binary)
            if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or) =>
        {
            let mut value = RValue::Binary(binary);
            if !negate_if_simplifying(&mut value, assume_no_nan, facts) {
                negate_without_simplification(&mut value);
            }
            value
        }
        // Relational comparators, plain locals/fields/calls, non-boolean `not`,
        // literals: keep an explicit `not (...)`. Relational is deliberately
        // never flipped (NaN-unsafe).
        other => Unary::new(other, UnaryOperation::Not).into(),
    }
}

/// Leave refused subtrees completely intact. An accepted child proves its
/// logical parent eligible too, so it can be rewritten immediately without a
/// separate summary map or rollback. Boolean literals fold when negated but do
/// not independently trigger De Morgan: the legacy readability gate excludes
/// them, unlike equality and boolean double-negation.
fn negate_if_simplifying(value: &mut RValue, assume_no_nan: bool, facts: &NonNanFacts) -> bool {
    #[cfg(test)]
    NEGATION_GATE_VISITS.with(|visits| visits.set(visits.get() + 1));
    if let RValue::Binary(binary) = value
        && matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or)
    {
        let left = negate_if_simplifying(&mut binary.left, assume_no_nan, facts);
        let right = negate_if_simplifying(&mut binary.right, assume_no_nan, facts);
        if !left && !right { return false; }
        if !left { negate_without_simplification(&mut binary.left); }
        if !right { negate_without_simplification(&mut binary.right); }
        binary.operation = if binary.operation == BinaryOperation::And { BinaryOperation::Or }
            else { BinaryOperation::And };
        // The former Binary::new had no operator-root ancestry. Keep that
        // policy while reusing both operand boxes and untouched child origins.
        binary.node_origin = Default::default();
        return true;
    }
    if !negation_simplifies(value, assume_no_nan, facts) { return false; }
    *value = normalize_not(std::mem::replace(value, Literal::Nil.into()), assume_no_nan, facts);
    true
}

/// Only the Boolean literal fold is possible after a negative readability
/// proof. In particular, keep an entire refused logical subtree under one not.
fn negate_without_simplification(value: &mut RValue) {
    *value = match std::mem::replace(value, Literal::Nil.into()) {
        RValue::Literal(Literal::Boolean(value)) => Literal::Boolean(!value).into(),
        other => Unary::new(other, UnaryOperation::Not).into(),
    };
}

#[cfg(test)]
thread_local! { static NEGATION_GATE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
fn normalize_not_reference(inner: RValue, assume_no_nan: bool, facts: &NonNanFacts) -> RValue {
    match inner {
        // not (a == b) -> a ~= b ; not (a ~= b) -> a == b. Always exact:
        // `==`/`~=` are total booleans and exact complements (even for NaN).
        RValue::Binary(binary) if binary.operation == BinaryOperation::Equal => {
            Binary::new(*binary.left, *binary.right, BinaryOperation::NotEqual).into()
        }
        RValue::Binary(binary) if binary.operation == BinaryOperation::NotEqual => {
            Binary::new(*binary.left, *binary.right, BinaryOperation::Equal).into()
        }
        RValue::Binary(binary)
            if is_relational(binary.operation)
                && (assume_no_nan
                    || (facts.proves(&binary.left) && facts.proves(&binary.right))) =>
        {
            Binary::new(
                *binary.left,
                *binary.right,
                relational_complement(binary.operation),
            )
            .into()
        }
        // not true -> false, not false -> true. Exact, and avoids leaving a
        // `not true` behind when De Morgan negates a boolean-literal operand.
        RValue::Literal(Literal::Boolean(b)) => RValue::Literal(Literal::Boolean(!b)),
        // not (not X) -> X, only when X is provably boolean (else `X` would drop
        // the booleanization the double `not` performs).
        RValue::Unary(unary)
            if unary.operation == UnaryOperation::Not && is_boolean(&unary.value) =>
        {
            *unary.value
        }
        // De Morgan, gated on net simplification (readability only — the identity
        // is exact regardless): `not (a and b)` -> `not a or not b`, etc. The
        // operand negations recurse through `normalize_not_reference`, so a `not X` operand
        // is kept value-safe (NOT stripped via `negate`).
        RValue::Binary(binary)
            if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or)
                && (negation_simplifies(&binary.left, assume_no_nan, facts)
                    || negation_simplifies(&binary.right, assume_no_nan, facts)) =>
        {
            let flipped = if binary.operation == BinaryOperation::And {
                BinaryOperation::Or
            } else {
                BinaryOperation::And
            };
            let left = normalize_not_reference(*binary.left, assume_no_nan, facts);
            let right = normalize_not_reference(*binary.right, assume_no_nan, facts);
            Binary::new(left, right, flipped).into()
        }
        // Relational comparators, plain locals/fields/calls, non-boolean `not`,
        // literals: keep an explicit `not (...)`. Relational is deliberately
        // never flipped (NaN-unsafe).
        other => Unary::new(other, UnaryOperation::Not).into(),
    }
}


/// Readability gate for De Morgan: would negating `x` collapse it (flip a `==`,
/// strip a boolean double-`not`) rather than just wrap it in a fresh `not`? This
/// keeps `not (p and p.Parent)` (plain guard) untouched while expanding
/// `not (a == 1 and b == 2)`.
fn negation_simplifies(x: &RValue, assume_no_nan: bool, facts: &NonNanFacts) -> bool {
    #[cfg(test)]
    NEGATION_GATE_VISITS.with(|visits| visits.set(visits.get() + 1));
    match x {
        RValue::Unary(unary) if unary.operation == UnaryOperation::Not => is_boolean(&unary.value),
        RValue::Binary(binary)
            if matches!(
                binary.operation,
                BinaryOperation::Equal | BinaryOperation::NotEqual
            ) =>
        {
            true
        }
        RValue::Binary(binary)
            if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or) =>
        {
            negation_simplifies(&binary.left, assume_no_nan, facts)
                || negation_simplifies(&binary.right, assume_no_nan, facts)
        }
        RValue::Binary(binary) if is_relational(binary.operation) => {
            assume_no_nan || (facts.proves(&binary.left) && facts.proves(&binary.right))
        }
        _ => false,
    }
}

fn is_relational(operation: BinaryOperation) -> bool {
    matches!(
        operation,
        BinaryOperation::LessThan
            | BinaryOperation::LessThanOrEqual
            | BinaryOperation::GreaterThan
            | BinaryOperation::GreaterThanOrEqual
    )
}

fn relational_complement(operation: BinaryOperation) -> BinaryOperation {
    match operation {
        BinaryOperation::LessThan => BinaryOperation::GreaterThanOrEqual,
        BinaryOperation::LessThanOrEqual => BinaryOperation::GreaterThan,
        BinaryOperation::GreaterThan => BinaryOperation::LessThanOrEqual,
        BinaryOperation::GreaterThanOrEqual => BinaryOperation::LessThan,
        _ => unreachable!("relational_complement requires a relational operator"),
    }
}

fn swapped_comparison(operation: BinaryOperation) -> Option<BinaryOperation> {
    Some(match operation {
        BinaryOperation::Equal | BinaryOperation::NotEqual => operation,
        BinaryOperation::LessThan => BinaryOperation::GreaterThan,
        BinaryOperation::LessThanOrEqual => BinaryOperation::GreaterThanOrEqual,
        BinaryOperation::GreaterThan => BinaryOperation::LessThan,
        BinaryOperation::GreaterThanOrEqual => BinaryOperation::LessThanOrEqual,
        _ => return None,
    })
}

/// Put a literal on the right (`5 < x` -> `x > 5`). This is an operator-level
/// identity, including NaN behavior; it does not complement a predicate.
fn normalize_comparison_order(value: &mut RValue) {
    let RValue::Binary(binary) = value else {
        return;
    };
    if !matches!(&*binary.left, RValue::Literal(_)) || matches!(&*binary.right, RValue::Literal(_))
    {
        return;
    }
    let Some(operation) = swapped_comparison(binary.operation) else {
        return;
    };
    std::mem::swap(&mut binary.left, &mut binary.right);
    binary.operation = operation;
}

fn is_bool_lit(value: &RValue, expected: bool) -> bool {
    matches!(value, RValue::Literal(Literal::Boolean(b)) if *b == expected)
}

#[cfg(test)]
mod tests {
    use super::{normalize_conditions, normalize_conditions_with_options};
    use crate::{
        Assign, Binary, BinaryOperation, Block, Call, Global, IfExpression, Index, LValue, Literal,
        Local, MethodCall, RValue, RcLocal, Return, Statement, Unary, UnaryOperation,
    };

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    #[test]
    fn the_positive_branch_stands_first() {
        let flag = local("flag");
        let call = |name: &str| -> Statement { Call::new(global(name), vec![]).into() };
        let normalized = |then: Vec<Statement>, other: Vec<Statement>| {
            let mut block = Block(vec![crate::If::new(not(lv(&flag)), Block(then), Block(other)).into()]);
            super::normalize_for_statement_output(&mut block, false);
            block.to_string()
        };
        let both = "if flag then\n\tb()\nelse\n\ta()\nend";
        assert_eq!(normalized(vec![call("a")], vec![call("b")]), both);
        // One block may be both arms.
        let mut shared = crate::If::new(not(lv(&flag)), Block(vec![call("a")]), Block::default());
        shared.else_block = shared.then_block.clone();
        let mut shared = Block(vec![shared.into()]);
        super::normalize_for_statement_output(&mut shared, false);
        assert_eq!(shared.to_string(), "if flag then\n\ta()\nelse\n\ta()\nend");
        // Nothing to turn, an `elseif`, and lines that would push `else` away.
        assert!(normalized(vec![call("a")], vec![]).starts_with("if not flag then"));
        let chain = crate::If::new(global("other"), Block(vec![call("b")]), Block(vec![call("c")])).into();
        assert!(normalized(vec![call("a")], vec![chain]).starts_with("if not flag then"));
        assert!(normalized(vec![call("a")], vec![call("b"); 12]).starts_with("if not flag then"));
    }

    #[test]
    fn a_local_tested_for_itself_is_one_or() {
        let (x, y) = (local("x"), local("y"));
        let nil = || RValue::Literal(Literal::Nil);
        let binary = |left, operation, right| -> RValue { Binary::new(left, right, operation).into() };
        let not = |value| -> RValue { Unary::new(value, UnaryOperation::Not).into() };
        let is_nil = |of: &RcLocal| binary(lv(of), BinaryOperation::Equal, nil());
        let is_some = |of: &RcLocal| binary(lv(of), BinaryOperation::NotEqual, nil());
        let select = |condition, then: RValue, other: RValue| -> RValue { IfExpression::new(condition, then, other).into() };
        let folded = |value: RValue| {
            let mut block = Block(vec![Return::new(vec![value]).into()]);
            super::fold_self_tests(&mut block);
            block.to_string()
        };
        let default = || Call::new(global("default"), vec![]).into();
        for (value, expected) in [
            (binary(is_nil(&x), BinaryOperation::Or, not(lv(&x))), "return not x"),
            (binary(not(lv(&x)), BinaryOperation::Or, is_nil(&x)), "return not x"),
            (binary(binary(is_some(&x), BinaryOperation::And, lv(&x)), BinaryOperation::Or, default()), "return x or default()"),
            (binary(binary(not(lv(&x)), BinaryOperation::And, number(24.0)), BinaryOperation::Or, lv(&x)), "return x or 24"),
            (binary(binary(binary(is_nil(&x), BinaryOperation::Or, not(lv(&x))), BinaryOperation::And, number(24.0)), BinaryOperation::Or, lv(&x)),
                "return x or 24"),
            (select(lv(&x), lv(&x), default()), "return x or default()"),
            (select(not(lv(&x)), default(), lv(&x)), "return x or default()"),
            // Another local, or a second operand that may be falsy, says something else.
            (binary(is_nil(&x), BinaryOperation::Or, not(lv(&y))), "return x == nil or not y"),
            (binary(binary(not(lv(&x)), BinaryOperation::And, lv(&y)), BinaryOperation::Or, lv(&x)), "return not x and y or x"),
            (binary(binary(is_some(&x), BinaryOperation::And, lv(&y)), BinaryOperation::Or, number(1.0)), "return x ~= nil and y or 1"),
            (select(lv(&x), lv(&y), number(1.0)), "return if x then y else 1"),
            (binary(is_some(&x), BinaryOperation::And, lv(&x)), "return x ~= nil and x"),
        ] {
            assert_eq!(folded(value), expected);
        }
    }

    fn lv(local: &RcLocal) -> RValue {
        RValue::Local(local.clone())
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global(name.as_bytes().to_vec()))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn number(value: f64) -> RValue {
        RValue::Literal(Literal::Number(value))
    }

    fn boolean(value: bool) -> RValue {
        RValue::Literal(Literal::Boolean(value))
    }

    fn nil() -> RValue {
        RValue::Literal(Literal::Nil)
    }

    fn field(receiver: &RcLocal, key: &str) -> RValue {
        RValue::Index(Index::new(lv(receiver), string(key)))
    }

    fn eq(a: RValue, b: RValue) -> RValue {
        Binary::new(a, b, BinaryOperation::Equal).into()
    }

    fn ne(a: RValue, b: RValue) -> RValue {
        Binary::new(a, b, BinaryOperation::NotEqual).into()
    }

    fn lt(a: RValue, b: RValue) -> RValue {
        Binary::new(a, b, BinaryOperation::LessThan).into()
    }

    fn and(a: RValue, b: RValue) -> RValue {
        Binary::new(a, b, BinaryOperation::And).into()
    }

    fn or(a: RValue, b: RValue) -> RValue {
        Binary::new(a, b, BinaryOperation::Or).into()
    }

    fn not(a: RValue) -> RValue {
        Unary::new(a, UnaryOperation::Not).into()
    }

    fn if_expr(condition: RValue, then_value: RValue, else_value: RValue) -> RValue {
        RValue::IfExpression(IfExpression::new(condition, then_value, else_value))
    }

    #[test]
    fn untouched_choice_keeps_the_branch_span_origin_and_operand_storage() {
        let mut expr = IfExpression::new(global("choose"), string("yes"), nil());
        expr.node_origin = crate::node_origins::Origin::synthesized("source-choice");
        expr.node_origin.1 = crate::source_lines::SourceLines::at(37);
        let boxes = |expr: &IfExpression| {
            [&expr.condition, &expr.then_value, &expr.else_value].map(|v| std::ptr::from_ref(&**v))
        };
        let before = boxes(&expr);
        let mut block = Block(vec![ret(expr.into())]);
        normalize_conditions(&mut block);
        let Statement::Return(ret) = &block[0] else { panic!() };
        let RValue::IfExpression(expr) = &ret.values[0] else { panic!() };
        assert_eq!(boxes(expr), before);
        assert_eq!(expr.node_origin.1.first(), Some(37));
        let origin = expr.node_origin.0.as_ref().unwrap();
        assert_eq!(origin.synthesized, Some("source-choice"));
        assert!(!origin.cloned);
    }

    fn ret(value: RValue) -> Statement {
        Return::new(vec![value]).into()
    }

    fn assign_field(receiver: &RcLocal, key: &str, value: RValue) -> Statement {
        Assign::new(
            vec![LValue::Index(Index::new(lv(receiver), string(key)))],
            vec![value],
        )
        .into()
    }

    fn render(statement: Statement) -> String {
        let mut block = Block(vec![statement]);
        normalize_conditions(&mut block);
        block.to_string()
    }

    fn render_assuming_no_nan(statement: Statement) -> String {
        let mut block = Block(vec![statement]);
        normalize_conditions_with_options(&mut block, true);
        block.to_string()
    }

    #[derive(Clone, Debug)]
    enum TestValue {
        Nil,
        Boolean(bool),
        Number(f64),
        String(Vec<u8>),
    }

    fn test_value_eq(left: &TestValue, right: &TestValue) -> bool {
        match (left, right) {
            (TestValue::Nil, TestValue::Nil) => true,
            (TestValue::Boolean(left), TestValue::Boolean(right)) => left == right,
            (TestValue::Number(left), TestValue::Number(right)) => {
                left.to_bits() == right.to_bits()
            }
            (TestValue::String(left), TestValue::String(right)) => left == right,
            _ => false,
        }
    }

    fn lua_equal(left: &TestValue, right: &TestValue) -> bool {
        match (left, right) {
            (TestValue::Nil, TestValue::Nil) => true,
            (TestValue::Boolean(left), TestValue::Boolean(right)) => left == right,
            (TestValue::Number(left), TestValue::Number(right)) => left == right,
            (TestValue::String(left), TestValue::String(right)) => left == right,
            _ => false,
        }
    }

    fn truthy(value: &TestValue) -> bool {
        !matches!(value, TestValue::Nil | TestValue::Boolean(false))
    }

    fn eval(value: &RValue, environment: &[(RcLocal, TestValue)]) -> TestValue {
        match value {
            RValue::Local(local) => environment
                .iter()
                .find(|(candidate, _)| candidate == local)
                .map(|(_, value)| value.clone())
                .expect("truth-table local missing from environment"),
            RValue::Literal(Literal::Nil) => TestValue::Nil,
            RValue::Literal(Literal::Boolean(value)) => TestValue::Boolean(*value),
            RValue::Literal(Literal::Number(value)) => TestValue::Number(*value),
            RValue::Literal(Literal::String(value)) => TestValue::String(value.clone()),
            RValue::Unary(unary) if unary.operation == UnaryOperation::Not => {
                TestValue::Boolean(!truthy(&eval(&unary.value, environment)))
            }
            RValue::Unary(unary) if unary.operation == UnaryOperation::Negate => {
                let TestValue::Number(value) = eval(&unary.value, environment) else {
                    panic!("numeric truth-table negation received a non-number")
                };
                TestValue::Number(-value)
            }
            RValue::Binary(binary) if binary.operation == BinaryOperation::And => {
                let left = eval(&binary.left, environment);
                if truthy(&left) {
                    eval(&binary.right, environment)
                } else {
                    left
                }
            }
            RValue::Binary(binary) if binary.operation == BinaryOperation::Or => {
                let left = eval(&binary.left, environment);
                if truthy(&left) {
                    left
                } else {
                    eval(&binary.right, environment)
                }
            }
            RValue::Binary(binary)
                if matches!(
                    binary.operation,
                    BinaryOperation::Equal | BinaryOperation::NotEqual
                ) =>
            {
                let equal = lua_equal(
                    &eval(&binary.left, environment),
                    &eval(&binary.right, environment),
                );
                TestValue::Boolean(if binary.operation == BinaryOperation::Equal {
                    equal
                } else {
                    !equal
                })
            }
            RValue::Binary(binary) if binary.operation.is_comparator() => {
                let TestValue::Number(left) = eval(&binary.left, environment) else {
                    panic!("relational truth-table operand is not numeric")
                };
                let TestValue::Number(right) = eval(&binary.right, environment) else {
                    panic!("relational truth-table operand is not numeric")
                };
                let result = match binary.operation {
                    BinaryOperation::LessThan => left < right,
                    BinaryOperation::LessThanOrEqual => left <= right,
                    BinaryOperation::GreaterThan => left > right,
                    BinaryOperation::GreaterThanOrEqual => left >= right,
                    _ => unreachable!(),
                };
                TestValue::Boolean(result)
            }
            RValue::IfExpression(if_expression) => {
                if truthy(&eval(&if_expression.condition, environment)) {
                    eval(&if_expression.then_value, environment)
                } else {
                    eval(&if_expression.else_value, environment)
                }
            }
            other => panic!("unsupported truth-table expression: {other:?}"),
        }
    }

    /// Exhaustively compare concrete values over {nil, false, truthy-number} for
    /// up to four variables. This catches truthiness-preserving but value-unsafe
    /// rewrites (the central `and`/`or` pitfall) automatically.
    fn assert_ternary_domain_preserved(input: RValue, locals: &[RcLocal]) {
        assert!(locals.len() <= 4);
        let before = input.clone();
        let mut block = Block(vec![ret(input)]);
        normalize_conditions(&mut block);
        let Statement::Return(output) = &block.0[0] else {
            unreachable!()
        };
        let after = &output.values[0];
        let domain = [
            TestValue::Nil,
            TestValue::Boolean(false),
            TestValue::Number(7.0),
        ];

        for mut case in 0..3usize.pow(locals.len() as u32) {
            let mut environment = Vec::with_capacity(locals.len());
            for local in locals {
                environment.push((local.clone(), domain[case % 3].clone()));
                case /= 3;
            }
            let before_value = eval(&before, &environment);
            let after_value = eval(after, &environment);
            assert!(
                test_value_eq(&before_value, &after_value),
                "truth table mismatch for {environment:?}: before={before_value:?}, after={after_value:?}; expression={after:?}"
            );
        }
    }

    // ---- Part A: IfExpression collapse ----

    #[test]
    fn exhaustive_truth_table_for_value_sensitive_rules() {
        let a = local("a");
        let b = local("b");
        let c = local("c");

        assert_ternary_domain_preserved(
            if_expr(eq(lv(&a), lv(&b)), eq(lv(&b), lv(&c)), boolean(false)),
            &[a.clone(), b.clone(), c.clone()],
        );
        assert_ternary_domain_preserved(
            or(and(not(lv(&a)), number(1.0)), lv(&b)),
            &[a.clone(), b.clone()],
        );
        assert_ternary_domain_preserved(
            or(and(not(lv(&a)), boolean(true)), lv(&b)),
            &[a.clone(), b.clone()],
        );
        assert_ternary_domain_preserved(
            not(and(eq(lv(&a), lv(&b)), ne(lv(&b), lv(&c)))),
            &[a, b, c],
        );
    }

    #[test]
    fn exhaustive_nan_table_keeps_default_relational_negation_exact() {
        let a = local("a");
        let b = local("b");
        let before = not(lt(lv(&a), lv(&b)));
        let mut block = Block(vec![ret(before.clone())]);
        normalize_conditions(&mut block);
        let Statement::Return(output) = &block.0[0] else {
            unreachable!()
        };
        let after = &output.values[0];
        let numbers = [f64::NAN, -1.0, 0.0, 1.0];
        for left in numbers {
            for right in numbers {
                let environment = vec![
                    (a.clone(), TestValue::Number(left)),
                    (b.clone(), TestValue::Number(right)),
                ];
                assert!(test_value_eq(
                    &eval(&before, &environment),
                    &eval(after, &environment)
                ));
            }
        }
    }

    #[test]
    fn comparator_then_value_else_false_becomes_and() {
        // return if typeof(p) == "number" then p >= 1 else false
        let p = local("p");
        let cond = eq(
            Call::new(global("typeof"), vec![lv(&p)]).into(),
            string("number"),
        );
        let then = Binary::new(lv(&p), number(1.0), BinaryOperation::GreaterThanOrEqual).into();
        assert_eq!(
            render(ret(if_expr(cond, then, boolean(false)))),
            "return typeof(p) == \"number\" and p >= 1"
        );
    }

    #[test]
    fn and_chain_of_comparators_else_false_becomes_and() {
        // return if (typeof(p) == "number" and p >= 1) then p <= 6 else false
        let p = local("p");
        let cond = and(
            eq(
                Call::new(global("typeof"), vec![lv(&p)]).into(),
                string("number"),
            ),
            Binary::new(lv(&p), number(1.0), BinaryOperation::GreaterThanOrEqual).into(),
        );
        let then = Binary::new(lv(&p), number(6.0), BinaryOperation::LessThanOrEqual).into();
        assert_eq!(
            render(ret(if_expr(cond, then, boolean(false)))),
            "return typeof(p) == \"number\" and p >= 1 and p <= 6"
        );
    }

    #[test]
    fn then_true_else_false_becomes_condition() {
        // return if a == b then true else false  ->  return a == b
        let a = local("a");
        let b = local("b");
        assert_eq!(
            render(ret(if_expr(
                eq(lv(&a), lv(&b)),
                boolean(true),
                boolean(false)
            ))),
            "return a == b"
        );
    }

    #[test]
    fn then_false_else_true_becomes_not_even_for_nonboolean() {
        // return if p then false else true  ->  return not p   (always safe)
        let p = local("p");
        assert_eq!(
            render(ret(if_expr(lv(&p), boolean(false), boolean(true)))),
            "return not p"
        );
    }

    #[test]
    fn then_false_else_true_flips_equality() {
        // return if a == b then false else true  ->  return a ~= b
        let a = local("a");
        let b = local("b");
        assert_eq!(
            render(ret(if_expr(
                eq(lv(&a), lv(&b)),
                boolean(false),
                boolean(true)
            ))),
            "return a ~= b"
        );
    }

    #[test]
    fn comparator_then_true_else_value_becomes_or() {
        // return if x ~= nil then true else v  ->  return x ~= nil or v
        let x = local("x");
        let v = local("v");
        assert_eq!(
            render(ret(if_expr(ne(lv(&x), nil()), boolean(true), lv(&v)))),
            "return x ~= nil or v"
        );
    }

    #[test]
    fn refuses_nonboolean_condition_else_false() {
        // Mirrors BlackMarket.luau:1035. C = p._marketFrame (field, not boolean).
        let p = local("p");
        let market_frame_visible =
            RValue::Index(Index::new(field(&p, "_marketFrame"), string("Visible")));
        let then = or(market_frame_visible, boolean(false));
        assert_eq!(
            render(ret(if_expr(
                field(&p, "_marketFrame"),
                then,
                boolean(false)
            ))),
            "return if p._marketFrame then p._marketFrame.Visible or false else false"
        );
    }

    #[test]
    fn refuses_plain_local_condition_else_false() {
        let p = local("p");
        let v = local("v3");
        assert_eq!(
            render(ret(if_expr(lv(&p), lv(&v), boolean(false)))),
            "return if p then v3 else false"
        );
    }

    #[test]
    fn refuses_else_nil_value_context() {
        // false vs nil are distinct values; never collapse in value context.
        let a = local("a");
        let b = local("b");
        let v = local("v");
        assert_eq!(
            render(ret(if_expr(eq(lv(&a), lv(&b)), lv(&v), nil()))),
            "return if a == b then v else nil"
        );
    }

    #[test]
    fn refuses_call_condition_else_false() {
        // C = isReady() — a call result is not provably boolean.
        let v = local("v");
        let cond = Call::new(global("isReady"), vec![]).into();
        assert_eq!(
            render(ret(if_expr(cond, lv(&v), boolean(false)))),
            "return if isReady() then v else false"
        );
    }

    // ---- Part B: not-normalization / De Morgan ----

    #[test]
    fn demorgan_not_equality_or_flips_to_and_notequal() {
        // not (p5 == 2 or p5 == 3)  ->  p5 ~= 2 and p5 ~= 3
        let p5 = local("p5");
        assert_eq!(
            render(ret(not(or(
                eq(lv(&p5), number(2.0)),
                eq(lv(&p5), number(3.0))
            )))),
            "return p5 ~= 2 and p5 ~= 3"
        );
    }

    #[test]
    fn demorgan_not_notequal_and_flips_to_equal_or() {
        // not (a ~= b and c ~= d)  ->  a == b or c == d
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        assert_eq!(
            render(ret(not(and(ne(lv(&a), lv(&b)), ne(lv(&c), lv(&d)))))),
            "return a == b or c == d"
        );
    }

    #[test]
    fn demorgan_flagship_typeof_table_length() {
        // not (typeof(p) == "table" and #p ~= 0)  ->  typeof(p) ~= "table" or #p == 0
        let p = local("p");
        let typeof_table = eq(
            Call::new(global("typeof"), vec![lv(&p)]).into(),
            string("table"),
        );
        let len_ne_zero = ne(
            Unary::new(lv(&p), UnaryOperation::Length).into(),
            number(0.0),
        );
        assert_eq!(
            render(ret(not(and(typeof_table, len_ne_zero)))),
            "return typeof(p) ~= \"table\" or #p == 0"
        );
    }

    #[test]
    fn demorgan_folds_negated_boolean_literal_operand() {
        // not (a == b and true)  ->  a ~= b or false  (no `not true` left behind)
        let a = local("a");
        let b = local("b");
        assert_eq!(
            render(ret(not(and(eq(lv(&a), lv(&b)), boolean(true))))),
            "return a ~= b or false"
        );
    }

    #[test]
    fn not_equality_flips() {
        // not (a == b)  ->  a ~= b
        let a = local("a");
        let b = local("b");
        assert_eq!(render(ret(not(eq(lv(&a), lv(&b))))), "return a ~= b");
    }

    #[test]
    fn refuses_relational_flip_nan_safety() {
        // not (a < b) must stay `not (a < b)`, never `a >= b` (NaN).
        let a = local("a");
        let b = local("b");
        assert_eq!(render(ret(not(lt(lv(&a), lv(&b))))), "return not (a < b)");
    }

    #[test]
    fn flips_relational_when_both_operands_are_proven_non_nan() {
        assert_eq!(
            render(ret(not(lt(number(1.0), number(2.0))))),
            "return 1 >= 2"
        );
    }

    #[test]
    fn one_non_nan_operand_is_not_enough() {
        let x = local("x");
        assert_eq!(
            render(ret(not(lt(lv(&x), number(2.0))))),
            "return not (x < 2)"
        );
    }

    #[test]
    fn length_is_not_non_nan_without_primitive_type_proof() {
        let value = local("value");
        let length = Unary::new(lv(&value), UnaryOperation::Length).into();
        assert_eq!(
            render(ret(not(lt(length, number(0.0))))),
            "return not (#value < 0)"
        );
    }

    #[test]
    fn mutable_standard_library_global_is_not_non_nan_proof() {
        let huge = RValue::Index(Index::new(global("math"), string("huge")));
        assert_eq!(
            render(ret(not(lt(huge, number(0.0))))),
            "return not (math.huge < 0)"
        );
    }

    #[test]
    fn single_assignment_non_nan_propagates_to_relational() {
        let x = local("x");
        let mut declaration = Assign::new(vec![LValue::Local(x.clone())], vec![number(5.0)]);
        declaration.prefix = true;
        let mut block = Block(vec![
            Statement::Assign(declaration),
            ret(not(lt(lv(&x), number(10.0)))),
        ]);
        normalize_conditions(&mut block);
        assert_eq!(block.to_string(), "local x = 5\nreturn x >= 10");
    }

    #[test]
    fn later_assignment_does_not_prove_earlier_use_non_nan() {
        let x = local("x");
        let mut assignment = Assign::new(vec![LValue::Local(x.clone())], vec![number(1.0)]);
        assignment.prefix = false;
        let mut block = Block(vec![
            ret(not(lt(lv(&x), number(0.0)))),
            Statement::Assign(assignment),
        ]);

        normalize_conditions(&mut block);

        assert_eq!(block.to_string(), "return not (x < 0)\nx = 1");
    }

    #[test]
    fn branch_assignment_does_not_prove_post_branch_use() {
        let condition = local("condition");
        let x = local("x");
        let assignment: Statement =
            Assign::new(vec![LValue::Local(x.clone())], vec![number(1.0)]).into();
        let branch: Statement =
            crate::If::new(lv(&condition), Block(vec![assignment]), Block::default()).into();
        let mut block = Block(vec![branch, ret(not(lt(lv(&x), number(0.0))))]);

        normalize_conditions(&mut block);

        assert!(block.to_string().ends_with("return not (x < 0)"));
    }

    #[test]
    fn assume_no_nan_flag_flips_unknown_relational() {
        let x = local("x");
        let y = local("y");
        assert_eq!(
            render_assuming_no_nan(ret(not(lt(lv(&x), lv(&y))))),
            "return x >= y"
        );
    }

    #[test]
    fn literal_left_comparison_is_swapped_exactly() {
        let x = local("x");
        assert_eq!(render(ret(lt(number(5.0), lv(&x)))), "return x > 5");
    }

    #[test]
    fn inverted_truthy_and_or_becomes_if_expression() {
        let condition = local("condition");
        let fallback = local("fallback");
        assert_eq!(
            render(ret(or(
                and(not(lv(&condition)), number(1.0)),
                lv(&fallback),
            ))),
            "return if condition then fallback else 1"
        );
    }

    #[test]
    fn boolean_and_true_or_collapses_before_inverted_ternary() {
        let a = local("a");
        let b = local("b");
        let fallback = local("fallback");
        assert_eq!(
            render(ret(or(
                and(not(eq(lv(&a), lv(&b))), boolean(true)),
                lv(&fallback),
            ))),
            "return a ~= b or fallback"
        );
    }

    #[test]
    fn isa_is_not_assumed_boolean_without_receiver_type() {
        let instance = local("instance");
        let fallback = local("fallback");
        let is_part = MethodCall::new(lv(&instance), "IsA".into(), vec![string("Part")]).into();
        assert_eq!(
            render(ret(or(and(is_part, boolean(true)), lv(&fallback),))),
            "return instance:IsA(\"Part\") and true or fallback"
        );
    }

    #[test]
    fn nonboolean_and_true_or_is_not_collapsed() {
        let value = local("value");
        let fallback = local("fallback");
        assert_eq!(
            render(ret(or(and(lv(&value), boolean(true)), lv(&fallback),))),
            "return value and true or fallback"
        );
    }

    #[test]
    fn inverted_and_or_refuses_falsy_middle_value() {
        let condition = local("condition");
        let fallback = local("fallback");
        assert_eq!(
            render(ret(or(
                and(not(lv(&condition)), boolean(false)),
                lv(&fallback),
            ))),
            "return not condition and false or fallback"
        );
    }

    #[test]
    fn refuses_relational_inside_disjunction() {
        // not (stock >= 1 or stock == -1) — relational present, gate sees the
        // `== -1` and would expand, but the `>=` operand must not be flipped.
        // Expansion yields `not (stock >= 1) and stock ~= -1` (relational kept
        // under an explicit `not`).
        let stock = local("stock");
        let ge = Binary::new(lv(&stock), number(1.0), BinaryOperation::GreaterThanOrEqual).into();
        let eq_neg = eq(lv(&stock), number(-1.0));
        assert_eq!(
            render(ret(not(or(ge, eq_neg)))),
            "return not (stock >= 1) and stock ~= -1"
        );
    }

    #[test]
    fn leaves_plain_field_guard_unchanged() {
        // not (p and p.Parent) — no comparator operands, gate refuses to expand.
        let p = local("p");
        assert_eq!(
            render(ret(not(and(lv(&p), field(&p, "Parent"))))),
            "return not (p and p.Parent)"
        );
    }

    #[test]
    fn double_not_strip_only_when_boolean() {
        // not (not (a == b))  ->  a == b   (inner is boolean -> strip is safe)
        let a = local("a");
        let b = local("b");
        assert_eq!(render(ret(not(not(eq(lv(&a), lv(&b)))))), "return a == b");
    }

    #[test]
    fn double_not_kept_when_nonboolean() {
        // not (not p) with p non-boolean must NOT strip to `p` (value-unsafe:
        // `not (not 0)` is true, not 0). The formatter renders the kept double
        // negation as `not not p` (no parens needed — equal unary precedence).
        let p = local("p");
        assert_eq!(render(ret(not(not(lv(&p))))), "return not not p");
    }

    // ---- traversal / interaction ----

    #[test]
    fn collapses_inside_assignment_field() {
        // v.IsVisible = if a == b then v2 else false
        let v = local("v");
        let a = local("a");
        let b = local("b");
        let v2 = local("v2");
        assert_eq!(
            render(assign_field(
                &v,
                "IsVisible",
                if_expr(eq(lv(&a), lv(&b)), lv(&v2), boolean(false))
            )),
            "v.IsVisible = a == b and v2"
        );
    }

    #[test]
    fn collapses_if_statement_condition() {
        // if (if c == d then false else true) then return end
        // condition collapses to `not (c == d)` -> `c ~= d`.
        let c = local("c");
        let d = local("d");
        let stmt: Statement = crate::If::new(
            if_expr(eq(lv(&c), lv(&d)), boolean(false), boolean(true)),
            Block(vec![Return::new(vec![]).into()]),
            Block(vec![]),
        )
        .into();
        assert_eq!(render(stmt), "if c ~= d then\n\treturn\nend");
    }

    #[test]
    fn idempotent_on_second_run() {
        let p = local("p");
        let input = ret(not(or(eq(lv(&p), number(2.0)), eq(lv(&p), number(3.0)))));
        let mut block = Block(vec![input]);
        normalize_conditions(&mut block);
        let once = block.to_string();
        normalize_conditions(&mut block);
        assert_eq!(once, block.to_string());
        assert_eq!(once, "return p ~= 2 and p ~= 3");
    }

    #[test]
    fn nested_if_expression_in_arm() {
        // if a == b then (if c == d then true else false) else false
        //   inner collapses to `c == d`, then outer to `a == b and c == d`.
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        let inner = if_expr(eq(lv(&c), lv(&d)), boolean(true), boolean(false));
        let outer = if_expr(eq(lv(&a), lv(&b)), inner, boolean(false));
        assert_eq!(render(ret(outer)), "return a == b and c == d");
    }

    #[test]
    fn refuses_then_nil() {
        // `then nil` is not a handled shape -> left verbatim.
        let a = local("a");
        let b = local("b");
        let v = local("v");
        assert_eq!(
            render(ret(if_expr(eq(lv(&a), lv(&b)), nil(), lv(&v)))),
            "return if a == b then nil else v"
        );
    }

    #[test]
    fn refuses_then_false_else_value() {
        // `then false else <non-true>` is not a handled shape -> left verbatim.
        let a = local("a");
        let b = local("b");
        let v = local("v");
        assert_eq!(
            render(ret(if_expr(eq(lv(&a), lv(&b)), boolean(false), lv(&v)))),
            "return if a == b then false else v"
        );
    }

    #[test]
    fn normalizes_inside_while_condition() {
        // while not (a == b) do ... -> while a ~= b do ...
        let a = local("a");
        let b = local("b");
        let stmt: Statement = crate::While::new(
            not(eq(lv(&a), lv(&b))),
            Block(vec![Return::new(vec![]).into()]),
        )
        .into();
        assert!(
            render(stmt).starts_with("while a ~= b do"),
            "while condition not normalized"
        );
    }

    #[test]
    fn normalizes_inside_for_loop_body() {
        // for x in pairs do return if a == b then true else false end
        //   -> body return collapses to `return a == b`.
        let a = local("a");
        let b = local("b");
        let body = vec![ret(if_expr(
            eq(lv(&a), lv(&b)),
            boolean(true),
            boolean(false),
        ))];
        let stmt: Statement =
            crate::GenericFor::new(vec![local("x")], vec![global("pairs")], Block(body)).into();
        assert!(
            render(stmt).contains("return a == b"),
            "for-loop body not normalized"
        );
    }

    #[test]
    fn normalizes_inside_closure_body() {
        use crate::{Closure, Function};
        use by_address::ByAddress;
        use parking_lot::Mutex;
        use triomphe::Arc;

        // A closure embedded as a call argument: its body must be normalized.
        let a = local("a");
        let b = local("b");
        let function = Arc::new(Mutex::new(Function {
            body: Block(vec![ret(if_expr(
                eq(lv(&a), lv(&b)),
                boolean(false),
                boolean(true),
            ))]),
            ..Function::default()
        }));
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(function),
            upvalues: vec![],
        });
        let mut block = Block(vec![Call::new(global("print"), vec![closure]).into()]);
        normalize_conditions(&mut block);
        assert!(
            block.to_string().contains("return a ~= b"),
            "closure body not normalized: {}",
            block
        );
    }

    // ---- Part C: left-reassociate same-operator and/or spines (§2.4) ----

    #[test]
    fn reassociates_or_spine_depth3_drops_all_parens() {
        // Decompiler builds the right-leaning spine `a or (b or (c or d))`; it must
        // print without any parens after left-reassociation.
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        let spine = or(lv(&a), or(lv(&b), or(lv(&c), lv(&d))));
        assert_eq!(render(ret(spine)), "return a or b or c or d");
    }

    #[test]
    fn reassociates_and_spine_depth3_drops_all_parens() {
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        let spine = and(lv(&a), and(lv(&b), and(lv(&c), lv(&d))));
        assert_eq!(render(ret(spine)), "return a and b and c and d");
    }

    #[test]
    fn left_leaning_or_spine_is_unchanged_and_unparenthesized() {
        // `(a or b) or c` is already left-leaning; it stays left-leaning and prints
        // without parens (idempotence over the already-correct shape).
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let spine = or(or(lv(&a), lv(&b)), lv(&c));
        assert_eq!(render(ret(spine)), "return a or b or c");
    }

    #[test]
    fn mixed_and_or_keeps_required_parens() {
        // `a and (b or c)` mixes operators — the inner parens are semantically
        // required and must be preserved (never merged across `and`/`or`).
        let a = local("a");
        let b = local("b");
        let c = local("c");
        assert_eq!(
            render(ret(and(lv(&a), or(lv(&b), lv(&c))))),
            "return a and (b or c)"
        );
    }

    #[test]
    fn or_of_and_groups_does_not_flatten_across_operators() {
        // `(a and b) or (c and d)`: the top spine is `or`, whose operands are two
        // `and` groups. Flattening must stop at each `and` (different operator).
        // Lower-precedence `or` over higher-precedence `and` children needs no
        // parens, so this prints flat.
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        assert_eq!(
            render(ret(or(and(lv(&a), lv(&b)), and(lv(&c), lv(&d))))),
            "return a and b or c and d"
        );
    }

    #[test]
    fn and_spine_with_nested_or_operand_keeps_or_parens() {
        // `a and (b and (c or d))`: the `and` spine flattens to `[a, b, (c or d)]`
        // and rebuilds left-leaning; the `(c or d)` operand keeps its required
        // parens because `or` binds looser than the enclosing `and`.
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        let spine = and(lv(&a), and(lv(&b), or(lv(&c), lv(&d))));
        assert_eq!(render(ret(spine)), "return a and b and (c or d)");
    }

    #[test]
    fn corpus_typeof_number_huge_drops_inner_parens() {
        // return typeof(p) == "number" and (p == p and p > -math.huge) and p < math.huge
        // The middle operand is a same-operator `and` group built right-leaning;
        // flattening the whole `and` spine drops the inner parens.
        let p = local("p");
        let math = local("math");
        let typeof_number = eq(
            Call::new(global("typeof"), vec![lv(&p)]).into(),
            string("number"),
        );
        let p_eq_p = eq(lv(&p), lv(&p));
        let neg_huge: RValue = Unary::new(field(&math, "huge"), UnaryOperation::Negate).into();
        let p_gt_neg_huge = Binary::new(lv(&p), neg_huge, BinaryOperation::GreaterThan).into();
        let inner = and(p_eq_p, p_gt_neg_huge);
        let p_lt_huge = Binary::new(lv(&p), field(&math, "huge"), BinaryOperation::LessThan).into();
        // Right-leaning as the decompiler builds it: A and (B and C).
        let spine = and(typeof_number, and(inner, p_lt_huge));
        assert_eq!(
            render(ret(spine)),
            "return typeof(p) == \"number\" and p == p and p > -math.huge and p < math.huge"
        );
    }

    #[test]
    fn reassociation_is_idempotent() {
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        let input = ret(or(lv(&a), or(lv(&b), or(lv(&c), lv(&d)))));
        let mut block = Block(vec![input]);
        normalize_conditions(&mut block);
        let once = block.to_string();
        normalize_conditions(&mut block);
        assert_eq!(once, block.to_string());
        assert_eq!(once, "return a or b or c or d");
    }

    #[test]
    fn reassociation_composes_with_demorgan() {
        // not (a == b or (c == d or e == f))  -> a ~= b and c ~= d and e ~= f
        // De Morgan distributes the `not` over the (right-leaning) `or` spine,
        // producing a right-leaning `and` spine of negated comparators, which is
        // then left-reassociated to print without parens.
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let d = local("d");
        let e = local("e");
        let f = local("f");
        let spine = or(
            eq(lv(&a), lv(&b)),
            or(eq(lv(&c), lv(&d)), eq(lv(&e), lv(&f))),
        );
        assert_eq!(
            render(ret(not(spine))),
            "return a ~= b and c ~= d and e ~= f"
        );
    }

    #[test]
    fn bottom_up_demorgan_matches_legacy_shape_and_full_origins() {
        use crate::{node_origins, Traverse};
        fn expression(seed: &mut u64, depth: usize, locals: &[RcLocal]) -> RValue {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let choice = *seed;
            if depth == 0 {
                return match choice % 7 {
                    0 => boolean(false), 1 => boolean(true), 2 => nil(),
                    3 => number(f64::NAN), 4 => number(2.0),
                    _ => lv(&locals[(choice >> 32) as usize % locals.len()]),
                };
            }
            let left = expression(seed, depth - 1, locals);
            let right = expression(seed, depth - 1, locals);
            let mut value = match choice % 12 {
                0..=2 => and(left, right), 3..=5 => or(left, right),
                6 => eq(left, right), 7 => ne(left, right), 8 => lt(left, right),
                9 => not(left), 10 => if_expr(left, boolean(true), right),
                _ => Call::new(global("observe"), vec![left, right]).into(),
            };
            if let Some(origin) = node_origins::value_mut(&mut value) {
                *origin = node_origins::Origin::input(node_origins::Input {
                    function: "demorgan_differential".into(), block: (choice >> 32) as usize,
                    statement: choice as usize, value: Some(depth),
                });
                let data = origin.0.as_mut().unwrap();
                data.inlined = choice & 1 != 0;
                data.cloned = choice & 2 != 0;
                data.incomplete = choice & 4 != 0;
                if choice & 8 != 0 { data.synthesized = Some("test_origin"); }
            }
            value
        }
        type Snapshot = Option<(Vec<std::sync::Arc<node_origins::Input>>, bool, bool, bool, Option<&'static str>)>;
        fn origins(value: &RValue, out: &mut Vec<Snapshot>) {
            if let Some(origin) = node_origins::value(value) {
                out.push(origin.0.as_ref().map(|data| (data.inputs.clone(), data.inlined,
                    data.cloned, data.incomplete, data.synthesized)));
            }
            value.visit_rvalues(&mut |child| { origins(child, out); true });
        }
        let locals = [local("a"), local("b")];
        for seed in 1..=512u64 {
            for assume_no_nan in [false, true] {
                let facts = super::NonNanFacts {
                    locals: [locals[1].clone()].into_iter().collect(), ..Default::default()
                };
                // Independent construction preserves mixed cloned/uncloned
                // tags instead of flattening them all through RValue::clone.
                let expected = super::normalize_not_reference(expression(&mut seed.clone(), 5, &locals), assume_no_nan, &facts);
                let actual = super::normalize_not(expression(&mut seed.clone(), 5, &locals), assume_no_nan, &facts);
                // NaN intentionally occurs; semantic PartialEq cannot compare
                // it to itself, so compare the complete structural debug form.
                assert_eq!(format!("{actual:?}"), format!("{expected:?}"), "seed {seed}, nan {assume_no_nan}");
                let (mut expected_origins, mut actual_origins) = (Vec::new(), Vec::new());
                origins(&expected, &mut expected_origins);
                origins(&actual, &mut actual_origins);
                assert_eq!(actual_origins, expected_origins, "seed {seed}, origins");
            }
        }
    }

    #[test]
    fn refused_demorgan_keeps_every_existing_operand_box() {
        use crate::Traverse;
        fn boxes(value: &RValue, out: &mut std::collections::BTreeSet<usize>) {
            value.visit_rvalues(&mut |child| {
                out.insert(child as *const RValue as usize); boxes(child, out); true
            });
        }
        let input = and(or(boolean(false), global("a")), and(global("b"), boolean(true)));
        let mut before = Default::default();
        boxes(&input, &mut before);
        let actual = super::normalize_not(input, false, &Default::default());
        let mut after = Default::default();
        boxes(&actual, &mut after);
        assert!(before.is_subset(&after));
        assert_eq!(after.len(), before.len() + 1, "only the outer not wrapper is new");
        assert_eq!(actual.to_string(), "not ((false or a) and (b and true))");
    }

    #[test]
    fn demorgan_gate_visits_grow_linearly_with_a_leading_comparator() {
        std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn(|| {
            for count in [64, 256, 1024] {
                let mut input = eq(global("subject"), number(1.0));
                for _ in 0..count { input = and(input, global("condition")); }
                super::NEGATION_GATE_VISITS.with(|visits| visits.set(0));
                let expected = super::normalize_not_reference(input.clone(), false, &Default::default());
                let legacy_visits = super::NEGATION_GATE_VISITS.with(|visits| visits.get());
                super::NEGATION_GATE_VISITS.with(|visits| visits.set(0));
                let actual = super::normalize_not(input, false, &Default::default());
                let visits = super::NEGATION_GATE_VISITS.with(|visits| visits.get());
                assert_eq!(actual, expected);
                assert!(legacy_visits >= count * count / 2);
                assert!(visits <= count * 4 + 4, "{count} operands visited {visits} nodes");
            }
        }).unwrap().join().unwrap();
    }

    #[test]
    fn deferred_spines_match_original_postorder_rewrites() {
        use crate::Traverse;
        fn expression(seed: &mut u64, depth: usize, locals: &[RcLocal]) -> RValue {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let choice = (*seed >> 32) as usize;
            if depth == 0 {
                return match choice % 5 {
                    0 => boolean(false),
                    1 => boolean(true),
                    2 => nil(),
                    _ => lv(&locals[choice % locals.len()]),
                };
            }
            let a = expression(seed, depth - 1, locals);
            let b = expression(seed, depth - 1, locals);
            match choice % 10 {
                0 | 1 => and(a, b),
                2 | 3 => or(a, b),
                4 => not(a),
                5 => eq(a, b),
                6 => if_expr(a, boolean(true), b),
                7 => if_expr(a, b, boolean(false)),
                8 => or(and(eq(a, b.clone()), boolean(true)), b),
                _ => or(and(not(a), number(7.0)), b),
            }
        }
        let locals = [local("a"), local("b"), local("c")];
        for initial_seed in 0..256u64 {
            let input = expression(&mut (initial_seed + 1), 6, &locals);
            for allow_if_expressions in [false, true] {
                for assume_no_nan in [false, true] {
                    let facts = super::NonNanFacts { allow_if_expressions, ..Default::default() };
                    let mut expected = ret(input.clone());
                    expected.post_traverse_rvalues(&mut |value| -> Option<()> {
                        super::normalize_node(value, assume_no_nan, &facts);
                        None
                    });
                    let mut actual = ret(input.clone());
                    super::normalize_expression_roots(&mut actual, assume_no_nan, &facts);
                    assert_eq!(actual, expected, "seed {initial_seed}, if={allow_if_expressions}, nan={assume_no_nan}");
                }
            }
        }
    }

    #[test]
    fn reused_spines_match_flatten_fold_shape_origins_and_operand_storage() {
        use std::collections::BTreeSet;
        use crate::{node_origins, Traverse};

        fn expression(seed: &mut u64, nodes: usize, operation: BinaryOperation) -> RValue {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if nodes == 0 { return number((*seed >> 32) as f64); }
            let left_nodes = (*seed >> 32) as usize % nodes;
            let choice = (*seed >> 16) % 5;
            let left = expression(seed, left_nodes, operation);
            let right = expression(seed, nodes - left_nodes - 1, operation);
            let mut binary = Binary::new(left, right, if choice == 0 { BinaryOperation::Equal } else { operation });
            binary.node_origin = node_origins::Origin::synthesized("spine_test");
            let origin = binary.node_origin.0.as_mut().unwrap();
            origin.inlined = choice % 2 == 0;
            origin.cloned = choice % 3 == 0;
            origin.incomplete = choice == 4;
            binary.into()
        }
        fn boxes(value: &RValue, addresses: &mut BTreeSet<usize>) {
            value.visit_rvalues(&mut |child| {
                assert!(addresses.insert(child as *const RValue as usize));
                boxes(child, addresses);
                true
            });
        }
        fn origins(value: &RValue, records: &mut Vec<Option<(bool, bool, bool, Option<&'static str>)>>) {
            if let Some(origin) = node_origins::value(value) {
                records.push(origin.0.as_ref().map(|data| (data.inlined, data.cloned, data.incomplete, data.synthesized)));
            }
            value.visit_rvalues(&mut |child| { origins(child, records); true });
        }
        for operation in [BinaryOperation::And, BinaryOperation::Or] {
            for seed in 0..512 {
                let mut binary = Binary::new(
                    expression(&mut (seed + 1), 31, operation),
                    expression(&mut (seed + 513), 31, operation), operation);
                binary.node_origin = node_origins::Origin::synthesized("spine_root_test");
                let mut reference = binary.clone();
                // Clone marks diagnostic origins. Clone both inputs identically
                // so only the reassociation policy is under comparison.
                binary = reference.clone();
                reference = reference.clone();
                let input = RValue::Binary(binary);
                let mut before = BTreeSet::new();
                boxes(&input, &mut before);
                let actual = super::reassociate_left(input.into_binary().unwrap(), operation);
                let expected = super::reassociate_left_reference(reference, operation);
                assert_eq!(actual, expected, "seed {seed}, operation {operation:?}");
                let mut after = BTreeSet::new();
                boxes(&actual, &mut after);
                assert_eq!(before, after, "every operand box must be reused");
                let mut actual_origins = Vec::new();
                let mut expected_origins = Vec::new();
                origins(&actual, &mut actual_origins);
                origins(&expected, &mut expected_origins);
                assert_eq!(actual_origins, expected_origins, "seed {seed}, origin policy");
            }
        }
    }

    #[test]
    fn long_logical_spines_keep_operand_order_in_both_directions() {
        std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn(|| {
            for operation in [BinaryOperation::And, BinaryOperation::Or] {
                for left_leaning in [false, true] {
                    let n = 4096;
                    let mut value = number(if left_leaning { 0.0 } else { (n - 1) as f64 });
                    if left_leaning {
                        for i in 1..n { value = Binary::new(value, number(i as f64), operation).into(); }
                    } else {
                        for i in (0..n - 1).rev() { value = Binary::new(number(i as f64), value, operation).into(); }
                    }
                    let pending = super::normalize_expression(&mut value, false, &Default::default());
                    super::finish_spine(&mut value, pending);
                    // Consume iteratively: validate the complete canonical shape
                    // without letting recursive formatting/drop dominate this case.
                    for i in (1..n).rev() {
                        let RValue::Binary(binary) = value else { panic!("missing spine node {i}"); };
                        assert_eq!(binary.operation, operation);
                        assert_eq!(*binary.right, number(i as f64));
                        value = *binary.left;
                    }
                    assert_eq!(value, number(0.0));
                }
            }
        }).unwrap().join().unwrap();
    }
}
