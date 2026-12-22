//! Each test is a value and how it reads. The conditions of an `if` and the
//! operands of `not` are only tested, everything else is a value.

use super::*;
use crate::engine::{
    build::shape::tests::{text, without_lines},
    tree::read::parse,
};

/// `return value` with every choice and every negation in it written anew.
fn written(value: &str, no_nan: bool) -> String {
    let mut program = parse(format!("return {value}").leak());
    without_lines(&mut program);
    let tree = &mut program.tree;
    for at in 0..tree.exprs.len() {
        let id = match tree.exprs[at] {
            Expr::Select { arms, other } => {
                let mut ready = tree.list(arms).to_vec();
                ready.push(other);
                choose(tree, &mut ready, 0, Use::Value, false, no_nan)
            }
            Expr::Unary { op: Unary::Not, value } => negate(tree, value, Use::Value, no_nan),
            Expr::And(list) => join(tree, true, &tree.list(list).to_vec()),
            Expr::Or(list) => join(tree, false, &tree.list(list).to_vec()),
            _ => continue,
        };
        tree.exprs[at] = tree.exprs[id.index()];
    }
    let text = text(program);
    text.trim().strip_prefix("return ").expect("a return").split_whitespace().collect::<Vec<_>>().join(" ")
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    for &(value, expected) in cases {
        assert_eq!(written(value, false), expected, "{value}");
    }
}

#[track_caller]
fn stays(values: &[&str]) {
    for value in values {
        assert_eq!(written(value, false), *value);
    }
}

#[test]
fn a_negation_goes_in_where_it_gets_shorter() {
    check(&[
        ("not (a == 1)", "a ~= 1"),
        ("not (a ~= b)", "a == b"),
        ("not (a and b)", "not a or not b"),
        ("not (a.x or f())", "not a.x and not f()"),
        ("not (a and b ~= 1)", "not a or b == 1"),
        ("not (a and b and c and d)", "not (a and b and c and d)"),
        ("not (a and (b or c == 1))", "not (a and (b or c == 1))"),
        ("not (a or b ~= 1 and c ~= 2)", "not a and (b == 1 or c == 2)"),
        ("not (a == 1 and (b or c == 1))", "a ~= 1 or not b and c ~= 1"),
        ("not (not (a == b))", "a == b"),
    ]);
    // As a value `not not a` is no `a`.
    stays(&["not not a", "not (a < 1 and b < 2)"]);
}

#[test]
fn an_order_is_not_turned_around() {
    stays(&["not (a < b)", "not (a >= 1)", "not (#a < 1)"]);
    check(&[("not (1 < 2)", "1 >= 2")]);
    assert_eq!(written("not (a < b)", true), "a >= b");
}

#[test]
fn choices_between_booleans() {
    check(&[
        ("if a then false else true", "not a"),
        ("if a == 1 then true else false", "a == 1"),
        ("if a == 1 then b else false", "a == 1 and b"),
        ("if a == 1 then true else b", "a == 1 or b"),
        ("if a then false else b", "not a and b"),
        ("if a then b else true", "not a or b"),
        ("if a < 1 then false else b", "not (a < 1) and b"),
        ("if not a then false else b", "if a then b else false"),
        ("if not a then false else true", "if a then true else false"),
    ]);
    // Of a nil the first is `false` and `a and b` is nil.
    stays(&["if a then b else false", "if a then true else false", "if a then true else b"]);
    stays(&["if a then false else nil", "if a == 1 then true else nil"]);
}

#[test]
fn choices_of_the_tested_value() {
    check(&[
        ("(function(x) return if x then x else b end)", "function(x) return x or b end"),
        ("(function(x) return if x then b else x end)", "function(x) return x and b end"),
        ("(function(x) return if not x then b else x end)", "function(x) return x or b end"),
        ("(function(x) return if not x then x else b end)", "function(x) return x and b end"),
        ("(function(x) return if a then b or x else x end)", "function(x) return a and b or x end"),
        ("(function(x) return if a then b or c or x else x end)", "function(x) return a and (b or c) or x end"),
    ]);
    // Twice read is twice looked up.
    stays(&["if a.x then a.x else b", "if a then b or c.x else c.x"]);
    check(&[("if a then b or 0 else 0", "a and b or 0"), ("if a then b or 0 else -0", "if a then b or 0 else -0")]);
}

#[test]
fn choices_of_texts_and_others() {
    check(&[
        ("if a then \"x\" else b", "a and \"x\" or b"),
        ("if a then \"x\" elseif b then \"y\" else \"z\"", "a and \"x\" or b and \"y\" or \"z\""),
        ("if a == 1 then nil else b", "if a ~= 1 then b else nil"),
        ("if a then (f()) else (g())", "if a then f() else g()"),
    ]);
    stays(&[
        // `b` may be nil.
        "if a then b else c",
        "if a then 1 else 2",
        "if a then nil else b",
        // One form for a chain.
        "if a then \"x\" elseif b then c else d",
    ]);
}
