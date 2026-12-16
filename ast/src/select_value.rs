//! The value-exact `and`/`or` form of a two-way select.
//!
//! `if c then x = a else x = b end` (or its returns) reads as one expression
//! only when `and`/`or` can yield exactly `a` or `b`: the arm selected through
//! `and` must be truthy. SSA structuring folds register selects with this rule,
//! and the de-inliners fold a helper's `return` diamond with it, so a helper
//! and the copy Luau inlined into a caller reach the same shape.

use crate::{Binary, BinaryOperation, Literal, RValue, Reduce, Unary, UnaryOperation};

/// Evaluate only the truth of a successful result. This says nothing
/// about whether evaluating the operand may be omitted or moved.
fn truth(value: &RValue) -> Option<bool> {
    match value {
        RValue::Literal(Literal::Boolean(false) | Literal::Nil) => Some(false),
        RValue::Literal(_) | RValue::Table(_) | RValue::Closure(_)
        | RValue::Unary(Unary { operation: UnaryOperation::Length, .. }) => Some(true),
        // Only these reductions can expose a different kind at the root.
        RValue::Binary(_) | RValue::Unary(_) => is_truthy(value.clone()),
        RValue::Local(_) | RValue::Global(_) | RValue::Call(_) | RValue::MethodCall(_)
        | RValue::Select(_) | RValue::Index(_) | RValue::VarArg(_) | RValue::IfExpression(_) => None,
    }
}

/// Full reduction for operators that may simplify to a literal.
fn is_truthy(value: RValue) -> Option<bool> {
    match value.reduce_condition() {
        // __len has to return number, but __unm can return any value
        RValue::Unary(Unary {
            operation: UnaryOperation::Length,
            ..
        }) => Some(true),
        RValue::Literal(
            Literal::Boolean(true)
            | Literal::Number(_)
            | Literal::String(_)
            | Literal::Vector(..)
            | Literal::VectorD(..),
        )
        | RValue::Table(_)
        | RValue::Closure(_) => Some(true),
        RValue::Literal(Literal::Nil | Literal::Boolean(_)) => Some(false),
        // `x or k` is `k` wherever `x` is falsy.
        RValue::Binary(Binary { operation: BinaryOperation::Or, left, right, .. }) => {
            match (is_truthy(*left), is_truthy(*right)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether `value` is known truthy.
pub fn known_truthy(value: &RValue) -> bool {
    truth(value) == Some(true)
}

/// `if condition then then_value else else_value` as an `and`/`or` value, or
/// `None` when no such form is exact. On success `condition` has been moved
/// out (left as `nil`); on failure it is untouched.
pub fn select_value(
    condition: &mut RValue,
    then_value: RValue,
    else_value: RValue,
) -> Option<RValue> {
    select(condition, then_value, else_value, &|_| false, false)
}

/// [`select_value`] of a comparison that loads a boolean for its arm.
pub fn select_operand(condition: &mut RValue, then_value: RValue, else_value: RValue) -> Option<RValue> {
    let boolean = |value: &RValue| match value {
        RValue::Literal(Literal::Boolean(value)) => Some(*value),
        _ => None,
    };
    let (given, negated) = match (boolean(&then_value), boolean(&else_value)) {
        (Some(given), None) => (given, !given),
        (None, Some(given)) => (given, given),
        _ => return select_value(condition, then_value, else_value),
    };
    let mut left = condition.clone();
    if negated { left = Unary::new(left, UnaryOperation::Not).reduce_condition(); }
    if !crate::is_boolean(&left) { return select_value(condition, then_value, else_value); }
    let other = if boolean(&then_value).is_some() { else_value } else { then_value };
    *condition = Literal::Nil.into();
    let operation = if given { BinaryOperation::Or } else { BinaryOperation::And };
    Some(Binary::new(left, other, operation).into())
}

/// [`select_value`], an `if` expression where only that compiles to a select:
/// the compiler tests the value before an `or`, but for a constant, and just
/// jumps past the other arm of an `if` expression.
pub fn select_value_or_expression(
    condition: &mut RValue,
    then_value: RValue,
    else_value: RValue,
) -> Option<RValue> {
    select(condition, then_value, else_value, &|_| false, true)
}

/// [`select_value`], taking the arms `assumed` holds as truthy: the
/// `and`/`or` form is then exact only where they are.
pub fn select_value_assuming(
    condition: &mut RValue,
    then_value: RValue,
    else_value: RValue,
    assumed: &dyn Fn(&RValue) -> bool,
) -> Option<RValue> {
    select(condition, then_value, else_value, assumed, false)
}

fn select(
    condition: &mut RValue,
    then_value: RValue,
    else_value: RValue,
    assumed: &dyn Fn(&RValue) -> bool,
    expressions: bool,
) -> Option<RValue> {
    // An operand takes one value, so a one-result call arm (`return (f())`)
    // reads as the plain call a caller's copy of the same select holds.
    let mut then_value = crate::untruncated(then_value);
    let mut else_value = crate::untruncated(else_value);
    if let RValue::Literal(Literal::Boolean(then_bool)) = then_value
        && let RValue::Literal(Literal::Boolean(else_bool)) = else_value
        && then_bool != else_bool
    {
        let cond = Unary::new(
            std::mem::replace(condition, Literal::Nil.into()),
            UnaryOperation::Not,
        );
        let cond = if then_bool {
            Unary::new(cond.into(), UnaryOperation::Not)
        } else {
            cond
        };
        return Some(cond.reduce());
    }
    // If the then-value is exactly the condition, the whole select collapses to
    // `condition or else_value`: when the condition is truthy it evaluates to
    // then_value (which *is* the condition), so the result is then_value;
    // otherwise it is else_value. This is the clean form for
    // `x = (a and b and c) or d`-style code, and it handles whole `and`-chains
    // that the right-operand-only check below misses.
    //
    // The condition is used here in value position (exactly as the original
    // then-branch used it), so it stays a plain value-preserving `reduce()`,
    // never `reduce_condition()`. Emitting `condition or else_value` directly
    // (rather than routing it through the `then_truthy` path, which would build
    // `not(cond) and X or cond` and lean on the `X and X` collapse rule) keeps
    // De Morgan chains clean: `(not a and not b) or d` reduces to
    // `not (a or b) or d`, not the verbose `not (a or b or (a or b)) or d`.
    //
    // The cheap discriminant/id `==` is tested before the recursive
    // `has_side_effects` walk so the common non-matching call short-circuits
    // without walking. The guard ensures the condition (== then_value) is
    // effect-free, so evaluating it once here matches the original.
    if *condition == then_value && crate::is_total_pure(&then_value) {
        let condition = std::mem::replace(condition, Literal::Nil.into());
        return Some(Binary::new(condition, else_value, BinaryOperation::Or).reduce());
    }
    // Symmetric case: when the else-value is the condition, `if c then X else c`
    // collapses to `c and X` (c truthy -> X; c falsy -> short-circuits to c).
    // Unlike the then-case, X need not be truthy — `and` yields its right
    // operand verbatim when c is truthy. Same value-position / effect-free
    // reasoning as above (the original evaluates c twice on the falsy path, this
    // once), and the cheap `==` gates the recursive side-effect walk.
    if *condition == else_value && crate::is_total_pure(&else_value) {
        let condition = std::mem::replace(condition, Literal::Nil.into());
        return Some(Binary::new(condition, then_value, BinaryOperation::And).reduce());
    }
    // The same two selects under a negated condition, as a guard lays them
    // out: `if not x then b else x` is `x or b`, `if not x then x else b` is
    // `x and b`.
    if let RValue::Unary(Unary {
        box value,
        operation: UnaryOperation::Not,
        ..
    }) = &*condition
    {
        if *value == else_value && crate::is_total_pure(&else_value) {
            *condition = Literal::Nil.into();
            return Some(Binary::new(else_value, then_value, BinaryOperation::Or).reduce());
        }
        if *value == then_value && crate::is_total_pure(&then_value) {
            *condition = Literal::Nil.into();
            return Some(Binary::new(then_value, else_value, BinaryOperation::And).reduce());
        }
    }
    // `if c then b or k else k` is `c and b or k`, and `if c then k else b or
    // k` is `not c and b or k`: the operands run in the same order, and
    // whichever is falsy gives `k`. A boolean reads as a guard's.
    let falls_back = |value: &RValue, fallback: &RValue| {
        !matches!(fallback, RValue::Literal(Literal::Boolean(_)))
            && matches!(value, RValue::Binary(Binary { operation: BinaryOperation::Or, right, .. }) if **right == *fallback)
    };
    let or_tail = if falls_back(&then_value, &else_value) {
        Some((std::mem::replace(condition, Literal::Nil.into()), then_value.clone()))
    } else if falls_back(&else_value, &then_value) {
        Some((Unary::new(std::mem::replace(condition, Literal::Nil.into()), UnaryOperation::Not).into(), else_value.clone()))
    } else {
        None
    };
    if let Some((condition, RValue::Binary(Binary { left, right, .. }))) = or_tail {
        let chosen = Binary::new(condition.reduce_condition(), *left, BinaryOperation::And);
        return Some(Binary::new(chosen.into(), *right, BinaryOperation::Or).reduce());
    }
    // TODO: for `v0 and v1 and v2` only the right operand v2 (and the whole
    // chain, handled above) is recognised as truthy; inner left operands are
    // intentionally not — `(a and b) and a or c` would not collapse and reads
    // worse than the original if/else.
    let then_truthy = match truth(&then_value) {
        Some(truthy) => truthy,
        None if assumed(&then_value) => true,
        None if crate::is_total_pure(&then_value) => {
            let value = match &*condition {
                RValue::Binary(binary) if binary.operation == BinaryOperation::And => {
                    binary.right.as_ref()
                }
                value => value,
            };
            crate::is_total_pure(value) && *value == then_value
        }
        None => false,
    };
    let tested = |value: &RValue| matches!(value, RValue::Table(_) | RValue::Closure(_));
    if expressions && (tested(&then_value) || !then_truthy && tested(&else_value)) {
        let condition = std::mem::replace(condition, Literal::Nil.into()).reduce_condition();
        if matches!(then_value, RValue::Literal(Literal::Nil)) {
            let condition = Unary::new(condition, UnaryOperation::Not).reduce_condition();
            return Some(crate::IfExpression::new(condition, else_value, then_value).into());
        }
        return Some(crate::IfExpression::new(condition, then_value, else_value).into());
    }
    // TODO: if condition is `and not else_value` or `not else_value` then truthy?
    let else_truthy = truth(&else_value).unwrap_or_else(|| assumed(&else_value));
    let cond = if !then_truthy && !else_truthy {
        return None;
    } else if !then_truthy {
        std::mem::swap(&mut then_value, &mut else_value);
        Unary::new(
            std::mem::replace(condition, Literal::Nil.into()),
            UnaryOperation::Not,
        )
        .reduce_condition()
    } else if !else_truthy {
        std::mem::replace(condition, Literal::Nil.into()).reduce_condition()
    } else {
        // Both arms are truthy, so either polarity is exact: take the positive
        // one (no outer `not`, `==` rather than `~=`). The select then reads
        // the same whichever way round its branches were laid out.
        let cond = std::mem::replace(condition, Literal::Nil.into()).reduce_condition();
        match cond {
            RValue::Unary(Unary {
                box value,
                operation: UnaryOperation::Not,
                ..
            }) => {
                std::mem::swap(&mut then_value, &mut else_value);
                value
            }
            RValue::Binary(mut binary) if binary.operation == BinaryOperation::NotEqual => {
                std::mem::swap(&mut then_value, &mut else_value);
                binary.operation = BinaryOperation::Equal;
                binary.into()
            }
            cond => cond,
        }
    };

    Some(
        Binary::new(
            Binary::new(cond, then_value, BinaryOperation::And).into(),
            else_value,
            BinaryOperation::Or,
        )
        .reduce(),
    )
}

#[cfg(test)]
mod tests {
    use super::select_value;
    use crate::{Binary, BinaryOperation, Global, Literal, RValue, Unary, UnaryOperation};

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    #[test]
    fn borrowed_truth_matches_full_reduction_including_dynamic_and_falsy_arms() {
        let values = vec![
            Literal::Boolean(true).into(), Literal::Boolean(false).into(), Literal::Nil.into(),
            Literal::Integer(0).into(), Literal::Number(-0.0).into(), Literal::Number(f64::NAN).into(),
            Literal::VectorD(0.0, 1.0, -1.0).into(), Literal::String(vec![0,255]).into(),
            RValue::Local(Default::default()), global("service"),
            crate::Index::new(global("t"),string("key")).into(),
            crate::Call::new(global("run"), vec![string("data")]).into(),
            crate::MethodCall::new(global("t"), "run".into(), vec![global("x")]).into(),
            crate::IfExpression::new(global("f"), string("yes"), string("no")).into(),
            crate::Table::new(vec![(Some(global("index")),global("data"))]).into(),
        ];
        let check = |value: &RValue| assert_eq!(super::truth(value),super::is_truthy(value.clone()),"{value:?}");
        for value in &values {
            check(value);
            for op in [UnaryOperation::Length, UnaryOperation::Not, UnaryOperation::Negate] {
                check(&Unary::new(value.clone(),op).into());
            }
            for right in &values {
                for op in [BinaryOperation::And, BinaryOperation::Or, BinaryOperation::Equal] {
                    check(&Binary::new(value.clone(),right.clone(),op).into());
                }
            }
        }
    }

    #[test]
    fn a_table_chosen_without_a_test_is_an_if_expression() {
        let select = |then_value: RValue, else_value: RValue| {
            super::select_value_or_expression(&mut global("c"), then_value, else_value).unwrap().to_string()
        };
        let table = || RValue::Table(crate::Table::default());
        assert_eq!(select(global("x"), table()), "if c then x else {}");
        assert_eq!(select(table(), RValue::Literal(Literal::Nil)), "if c then {} else nil");
        // Luau only jumps past a constant too.
        assert_eq!(select(string("x"), global("y")), "c and \"x\" or y");
        assert_eq!(select_value(&mut global("c"), table(), global("y")).unwrap().to_string(), "c and {} or y");
    }

    #[test]
    fn an_or_with_the_other_arm_is_the_whole_select() {
        let or = |left, right| -> RValue { Binary::new(left, right, BinaryOperation::Or).into() };
        let select = |then_value, else_value| select_value(&mut global("c"), then_value, else_value).unwrap().to_string();
        assert_eq!(select(or(global("b"), global("k")), global("k")), "c and b or k");
        assert_eq!(select(global("k"), or(global("b"), global("k"))), "not c and b or k");
    }

    #[test]
    fn truthy_arms_take_the_positive_polarity() {
        let equal = || Binary::new(global("a"), global("b"), BinaryOperation::Equal).into();
        let mut not_equal: RValue = Binary::new(global("a"), global("b"), BinaryOperation::NotEqual).into();
        let flipped = select_value(&mut not_equal, string("x"), string("y")).unwrap();
        let mut equal: RValue = equal();
        let straight = select_value(&mut equal, string("y"), string("x")).unwrap();
        assert_eq!(flipped.to_string(), straight.to_string());
        assert_eq!(straight.to_string(), "a == b and \"y\" or \"x\"");
    }

    #[test]
    fn an_or_ending_in_a_truthy_value_is_truthy_and_folds_into_the_select() {
        // `if not s then 0 else (f(s) or 0)`, as SSA lays out a copy of
        // `s and f(s) or 0`, is that select again.
        let call = || RValue::Call(crate::Call::new(global("f"), vec![global("s")]));
        let zero = || RValue::Literal(Literal::Number(0.0));
        let mut condition: RValue = Unary::new(global("s"), UnaryOperation::Not).into();
        let select = select_value(&mut condition, zero(), Binary::new(call(), zero(), BinaryOperation::Or).into()).unwrap();
        assert_eq!(select.to_string(), "s and f(s) or 0");
    }

    #[test]
    fn negated_condition_selects_read_as_and_or() {
        let x = crate::RcLocal::new(crate::Local::new(Some("x".into())));
        let read = || RValue::Local(x.clone());
        let mut condition: RValue = Unary::new(read(), UnaryOperation::Not).into();
        assert_eq!(select_value(&mut condition, Literal::Nil.into(), read()).unwrap().to_string(), "x or nil");
        let mut condition: RValue = Unary::new(read(), UnaryOperation::Not).into();
        assert_eq!(select_value(&mut condition, read(), string("b")).unwrap().to_string(), "x and \"b\"");
        // A global read may run `__index`: it is not repeated or dropped.
        let mut condition: RValue = Unary::new(global("g"), UnaryOperation::Not).into();
        assert!(select_value(&mut condition, Literal::Nil.into(), global("g")).is_none());
    }
}
