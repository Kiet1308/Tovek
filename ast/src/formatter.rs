use std::{
    borrow::Cow,
    fmt::{self},
};

use itertools::Itertools;
use rustc_hash::{FxHashMap, FxHashSet};
use std::rc::Rc;

use crate::source_lines::Start;
use crate::{
    Assign, Binary, BinaryOperation, Block, Call, Closure, GenericFor, If, IfExpression, Index,
    LValue, Literal, LocalRw, MethodCall, NumericFor, RValue, RcLocal, Repeat, Return, Select,
    Statement, Table, Traverse, Unary, While,
};

mod data;
mod layout;
mod site_comments;
use layout::Arguments;
pub(crate) use site_comments::{InferredCalls, SITE_COMMENT};
use site_comments::Site;

/// The Luau compound-assignment operator for a binary operation, or `None` for
/// operations that have no compound form (the comparisons and `and`/`or`).
fn compound_assignment_operator(operation: BinaryOperation) -> Option<&'static str> {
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

pub enum IndentationMode {
    Spaces(u8),
    Tab,
}

impl IndentationMode {
    pub fn display(&self, out: &mut impl fmt::Write, indentation_level: usize) -> fmt::Result {
        const RUN: usize = 16;
        let (run, mut left) = match self {
            Self::Spaces(spaces) => ("                ", usize::from(*spaces) * indentation_level),
            Self::Tab => ("\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t", indentation_level),
        };
        while left > 0 {
            let width = left.min(RUN);
            out.write_str(&run[..width])?;
            left -= width;
        }
        Ok(())
    }
}

/// Read each source before its first write, so a chain of local copies
/// can print as a short tuple assignment. Reject cycles and shadowing.
fn local_shift(statements: &[Statement]) -> Option<Assign> {
    const MIN: usize = 4;
    const MAX: usize = 6;
    if statements.len() < MIN {
        return None;
    }

    fn copy(statement: &Statement) -> Option<(&RcLocal, &RcLocal)> {
        let Statement::Assign(a) = statement else { return None };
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
        chain[..count].iter().map(|l| LValue::Local((*l).clone())).collect(),
        chain[1..=count].iter().map(|l| RValue::Local((*l).clone())).collect(),
    );
    for stmt in &statements[..count] {
        if let Statement::Assign(a) = stmt {
            combined.node_origin.merge(&a.node_origin);
        }
    }
    Some(combined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, BinaryOperation, Function, Global, Local};
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn local_value(local: &RcLocal) -> RValue {
        RValue::Local(local.clone())
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global(name.as_bytes().to_vec()))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn boolean(value: bool) -> RValue {
        RValue::Literal(Literal::Boolean(value))
    }

    #[test]
    fn empty_loop_bodies_close_on_the_next_line() {
        let empty = Block::default;
        let cases = [
            Block(vec![While::new(boolean(true), empty()).into()]),
            Block(vec![Repeat::new(global("done"), empty()).into()]),
            Block(vec![NumericFor::new(number(1.0), number(3.0), number(1.0), local("i"), empty()).into()]),
            Block(vec![GenericFor::new(vec![local("item")], vec![global("items")], empty()).into()]),
        ];
        assert_eq!(cases[0].to_string(), "while true do\nend");
        assert_eq!(cases[1].to_string(), "repeat\nuntil done");
        assert_eq!(cases[2].to_string(), "for i = 1, 3 do\nend");
        assert_eq!(cases[3].to_string(), "for item in items do\nend");

        let nested = Block(vec![While::new(global("live"), cases[0].clone()).into()]);
        assert_eq!(nested.to_string(), "while live do\n\twhile true do\n\tend\nend");
    }

    #[test]
    fn shared_if_arms_and_nested_elseif_release_previous_block_guard() {
        let shared = Arc::new(Mutex::new(Block(vec![
            crate::Return::new(vec![Literal::Number(1.0).into()]).into(),
        ])));
        let direct = If { node_origin: Default::default(), condition: global("ready"),
            then_block: shared.clone(), else_block: shared.clone() };
        assert_eq!(Block(vec![direct.into()]).to_string(),
            "if ready then\n\treturn 1\nelse\n\treturn 1\nend");
        let inner = If { node_origin: Default::default(), condition: global("other"),
            then_block: shared.clone(), else_block: Arc::new(Mutex::new(Block::default())) };
        let outer = If { node_origin: Default::default(), condition: global("ready"),
            then_block: shared.clone(), else_block: Arc::new(Mutex::new(Block(vec![inner.into()]))) };
        assert_eq!(Block(vec![outer.into()]).to_string(),
            "if ready then\n\treturn 1\nelseif other then\n\treturn 1\nend");
        assert_eq!(shared.lock().len(), 1);
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    fn method_assignment(
        receiver: &RcLocal,
        method: &str,
        parameters: Vec<RcLocal>,
        body: Block,
    ) -> Statement {
        let function = Function {
            parameters,
            body,
            ..Default::default()
        };
        Assign::new(
            vec![LValue::Index(Index::new(
                local_value(receiver),
                string(method),
            ))],
            vec![RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: Vec::new(),
            })],
        )
        .into()
    }

    fn method_call(receiver: &RcLocal, method: &str, arguments: Vec<RValue>) -> Statement {
        MethodCall::new(local_value(receiver), method.to_string(), arguments).into()
    }

    fn closure_call(body: Block) -> Statement {
        let function = Function {
            body,
            ..Default::default()
        };
        Call::new(
            RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: Vec::new(),
            }),
            vec![],
        )
        .into()
    }

    fn number(value: f64) -> RValue {
        RValue::Literal(Literal::Number(value))
    }

    fn binary(left: RValue, right: RValue, operation: BinaryOperation) -> RValue {
        RValue::Binary(Binary::new(left, right, operation))
    }

    fn reassign(target: &RcLocal, rhs: RValue) -> Statement {
        Assign::new(vec![LValue::Local(target.clone())], vec![rhs]).into()
    }

    #[test]
    fn compound_assignment_for_globals() {
        let counter = || RValue::Global(Global(b"counter".to_vec()));
        let block = Block(vec![
            Assign::new(
                vec![LValue::Global(Global(b"counter".to_vec()))],
                vec![binary(counter(), number(1.0), BinaryOperation::Add)],
            )
            .into(),
            Assign::new(
                vec![LValue::Global(Global(b"counter".to_vec()))],
                vec![binary(global("other"), counter(), BinaryOperation::Add)],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "counter += 1\ncounter = other + counter");
    }

    #[test]
    fn compound_assignment_for_arithmetic_and_concat_locals() {
        let total = local("total");
        let text = local("text");
        let block = Block(vec![
            reassign(
                &total,
                binary(local_value(&total), number(1.0), BinaryOperation::Add),
            ),
            reassign(
                &total,
                binary(local_value(&total), number(2.0), BinaryOperation::Sub),
            ),
            reassign(
                &total,
                binary(local_value(&total), number(3.0), BinaryOperation::Mul),
            ),
            reassign(
                &total,
                binary(local_value(&total), number(4.0), BinaryOperation::Div),
            ),
            reassign(
                &total,
                binary(local_value(&total), number(7.0), BinaryOperation::IDiv),
            ),
            reassign(
                &total,
                binary(local_value(&total), number(5.0), BinaryOperation::Mod),
            ),
            reassign(
                &total,
                binary(local_value(&total), number(6.0), BinaryOperation::Pow),
            ),
            reassign(
                &text,
                binary(local_value(&text), string("!"), BinaryOperation::Concat),
            ),
        ]);

        assert_eq!(
            block.to_string(),
            "total += 1\ntotal -= 2\ntotal *= 3\ntotal /= 4\ntotal //= 7\ntotal %= 5\ntotal ^= 6\ntext ..= \"!\""
        );
    }

    #[test]
    fn compound_assignment_groups_rhs_without_redundant_parens() {
        // `x = x - (a - b)` -> `x -= a - b`; `x -= e` already groups the whole `e`.
        let x = local("x");
        let a = local("a");
        let b = local("b");
        let block = Block(vec![reassign(
            &x,
            binary(
                local_value(&x),
                binary(local_value(&a), local_value(&b), BinaryOperation::Sub),
                BinaryOperation::Sub,
            ),
        )]);

        assert_eq!(block.to_string(), "x -= a - b");
    }

    #[test]
    fn no_compound_assignment_when_local_is_right_operand() {
        // `x = a - x` is not `x -= a`; even `x = a + x` differs from `x += a` under
        // an order-sensitive `__add` metamethod.
        let x = local("x");
        let a = local("a");
        let block = Block(vec![
            reassign(
                &x,
                binary(local_value(&a), local_value(&x), BinaryOperation::Sub),
            ),
            reassign(
                &x,
                binary(local_value(&a), local_value(&x), BinaryOperation::Add),
            ),
        ]);

        assert_eq!(block.to_string(), "x = a - x\nx = a + x");
    }

    #[test]
    fn no_compound_assignment_for_operations_without_a_compound_form() {
        let x = local("x");
        let block = Block(vec![
            reassign(
                &x,
                binary(local_value(&x), number(1.0), BinaryOperation::Equal),
            ),
            reassign(
                &x,
                binary(local_value(&x), boolean(true), BinaryOperation::And),
            ),
            reassign(
                &x,
                binary(local_value(&x), boolean(false), BinaryOperation::Or),
            ),
        ]);

        assert_eq!(
            block.to_string(),
            "x = x == 1\nx = x and true\nx = x or false"
        );
    }

    #[test]
    fn local_shift_keeps_sources_and_stops_at_a_cycle() {
        let slots = ["a", "b", "c", "d", "e", "f"].map(local);
        let mut statements = slots.windows(2)
            .map(|w| reassign(&w[0], local_value(&w[1])))
            .collect_vec();
        statements.push(reassign(&slots[5], local_value(&slots[0])));
        assert_eq!(Block(statements).to_string(), "a, b, c, d, e = b, c, d, e, f\nf = a");
    }

    #[test]
    fn local_shift_respects_bindings_declarations_and_debug_lines() {
        let slots = ["a", "b", "c", "d", "e"].map(local);
        let statements = slots.windows(2)
            .map(|w| reassign(&w[0], local_value(&w[1])))
            .collect_vec();
        assert_eq!(local_shift(&statements).unwrap().left.len(), 4);
        for mode in 0..6 {
            let mut body = statements.clone();
            let Statement::Assign(a) = &mut body[3] else { unreachable!() };
            match mode {
                0 => a.right[0] = local_value(&local("a")),
                1 => a.prefix = true,
                2 => a.parallel = true,
                3 => a.right[0] = global("external"),
                4 => a.node_origin.1 = crate::source_lines::SourceLines::at(4),
                _ => a.left[0] = LValue::Local(local("d")),
            }
            assert!(local_shift(&body).is_none(), "case {mode}");
        }
    }

    #[test]
    fn local_shift_preserves_short_chains_and_long_identifiers() {
        for slots in [
            vec!["a", "b", "c", "d"],
            vec!["a", "b", "a", "d", "e"],
            vec!["first_long_binding", "second_long_binding", "third_long_binding",
                 "fourth_long_binding", "fifth_long_binding"],
        ] {
            let locals = slots.iter().map(|name| local(name)).collect_vec();
            let statements = locals.windows(2)
                .map(|w| reassign(&w[0], local_value(&w[1])))
                .collect_vec();
            let expected = slots.windows(2).map(|w| format!("{} = {}", w[0], w[1])).join("\n");
            assert_eq!(Block(statements).to_string(), expected);
        }
    }

    #[test]
    fn local_shift_stays_short_and_preserves_statement_boundaries() {
        let slots = (0..14).map(|i| local(&format!("s{i}"))).collect_vec();
        let statements = slots.windows(2)
            .map(|w| reassign(&w[0], local_value(&w[1])))
            .collect_vec();
        assert_eq!(Block(statements).to_string(), concat!(
            "s0, s1, s2, s3, s4, s5 = s1, s2, s3, s4, s5, s6\n",
            "s6, s7, s8, s9, s10, s11 = s7, s8, s9, s10, s11, s12\n",
            "s12 = s13"
        ));
    }

    #[test]
    fn no_compound_assignment_for_parallel_assignment() {
        // A `parallel` single-target assign must not be rewritten — its
        // read-then-write timing differs from sequential `x += 1`.
        let x = local("x");
        let mut parallel = Assign::new(
            vec![LValue::Local(x.clone())],
            vec![binary(local_value(&x), number(1.0), BinaryOperation::Add)],
        );
        parallel.parallel = true;
        let block = Block(vec![parallel.into()]);

        // Not rewritten to `x += 1`; the `-- parallel` suffix is the formatter's
        // existing annotation for parallel assignments.
        assert_eq!(block.to_string(), "x = x + 1 -- parallel");
    }

    #[test]
    fn no_compound_assignment_on_index_or_declaration() {
        // A pure-base/literal-key index LHS now collapses (§2.9 B); a `local`
        // declaration stays uncollapsed (a fresh binding, not an update).
        let record = local("record");
        let count = local("count");
        let mut declaration = Assign::new(
            vec![LValue::Local(count.clone())],
            vec![binary(
                local_value(&count),
                number(1.0),
                BinaryOperation::Add,
            )],
        );
        declaration.prefix = true;
        let block = Block(vec![
            Assign::new(
                vec![LValue::Index(Index::new(
                    local_value(&record),
                    string("Count"),
                ))],
                vec![binary(
                    RValue::Index(Index::new(local_value(&record), string("Count"))),
                    number(1.0),
                    BinaryOperation::Add,
                )],
            )
            .into(),
            declaration.into(),
        ]);

        assert_eq!(
            block.to_string(),
            "record.Count += 1\nlocal count = count + 1"
        );
    }

    #[test]
    fn no_compound_assignment_for_nested_observable_index() {
        // Reading a.b twice can invoke __index twice or return different tables.
        let a = local("a");
        let abc = || {
            RValue::Index(Index::new(
                RValue::Index(Index::new(local_value(&a), string("b"))),
                string("c"),
            ))
        };
        let block = Block(vec![
            Assign::new(
                vec![abc().into_lvalue().unwrap()],
                vec![binary(abc(), number(1.0), BinaryOperation::Add)],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "a.b.c = a.b.c + 1");
    }

    #[test]
    fn no_compound_assignment_for_index_with_impure_key() {
        // `t[f()] = t[f()] + 1` stays — the key call would be evaluated twice.
        let t = local("t");
        let key = || RValue::Call(Call::new(global("f"), vec![]));
        let lhs = || Index::new(local_value(&t), key());
        let block = Block(vec![
            Assign::new(
                vec![LValue::Index(lhs())],
                vec![binary(
                    RValue::Index(lhs()),
                    number(1.0),
                    BinaryOperation::Add,
                )],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "t[f()] = t[f()] + 1");
    }

    #[test]
    fn no_compound_assignment_for_index_with_impure_base() {
        // `getT().k = getT().k + 1` stays — the base call would be evaluated twice.
        let base = || RValue::Call(Call::new(global("getT"), vec![]));
        let lhs = || Index::new(base(), string("k"));
        let block = Block(vec![
            Assign::new(
                vec![LValue::Index(lhs())],
                vec![binary(
                    RValue::Index(lhs()),
                    number(1.0),
                    BinaryOperation::Add,
                )],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "(getT()).k = (getT()).k + 1");
    }

    #[test]
    fn no_compound_assignment_for_nested_impure_base() {
        // `t[g()].k = t[g()].k + 1` keeps both index/call evaluations.
        let t = local("t");
        let lhs = || {
            Index::new(
                RValue::Index(Index::new(
                    local_value(&t),
                    RValue::Call(Call::new(global("g"), vec![])),
                )),
                string("k"),
            )
        };
        let block = Block(vec![
            Assign::new(
                vec![LValue::Index(lhs())],
                vec![binary(
                    RValue::Index(lhs()),
                    number(1.0),
                    BinaryOperation::Add,
                )],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "t[g()].k = t[g()].k + 1");
    }

    #[test]
    fn computed_index_keys_keep_operator_count_even_with_type_hints() {
        let t = local("t");
        let key = local("key");
        key.0.lock().1 = Some("number".into());
        let index = || {
            Index::new(
                local_value(&t),
                binary(local_value(&key), number(1.0), BinaryOperation::Add),
            )
        };
        let block = Block(vec![Assign::new(
            vec![LValue::Index(index())],
            vec![binary(
                RValue::Index(index()),
                number(1.0),
                BinaryOperation::Add,
            )],
        )
        .into()]);
        assert_eq!(block.to_string(), "t[key + 1] = t[key + 1] + 1");
    }

    #[test]
    fn no_compound_assignment_for_distinct_same_named_locals() {
        // `t.k = t2.k + 1` stays — the two index bases are distinct locals, so
        // the LHS and the binary's left operand are not the same location.
        let t = local("t");
        let t2 = local("t2");
        let block = Block(vec![
            Assign::new(
                vec![LValue::Index(Index::new(local_value(&t), string("k")))],
                vec![binary(
                    RValue::Index(Index::new(local_value(&t2), string("k"))),
                    number(1.0),
                    BinaryOperation::Add,
                )],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "t.k = t2.k + 1");
    }

    #[test]
    fn no_compound_assignment_for_index_with_different_key() {
        // `t.k = t.j + 1` stays — same base local, different key, so the LHS and
        // the binary's left operand denote different locations.
        let t = local("t");
        let block = Block(vec![
            Assign::new(
                vec![LValue::Index(Index::new(local_value(&t), string("k")))],
                vec![binary(
                    RValue::Index(Index::new(local_value(&t), string("j"))),
                    number(1.0),
                    BinaryOperation::Add,
                )],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "t.k = t.j + 1");
    }

    #[test]
    fn escape_string_keeps_printable_utf8() {
        assert_eq!(
            Formatter::<String>::escape_string("đăng nhập 7 ngày - ô_ngày_giờ ✓".as_bytes()),
            "đăng nhập 7 ngày - ô_ngày_giờ ✓"
        );
    }

    #[test]
    fn escape_string_keeps_utf8_before_later_escape() {
        assert_eq!(
            Formatter::<String>::escape_string("café\n1".as_bytes()).as_ref(),
            r"café\n1"
        );
    }

    #[test]
    fn escape_string_escapes_control_quotes_and_backslashes() {
        assert_eq!(
            Formatter::<String>::escape_string(b"line\n\"quote\"\\path\x07").as_ref(),
            r#"line\n\"quote\"\\path\7"#
        );
    }

    #[test]
    fn escape_string_preserves_invalid_utf8_as_decimal_escapes() {
        assert_eq!(
            Formatter::<String>::escape_string(&[b'a', 0xff, b'b', 0x07, b'1']).as_ref(),
            r#"a\255b\0071"#
        );
    }

    #[test]
    fn escape_string_keeps_apostrophe_bare_inside_double_quotes() {
        // The delimiter is always `"`, so a `'` is the same byte whether written
        // `'` or `\'`. The formatter must emit a bare `'` (idiomatic, value-exact).
        let block = Block(vec![
            Return::new(vec![string("No part tagged 'BossPortal' found")]).into(),
        ]);
        assert_eq!(
            block.to_string(),
            "return \"No part tagged 'BossPortal' found\""
        );
    }

    #[test]
    fn escape_string_keeps_apostrophe_bare_via_byte_path() {
        // The invalid-UTF-8 byte path must also leave `'` bare.
        assert_eq!(
            Formatter::<String>::escape_string(&[b'a', b'\'', 0xff]).as_ref(),
            r#"a'\255"#
        );
    }

    #[test]
    fn format_interpolation_three_star_args() {
        // `("[%*] %* [%*kg]"):format(a, b, c)` -> `` `[{a}] {b} [{c}kg]` ``
        let a = local("a");
        let b = local("b");
        let c = local("c");
        let block = Block(vec![
            Return::new(vec![RValue::Select(Select::MethodCall(MethodCall::new(
                string("[%*] %* [%*kg]"),
                "format".to_string(),
                vec![local_value(&a), local_value(&b), local_value(&c)],
            )))])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return `[{a}] {b} [{c}kg]`");
    }

    #[test]
    fn format_interpolation_double_percent_becomes_literal_percent() {
        // `("100%% %*"):format(x)` -> `` `100% {x}` ``
        let x = local("x");
        let block = Block(vec![
            Return::new(vec![RValue::Select(Select::MethodCall(MethodCall::new(
                string("100%% %*"),
                "format".to_string(),
                vec![local_value(&x)],
            )))])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return `100% {x}`");
    }

    /// D1: a bare multret `:format` in a spreading position (a call's last
    /// argument, `return`'s last value, a constructor's tail) gives all its
    /// results, which a hooked `string.format` may make several of; a
    /// backtick string is one value. So is the last value assigned to more
    /// targets, adjusted or not. Adjusted and non-spreading calls interpolate.
    #[test]
    fn a_spreading_format_call_keeps_its_method_form() {
        let x = local("x");
        let format = || MethodCall::new(string("c%*"), "format".to_string(), vec![local_value(&x)]);
        let call = |argument: RValue| -> RValue { Call::new(global("print"), vec![argument]).into() };
        let spreading = Block(vec![
            Call::new(global("print"), vec![RValue::MethodCall(format())]).into(),
            Call::new(global("print"), vec![RValue::MethodCall(format()), number(1.0)]).into(),
            Call::new(global("print"), vec![call(RValue::Select(Select::MethodCall(format())))]).into(),
            Call::new(global("print"), vec![Table::new(vec![(None, RValue::MethodCall(format()))]).into()]).into(),
            Assign::new(vec![local("a").into(), local("b").into()], vec![RValue::Select(Select::MethodCall(format()))]).into(),
            Return::new(vec![RValue::MethodCall(format())]).into(),
        ]);
        assert_eq!(
            spreading.to_string(),
            "print((\"c%*\"):format(x))\nprint(`c{x}`, 1)\nprint(print(`c{x}`))\nprint({ (\"c%*\"):format(x) })\n\
             a, b = (\"c%*\"):format(x)\nreturn (\"c%*\"):format(x)"
        );
    }

    #[test]
    fn format_interpolation_aborts_on_other_specifier() {
        // A `%d` is not `%*`; keep the normal `:format` call unchanged.
        let x = local("x");
        let block = Block(vec![
            Return::new(vec![RValue::MethodCall(MethodCall::new(
                string("count: %d"),
                "format".to_string(),
                vec![local_value(&x)],
            ))])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return (\"count: %d\"):format(x)");
    }

    #[test]
    fn format_interpolation_aborts_on_arity_mismatch() {
        // Two `%*` but only one argument — abort to `:format`.
        let x = local("x");
        let block = Block(vec![
            Return::new(vec![RValue::MethodCall(MethodCall::new(
                string("%* and %*"),
                "format".to_string(),
                vec![local_value(&x)],
            ))])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return (\"%* and %*\"):format(x)");
    }

    #[test]
    fn rejected_interpolation_does_not_render_any_arguments() {
        let cases: &[(&[u8], usize)] = &[
            (b"%*%d", 1),
            (b"%*%", 1),
            (b"%*%*", 1),
            (b"%*", 2),
            (b"%*\x07", 1),
            ("%*\u{0085}".as_bytes(), 1),
            (b"%*\xff", 1),
        ];
        for &(bytes, argument_count) in cases {
            let arguments = vec![global("value"); argument_count];
            let mut output = String::new();
            let formatter = Formatter {
                indentation_level: 0, indentation_mode: IndentationMode::Tab,
                output: &mut output, colon_method_calls: Default::default(),
                position_query: None, closure_observer: None, emission_map: None,
                layout_budget: None, compact_annotations: false, next_line: None, inferred_calls: Default::default(),
            };
            FORMAT_WORK.set(FormatWork::default());
            assert!(formatter.try_format_interpolation(bytes, &arguments).is_none());
            assert_eq!(FORMAT_WORK.get().rvalues, 0, "format: {bytes:?}");
        }
    }

    #[test]
    fn nested_rejected_interpolations_render_each_value_once() {
        for format in ["%*%d", "%*%", "%*%*", "%*\u{0007}", "%*\u{0085}"] {
            for depth in [8, 16, 32] {
                let mut value = global("leaf");
                let mut expected = String::from("leaf");
                let escaped = Formatter::<String>::escape_string(format.as_bytes());
                for level in 0..depth {
                    value = RValue::Select(Select::MethodCall(MethodCall::new(
                        string(format), "format".into(), vec![value],
                    )));
                    let argument = if level == 0 { expected } else { format!("({expected})") };
                    expected = format!("(\"{escaped}\"):format({argument})");
                }
                let block = Block(vec![reassign(&local("result"), value)]);
                FORMAT_WORK.set(FormatWork::default());
                let output = block.to_string();
                let work = FORMAT_WORK.get();
                assert_eq!(output, format!("result = {expected}"));
                // Linear in the depth: each value renders a bounded number of times.
                assert_eq!(work.statements, 1);
                assert!(work.rvalues <= depth * 4 + 2, "format: {format:?}, depth: {depth}, rvalues: {}", work.rvalues);
            }
        }
    }

    #[test]
    fn format_interpolation_escapes_backtick_and_brace() {
        // Static `` ` ``, `{` must be escaped inside the backtick string; `"`, `'`,
        // and `}` stay bare.
        let x = local("x");
        let block = Block(vec![
            Return::new(vec![RValue::Select(Select::MethodCall(MethodCall::new(
                string("a`b{c} \"d\" 'e' %*"),
                "format".to_string(),
                vec![local_value(&x)],
            )))])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return `a\\`b\\{c} \"d\" 'e' {x}`");
    }

    #[test]
    fn format_interpolation_preserves_open_call_argument() {
        // `("%* [%*kg]"):format(fruit, tostring(weight))` matches the real corpus
        // shape: the call argument is rendered via the normal rvalue path.
        let fruit = local("fruit");
        let weight = local("weight");
        let block = Block(vec![
            Return::new(vec![RValue::MethodCall(MethodCall::new(
                string("%* [%*kg]"),
                "format".to_string(),
                vec![
                    local_value(&fruit),
                    RValue::Call(Call::new(global("tostring"), vec![local_value(&weight)])),
                ],
            ))])
            .into(),
        ]);

        // A global named tostring is not proof of a one-result builtin.
        assert_eq!(block.to_string(), "return (\"%* [%*kg]\"):format(fruit, tostring(weight))");
    }

    #[test]
    fn formats_infinity_literals_as_math_huge() {
        let block = Block(vec![
            Return::new(vec![
                RValue::Literal(Literal::Number(f64::INFINITY)),
                RValue::Literal(Literal::Number(f64::NEG_INFINITY)),
            ])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return 1e999, -1e999");
    }

    #[test]
    fn formats_vector_infinity_components_as_math_huge() {
        let block = Block(vec![
            Return::new(vec![RValue::Literal(Literal::Vector(
                f32::INFINITY,
                f32::NEG_INFINITY,
                1.0,
            ))])
            .into(),
        ]);

        assert_eq!(
            block.to_string(),
            "return vector.create(1e999, -1e999, 1)"
        );
    }

    #[test]
    fn wraps_negative_infinity_when_precedence_requires_it() {
        let block = Block(vec![
            Return::new(vec![RValue::Binary(Binary::new(
                RValue::Literal(Literal::Number(2.0)),
                RValue::Literal(Literal::Number(f64::NEG_INFINITY)),
                BinaryOperation::Pow,
            ))])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return 2 ^ (-1e999)");
    }

    #[test]
    fn recovers_colon_method_for_unused_first_param_with_matching_call_site() {
        let module = local("Collision");
        let ignored = local("_");
        let folder = local("folder");
        let target = local("target");

        let block = Block(vec![
            method_assignment(
                &module,
                "DisableCollision",
                vec![ignored, folder.clone()],
                Block(vec![Return::new(vec![local_value(&folder)]).into()]),
            ),
            method_call(&module, "DisableCollision", vec![local_value(&target)]),
        ]);

        assert_eq!(
            block.to_string(),
            "function Collision:DisableCollision(folder)\n\treturn folder\nend\n\nCollision:DisableCollision(target)"
        );
    }

    #[test]
    fn keeps_dot_function_when_unused_first_param_has_no_colon_call_evidence() {
        let module = local("AdminPanel");
        let ignored = local("_");
        let player = local("player");

        let block = Block(vec![method_assignment(
            &module,
            "Init",
            vec![ignored, player.clone()],
            Block(vec![Return::new(vec![local_value(&player)]).into()]),
        )]);

        assert_eq!(
            block.to_string(),
            "function AdminPanel.Init(_, player)\n\treturn player\nend"
        );
    }

    #[test]
    fn keeps_dot_function_when_first_param_is_written() {
        let module = local("Collision");
        let ignored = local("_");
        let folder = local("folder");
        let target = local("target");

        let block = Block(vec![
            method_assignment(
                &module,
                "DisableCollision",
                vec![ignored.clone(), folder.clone()],
                Block(vec![
                    Assign::new(vec![LValue::Local(ignored)], vec![local_value(&folder)]).into(),
                ]),
            ),
            method_call(&module, "DisableCollision", vec![local_value(&target)]),
        ]);

        assert_eq!(
            block.to_string(),
            "function Collision.DisableCollision(_, folder)\n\t_ = folder\nend\n\nCollision:DisableCollision(target)"
        );
    }

    #[test]
    fn keeps_dot_function_when_first_param_is_written_in_nested_closure() {
        let module = local("Collision");
        let ignored = local("_");
        let folder = local("folder");
        let target = local("target");

        let block = Block(vec![
            method_assignment(
                &module,
                "DisableCollision",
                vec![ignored.clone(), folder.clone()],
                Block(vec![closure_call(Block(vec![
                    Assign::new(vec![LValue::Local(ignored)], vec![local_value(&folder)]).into(),
                ]))]),
            ),
            method_call(&module, "DisableCollision", vec![local_value(&target)]),
        ]);

        let output = block.to_string();
        assert!(
            output.contains("function Collision.DisableCollision(_, folder)"),
            "{output}"
        );
        assert!(
            !output.contains("function Collision:DisableCollision(folder)"),
            "{output}"
        );
    }

    #[test]
    fn keeps_dot_function_when_first_param_is_read_in_nested_block() {
        let module = local("Collision");
        let ignored = local("_");
        let folder = local("folder");
        let target = local("target");

        let block = Block(vec![
            method_assignment(
                &module,
                "DisableCollision",
                vec![ignored.clone(), folder],
                Block(vec![
                    If::new(
                        boolean(true),
                        Block(vec![Return::new(vec![local_value(&ignored)]).into()]),
                        Block::default(),
                    )
                    .into(),
                ]),
            ),
            method_call(&module, "DisableCollision", vec![local_value(&target)]),
        ]);

        assert_eq!(
            block.to_string(),
            "function Collision.DisableCollision(_, folder)\n\tdo\n\t\treturn _\n\tend\nend\n\nCollision:DisableCollision(target)"
        );
    }

    #[test]
    fn keeps_dot_function_when_later_parameter_is_self() {
        let module = local("Controller");
        let ignored = local("_");
        let self_param = local("self");
        let target = local("target");

        let block = Block(vec![
            method_assignment(
                &module,
                "Configure",
                vec![ignored, self_param.clone()],
                Block(vec![Return::new(vec![local_value(&self_param)]).into()]),
            ),
            method_call(&module, "Configure", vec![local_value(&target)]),
        ]);

        assert_eq!(
            block.to_string(),
            "function Controller.Configure(_, self)\n\treturn self\nend\n\nController:Configure(target)"
        );
    }

    #[test]
    fn keeps_dot_function_when_body_mentions_global_self() {
        let module = local("Controller");
        let ignored = local("_");
        let target = local("target");

        let block = Block(vec![
            method_assignment(
                &module,
                "ReadGlobalSelf",
                vec![ignored],
                Block(vec![Return::new(vec![global("self")]).into()]),
            ),
            method_call(&module, "ReadGlobalSelf", vec![local_value(&target)]),
        ]);

        assert_eq!(
            block.to_string(),
            "function Controller.ReadGlobalSelf(_)\n\treturn self\nend\n\nController:ReadGlobalSelf(target)"
        );
    }

    #[test]
    fn ignores_colon_call_evidence_from_nested_closure() {
        let module = local("Collision");
        let ignored = local("_");

        let block = Block(vec![
            method_assignment(&module, "DisableCollision", vec![ignored], Block::default()),
            closure_call(Block(vec![method_call(
                &module,
                "DisableCollision",
                vec![],
            )])),
        ]);

        let output = block.to_string();
        assert!(
            output.contains("function Collision.DisableCollision(_)"),
            "{output}"
        );
        assert!(
            !output.contains("function Collision:DisableCollision()"),
            "{output}"
        );
    }

    #[test]
    fn recovers_colon_method_for_existing_self_parameter() {
        let module = local("Controller");
        let self_param = local("self");

        let block = Block(vec![method_assignment(
            &module,
            "GetValue",
            vec![self_param.clone()],
            Block(vec![
                Return::new(vec![RValue::Index(Index::new(
                    local_value(&self_param),
                    string("Value"),
                ))])
                .into(),
            ]),
        )]);

        assert_eq!(
            block.to_string(),
            "function Controller:GetValue()\n\treturn self.Value\nend"
        );
    }

    #[test]
    fn does_not_recover_colon_for_non_self_first_param_that_is_read() {
        let module = local("Controller");
        let object = local("object");

        let block = Block(vec![method_assignment(
            &module,
            "GetValue",
            vec![object.clone()],
            Block(vec![
                Return::new(vec![RValue::Index(Index::new(
                    local_value(&object),
                    string("Value"),
                ))])
                .into(),
            ]),
        )]);

        assert_eq!(
            block.to_string(),
            "function Controller.GetValue(object)\n\treturn object.Value\nend"
        );
    }

    #[test]
    fn still_formats_regular_global_function_assignments() {
        let block = Block(vec![
            Assign::new(
                vec![LValue::Global(Global::from("make"))],
                vec![RValue::Closure(Closure {
                    node_origin: Default::default(),
                    function: ByAddress(Arc::new(Mutex::new(Function {
                        body: Block(vec![Return::new(vec![global("value")]).into()]),
                        ..Default::default()
                    }))),
                    upvalues: Vec::new(),
                })],
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "function make()\n\treturn value\nend");
    }

    #[test]
    fn callback_property_keeps_assignment_function_syntax() {
        let remotes = local("remotes");
        let block = Block(vec![method_assignment(
            &remotes,
            "OnClientInvoke",
            vec![],
            Block::default(),
        )]);

        assert_eq!(block.to_string(), "remotes.OnClientInvoke = function() end");
    }

    #[test]
    fn formats_if_expression_in_return() {
        let flag = local("flag");
        let block = Block(vec![
            Return::new(vec![
                IfExpression::new(local_value(&flag), string("A"), string("B")).into(),
            ])
            .into(),
        ]);

        assert_eq!(block.to_string(), "return if flag then \"A\" else \"B\"");
    }

    #[test]
    fn formats_if_expression_in_table_field_and_call_arg() {
        let flag = local("flag");
        let block = Block(vec![
            Return::new(vec![RValue::Table(Table::new(vec![
                (
                    Some(string("Value")),
                    IfExpression::new(local_value(&flag), string("A"), string("B")).into(),
                ),
                (
                    Some(string("Printed")),
                    Call::new(
                        global("print"),
                        vec![
                            IfExpression::new(local_value(&flag), string("yes"), string("no"))
                                .into(),
                        ],
                    )
                    .into(),
                ),
            ]))])
            .into(),
        ]);

        assert_eq!(
            block.to_string(),
            "return {\n\tValue = if flag then \"A\" else \"B\",\n\tPrinted = print(if flag then \"yes\" else \"no\"),\n}"
        );
    }

    #[test]
    fn empty_string_keys_use_bracket_syntax() {
        let table = local("t");
        let block = Block(vec![
            Return::new(vec![RValue::Table(Table::new(vec![
                (Some(string("")), string("empty")),
                (Some(string("field")), string("value")),
            ]))])
            .into(),
            Return::new(vec![RValue::Index(Index::new(
                local_value(&table),
                string(""),
            ))])
            .into(),
        ]);

        assert_eq!(
            block.to_string(),
            "return { [\"\"] = \"empty\", field = \"value\" }\nreturn t[\"\"]"
        );
    }

    #[test]
    fn parenthesizes_if_expression_index_receiver() {
        let flag = local("flag");
        let active = local("active");
        let inactive = local("inactive");
        let block = Block(vec![
            Return::new(vec![RValue::Index(Index::new(
                IfExpression::new(
                    local_value(&flag),
                    local_value(&active),
                    local_value(&inactive),
                )
                .into(),
                string("Offset"),
            ))])
            .into(),
        ]);

        assert_eq!(
            block.to_string(),
            "return (if flag then active else inactive).Offset"
        );
    }

    #[test]
    fn trailing_comment_renders_on_the_preceding_statements_line() {
        let block = Block(vec![
            Call::new(global("loadAfkRewards"), vec![]).into(),
            crate::Comment::trailing("inlined by Luau -O2 (UNHOOKABLE)".to_string()).into(),
        ]);

        assert_eq!(
            block.to_string(),
            "loadAfkRewards() -- inlined by Luau -O2 (UNHOOKABLE)"
        );
    }

    #[test]
    fn nested_blocks_can_share_the_first_source_line() {
        let tail = || Call::new(global("after"), vec![]).into();
        let render = |line| {
            let mut following: Statement = tail();
            crate::source_lines::seed_statement(&mut following, crate::source_lines::SourceLines::at(line));
            let mut body = Block(vec![Call::new(global("visit"), vec![]).into()]);
            for _ in 0..3 {
                body = Block(vec![crate::While::new(global("running"), body).into()]);
            }
            body.0.push(following);
            body.to_string()
        };
        let text = render(1);
        assert_eq!(text.matches("while running do").count(), 3);
        assert!(text.contains("visit()"));
        assert!(text.ends_with("after()"));
    }

    #[test]
    fn nested_layout_handles_an_exhausted_line_hint() {
        let mut output = String::new();
        let mut formatter = Formatter {
            indentation_level: 0, indentation_mode: IndentationMode::Tab,
            output: &mut output, colon_method_calls: Default::default(), position_query: None,
            closure_observer: None, emission_map: None, layout_budget: None, compact_annotations: false,
            next_line: Some(0), inferred_calls: Default::default(),
        };
        let table = Table::new(vec![(None, boolean(true))]);
        formatter.format_table_as(&table, None, true, true).unwrap();
        formatter.format_arg_list(&[boolean(false)], &Default::default(), Arguments::Lines).unwrap();
        assert_eq!(formatter.next_line, Some(0));
        assert!(output.contains("true") && output.contains("false"));
    }

    #[test]
    fn source_gaps_keep_comments_and_merged_function_boundaries() {
        use crate::source_lines::{SourceLines, seed_statement};
        let call = |name, line| {
            let mut statement: Statement = Call::new(global(name), vec![]).into();
            seed_statement(&mut statement, SourceLines::at(line));
            statement
        };
        let helper = local("helper");
        let mut declaration = Assign::new(vec![helper.clone().into()], vec![]);
        declaration.prefix = true;
        declaration.node_origin.1 = SourceLines::at(6);
        let function = Function { source_lines: SourceLines::of([8, 9]), ..Default::default() };
        let definition = Assign::new(vec![helper.into()], vec![Closure {
            node_origin: Default::default(), function: ByAddress(Arc::new(Mutex::new(function))), upvalues: vec![],
        }.into()]);
        let block = Block(vec![call("first", 1), crate::Comment::trailing("tail".into()).into(),
            call("second", 2), crate::Comment::new("note".into()).into(), call("third", 5),
            declaration.into(), definition.into(), call("last", 10), call("unknown", 0), call("far", 20)]);
        assert_eq!(block.to_string(), "first() -- tail\nsecond()\n\n-- note\nthird()\nlocal function helper() end\nlast()\nunknown()\nfar()");
    }

    #[test]
    fn a_block_after_a_trailing_comment_keeps_its_blank_line() {
        let branch = crate::If::new(global("ready"), Block(vec![Call::new(global("go"), vec![]).into()]), Block::default());
        let block = Block(vec![
            Call::new(global("load"), vec![]).into(),
            crate::Comment::trailing("equivalent call inferred".to_string()).into(),
            branch.into(),
        ]);

        assert_eq!(block.to_string(), "load() -- equivalent call inferred

if ready then
	go()
end");
    }

    #[test]
    fn leading_comment_keeps_its_own_line() {
        // A default (non-trailing) comment introduces the next statement on its
        // own line, unchanged by the trailing-comment path.
        let block = Block(vec![
            crate::Comment::new(" header".to_string()).into(),
            Call::new(global("f"), vec![]).into(),
        ]);

        assert_eq!(block.to_string(), "--  header\nf()");
    }

    #[test]
    fn leading_comment_takes_the_blank_line_of_the_statement_it_documents() {
        let function = crate::Assign::new(
            vec![crate::LValue::Local(crate::RcLocal::new(crate::Local::new(Some("helper".into()))))],
            vec![crate::RValue::Closure(crate::Closure {
                node_origin: Default::default(),
                function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function::default()))),
                upvalues: vec![],
            })],
        );
        let block = Block(vec![
            Call::new(global("setup"), vec![]).into(),
            crate::Comment::new("note".to_string()).into(),
            function.into(),
        ]);

        let text = block.to_string();
        assert!(text.starts_with("setup()\n\n-- note\n"), "{text}");
    }

    #[test]
    fn trailing_comment_as_first_statement_falls_back_to_its_own_line() {
        // Nothing precedes it, so there is no line to trail.
        let block = Block(vec![
            crate::Comment::trailing("orphan".to_string()).into(),
            Call::new(global("f"), vec![]).into(),
        ]);

        assert_eq!(block.to_string(), "-- orphan\nf()");
    }

    #[test]
    fn disambiguating_semicolon_precedes_a_trailing_comment() {
        // `f()` followed by a call on a wrapped value needs a `;` separator (a
        // line comment is not a separator in Lua). It must sit before the trailing
        // comment: `f(); -- note`, not `f() -- note;`.
        let block = Block(vec![
            Call::new(global("f"), vec![]).into(),
            crate::Comment::trailing("note".to_string()).into(),
            closure_call(Block::default()),
        ]);

        assert_eq!(block.to_string(), "f(); -- note\n(function() end)()");
    }

    #[test]
    fn a_nil_declaration_is_bare() {
        let declare = |values| {
            let mut assign = Assign::new(vec![local("a").into(), local("b").into()], values);
            assign.prefix = true;
            Block(vec![assign.into()]).to_string()
        };
        assert_eq!(declare(vec![Literal::Nil.into(), Literal::Nil.into()]), "local a, b");
        assert_eq!(declare(vec![Literal::Nil.into()]), "local a, b");
        assert_eq!(declare(vec![Literal::Nil.into(), Literal::Boolean(false).into()]), "local a, b = nil, false");
        // Right after its declaration, the assignment is `local function`.
        let mount = local("mount");
        let mut declaration = Assign::new(vec![mount.clone().into()], vec![Literal::Nil.into()]);
        declaration.prefix = true;
        let closure = RValue::Closure(Closure { node_origin: Default::default(), function: Default::default(), upvalues: Vec::new() });
        let block = Block(vec![declaration.into(), Assign::new(vec![mount.into()], vec![closure]).into()]);
        assert!(block.to_string().starts_with("local function mount()"));
    }

    #[test]
    fn nested_block_statement_tails_do_not_rerender_their_bodies() {
        for depth in [8, 16, 32] {
            let mut block = Block(vec![Call::new(global("sink"), vec![]).into()]);
            let mut expected = String::from("sink()");
            for _ in 0..depth {
                block = Block(vec![
                    If::new(global("condition"), block, Block::default()).into(),
                    Call::new(binary(global("f"), global("g"), BinaryOperation::Or), vec![]).into(),
                ]);
                let body = expected.lines().map(|line| {
                    if line.is_empty() { String::new() } else { format!("\t{line}") }
                }).collect::<Vec<_>>().join("\n");
                expected = format!("if condition then\n{body}\nend\n\n(f or g)()");
            }
            FORMAT_WORK.set(FormatWork::default());
            let output = block.to_string();
            let work = FORMAT_WORK.get();
            assert_eq!(output, expected);
            // Linear in the depth: no nested statement renders again per level.
            assert!(work.statements <= depth * 4 + 2, "statements: {}", work.statements);
            assert!(work.rvalues <= depth * 8 + 2, "rvalues: {}", work.rvalues);
        }
    }

    #[test]
    fn comment_runs_preserve_statement_disambiguation_and_attachment() {
        let mut block = Block(vec![Call::new(global("f"), vec![]).into()]);
        let mut expected = String::from("f();");
        for i in 0..2048 {
            let text = format!("note{i}");
            if i % 5 == 0 {
                block.push(crate::Comment::trailing(text.clone()).into());
                expected.push_str(&format!(" -- {text}"));
            } else {
                block.push(crate::Comment::new(text.clone()).into());
                expected.push_str(&format!("\n-- {text}"));
            }
        }
        block.push(closure_call(Block::default()));
        expected.push_str("\n(function() end)()");
        assert_eq!(block.to_string(), expected);
    }

    #[test]
    fn indexed_method_context_preserves_receiver_identity_without_ast_owners() {
        let first = local("sameSpelling");
        let second = local("sameSpelling");
        let receiver: RValue = Index::new(local_value(&first), string("nested")).into();
        let unrelated: RValue = Index::new(local_value(&second), string("nested")).into();
        let block = Block(vec![
            MethodCall::new(receiver.clone(), "run".into(), vec![]).into(),
            MethodCall::new(receiver.clone(), "run".into(), vec![]).into(),
            closure_call(Block(vec![MethodCall::new(unrelated.clone(), "run".into(), vec![]).into()])),
        ]);
        let owners = Arc::count(&first.0.0);
        let context = colon_method_calls(&block);
        let index = context.0.as_ref().unwrap();
        assert_eq!(index["run"].len(), 1);
        assert!(index["run"].contains(&ReceiverKey::new(&receiver).unwrap()));
        assert!(!index["run"].contains(&ReceiverKey::new(&unrelated).unwrap()));
        assert_eq!(Arc::count(&first.0.0), owners);
        let shared = context.clone();
        assert!(std::rc::Rc::ptr_eq(index, shared.0.as_ref().unwrap()));
        assert_eq!(Arc::count(&first.0.0), owners);
    }

    #[test]
    fn statement_after_a_trailing_comment_starts_a_fresh_indented_line() {
        let block = Block(vec![
            Call::new(global("a"), vec![]).into(),
            crate::Comment::trailing("mark".to_string()).into(),
            Call::new(global("b"), vec![]).into(),
        ]);

        assert_eq!(block.to_string(), "a() -- mark\nb()");
    }

    #[test]
    fn source_map_records_assigned_callback_identity_and_final_binding() {
        let remote = local("remote");
        let captured = local("state");
        let function = Function {
            bytecode_proto_id: Some(1),
            bytecode_function_id: Some("root:p0/p0@pc1:p1".to_string()),
            ..Default::default()
        };
        let block = Block(vec![
            Assign::new(
                vec![LValue::Index(Index::new(
                    local_value(&remote),
                    string("OnClientInvoke"),
                ))],
                vec![RValue::Closure(Closure {
                    node_origin: Default::default(),
                    function: ByAddress(Arc::new(Mutex::new(function))),
                    upvalues: vec![crate::Upvalue::Ref(captured.clone())],
                })],
            )
            .into(),
        ]);

        let (mapped, occurrences) = format_with_source_map(&block, IndentationMode::Tab).unwrap();
        assert_eq!(mapped, block.to_string());
        assert_eq!(occurrences.len(), 1);
        let occurrence = &occurrences[0];
        assert_eq!(occurrence.syntax_kind, ClosureSyntaxKind::AssignedClosure);
        assert_eq!(
            occurrence.display_name.as_deref(),
            Some("remote.OnClientInvoke")
        );
        assert_eq!(occurrence.upvalue_bindings.len(), 1);
        assert_eq!(
            occurrence.upvalue_bindings[0].stable_id(),
            captured.stable_id()
        );
        assert_eq!(
            &mapped[occurrence.span.start.byte_offset..occurrence.span.end.byte_offset],
            "function() end"
        );
    }

    #[test]
    fn emission_map_preserves_shadow_identity_parameters_loops_and_unicode_offsets() {
        let outer = local("item");
        let parameter = local("item");
        let counter = local("i");
        let helper = local("helper");
        let function = Function {
            parameters: vec![parameter.clone()],
            parameter_annotations: vec![Some("number".into())],
            is_variadic: true,
            body: Block(vec![
                NumericFor::new(number(1.0), number(3.0), number(1.0), counter.clone(),
                    Block(vec![Call::new(global("observe"), vec![local_value(&parameter), local_value(&counter)]).into()])).into(),
                Return::new(vec![local_value(&parameter)]).into(),
            ]),
            ..Default::default()
        };
        let mut assignment = Assign::new(vec![outer.clone().into()], vec![number(1.0)]);
        assignment.prefix = true;
        let mut declaration = Assign::new(vec![helper.clone().into()], vec![RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))), upvalues: vec![],
        })]);
        declaration.prefix = true;
        let block = Block(vec![assignment.into(), crate::Comment::trailing("界 annotation".into()).into(),
            declaration.into(), Return::new(vec![local_value(&outer), local_value(&helper)]).into()]);
        let (source, _, map) = format_with_emission_map(&block, IndentationMode::Tab, true).unwrap();
        assert_eq!(source, block.to_string());
        assert_eq!(map.omitted_occurrences, 0);
        assert!(map.opaque_regions.is_empty());
        assert_eq!(map.annotations.len(), 1);
        assert!(source.contains("function helper(item: number, ...)"));
        let names = [(outer.stable_id(), "item"), (parameter.stable_id(), "item"),
            (counter.stable_id(), "i"), (helper.stable_id(), "helper")];
        for occurrence in &map.bindings {
            let name = names.iter().find(|(id, _)| *id == occurrence.binding_id).unwrap().1;
            assert_eq!(&source[occurrence.span.start.byte_offset..occurrence.span.end.byte_offset], name);
            for position in [occurrence.span.start, occurrence.span.end] {
                let prefix = &source[..position.byte_offset];
                assert_eq!(position.line_one_based, prefix.bytes().filter(|b| *b == b'\n').count() + 1);
                assert_eq!(position.column_one_based, prefix.rsplit('\n').next().unwrap().chars().count() + 1);
            }
        }
        assert!(map.bindings.iter().any(|b| b.binding_id == parameter.stable_id() && b.role == "parameter"));
        assert!(map.bindings.iter().any(|b| b.binding_id == outer.stable_id() && b.role == "declaration"));
        assert!(map.bindings.iter().any(|b| b.binding_id == counter.stable_id() && b.role == "iteration_binding"));
        let (_, _, disabled) = format_with_emission_map(&block, IndentationMode::Tab, false).unwrap();
        assert!(disabled.bindings.is_empty() && disabled.annotations.is_empty());
    }

    #[test]
    fn compact_comments_preserve_full_mapping_and_fail_closed_without_room() {
        let known = "equivalent call inferred; original call site unknown";
        let unknown = "custom diagnostic: 界";
        let oversized = format!("[DEDUP] synthesized from {}", "界".repeat(2000));
        let block = Block(vec![crate::Comment::new(known.into()).into(),
            crate::Comment::new(unknown.into()).into(), crate::Comment::new(oversized.clone()).into()]);
        let (compact, _, map) = super::format_with_emission_map_options(&block, IndentationMode::Tab, true, true).unwrap();
        assert!(compact.starts_with("-- inferred call\n"));
        assert!(compact.contains(unknown) && compact.contains(&oversized));
        assert_eq!(map.annotations[0].text, known);
        assert_eq!(map.annotations[0].displayed_text.as_deref(), Some("inferred call"));
        assert!(map.annotations[1].displayed_text.is_none());
        assert!(map.annotations[2].truncated && map.annotations[2].displayed_text.is_none());
        for annotation in &map.annotations {
            let span = &annotation.span;
            assert!(compact[span.start.byte_offset..span.end.byte_offset].starts_with("--"));
        }
        let (fallback, _, map) = super::format_with_emission_map_options(&block, IndentationMode::Tab, false, true).unwrap();
        assert_eq!(fallback, block.to_string());
        assert!(map.annotations.is_empty());
        let mut output = String::new();
        let mut exhausted = crate::emission_map::EmissionMap::default();
        let position = SourcePosition { byte_offset: 0, line_one_based: 1, column_one_based: 1 };
        exhausted.opaque_regions = vec![crate::emission_map::OpaqueOccurrence {
            reason: "test", span: SourceSpan { start: position, end: position },
        }; crate::emission_map::OCCURRENCE_LIMIT];
        let mut formatter = super::Formatter { indentation_level: 0, indentation_mode: IndentationMode::Tab,
            output: &mut output, colon_method_calls: Default::default(), position_query: None, closure_observer: None,
            emission_map: Some(&mut exhausted), layout_budget: None, compact_annotations: true,
            next_line: None, inferred_calls: Default::default() };
        formatter.format_comment(&crate::Comment::new(known.into())).unwrap();
        assert!(output.contains(known));
    }

    /// `--!native` restores the module's native flag: source text, so the
    /// emission map records it as no emitter annotation (whose text follows
    /// `-- `), while the site comment after it is one.
    #[test]
    fn hot_comments_are_not_emitter_annotations() {
        let block = Block(vec![crate::Comment::hot("native").into(),
            crate::Comment::new(super::SITE_COMMENT.into()).into()]);
        for compact in [false, true] {
            let (source, _, map) = super::format_with_emission_map_options(&block, IndentationMode::Tab, true, compact).unwrap();
            assert!(source.starts_with("--!native\n"), "{source}");
            assert_eq!(map.annotations.len(), 1);
            let span = &map.annotations[0].span;
            assert!(source[span.start.byte_offset..span.end.byte_offset].starts_with("-- "));
        }
    }

    #[test]
    fn emission_map_marks_interpolation_subrendering_opaque() {
        let item = local("item");
        let block = Block(vec![Return::new(vec![RValue::Select(Select::MethodCall(MethodCall {
            node_origin: Default::default(),
            value: Box::new(string("%*")), method: "format".into(), arguments: vec![local_value(&item)],
        }))]).into()]);
        let (source, _, map) = format_with_emission_map(&block, IndentationMode::Tab, true).unwrap();
        assert_eq!(source, "return `{item}`");
        assert_eq!(source, block.to_string());
        assert!(map.bindings.is_empty());
        assert_eq!(map.opaque_regions.len(), 1);
        let region = &map.opaque_regions[0];
        assert_eq!(&source[region.span.start.byte_offset..region.span.end.byte_offset], "`{item}`");
    }

    #[test]
    fn generic_for_preserves_explicit_trailing_nil_iterator_argument() {
        // The final nil is an explicit second iterator expression, not an
        // implicit protocol placeholder.  Dropping it changes how a
        // multret-producing first expression is adjusted by the VM.
        let value = local("value");
        let block = Block(vec![
            GenericFor::new(
                vec![value],
                vec![Call::new(global("make"), vec![]).into(), Literal::Nil.into()],
                Block::default(),
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "for value in make(), nil do\nend");
    }

    #[test]
    fn wide_groups_preserve_tail_result_adjustment() {
        for truncate in [false, true] {
            let call = Call::new(global("two"), vec![]);
            let tail = if truncate { RValue::Select(Select::Call(call)) } else { call.into() };
            let values = vec![string(&"a".repeat(70)), string(&"b".repeat(70)), tail];
            let call = Call::new(global("collect"), values.clone()).to_string();
            let returned = Return::new(values.clone()).to_string();
            let array = Table::new(values.into_iter().map(|v| (None, v)).collect()).to_string();
            assert!(call.starts_with("collect(\n"));
            assert!(returned.starts_with("return\n"));
            assert!(array.starts_with("{\n"));
            let final_value = if truncate { "(two())" } else { "two()" };
            assert!(call.ends_with(&format!("\t{final_value}\n)")));
            assert!(returned.ends_with(&format!("\t{final_value}")));
            assert!(array.ends_with(&format!("\t{final_value},\n}}")));
        }
    }

    #[test]
    fn layout_counts_assignment_prefix_and_matches_source_map_mode() {
        let result = local(&"r".repeat(90));
        let block = Block(vec![Assign::new(
            vec![result.into()],
            // 69 columns: past the 60 a call always gets, so the 93-column
            // prefix decides that it breaks.
            vec![Call::new(global("collect"), vec![
                string("argument_number_one_is_long"),
                string("argument_number_two_is_long"),
            ]).into()],
        ).into()]);
        let plain = block.to_string();
        let (mapped, _) = format_with_source_map(&block, IndentationMode::Tab).unwrap();
        assert_eq!(plain, mapped);
        assert!(plain.contains("collect(\n"), "{plain}");
        assert!(plain.lines().all(|line| line.chars().count() <= PREFERRED_LINE_WIDTH));
    }

    #[test]
    fn short_calls_and_single_constructor_arguments_stay_compact() {
        assert_eq!(Call::new(global("f"), vec![number(1.0), number(2.0)]).to_string(), "f(1, 2)");
        let table = Table::new(vec![(Some(string("field")), number(1.0))]);
        assert_eq!(Call::new(global("f"), vec![table.into()]).to_string(), "f({ field = 1 })");
    }

    #[test]
    fn new_table_preserves_runtime_nil_but_proven_values_keep_record_spelling() {
        let table = |value| Table(
            vec![(Some(string("first")), number(1.0)), (Some(string("second")), value),
                (Some(string("last")), number(3.0))],
            Default::default(), crate::TableShape::NewTable { hash: 4, array: 0 },
        );
        for value in [local_value(&local("value")), Call::new(global("get"), vec![]).into(),
            Binary::new(global("left"), global("right"), BinaryOperation::Add).into(), Literal::Nil.into()] {
            assert!(table(value).to_string().contains("[\"second\"] ="));
        }
        for value in [boolean(false), number(0.0), string(""), Table::default().into(),
            Binary::new(global("left"), global("right"), BinaryOperation::LessThan).into(),
            Binary::new(number(1.0), number(2.0), BinaryOperation::Add).into()] {
            assert!(!table(value).to_string().contains("[\"second\"] ="));
        }
        let mut template = table(local_value(&local("value")));
        template.2 = crate::TableShape::Template { keys: 2 };
        assert!(!template.to_string().contains("[\"second\"] ="));
        let mut last_only = table(local_value(&local("value")));
        last_only.0.pop();
        assert!(!last_only.to_string().contains("[\"second\"] ="));
    }

    #[test]
    fn new_table_duplicate_record_keys_keep_the_original_allocation() {
        let table = Table(vec![(Some(string("a")), number(1.0)),
            (Some(string("b")), number(2.0)), (Some(string("a")), number(3.0))],
            Default::default(), crate::TableShape::NewTable { hash: 4, array: 0 });
        assert_eq!(table.to_string(), "{ [\"a\"] = 1, b = 2, a = 3 }");
    }

    #[test]
    fn new_table_numeric_hash_fields_do_not_become_an_array() {
        let table = Table(vec![(Some(number(1.0)), Literal::Nil.into()),
            (Some(number(2.0)), number(2.0)), (Some(number(3.0)), number(3.0))],
            Default::default(), crate::TableShape::NewTable { hash: 4, array: 0 });
        assert_eq!(table.to_string(), "{ [1] = nil, [2] = 2, [3] = 3 }");
    }

    #[test]
    fn generic_for_keeps_final_select_call_multret() {
        // The lifter represents a fixed multi-result call feeding the
        // generic-for protocol as Select::Call.  In the final iterator
        // position it must remain bare so generator/state/control all spread.
        let value = local("value");
        let block = Block(vec![
            GenericFor::new(
                vec![value],
                vec![RValue::Select(Select::Call(Call::new(
                    global("make"),
                    vec![],
                )))],
                Block::default(),
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "for value in make() do\nend");
    }

    #[test]
    fn generic_for_keeps_final_select_vararg_multret() {
        // Select::VarArg is used for a genuine multret vararg in the final
        // iterator position.  Parenthesizing it would truncate the iterator
        // tuple to one value and change the loop protocol.
        let value = local("value");
        let block = Block(vec![
            GenericFor::new(
                vec![value],
                vec![RValue::Select(Select::VarArg(crate::VarArg))],
                Block::default(),
            )
            .into(),
        ]);

        assert_eq!(block.to_string(), "for value in ... do\nend");
    }
}

impl fmt::Display for IndentationMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.display(f, 1)
    }
}

impl Default for IndentationMode {
    fn default() -> Self {
        Self::Tab
    }
}

/// `list` as a call's arguments on one line: the last one spreads (see
/// `Formatter::format_spread_tail`).
pub(crate) fn format_arg_list(list: &[RValue]) -> String {
    let mut s = String::new();
    let _ = Formatter {
        indentation_level: 0,
        indentation_mode: Default::default(),
        output: &mut s,
        colon_method_calls: Default::default(),
        position_query: None,
        closure_observer: None,
        emission_map: None,
        layout_budget: None,
        compact_annotations: false,
        inferred_calls: Default::default(),
        next_line: None,
    }
    .format_arg_list(list, &Default::default(), Arguments::Flat);
    s
}

/// Whether a call's last argument prints in truncating parentheses: an
/// adjust-to-one `Select` that does not print as a backtick string.
pub(crate) fn needs_truncation_parens(value: &RValue) -> bool {
    Formatter::<String>::needs_truncation_parens(value)
}

/// Whether `("...%*"):format(...)` prints as a backtick string where it is
/// adjusted to one value.
pub(crate) fn prints_as_interpolation(method_call: &MethodCall) -> bool {
    Formatter::<String>::prints_as_interpolation(method_call)
}

#[derive(Debug, Eq, PartialEq, Hash)]
enum ReceiverRoot {
    Local(u64),
    Global(Vec<u8>),
}

#[derive(Debug, Eq, PartialEq, Hash)]
struct ReceiverKey {
    root: ReceiverRoot,
    // Outermost field first; queries and inserted receivers use the same order.
    fields: Vec<Vec<u8>>,
}

impl ReceiverKey {
    fn new(mut value: &RValue) -> Option<Self> {
        let mut fields = Vec::new();
        let root = loop {
            match value {
                RValue::Local(local) => break ReceiverRoot::Local(local.stable_id()),
                RValue::Global(global) => break ReceiverRoot::Global(global.0.clone()),
                RValue::Index(index) => {
                    let RValue::Literal(Literal::String(field)) = &*index.right else { return None; };
                    fields.push(field.clone());
                    value = &index.left;
                }
                // A named function prefix cannot have any other receiver shape.
                _ => return None,
            }
        };
        Some(Self { root, fields })
    }
}

type MethodReceiverIndex = FxHashMap<String, FxHashSet<ReceiverKey>>;

/// Immutable per-function evidence, shared by interpolation sub-renderers.
/// Numeric local IDs retain no AST owners; empty contexts allocate nothing.
#[derive(Clone, Default)]
pub(crate) struct ColonMethodCalls(Option<Rc<MethodReceiverIndex>>);

pub struct Formatter<'a, W: fmt::Write> {
    pub(crate) indentation_level: usize,
    pub(crate) indentation_mode: IndentationMode,
    pub(crate) output: &'a mut W,
    pub(crate) colon_method_calls: ColonMethodCalls,
    pub(crate) position_query: Option<fn(&W) -> SourcePosition>,
    pub(crate) closure_observer: Option<&'a mut dyn ClosureObserver>,
    pub(crate) emission_map: Option<&'a mut crate::emission_map::EmissionMap>,
    /// Some only in a bounded, non-emitting layout preview. Normal formatting
    /// uses None; previews never recursively ask for another width preview.
    pub(crate) layout_budget: Option<usize>,
    pub(crate) compact_annotations: bool,
    /// Inferred calls per helper, for the definition lines; empty in previews.
    pub(crate) inferred_calls: InferredCalls,
    /// The source line of what follows the value printing, where known.
    pub(crate) next_line: Option<u32>,
}

#[cfg(test)]
#[derive(Clone, Copy, Default)]
struct FormatWork {
    statements: usize,
    rvalues: usize,
}

#[cfg(test)]
thread_local! {
    // Count all renderers, including layout previews and interpolation scratch
    // buffers, so a regression cannot hide repeated work in a sub-formatter.
    static FORMAT_WORK: std::cell::Cell<FormatWork> = const {
        std::cell::Cell::new(FormatWork { statements: 0, rvalues: 0 })
    };
}

const PREFERRED_LINE_WIDTH: usize = 120;

/// Stops as soon as a group cannot fit flat. No rendered String is allocated
/// and a multiline literal/closure is never scanned through its body.
struct FlatWidth {
    remaining: usize,
    already_multiline: bool,
}

impl fmt::Write for FlatWidth {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            let width = match byte {
                b'\t' => 4,
                // Continuation bytes are of the character before them.
                byte => usize::from(byte & 0xC0 != 0x80),
            };
            if byte == b'\n' || byte == b'\r' {
                self.already_multiline = true;
                return Err(fmt::Error);
            }
            if width > self.remaining {
                return Err(fmt::Error);
            }
            self.remaining -= width;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourcePosition {
    pub byte_offset: usize,
    pub line_one_based: usize,
    pub column_one_based: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceSpan {
    pub start: SourcePosition,
    pub end: SourcePosition,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClosureSourceOccurrence {
    pub function_id: String,
    pub syntax_kind: ClosureSyntaxKind,
    pub display_name: Option<String>,
    pub upvalue_bindings: Vec<RcLocal>,
    pub span: SourceSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClosureSyntaxKind {
    Anonymous,
    AssignedClosure,
    LocalFunction,
    NamedFunction,
    MethodFunction,
}

pub trait ClosureObserver {
    fn closure_emitted(&mut self, occurrence: ClosureSourceOccurrence);
}

struct PositionTrackingWriter<'a, W: fmt::Write> {
    inner: &'a mut W,
    position: SourcePosition,
}

impl<'a, W: fmt::Write> PositionTrackingWriter<'a, W> {
    fn new(inner: &'a mut W) -> Self {
        Self {
            inner,
            position: SourcePosition {
                byte_offset: 0,
                line_one_based: 1,
                column_one_based: 1,
            },
        }
    }
}

impl<W: fmt::Write> fmt::Write for PositionTrackingWriter<'_, W> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.inner.write_str(text)?;
        self.position.byte_offset += text.len();
        for byte in text.bytes() {
            if byte == b'\n' {
                self.position.line_one_based += 1;
                self.position.column_one_based = 1;
            } else {
                // Continuation bytes are of the character before them.
                self.position.column_one_based += usize::from(byte & 0xC0 != 0x80);
            }
        }
        Ok(())
    }
}

fn tracked_position<W: fmt::Write>(writer: &PositionTrackingWriter<'_, W>) -> SourcePosition {
    writer.position
}

struct VecClosureObserver<'a>(&'a mut Vec<ClosureSourceOccurrence>);

impl ClosureObserver for VecClosureObserver<'_> {
    fn closure_emitted(&mut self, occurrence: ClosureSourceOccurrence) {
        self.0.push(occurrence);
    }
}

pub fn format_with_source_map(
    main: &Block,
    indentation_mode: IndentationMode,
) -> Result<(String, Vec<ClosureSourceOccurrence>), fmt::Error> {
    let (source, closures, _) = format_with_emission_map(main, indentation_mode, false)?;
    Ok((source, closures))
}

pub fn format_with_emission_map(
    main: &Block,
    indentation_mode: IndentationMode,
    detailed: bool,
) -> Result<(String, Vec<ClosureSourceOccurrence>, crate::emission_map::EmissionMap), fmt::Error> {
    format_with_emission_map_options(main, indentation_mode, detailed, false)
}

pub fn format_with_emission_map_options(
    main: &Block,
    indentation_mode: IndentationMode,
    detailed: bool,
    compact_annotations: bool,
) -> Result<(String, Vec<ClosureSourceOccurrence>, crate::emission_map::EmissionMap), fmt::Error> {
    let mut output = String::new();
    let (occurrences, emission_map) = write_with_emission_map(
        main, &mut output, indentation_mode, detailed, compact_annotations,
    )?;
    Ok((output, occurrences, emission_map))
}

/// Emit directly into the caller's writer. A failed write invalidates
/// the entire span map as well as the partial source.
pub fn write_with_emission_map<W: fmt::Write>(
    main: &Block,
    output: &mut W,
    indentation_mode: IndentationMode,
    detailed: bool,
    compact_annotations: bool,
) -> Result<(Vec<ClosureSourceOccurrence>, crate::emission_map::EmissionMap), fmt::Error> {
    let mut tracked = PositionTrackingWriter::new(output);
    let mut occurrences = Vec::new();
    let mut emission_map = crate::emission_map::EmissionMap::default();
    {
        let mut observer = VecClosureObserver(&mut occurrences);
        let mut formatter = Formatter {
            indentation_level: 0,
            indentation_mode,
            output: &mut tracked,
            colon_method_calls: collect_colon_method_calls(main),
            position_query: Some(tracked_position::<W>),
            closure_observer: Some(&mut observer),
            emission_map: detailed.then_some(&mut emission_map),
            layout_budget: None,
            compact_annotations,
            inferred_calls: InferredCalls::count(main),
            next_line: None,
        };
        formatter.format_block_no_indent(main)?;
    }
    occurrences.sort_by_key(|occurrence| occurrence.span.start.byte_offset);
    emission_map.sort();
    Ok((occurrences, emission_map))
}

fn collect_colon_method_calls(block: &Block) -> ColonMethodCalls {
    // Only a method definition among this function's statements asks.
    if !block.any_statement(&mut |statement| matches!(statement, Statement::Assign(assign)
        if assign.right.iter().any(|value| matches!(value, RValue::Closure(_)))
            && assign.left.iter().any(|left| matches!(left, LValue::Index(_))))) {
        return ColonMethodCalls::default();
    }
    colon_method_calls(block)
}

fn colon_method_calls(block: &Block) -> ColonMethodCalls {
    let mut calls = MethodReceiverIndex::default();
    collect_colon_method_calls_in_block(block, &mut calls);
    ColonMethodCalls((!calls.is_empty()).then(|| Rc::new(calls)))
}

fn collect_colon_method_calls_in_block(block: &Block, calls: &mut MethodReceiverIndex) {
    for statement in block.iter() {
        collect_colon_method_calls_in_statement(statement, calls);
    }
}

fn collect_colon_method_calls_in_statement(
    statement: &Statement,
    calls: &mut MethodReceiverIndex,
) {
    if let Statement::MethodCall(method_call) = statement {
        collect_colon_method_call(method_call, calls);
    }
    statement.visit_rvalues(&mut |rvalue| {
        collect_colon_method_calls_in_rvalue(rvalue, calls);
        true
    });

    match statement {
        Statement::If(r#if) => {
            collect_colon_method_calls_in_block(&r#if.then_block.lock(), calls);
            collect_colon_method_calls_in_block(&r#if.else_block.lock(), calls);
        }
        Statement::While(r#while) => {
            collect_colon_method_calls_in_block(&r#while.block.lock(), calls)
        }
        Statement::Repeat(repeat) => {
            collect_colon_method_calls_in_block(&repeat.block.lock(), calls)
        }
        Statement::NumericFor(numeric_for) => {
            collect_colon_method_calls_in_block(&numeric_for.block.lock(), calls)
        }
        Statement::GenericFor(generic_for) => {
            collect_colon_method_calls_in_block(&generic_for.block.lock(), calls)
        }
        _ => {}
    }
}

fn collect_colon_method_calls_in_rvalue(rvalue: &RValue, calls: &mut MethodReceiverIndex) {
    match rvalue {
        RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
            collect_colon_method_call(method_call, calls);
        }
        RValue::Closure(_) => return,
        _ => {}
    }

    rvalue.visit_rvalues(&mut |child| {
        collect_colon_method_calls_in_rvalue(child, calls);
        true
    });
}

fn collect_colon_method_call(method_call: &MethodCall, calls: &mut MethodReceiverIndex) {
    if let Some(receiver) = ReceiverKey::new(&method_call.value) {
        calls.entry(method_call.method.clone()).or_default().insert(receiver);
    }
}

impl<'a, W: fmt::Write> Formatter<'a, W> {
    pub fn format(
        main: &Block,
        output: &'a mut W,
        indentation_mode: IndentationMode,
    ) -> fmt::Result {
        // Layout must see the same column with and without source-map output.
        let mut tracked = PositionTrackingWriter::new(output);
        let mut formatter = Formatter {
            indentation_level: 0,
            indentation_mode,
            output: &mut tracked,
            colon_method_calls: collect_colon_method_calls(main),
            position_query: Some(tracked_position::<W>),
            closure_observer: None,
            emission_map: None,
            layout_budget: None,
            compact_annotations: false,
            inferred_calls: InferredCalls::count(main),
            next_line: None,
        };
        formatter.format_block_no_indent(main)
    }

    fn indent(&mut self) -> fmt::Result {
        self.indentation_mode
            .display(&mut self.output, self.indentation_level)
    }

    // (function() end)()
    // (function() end)[1]
    fn should_wrap_left_rvalue(value: &RValue) -> bool {
        // A format call can be printed as a backtick literal, which is not a
        // prefix expression in Luau. Classify the emitted syntax, not just
        // the original Select::MethodCall node.
        if matches!(value, RValue::Select(Select::MethodCall(call))
            if call.method == "format" && matches!(call.value.as_ref(), RValue::Literal(Literal::String(_)))) {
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
        Self::should_wrap_left_rvalue(value)
            || match value {
                RValue::Index(index) => Self::prefix_starts_with_parenthesis(&index.left),
                RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                    call.group_callee || Self::prefix_starts_with_parenthesis(&call.value)
                }
                RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                    Self::prefix_starts_with_parenthesis(&method_call.value)
                }
                _ => false,
            }
    }

    fn statement_starts_with_parenthesis(statement: &Statement) -> bool {
        match statement {
            Statement::Call(call) => call.group_callee || Self::prefix_starts_with_parenthesis(&call.value),
            Statement::MethodCall(method_call) => Self::prefix_starts_with_parenthesis(&method_call.value),
            Statement::Assign(assign) if !assign.prefix => assign
                .left
                .first()
                .and_then(LValue::as_index)
                .is_some_and(|index| Self::prefix_starts_with_parenthesis(&index.left)),
            _ => false,
        }
    }

    fn format_block(&mut self, block: &Block) -> fmt::Result {
        self.indentation_level += 1;
        self.format_block_no_indent(block)?;
        self.indentation_level -= 1;
        Ok(())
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
            Statement::Assign(assign) => {
                assign.right.iter().any(|r| matches!(r, RValue::Closure(_)))
            }
            _ => false,
        }
    }

    // Separate large statements from their neighbours with a blank line, but
    // keep comments attached to the statement they document: a leading
    // comment takes the blank line that statement would get, and nothing
    // separates it from the statement.
    fn wants_blank_line(block: &Block, index: usize, start: &mut impl FnMut(usize) -> Option<u32>) -> bool {
        // A trailing comment sits on the line of the statement before it.
        let mut at = index - 1;
        while at > 0 && matches!(&block[at], Statement::Comment(comment) if comment.trailing) {
            at -= 1;
        }
        let prev = &block[at];
        if matches!(prev, Statement::Comment(_)) {
            return false;
        }
        let next = (index..block.len()).find(|&next| !matches!(&block[next], Statement::Comment(_)));
        next.is_some_and(|next| {
            // A bare declaration with no line of its own stands above what
            // the block goes on with.
            let bare = |at: usize| matches!(&block[at], Statement::Assign(assign)
                if Self::declares_nil(assign) && !assign.node_origin.1.known());
            if bare(next) && next + 1 < block.len() && !bare(next + 1)
                && let Some(blank) = crate::source_lines::blank_between(prev, start(next + 1), 1)
            {
                return blank;
            }
            crate::source_lines::blank_between(prev, start(next), 0)
                .unwrap_or_else(|| Self::is_block_statement(prev) || Self::is_block_statement(&block[next]))
        })
    }

    fn format_block_no_indent(&mut self, block: &Block) -> fmt::Result {
        let mut next_non_comment = 0;
        let mut skip_until = 0;
        // The line a statement starts on, asked for while it and the one
        // before print.
        let mut known = (usize::MAX, None);
        let mut start = |index: usize| {
            if known.0 != index { known = (index, crate::source_lines::first_line(&block[index])); }
            known.1
        };
        for (i, statement) in block.iter().enumerate() {
            if i < skip_until {
                continue;
            }
            // A trailing comment is appended to the PRECEDING statement's line
            // (` -- text`): no leading newline, no indentation. Guarded on `i != 0`
            // so a comment with nothing before it falls back to its own line. The
            // preceding statement already wrote its separating `;` (a line comment
            // is not a statement separator in Lua), so `f(); -- text` stays
            // correctly separated.
            if i != 0
                && let Statement::Comment(comment) = statement
                && comment.trailing
            {
                write!(self.output, " ")?;
                self.format_comment(comment)?;
                continue;
            }
            if i != 0 {
                writeln!(self.output)?;
                if Self::wants_blank_line(block, i, &mut start) {
                    writeln!(self.output)?;
                }
            }
            // `local f` then `f = function ... end` is what `local function f`
            // is defined as.
            let (end, group) = if let Some(def) = Self::local_function_definition(block, i) {
                (i + 1, Some(def))
            } else if let Some(shift) = local_shift(&block[i..]) {
                (i + shift.left.len() - 1, Some(shift))
            } else {
                (i, None)
            };
            // Separators and continuation checks belong to the last statement.
            let (i, statement) = (end, &block[end]);
            // A block statement's header line carries its comment instead.
            let outer = self.inferred_calls.enter(!Self::has_header_line(statement) && self.inferred_calls.holds(statement));
            let outer_next = self.next_line;
            self.next_line = (i + 1..block.len()).find(|&next| !matches!(&block[next], Statement::Comment(_)))
                // Several closing delimiters can share the first debug line.
                // Once its budget is exhausted, no layout hint remains.
                .map_or_else(|| outer_next.and_then(|line| line.checked_sub(1)), &mut start);
            if let Some(group) = group {
                self.format_statement(&group.into())?;
                skip_until = i + 1;
            } else {
                self.format_statement(statement)?;
            }
            self.next_line = outer_next;
            if statement.as_comment().is_some() {
                continue;
            }
            if next_non_comment <= i {
                next_non_comment = i + 1;
                while block.get(next_non_comment).is_some_and(|s| s.as_comment().is_some()) {
                    next_non_comment += 1;
                }
            }
            // Luau would read a next line starting with `(` as arguments to
            // a name, `)` or `]` this statement ends with. Any statement may
            // end in `;` (a block may not start with one).
            if block.get(next_non_comment).is_some_and(Self::statement_starts_with_parenthesis)
                && Self::statement_may_continue(statement)
            {
                write!(self.output, ";")?;
            }
            self.end_site(outer)?;
        }
        Ok(())
    }

    /// A statement whose own values print on a header line (`if ... then`,
    /// `while ... do`, `for ... do`) ahead of its block.
    fn has_header_line(statement: &Statement) -> bool {
        matches!(
            statement,
            Statement::If(_) | Statement::While(_) | Statement::NumericFor(_) | Statement::GenericFor(_)
        )
    }

    /// ` -- inferred equivalent call`, ending the current line.
    fn site_comment(&mut self) -> fmt::Result {
        write!(self.output, " ")?;
        self.format_comment(&crate::Comment::new(SITE_COMMENT.to_string()))
    }

    /// A block statement's header starts printing: its comment ends the
    /// header line, after `then`/`do` (see [`Self::end_site`]).
    fn begin_header_site<T>(&mut self, header: &T) -> Site {
        let holds = self.inferred_calls.header_holds(header);
        self.inferred_calls.enter(holds)
    }

    /// The statement or header printed: the comment its last line still
    /// needs, if any; then the enclosing statement's state is back.
    fn end_site(&mut self, outer: Site) -> fmt::Result {
        if self.inferred_calls.leave(outer) {
            self.site_comment()?;
        }
        Ok(())
    }

    /// A line break inside a statement (between table entries or arguments,
    /// around a function body, in a wrapped condition). The line it ends
    /// takes the site comment of an inferred call that started on it, so a
    /// call followed by a function or a hugged table keeps its comment on
    /// its own first line.
    fn line_break(&mut self) -> fmt::Result {
        if self.inferred_calls.line_ends() {
            self.site_comment()?;
        }
        writeln!(self.output)
    }

    /// Luau compiles `local x = nil` as `local x`, the usual spelling.
    fn declares_nil(assign: &Assign) -> bool {
        assign.prefix && assign.right.len() <= assign.left.len()
            && assign.right.iter().all(|value| matches!(value, RValue::Literal(Literal::Nil)))
    }

    /// A bare `local f` and right after it `f = function ... end`, as the one
    /// declaration `local function f` (whose body sees `f`).
    fn local_function_definition(block: &Block, index: usize) -> Option<Assign> {
        let Statement::Assign(declaration) = &block[index] else { return None };
        let [LValue::Local(local)] = declaration.left.as_slice() else { return None };
        let Some(Statement::Assign(definition)) = block.0.get(index + 1) else { return None };
        let ([LValue::Local(target)], [RValue::Closure(_)]) = (definition.left.as_slice(), definition.right.as_slice())
        else {
            return None;
        };
        if !Self::declares_nil(declaration) || definition.prefix || target != local || Self::is_callback_property(&definition.left[0]) {
            return None;
        }
        let mut definition = definition.clone();
        definition.prefix = true;
        Some(definition)
    }

    fn format_lvalue(&mut self, lvalue: &LValue) -> fmt::Result {
        match lvalue {
            LValue::Index(index) => self.format_index(index),
            LValue::Local(local) => self.format_local(local, "assignment_target"),
            _ => write!(self.output, "{}", lvalue),
        }
    }

    fn format_local(&mut self, local: &RcLocal, role: &'static str) -> fmt::Result {
        let start = self.current_position();
        let named = match &local.0.0.lock().0 {
            Some(name) => {
                self.output.write_str(name)?;
                true
            }
            None => false,
        };
        if !named {
            write!(self.output, "{local}")?;
        }
        if let (Some(start), Some(end), Some(map)) =
            (start, self.current_position(), self.emission_map.as_deref_mut())
        {
            map.binding(local.stable_id(), role, SourceSpan { start, end });
        }
        Ok(())
    }

    fn format_comment(&mut self, comment: &crate::Comment) -> fmt::Result {
        // A hot comment (`--!native`) restores a compiler directive the
        // prototype's flags prove; it is source, not an emitter annotation.
        if comment.hot {
            return write!(self.output, "{}", comment);
        }
        let start = self.current_position();
        // Only shorten text when the complete original can be retained. Opaque
        // subrenders and exhausted maps keep the full source diagnostic.
        let retainable = comment.text.len() <= crate::emission_map::ANNOTATION_BYTE_LIMIT
            && self.emission_map.as_ref().is_some_and(|map| map.can_record());
        let compact = (self.compact_annotations && retainable)
            .then(|| crate::annotations::compact_text(&comment.text)).flatten();
        if let Some(text) = compact {
            write!(self.output, "-- {}", text)?;
        } else {
            write!(self.output, "{}", comment)?;
        }
        if let (Some(start), Some(end), Some(map)) =
            (start, self.current_position(), self.emission_map.as_deref_mut())
        {
            let before = map.annotations.len();
            map.annotation(&comment.text, SourceSpan { start, end });
            if map.annotations.len() > before {
                map.annotations.last_mut().unwrap().displayed_text = compact.map(str::to_owned);
            }
        }
        Ok(())
    }

    fn record_opaque(&mut self, start: Option<SourcePosition>, reason: &'static str) {
        if let (Some(start), Some(end), Some(map)) =
            (start, self.current_position(), self.emission_map.as_deref_mut())
        {
            map.opaque(reason, SourceSpan { start, end });
        }
    }

    fn are_table_keys_sequential(table: &Table) -> bool {
        // A table can be rendered as a *pure positional array* `{v1, .., vn}`
        // (i.e. with every key stripped) only when that does not change which
        // index each value lands on. That holds in exactly two cases:
        //
        //   * every entry is positional (no explicit key), or
        //   * every entry has an explicit integer key and those keys are
        //     exactly 1, 2, .., n in order (`{[1]=a,[2]=b}` ≡ `{a,b}`).
        //
        // A *mix* of positional and keyed entries can NOT be stripped: in Luau
        // the positional entries get their own 1-based numbering that ignores
        // the explicit keys, so dropping the keys relocates values (C2 — e.g.
        // `{[1]=11,[2]=22,"a","b"}` must keep its keys, otherwise the positional
        // "a","b" stop overwriting slots 1,2).
        //
        // The key match uses an exact float compare, `*x == i+1`, NOT a cast
        // through `usize`: `f64 as usize` saturates negatives to 0 and truncates
        // fractions, which made `[0]`, `[-1]`, `[0.5]`, `[1.5]` look sequential
        // and silently dropped those keys (C2b).
        if table.0.is_empty() {
            return true;
        }
        let any_keyed = table.0.iter().any(|(k, _)| !k.is_none());
        if !any_keyed {
            return true; // all positional
        }
        if table.0.iter().any(|(k, _)| k.is_none()) {
            return false; // mixed positional + keyed — must render keys
        }
        // Explicit numeric stores into a hash part can visit 3 before 2;
        // positional syntax allocates an array and visits its indices in order.
        if matches!(table.2, crate::TableShape::NewTable { .. }) {
            return false;
        }
        // all entries keyed: require keys to be exactly 1..n, integral, in order
        table.0.iter().enumerate().all(|(i, (k, _))| {
            matches!(k, Some(RValue::Literal(Literal::Number(x)))
                    if *x == (i as f64) + 1.0)
        })
    }

    fn contains_table(table: &Table) -> bool {
        table.0.iter().any(|(_, v)| matches!(v, RValue::Table(_x)))
    }

    /// An expression that yields multiple values when in a tail/spreading
    /// position (a function/method call, `...`, or a `Select` over one that
    /// does not print as a backtick string). In a table that is NOT the open
    /// positional tail (i.e. a keyed entry) it must be parenthesized to
    /// truncate to a single value.
    fn is_multret_expression(value: &RValue) -> bool {
        matches!(value, RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_))
            || Self::needs_truncation_parens(value)
    }

    pub(crate) fn format_table(&mut self, table: &Table) -> fmt::Result {
        let sequential_keys = Self::are_table_keys_sequential(table);
        let entries = crate::source_lines::entries(table);
        let should_format = self.table_spans_lines(table, entries.as_ref(), sequential_keys);
        self.format_table_as(table, entries, sequential_keys, should_format)
    }

    /// The entry whose key prints bracketed (`["Parent"] = ...`) so that a
    /// table the bytecode built with NEWTABLE and stores compiles that way
    /// again. Printed with record fields only (at most 32), Luau compiles it
    /// as a DUPTABLE template, whose keys all exist before any store: a key
    /// stored `nil` can have its node reused during NEWTABLE stores, and `pairs`
    /// visits the other keys in another order (fr-t1110 F1: `Parent =
    /// visible and "p" or nil`). A bracketed key keeps the constructor a
    /// NEWTABLE of the same size, filled in the same order. Locals, calls and
    /// metamethod results can be nil too; only proven non-nil values may use
    /// a template's pre-existing nodes without changing collision placement.
    fn keeps_new_table_at(table: &Table) -> Option<usize> {
        if !matches!(table.2, crate::TableShape::NewTable { .. }) || table.0.is_empty() || table.0.len() > 32 {
            return None;
        }
        let records = table.0.iter().all(|(key, _)| {
            matches!(key, Some(RValue::Literal(Literal::String(field))) if Self::is_valid_name(field))
        });
        if !records {
            return None;
        }
        // DUPTABLE deduplicates record keys, which can shrink the hash part.
        if table.0.iter().enumerate().any(|(index, (key, _))| table.0[..index].iter().any(|(earlier, _)| earlier == key)) {
            return Some(0);
        }
        // With non-nil earlier values, the last key gets the template's layout.
        table.0[..table.0.len() - 1].iter().position(|(_, value)| !crate::return_types::is_proven_non_nil(value))
    }

    /// `should_format`: one entry per line.
    fn format_table_as(&mut self, table: &Table, entries: Option<crate::source_lines::Entries>, sequential_keys: bool, should_format: bool) -> fmt::Result {
        let (padding, padding_key) = table.hash_padding().map_err(|_| fmt::Error)?;
        let bracketed = if sequential_keys || padding > 0 { None } else { Self::keeps_new_table_at(table) };
        let should_space = !table.0.is_empty();
        let entries = entries.filter(|_| should_format).or_else(|| {
            if should_format && sequential_keys && padding == 0 { self.numeric_rows(table) } else { None }
        });
        let outer_next = self.next_line;
        write!(self.output, "{{")?;
        if should_format {
            self.line_break()?;
        } else if should_space {
            write!(self.output, " ")?;
        }
        self.indentation_level += 1;
        // Repeating the first hash key (or an allocated array slot) changes
        // capacity without introducing a different key into collision chains.
        for _ in 0..padding {
            if should_format { self.indent()?; }
            if let Some(key) = padding_key { self.format_bracketed_key(key)?; }
            else { write!(self.output, "[1]")?; }
            write!(self.output, " = nil,")?;
            if should_format { self.line_break()?; } else { write!(self.output, " ")?; }
        }
        for (index, (key, value)) in table.0.iter().enumerate() {
            let start = entries.as_ref().map_or(Start::Line, |entries| entries.starts[index]);
            if should_format && (index == 0 || start != Start::SameLine) {
                self.indent()?;
            }
            let is_last = index + 1 == table.0.len();
            self.next_line = if is_last { outer_next.and_then(|line| line.checked_sub(u32::from(should_format))) }
                else { entries.as_ref().and_then(|entries| entries.lines[index + 1]) };
            if is_last && key.is_none() {
                self.format_spread_tail(value)?;
                if should_format { write!(self.output, ",")?; }
            } else {
                if !sequential_keys {
                    if let Some(key) = key {
                        match key {
                            RValue::Literal(Literal::String(field))
                                if Self::is_valid_name(field) && bracketed != Some(index) =>
                            {
                                write!(self.output, "{} = ", std::str::from_utf8(field).unwrap())?;
                            }
                            _ => {
                                self.format_bracketed_key(key)?;
                                write!(self.output, " = ")?;
                            }
                        }
                    }
                }
                // A KEYED last entry (key.is_some(); the spreading multret tail has
                // key.is_none() and is handled above) truncates its value to one
                // element. Only when the key is DROPPED (sequential table) does the
                // entry render positionally and risk spreading, so wrap a multret
                // value in parens there to keep it truncated — `{[1] = f()}`
                // (=> 1 element) must NOT render as `{f()}` (=> all of f()'s
                // results). A rendered key (`field = f()` / `[k] = f()`, non-
                // sequential) already truncates, so no wrap is needed.
                let wrap = is_last && sequential_keys && Self::is_multret_expression(value);
                if wrap {
                    write!(self.output, "(")?;
                }
                self.format_rvalue(value)?;
                if wrap {
                    write!(self.output, ")")?;
                }
                if should_format || !is_last {
                    write!(self.output, ",")?;
                }
                if !is_last {
                    match entries.as_ref().map(|entries| entries.starts[index + 1]) {
                        Some(Start::SameLine) => write!(self.output, " ")?,
                        Some(Start::AfterBlank) => {
                            self.line_break()?;
                            self.line_break()?;
                        }
                        _ if should_format => self.line_break()?,
                        _ => write!(self.output, " ")?,
                    }
                }
            }
        }
        self.next_line = outer_next;
        self.indentation_level -= 1;
        if should_format {
            self.line_break()?;
            self.indent()?;
        } else if should_space {
            write!(self.output, " ")?;
        }
        write!(self.output, "}}")
    }

    pub(crate) fn format_unary(&mut self, unary: &Unary) -> fmt::Result {
        write!(self.output, "{}", unary.operation)?;
        let wrap = unary.group();
        if wrap {
            write!(self.output, "(")?;
        }
        self.format_rvalue(&unary.value)?;
        if wrap {
            write!(self.output, ")")?;
        }
        Ok(())
    }

    pub(crate) fn format_binary(&mut self, binary: &Binary) -> fmt::Result {
        let parentheses = |f: &mut Self, wrap: bool, rvalue: &RValue| -> fmt::Result {
            if wrap {
                write!(f.output, "(")?;
            }
            f.format_rvalue(rvalue)?;
            if wrap {
                write!(f.output, ")")?;
            }
            Ok(())
        };

        parentheses(self, binary.left_group(), &binary.left)?;
        write!(self.output, " {} ", binary.operation)?;
        parentheses(self, binary.right_group(), &binary.right)
    }

    pub(crate) fn format_if_expression(&mut self, if_expression: &IfExpression) -> fmt::Result {
        self.format_if_expression_parts(if_expression, false)
    }

    /// `hanging`: each `then`, `elseif` and `else` on a line of its own, but
    /// the `then` of an `elseif` unless the source has it so.
    fn format_if_expression_parts(&mut self, if_expression: &IfExpression, hanging: bool) -> fmt::Result {
        fn format_part<W: fmt::Write>(
            formatter: &mut Formatter<'_, W>,
            value: &RValue,
        ) -> fmt::Result {
            // Every part is one value already, so a call needs no truncating
            // parentheses; a nested if-expression keeps them for legibility.
            let wrap = matches!(value, RValue::IfExpression(_));
            if wrap {
                write!(formatter.output, "(")?;
            }
            formatter.format_rvalue(value)?;
            if wrap {
                write!(formatter.output, ")")?;
            }
            Ok(())
        }

        let below = |arm: &IfExpression| {
            let (condition, value) = (crate::source_lines::value(&arm.condition), crate::source_lines::value(&arm.then_value));
            condition.last().zip(value.first()).is_some_and(|(condition, value)| condition < value)
        };
        let keyword = |formatter: &mut Self, keyword: &str, hanging: bool| {
            if !hanging {
                return write!(formatter.output, " {keyword} ");
            }
            formatter.line_break()?;
            formatter.indent()?;
            write!(formatter.output, "{keyword} ")
        };
        write!(self.output, "if ")?;
        let mut arm = if_expression;
        loop {
            format_part(self, &arm.condition)?;
            keyword(self, "then", hanging && (std::ptr::eq(arm, if_expression) || below(arm)))?;
            format_part(self, &arm.then_value)?;
            // A nested else arm is the `elseif` chain it parses back to.
            let RValue::IfExpression(next) = arm.else_value.as_ref() else { break };
            keyword(self, "elseif", hanging)?;
            arm = next;
        }
        keyword(self, "else", hanging)?;
        format_part(self, &arm.else_value)
    }

    fn format_closure_parameters_from(&mut self, closure: &Closure, skip: usize) -> fmt::Result {
        let function = closure.function.lock();
        for (index, parameter) in function.parameters.iter().enumerate().skip(skip) {
            if index != skip { write!(self.output, ", ")?; }
            self.format_local(parameter, "parameter")?;
            if let Some(annotation) = function.parameter_annotations.get(index).and_then(|a| a.as_deref()) {
                write!(self.output, ": {annotation}")?;
            }
        }
        if function.is_variadic {
            if function.parameters.len() > skip { write!(self.output, ", ")?; }
            write!(self.output, "...")?;
        }
        Ok(())
    }

    fn format_closure_parameters(&mut self, closure: &Closure) -> fmt::Result {
        self.format_closure_parameters_from(closure, 0)
    }

    fn format_closure_parameter_end(&mut self, closure: &Closure) -> fmt::Result {
        write!(self.output, ")")?;
        if let Some(annotation) = &closure.function.lock().return_annotation {
            write!(self.output, ": {annotation}")?;
        }
        Ok(())
    }

    fn format_closure_body(&mut self, closure: &Closure) -> fmt::Result {
        let function = closure.function.lock();
        if !function.body.is_empty() {
            self.line_break()?;
            self.format_closure_block(&function.body)?;
            self.line_break()?;
            self.indent()
        } else {
            write!(self.output, " ")
        }
    }

    fn format_closure_block(&mut self, block: &Block) -> fmt::Result {
        let outer_next = self.next_line.take();
        self.indentation_level += 1;
        let previous_calls = std::mem::replace(
            &mut self.colon_method_calls,
            collect_colon_method_calls(block),
        );
        let result = self.format_block_no_indent(block);
        self.colon_method_calls = previous_calls;
        self.indentation_level -= 1;
        self.next_line = outer_next;
        result
    }

    pub(crate) fn format_closure(&mut self, closure: &Closure) -> fmt::Result {
        self.format_closure_with_identity(closure, ClosureSyntaxKind::Anonymous, None)
    }

    fn format_assigned_closure(&mut self, closure: &Closure, target: &LValue) -> fmt::Result {
        let display_name = self.closure_observer.is_some().then(|| target.to_string());
        self.format_closure_with_identity(closure, ClosureSyntaxKind::AssignedClosure, display_name)
    }

    fn format_closure_with_identity(
        &mut self,
        closure: &Closure,
        syntax_kind: ClosureSyntaxKind,
        display_name: Option<String>,
    ) -> fmt::Result {
        let start = self.current_position();
        if closure.function.lock().native {
            write!(self.output, "@native ")?;
        }
        write!(self.output, "function(")?;
        self.format_closure_parameters(closure)?;
        self.format_closure_parameter_end(closure)?;
        if self.closure_on_line(closure) { self.format_closure_line(closure)?; } else { self.format_closure_body(closure)?; }
        write!(self.output, "end")?;
        self.record_closure(closure, start, syntax_kind, display_name);
        Ok(())
    }

    /// The source has the function on one line, which fits.
    fn closure_on_line(&self, closure: &Closure) -> bool {
        crate::source_lines::function_on_line(closure)
            && !self.inferred_calls.holds(&closure.function.lock().body[0])
            && self.fits_line(|preview| preview.format_closure_line(closure))
    }

    /// ` statement `, a function's body on its header's line.
    fn format_closure_line(&mut self, closure: &Closure) -> fmt::Result {
        let function = closure.function.lock();
        let previous_calls = std::mem::replace(
            &mut self.colon_method_calls,
            collect_colon_method_calls(&function.body),
        );
        write!(self.output, " ")?;
        let result = self.format_statement_on_line(&function.body[0]);
        self.colon_method_calls = previous_calls;
        result?;
        write!(self.output, " ")
    }

    fn format_named_function(
        &mut self,
        name: &LValue,
        closure: &Closure,
        local_declaration: bool,
    ) -> fmt::Result {
        let start = self.current_position();
        let (syntax_kind, display_name) =
            self.format_named_function_inner(name, closure, local_declaration)?;
        self.record_closure(closure, start, syntax_kind, display_name);
        Ok(())
    }

    fn format_named_function_inner(
        &mut self,
        name: &LValue,
        closure: &Closure,
        local_declaration: bool,
    ) -> Result<(ClosureSyntaxKind, Option<String>), fmt::Error> {
        if let Some((receiver, method)) = Self::colon_method_target(name) {
            if self.can_format_colon_method(receiver, method, closure) {
                let display_name = self
                    .closure_observer
                    .is_some()
                    .then(|| format!("{receiver}:{method}"));
                write!(self.output, "function ")?;
                self.format_rvalue(receiver)?;
                write!(self.output, ":{}(", method)?;
                self.format_closure_parameters_from(closure, 1)?;
                self.format_closure_parameter_end(closure)?;
                self.format_closure_body(closure)?;
                write!(self.output, "end")?;
                return Ok((ClosureSyntaxKind::MethodFunction, display_name));
            }
        }

        let display_name = self.closure_observer.is_some().then(|| name.to_string());
        write!(self.output, "function ")?;
        let mut definition_comment = None;
        if local_declaration && let LValue::Local(local) = name {
            self.format_local(local, "function_declaration")?;
            definition_comment = self.inferred_calls.definition_comment(local.stable_id());
        } else {
            self.format_lvalue(name)?;
        }
        write!(self.output, "(")?;
        self.format_closure_parameters(closure)?;
        self.format_closure_parameter_end(closure)?;
        // The count ends the header line, or the line of an empty body's `end`.
        let empty = closure.function.lock().body.is_empty();
        if let Some(text) = definition_comment.as_ref().filter(|_| !empty) {
            write!(self.output, " ")?;
            self.format_comment(&crate::Comment::new(text.clone()))?;
        }
        self.format_closure_body(closure)?;
        write!(self.output, "end")?;
        if let Some(text) = definition_comment.filter(|_| empty) {
            write!(self.output, " ")?;
            self.format_comment(&crate::Comment::new(text))?;
        }
        Ok((
            if local_declaration {
                ClosureSyntaxKind::LocalFunction
            } else {
                ClosureSyntaxKind::NamedFunction
            },
            display_name,
        ))
    }

    fn current_position(&self) -> Option<SourcePosition> {
        self.position_query.map(|query| query(self.output))
    }

    fn record_closure(
        &mut self,
        closure: &Closure,
        start: Option<SourcePosition>,
        syntax_kind: ClosureSyntaxKind,
        display_name: Option<String>,
    ) {
        if let (Some(start), Some(end)) = (start, self.current_position()) {
            if let Some(map) = self.emission_map.as_mut() {
                map.region("closure", || {
                    closure.values_read().into_iter().map(RcLocal::stable_id)
                        .collect::<std::collections::BTreeSet<_>>().into_iter().collect()
                }, SourceSpan { start, end }, Some(&closure.node_origin));
            }
        }
        let (Some(start), Some(end), Some(observer)) = (
            start,
            self.current_position(),
            self.closure_observer.as_deref_mut(),
        ) else {
            return;
        };
        let Some(function_id) = closure.function.lock().bytecode_function_id.clone() else {
            return;
        };
        observer.closure_emitted(ClosureSourceOccurrence {
            function_id,
            syntax_kind,
            display_name,
            upvalue_bindings: closure
                .upvalues
                .iter()
                .map(|upvalue| match upvalue {
                    crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local) => local.clone(),
                })
                .collect(),
            span: SourceSpan { start, end },
        });
    }

    fn colon_method_target(name: &LValue) -> Option<(&RValue, &str)> {
        let LValue::Index(index) = name else {
            return None;
        };
        let RValue::Literal(Literal::String(method)) = index.right.as_ref() else {
            return None;
        };
        if !Self::is_valid_name(method) || !Self::is_valid_named_function_prefix(&index.left) {
            return None;
        }
        Some((&index.left, std::str::from_utf8(method).unwrap()))
    }

    fn is_valid_named_function_prefix(value: &RValue) -> bool {
        match value {
            RValue::Global(global) => Self::is_valid_name(&global.0),
            RValue::Local(_) => true,
            RValue::Index(index) => {
                matches!(
                    index.right.as_ref(),
                    RValue::Literal(Literal::String(key)) if Self::is_valid_name(key)
                ) && Self::is_valid_named_function_prefix(&index.left)
            }
            _ => false,
        }
    }

    fn can_format_colon_method(&self, receiver: &RValue, method: &str, closure: &Closure) -> bool {
        let function = closure.function.lock();
        let Some(first_parameter) = function.parameters.first() else {
            return false;
        };
        if function
            .parameters
            .iter()
            .skip(1)
            .any(|param| param.0.0.lock().0.as_deref() == Some("self"))
        {
            return false;
        }

        let first_parameter_name = first_parameter.0.0.lock().0.clone();
        if first_parameter_name.as_deref() == Some("self") {
            return true;
        }

        !Self::block_uses_local(&function.body, first_parameter)
            && !Self::block_mentions_self_name(&function.body)
            && self.has_colon_call(receiver, method)
    }

    fn has_colon_call(&self, receiver: &RValue, method: &str) -> bool {
        self.colon_method_calls.0.as_ref()
            .and_then(|calls| calls.get(method))
            .is_some_and(|receivers| ReceiverKey::new(receiver).is_some_and(|key| receivers.contains(&key)))
    }

    fn block_uses_local(block: &Block, local: &RcLocal) -> bool {
        block
            .iter()
            .any(|statement| Self::statement_uses_local(statement, local))
    }

    fn statement_uses_local(statement: &Statement, local: &RcLocal) -> bool {
        if statement
            .values_read()
            .into_iter()
            .any(|read| read == local)
        {
            return true;
        }
        if statement
            .values_written()
            .into_iter()
            .any(|written| written == local)
        {
            return true;
        }
        if statement
            .rvalues()
            .into_iter()
            .any(|rvalue| Self::closure_body_uses_local(rvalue, local))
        {
            return true;
        }

        match statement {
            Statement::If(r#if) => {
                Self::block_uses_local(&r#if.then_block.lock(), local)
                    || Self::block_uses_local(&r#if.else_block.lock(), local)
            }
            Statement::While(r#while) => Self::block_uses_local(&r#while.block.lock(), local),
            Statement::Repeat(repeat) => Self::block_uses_local(&repeat.block.lock(), local),
            Statement::NumericFor(numeric_for) => {
                Self::block_uses_local(&numeric_for.block.lock(), local)
            }
            Statement::GenericFor(generic_for) => {
                Self::block_uses_local(&generic_for.block.lock(), local)
            }
            _ => false,
        }
    }

    fn closure_body_uses_local(rvalue: &RValue, local: &RcLocal) -> bool {
        match rvalue {
            RValue::Closure(closure) => {
                Self::block_uses_local(&closure.function.lock().body, local)
            }
            _ => rvalue
                .rvalues()
                .into_iter()
                .any(|child| Self::closure_body_uses_local(child, local)),
        }
    }

    fn block_mentions_self_name(block: &Block) -> bool {
        block
            .iter()
            .any(|statement| Self::statement_mentions_self_name(statement))
    }

    fn statement_mentions_self_name(statement: &Statement) -> bool {
        if statement
            .values_read()
            .into_iter()
            .chain(statement.values_written())
            .any(Self::local_is_named_self)
        {
            return true;
        }

        if statement
            .rvalues()
            .into_iter()
            .any(Self::rvalue_mentions_self_name)
        {
            return true;
        }

        if let Statement::Assign(assign) = statement {
            if assign.left.iter().any(Self::lvalue_mentions_self_name) {
                return true;
            }
        }

        match statement {
            Statement::If(r#if) => {
                Self::block_mentions_self_name(&r#if.then_block.lock())
                    || Self::block_mentions_self_name(&r#if.else_block.lock())
            }
            Statement::While(r#while) => Self::block_mentions_self_name(&r#while.block.lock()),
            Statement::Repeat(repeat) => Self::block_mentions_self_name(&repeat.block.lock()),
            Statement::NumericFor(numeric_for) => {
                Self::block_mentions_self_name(&numeric_for.block.lock())
            }
            Statement::GenericFor(generic_for) => {
                Self::block_mentions_self_name(&generic_for.block.lock())
            }
            _ => false,
        }
    }

    fn lvalue_mentions_self_name(lvalue: &LValue) -> bool {
        match lvalue {
            LValue::Local(local) => Self::local_is_named_self(local),
            LValue::Global(global) => global.0.as_slice() == b"self",
            LValue::Index(index) => {
                Self::rvalue_mentions_self_name(&index.left)
                    || Self::rvalue_mentions_self_name(&index.right)
            }
        }
    }

    fn rvalue_mentions_self_name(rvalue: &RValue) -> bool {
        match rvalue {
            RValue::Local(local) => Self::local_is_named_self(local),
            RValue::Global(global) => global.0.as_slice() == b"self",
            RValue::Closure(closure) => {
                let function = closure.function.lock();
                !function.parameters.iter().any(Self::local_is_named_self)
                    && Self::block_mentions_self_name(&function.body)
            }
            _ => rvalue
                .rvalues()
                .into_iter()
                .any(Self::rvalue_mentions_self_name),
        }
    }

    fn local_is_named_self(local: &RcLocal) -> bool {
        local.0.0.lock().0.as_deref() == Some("self")
    }

    fn format_rvalue(&mut self, rvalue: &RValue) -> fmt::Result {
        self.format_rvalue_with(rvalue, |formatter| formatter.format_rvalue_inner(rvalue))
    }

    /// Prints `rvalue` with `render`, recording its region like any value.
    fn format_rvalue_with(&mut self, rvalue: &RValue, render: impl FnOnce(&mut Self) -> fmt::Result) -> fmt::Result {
        let start = self.emission_map.as_ref().and_then(|_| self.current_position());
        let result = render(self);
        if result.is_ok() && !matches!(rvalue, RValue::Closure(_)) {
            if let (Some(start), Some(end)) = (start, self.current_position()) {
                if let Some(map) = self.emission_map.as_mut() {
                    map.region(crate::emission_map::value_kind(rvalue), || {
                        rvalue.values_read().into_iter().map(RcLocal::stable_id)
                            .collect::<std::collections::BTreeSet<_>>().into_iter().collect()
                    }, SourceSpan { start, end }, crate::node_origins::value(rvalue));
                }
            }
        }
        result
    }

    fn format_rvalue_inner(&mut self, rvalue: &RValue) -> fmt::Result {
        #[cfg(test)]
        FORMAT_WORK.with(|work| {
            let mut count = work.get();
            count.rvalues += 1;
            work.set(count);
        });
        if let Some(budget) = self.layout_budget.as_mut() {
            if *budget == 0 { return Err(fmt::Error); }
            *budget -= 1;
        }
        match rvalue {
            RValue::Local(local) => self.format_local(local, "read"),
            RValue::Select(Select::Call(call)) | RValue::Call(call) => self.format_call(call),
            RValue::Select(Select::MethodCall(method_call)) | RValue::MethodCall(method_call) => {
                self.format_method_call(method_call)
            }
            RValue::Table(table) => self.format_table(table),
            RValue::Index(index) => self.format_index(index),
            RValue::Unary(unary) => self.format_unary(unary),
            RValue::Binary(binary) => self.format_binary(binary),
            RValue::Closure(closure) => self.format_closure(closure),
            RValue::IfExpression(if_expression) => self.format_if_expression(if_expression),
            RValue::Literal(literal) => self.format_literal(literal),
            RValue::Global(global) => write!(self.output, "{global}"),
            _ => write!(self.output, "{}", rvalue),
        }
    }

    fn format_arg_list(&mut self, list: &[RValue], origin: &crate::node_origins::Origin, layout: Arguments) -> fmt::Result {
        let multiline = layout == Arguments::Lines;
        let outer_next = self.next_line;
        if multiline {
            self.line_break()?;
            self.indentation_level += 1;
        }
        for (index, rvalue) in list.iter().enumerate() {
            if multiline { self.indent()?; }
            self.next_line = match origin.parts().iter().find(|(part, _)| *part as usize == index + 1) {
                // It may follow on the line this one ends on.
                Some((_, line)) => line.checked_add(u32::from(!multiline)),
                None if index + 1 == list.len() => outer_next.and_then(|line| line.checked_sub(u32::from(multiline))),
                None => None,
            };
            if index + 1 == list.len() && layout == Arguments::Hug && let RValue::Table(table) = rvalue {
                // The constructor breaks after its `{`; the call around it does not.
                let sequential_keys = Self::are_table_keys_sequential(table);
                self.format_rvalue_with(rvalue, |formatter| formatter.format_table_as(table, crate::source_lines::entries(table), sequential_keys, true))?;
            } else if index + 1 == list.len() {
                self.format_spread_tail(rvalue)?;
            } else {
                self.format_rvalue(rvalue)?;
                write!(self.output, ",")?;
                if multiline { self.line_break()?; } else { write!(self.output, " ")?; }
            }
        }
        self.next_line = outer_next;
        if multiline {
            self.indentation_level -= 1;
            self.line_break()?;
            self.indent()?;
        }
        Ok(())
    }
    pub(crate) fn is_valid_name(name: &[u8]) -> bool {
        if name.is_empty() {
            return false;
        }
        if !(name
            .iter()
            .enumerate()
            .all(|(i, &c)| (i != 0 && c.is_ascii_digit()) || c.is_ascii_alphabetic() || c == b'_'))
        {
            return false;
        }
        // TODO: Consider adding "goto" to reserved keywords
        name.len() > 8 || !matches!(name, b"and" | b"break" | b"do" | b"else" | b"elseif" | b"end" | b"false" | b"for"
            | b"function" | b"if" | b"in" | b"local" | b"nil" | b"not" | b"or" | b"repeat" | b"return" | b"then"
            | b"true" | b"until" | b"while")
    }

    fn is_printable_string_char(c: char) -> bool {
        // A bare `'` is left unescaped: the string delimiter is always `"`, so an
        // apostrophe is the same byte whether written `'` or `\'` and re-lexes to
        // the same constant. Source never escapes it inside `"..."`.
        !c.is_control() && c != '\\' && c != '"'
    }

    fn write_escaped_byte<Output: fmt::Write>(output: &mut Output, byte: u8, next: Option<u8>) -> fmt::Result {
        match byte {
            b'\n' => output.write_str(r"\n"),
            b'\r' => output.write_str(r"\r"),
            b'\t' => output.write_str(r"\t"),
            b'"' => output.write_str(r#"\""#),
            b'\\' => output.write_str(r"\\"),
            12 => output.write_str(r"\f"),
            _ => {
                let mut buffer = itoa::Buffer::new();
                let printed = buffer.format(byte);
                output.write_str("\\")?;
                if printed.len() != 3 && next.is_some_and(|next| next.is_ascii_digit()) {
                    output.write_str(&"00"[..3 - printed.len()])?;
                }
                output.write_str(printed)
            }
        }
    }

    fn push_escaped_byte(output: &mut String, byte: u8, next: Option<u8>) {
        Self::write_escaped_byte(output, byte, next).expect("String writes cannot fail");
    }

    fn escape_utf8_string<'s>(string: &'s [u8], text: &'s str) -> Cow<'s, str> {
        let mut owned: Option<String> = None;
        let mut iter = text.char_indices().peekable();
        while let Some((i, c)) = iter.next() {
            if Self::is_printable_string_char(c) {
                if let Some(owned) = &mut owned {
                    owned.push(c);
                }
            } else {
                if owned.is_none() {
                    let mut output = text[..i].to_string();
                    output.reserve((string.len() - i) * 2);
                    owned = Some(output);
                }

                let owned = owned.as_mut().unwrap();
                match c {
                    '\n' => owned.push_str(r"\n"),
                    '\r' => owned.push_str(r"\r"),
                    '\t' => owned.push_str(r"\t"),
                    '"' => owned.push_str(r#"\""#),
                    '\\' => owned.push_str(r"\\"),
                    '\u{000C}' => owned.push_str(r"\f"),
                    _ => {
                        let end = iter
                            .peek()
                            .map(|(next_i, _)| *next_i)
                            .unwrap_or(string.len());
                        for byte_i in i..end {
                            Self::push_escaped_byte(
                                owned,
                                string[byte_i],
                                string.get(byte_i + 1).copied(),
                            );
                        }
                    }
                };
            }
        }

        if let Some(owned) = owned {
            owned.into()
        } else {
            text.into()
        }
    }

    fn escape_bytes<'s>(string: &'s [u8]) -> Cow<'s, str> {
        let mut owned: Option<String> = None;
        for (i, &byte) in string.iter().enumerate() {
            if byte == b' ' || (byte.is_ascii_graphic() && byte != b'\\' && byte != b'\"') {
                if let Some(owned) = &mut owned {
                    owned.push(byte as char);
                }
            } else {
                if owned.is_none() {
                    let mut output = std::str::from_utf8(&string[..i]).unwrap().to_string();
                    output.reserve((string.len() - i) * 2);
                    owned = Some(output);
                }

                Self::push_escaped_byte(owned.as_mut().unwrap(), byte, string.get(i + 1).copied());
            }
        }

        owned
            .map(Cow::Owned)
            .unwrap_or_else(|| std::str::from_utf8(string).unwrap().into())
    }

    /// Emit escaped runs directly, so bounded layout writers can refuse before
    /// an escaped copy of the whole literal is allocated. The Cow-producing API
    /// below remains available for callers that need a retained string.
    pub(crate) fn write_escaped_string<Output: fmt::Write>(string: &[u8], output: &mut Output) -> fmt::Result {
        let mut start = 0;
        if let Ok(text) = std::str::from_utf8(string) {
            for (index, character) in text.char_indices() {
                if Self::is_printable_string_char(character) { continue; }
                output.write_str(&text[start..index])?;
                let end = index + character.len_utf8();
                for byte_index in index..end {
                    Self::write_escaped_byte(output, string[byte_index], string.get(byte_index + 1).copied())?;
                }
                start = end;
            }
            output.write_str(&text[start..])
        } else {
            for (index, &byte) in string.iter().enumerate() {
                if byte == b' ' || (byte.is_ascii_graphic() && byte != b'\\' && byte != b'"') { continue; }
                // Every byte in this unescaped run is printable ASCII.
                output.write_str(std::str::from_utf8(&string[start..index]).unwrap())?;
                Self::write_escaped_byte(output, byte, string.get(index + 1).copied())?;
                start = index + 1;
            }
            output.write_str(std::str::from_utf8(&string[start..]).unwrap())
        }
    }

    pub(crate) fn escape_string<'s>(string: &'s [u8]) -> Cow<'s, str> {
        if let Ok(text) = std::str::from_utf8(string) {
            Self::escape_utf8_string(string, text)
        } else {
            Self::escape_bytes(string)
        }
    }

    pub(crate) fn format_index(&mut self, index: &Index) -> fmt::Result {
        let wrap = Self::should_wrap_left_rvalue(&index.left);
        if wrap {
            write!(self.output, "(")?;
        }
        self.format_rvalue(&index.left)?;
        if wrap {
            write!(self.output, ")")?;
        }

        match index.right.as_ref() {
            RValue::Literal(super::Literal::String(field)) if Self::is_valid_name(field) => {
                write!(self.output, ".{}", std::str::from_utf8(field).unwrap())
            }
            _ => self.format_bracketed_key(&index.right),
        }
    }

    /// `[key]`, for an index or a constructor field. A key that starts with
    /// a long string is spaced off the bracket: `t[[[...]]]` would lex as a
    /// long string from the first `[[`.
    fn format_bracketed_key(&mut self, key: &RValue) -> fmt::Result {
        let spaced = Self::starts_with_long_string(key);
        write!(self.output, "{}", if spaced { "[ " } else { "[" })?;
        self.format_rvalue(key)?;
        write!(self.output, "{}", if spaced { " ]" } else { "]" })
    }

    /// Whether `value` prints starting with a long string: one itself, or
    /// the left operand of a binary operation (when that operand is wrapped
    /// it starts with `(` instead, and the spacing is merely redundant).
    fn starts_with_long_string(value: &RValue) -> bool {
        match value {
            RValue::Literal(literal) => literal.prints_as_long_string(),
            RValue::Binary(binary) => Self::starts_with_long_string(&binary.left),
            _ => false,
        }
    }

    pub(crate) fn format_call(&mut self, call: &Call) -> fmt::Result {
        let layout = self.argument_layout(&call.arguments, &call.node_origin, |preview, layout| preview.format_call_as(call, layout));
        self.format_call_as(call, layout)
    }

    fn format_call_as(&mut self, call: &Call, layout: Arguments) -> fmt::Result {
        if call.is_inferred() {
            self.inferred_calls.call_printed();
        }
        let start = self.current_position();
        let wrap = call.group_callee || Self::should_wrap_left_rvalue(&call.value);
        if wrap {
            write!(self.output, "(")?;
        }
        self.format_rvalue(&call.value)?;
        if wrap {
            write!(self.output, ")")?;
        }

        write!(self.output, "(")?;
        self.format_arg_list(&call.arguments, &call.node_origin, layout)?;
        write!(self.output, ")")?;
        if call.reconstruction_event != 0 {
            if let (Some(start), Some(end), Some(map)) =
                (start, self.current_position(), self.emission_map.as_deref_mut())
            {
                map.reconstructed_call(call.reconstruction_event, call.value.as_local().map(RcLocal::stable_id), SourceSpan { start, end });
            }
        }
        Ok(())
    }

    pub(crate) fn format_method_call(&mut self, method_call: &MethodCall) -> fmt::Result {
        self.format_method_call_as(method_call, true)
    }

    /// `interpolate`: the call is an expression adjusted to one value, which
    /// an interpolated string can stand for. A statement keeps `:format`: a
    /// string is no statement, and the call still runs each argument's
    /// `__tostring`; so does a spreading last position
    /// ([`Self::format_spread_tail`]).
    fn format_method_call_as(&mut self, method_call: &MethodCall, interpolate: bool) -> fmt::Result {
        // `("...%*..."):format(args)` -> Luau interpolated string `` `...{args}...` ``.
        // `%*` is exactly the tostring-coercion that `{expr}` performs and evaluation
        // order is preserved, so the result re-lexes to the same string with the same
        // runtime behavior. Refuse-by-default: any other specifier or an unsafe static
        // byte aborts to the normal `:format` path below.
        if interpolate
            && method_call.method == "format"
            && let RValue::Literal(Literal::String(bytes)) = method_call.value.as_ref()
            && let Some(interpolated) = self.try_format_interpolation(bytes, &method_call.arguments)
        {
            let start = self.current_position();
            write!(self.output, "{}", interpolated)?;
            // Arguments are rendered into an intermediate string, so recording
            // their temporary offsets as final identifier spans would be wrong.
            self.record_opaque(start, "interpolated_string_argument_rendering");
            return Ok(());
        }

        let layout = self.argument_layout(&method_call.arguments, &method_call.node_origin, |preview, layout| {
            preview.format_method_call_arguments(method_call, layout)
        });
        self.format_method_call_arguments(method_call, layout)
    }

    /// `receiver:method(arguments)`, the arguments laid out as given.
    fn format_method_call_arguments(&mut self, method_call: &MethodCall, layout: Arguments) -> fmt::Result {
        let wrap = Self::should_wrap_left_rvalue(&method_call.value);
        if wrap {
            write!(self.output, "(")?;
        }
        self.format_rvalue(&method_call.value)?;
        if wrap {
            write!(self.output, ")")?;
        }

        let next_line = crate::source_lines::method_on_next_line(method_call);
        if next_line {
            self.line_break()?;
            self.indentation_level += 1;
            self.indent()?;
        }
        write!(self.output, ":{}", method_call.method)?;

        write!(self.output, "(")?;
        self.format_arg_list(&method_call.arguments, &method_call.node_origin, layout)?;
        write!(self.output, ")")?;
        if next_line { self.indentation_level -= 1; }
        Ok(())
    }

    /// Render an rvalue using the normal formatter path into a fresh `String`,
    /// sharing the current indentation level and colon-method context.
    fn render_rvalue_to_string(&self, rvalue: &RValue) -> Option<String> {
        let mut buffer = String::new();
        let mut sub = Formatter {
            indentation_level: self.indentation_level,
            indentation_mode: match &self.indentation_mode {
                IndentationMode::Spaces(n) => IndentationMode::Spaces(*n),
                IndentationMode::Tab => IndentationMode::Tab,
            },
            output: &mut buffer,
            colon_method_calls: self.colon_method_calls.clone(),
            position_query: None,
            closure_observer: None,
            emission_map: None,
            layout_budget: self.layout_budget,
            compact_annotations: self.compact_annotations,
            inferred_calls: self.inferred_calls.detached(),
            next_line: None,
        };
        sub.format_rvalue(rvalue).ok()?;
        Some(buffer)
    }

    /// Whether `statement`, as printed, ends in a token a following `(`
    /// would continue as a call: a name (`continue` too, which Luau may read
    /// as one), `)` or `]`; not a keyword, a number, a string, `}`. Read off
    /// the tree, never by printing it: a block ends in `end` however deep.
    fn statement_may_continue(statement: &Statement) -> bool {
        match statement {
            Statement::If(_) | Statement::While(_) | Statement::NumericFor(_) | Statement::GenericFor(_) => false,
            Statement::Repeat(repeat) => Self::rvalue_may_continue(&repeat.condition),
            // `local a, b` ends a name list, which no call continues.
            Statement::Assign(assign) => assign.right.last().is_some_and(Self::rvalue_may_continue),
            Statement::Return(r#return) => r#return.values.last().is_some_and(Self::rvalue_may_continue),
            Statement::Break(_) | Statement::Label(_) | Statement::Comment(_) | Statement::Empty(_) => false,
            _ => true,
        }
    }

    /// [`Self::statement_may_continue`] for the expression a statement ends
    /// with; an operand the formatter parenthesizes ends in `)`.
    fn rvalue_may_continue(value: &RValue) -> bool {
        match value {
            // `(0 / 0)`, `-(0 / 0)`; other numbers end in a digit.
            RValue::Literal(Literal::Number(number)) => number.is_nan(),
            RValue::Literal(Literal::Vector(..) | Literal::VectorD(..)) => true,
            RValue::Literal(_) | RValue::Table(_) | RValue::Closure(_) | RValue::VarArg(_) => false,
            RValue::Unary(unary) => unary.group() || Self::rvalue_may_continue(&unary.value),
            RValue::Binary(binary) => binary.right_group() || Self::rvalue_may_continue(&binary.right),
            _ => true,
        }
    }

    /// The escaped static text of `("<fmt>"):format(<args>)` as a backtick
    /// interpolated string: the piece before each argument, then the tail.
    /// `None` (keep `:format`) on any specifier other than `%*`/`%%`, on an
    /// arity mismatch, or on a static byte that cannot be safely represented
    /// inside backticks. Static checks only: no argument is rendered.
    fn interpolation_plan(bytes: &[u8], arguments: &[RValue]) -> Option<(Vec<String>, String)> {
        // An open tail may supply zero values. A placeholder would scalarize
        // it to nil and suppress format's missing-argument error.
        if matches!(arguments.last(), Some(RValue::Call(call)) if !call.one_result)
            || matches!(arguments.last(), Some(RValue::MethodCall(_) | RValue::VarArg(_)))
        {
            return None;
        }
        // Static text re-lexes inside backticks; bytes must be valid UTF-8 so we
        // can reason about each character (invalid UTF-8 aborts).
        let text = std::str::from_utf8(bytes).ok()?;
        let mut pieces = Vec::new();
        let mut piece = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '%' {
                match chars.next() {
                    Some('%') => piece.push('%'),
                    Some('*') => pieces.push(std::mem::take(&mut piece)),
                    // Any other specifier (`%s` `%d` `%.2f` `%q` `%x` ...) — abort.
                    _ => return None,
                }
            } else {
                Self::push_backtick_static_char(&mut piece, c)?;
            }
        }
        // Require exactly one `%*` per argument.
        (pieces.len() == arguments.len()).then_some((pieces, piece))
    }

    /// Whether this call prints as a backtick string (an expression context
    /// assumed): one value, which a last position never spreads.
    fn prints_as_interpolation(method_call: &MethodCall) -> bool {
        method_call.method == "format"
            && matches!(method_call.value.as_ref(), RValue::Literal(Literal::String(bytes))
                if Self::interpolation_plan(bytes, &method_call.arguments).is_some())
    }

    /// Whether a value in a last, spreading position (a call's last argument,
    /// a constructor's positional tail, `return`'s last value) needs `(...)`
    /// to keep one result: an adjust-to-one `Select`, unless it prints as a
    /// backtick string.
    fn needs_truncation_parens(value: &RValue) -> bool {
        match value {
            RValue::Select(Select::MethodCall(method_call)) => !Self::prints_as_interpolation(method_call),
            RValue::Select(_) => true,
            _ => false,
        }
    }

    /// Whether [`Self::format_spread_tail`] prints `value` otherwise than
    /// [`Self::format_rvalue`] does.
    fn is_spread_sensitive(value: &RValue) -> bool {
        Self::needs_truncation_parens(value) || matches!(value, RValue::MethodCall(_))
    }

    /// A value in a last position that spreads all its results: a call's
    /// last argument, a constructor's positional tail, `return`'s last value.
    /// An adjust-to-one `Select` keeps its truncating parentheses (unless it
    /// prints as a backtick string, one value already). A bare multret
    /// `("...%*"):format(x)` keeps its `:format` form: libraries may be hooked,
    /// and a replaced `string.format` may return several values there, where
    /// a backtick string is always exactly one.
    fn format_spread_tail(&mut self, value: &RValue) -> fmt::Result {
        if let RValue::MethodCall(method_call) = value {
            return self.format_method_call_as(method_call, false);
        }
        let wrap = Self::needs_truncation_parens(value);
        if wrap {
            write!(self.output, "(")?;
        }
        self.format_rvalue(value)?;
        if wrap {
            write!(self.output, ")")?;
        }
        Ok(())
    }

    /// The last value of an assignment to more targets, or of a generic
    /// `for`'s values: it fills every slot left, so a `Select` there stands
    /// for a call adjusted to that many values and prints bare. A `:format`
    /// call keeps its method form, adjusted or not: a hooked `string.format`
    /// may fill more than the one slot a backtick string does.
    fn format_filling_tail(&mut self, value: &RValue) -> fmt::Result {
        match value {
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                self.format_method_call_as(method_call, false)
            }
            _ => self.format_rvalue(value),
        }
    }

    /// Try to convert `("<fmt>"):format(<args>)` into a backtick interpolated
    /// string (see [`Self::interpolation_plan`]).
    fn try_format_interpolation(&self, bytes: &[u8], arguments: &[RValue]) -> Option<String> {
        // Escape the static text and find the placeholders before rendering
        // any argument: a format rejected after a rendered `%*` argument would
        // render that subtree again in the fallback, doubling the work at
        // every level of nested format calls.
        let (pieces, piece) = Self::interpolation_plan(bytes, arguments)?;
        let mut out = String::from("`");
        for (text, argument) in pieces.iter().zip(arguments) {
            out.push_str(text);
            out.push('{');
            let expression = self.render_rvalue_to_string(argument)?;
            // `{{` starts an invalid token in a backtick string.
            // Parentheses delimit a table constructor unambiguously.
            if expression.starts_with('{') {
                out.push('(');
                out.push_str(&expression);
                out.push(')');
            } else {
                out.push_str(&expression);
            }
            out.push('}');
        }
        out.push_str(&piece);
        out.push('`');
        Some(out)
    }

    /// Append a static character to a backtick-string buffer with correct Luau
    /// interpolated-string escaping. Returns `None` if the character cannot be
    /// safely represented (refuse-by-default). Inside backticks `` ` ``, `{`, and
    /// `\` are escaped; `"`, `'`, and `}` stay bare; control chars use their
    /// named escapes. Anything else unrepresentable aborts.
    fn push_backtick_static_char(out: &mut String, c: char) -> Option<()> {
        match c {
            '`' => out.push_str(r"\`"),
            '{' => out.push_str(r"\{"),
            '\\' => out.push_str(r"\\"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            '\u{000C}' => out.push_str(r"\f"),
            // Other control characters have no safe backtick form here — abort.
            c if c.is_control() => return None,
            c => out.push(c),
        }
        Some(())
    }

    pub(crate) fn format_if(&mut self, r#if: &If) -> fmt::Result {
        if !r#if.is_scope()
            && crate::source_lines::branch_on_line(r#if)
            && !self.inferred_calls.header_holds(r#if)
            && !self.inferred_calls.holds(&r#if.then_block.lock()[0])
            && self.fits_line(|preview| preview.format_if_line(r#if))
        {
            return self.format_if_line(r#if);
        }
        self.format_if_arms(r#if)
    }

    fn format_if_line(&mut self, r#if: &If) -> fmt::Result {
        write!(self.output, "if ")?;
        self.format_rvalue(&r#if.condition)?;
        write!(self.output, " then ")?;
        self.format_statement_on_line(&r#if.then_block.lock()[0])?;
        write!(self.output, " end")
    }

    fn format_if_arms(&mut self, r#if: &If) -> fmt::Result {
        let outer = self.begin_header_site(r#if);
        if r#if.is_scope() {
            write!(self.output, "do")?;
        } else {
            self.format_condition_header("if", &r#if.condition, Some("then"))?;
        }
        self.end_site(outer)?;
        writeln!(self.output)?;

        let then_block = r#if.then_block.lock();
        if !then_block.is_empty() {
            self.format_block(&then_block)?;
            writeln!(self.output)?;
        }
        // Arms (including a nested elseif arm) may share a structured block.
        // No later formatting uses this guard; release it before the next arm.
        drop(then_block);

        let else_block = r#if.else_block.lock();
        if !else_block.is_empty() {
            self.indent()?;
            if let Some(else_if) = else_block.iter().exactly_one().ok().and_then(|s| s.as_if()).filter(|r#if| !r#if.is_scope()) {
                write!(self.output, "else")?;
                return self.format_if_arms(else_if);
            }
            writeln!(self.output, "else")?;
            self.format_block(&else_block)?;
            writeln!(self.output)?;
        }

        self.indent()?;
        write!(self.output, "end")
    }

    pub(crate) fn format_assign(&mut self, assign: &Assign) -> fmt::Result {
        if assign.left.len() == 1
            && assign.right.len() == 1
            && let RValue::Closure(closure) = &assign.right[0]
            && !Self::is_callback_property(&assign.left[0])
        {
            let left = &assign.left[0];
            // `function name()` needs a name path; a global no identifier
            // spells prints as `getfenv(1)["name"]`, which is none.
            let spellable = |global: &crate::Global| Self::is_valid_name(&global.0);
            if assign.prefix || left.as_global().is_some_and(spellable) || {
                if let LValue::Index(index) = left {
                    let mut index = index;
                    let mut valid = true;
                    loop {
                        if let box RValue::Literal(Literal::String(key)) = &index.right
                            && Self::is_valid_name(key)
                        {
                            match index.left {
                                box RValue::Index(ref i) => {
                                    index = i;
                                    continue;
                                }
                                box RValue::Global(ref global) if spellable(global) => {}
                                box RValue::Local(_) => {}
                                _ => valid = false,
                            }
                        } else {
                            valid = false;
                        }
                        break;
                    }
                    valid
                } else {
                    false
                }
            } {
                // An attribute precedes `local function f`.
                if closure.function.lock().native {
                    write!(self.output, "@native ")?;
                }
                if assign.prefix {
                    write!(self.output, "local ")?;
                }
                return self.format_named_function(left, closure, assign.prefix);
            }
        }

        if assign.prefix {
            write!(self.output, "local ")?;
        }

        // Compound assignment: render `x = x <op> rhs` as `x <op>= rhs`, matching
        // source style. This is always semantics-preserving because Luau defines
        // `x <op>= e` as exactly `x = x <op> (e)` — same operand order, so it holds
        // even for `__add`/`__concat`/... metamethods. Requirements that keep it
        // sound:
        //   * `x` must be the LEFT operand of the binary. `x = rhs - x` is not a
        //     compound op, and even for the commutative-looking `+`/`*` the
        //     metamethod is order-sensitive, so `x = rhs + x` (`__add(rhs, x)`) is
        //     NOT `x += rhs` (`__add(x, rhs)`).
        //   * the LHS target and the binary's left operand must be the SAME
        //     reference. For a plain `LValue::Local` that is handle equality. For
        //     an `LValue::Index` (e.g. `t.k`) it is structural equality of the
        //     two `Index` values AND both the base (`index.left`) and key
        //     (`index.right`) must be PURE-REPEATABLE: `t.k op= e` evaluates
        //     base+key once, while the expanded `t.k = t.k op e` evaluates them
        //     twice, so they agree only when re-evaluation is unobservable.
        //     `t[f()] = t[f()] + 1` is therefore left alone (the `f()` would be
        //     called twice). NOTE: do NOT use `has_side_effects` to gate this —
        //     `Index::has_side_effects` is always `true` (it models `__index`),
        //     which would over-reject the safe local-base/literal-key case; use
        //     the dedicated `pure_repeatable` helper instead.
        // The whole binary RHS is grouped by `<op>=`, so the right operand is
        // emitted as a standalone expression (`format_rvalue`) with no extra
        // parentheses — `x -= a - b` means `x = x - (a - b)`, exactly the AST.
        if prints_as_compound(assign)
            && let RValue::Binary(binary) = &assign.right[0]
            && let Some(op) = compound_assignment_operator(binary.operation)
        {
            self.format_lvalue(&assign.left[0])?;
            write!(self.output, " {} ", op)?;
            return self.format_rvalue(binary.right.as_ref());
        }

        for (i, lvalue) in assign.left.iter().enumerate() {
            if i != 0 {
                write!(self.output, ", ")?;
            }
            if assign.prefix && let LValue::Local(local) = lvalue {
                self.format_local(local, "declaration")?;
            } else {
                self.format_lvalue(lvalue)?;
            }
        }

        let bare = Self::declares_nil(assign);
        if !bare {
            write!(self.output, " = ")?;
        }

        // TODO: REFACTOR: move to format_rvalue_list function
        for (i, rvalue) in assign.right.iter().enumerate().filter(|_| !bare) {
            if i != 0 {
                write!(self.output, ", ")?;
            }
            if let (RValue::Closure(closure), Some(target)) = (rvalue, assign.left.get(i)) {
                self.format_assigned_closure(closure, target)?;
            } else if i + 1 == assign.right.len() && assign.left.len() > assign.right.len() {
                self.format_filling_tail(rvalue)?;
            } else if assign.left.len() == 1 && assign.right.len() == 1 {
                self.format_hanging_value(rvalue)?;
            } else {
                self.format_rvalue(rvalue)?;
            }
        }

        if assign.parallel {
            write!(self.output, " -- parallel")?;
        }

        Ok(())
    }

    fn is_callback_property(left: &LValue) -> bool {
        let LValue::Index(index) = left else {
            return false;
        };
        matches!(
            index.right.as_ref(),
            RValue::Literal(Literal::String(key))
                if matches!(
                    key.as_slice(),
                    b"OnClientInvoke" | b"OnServerInvoke" | b"OnIncomingMessage"
                )
        )
    }

    fn format_loop_body(&mut self, body: &Block) -> fmt::Result {
        if !body.is_empty() {
            self.format_block(body)?;
            writeln!(self.output)?;
        }
        self.indent()
    }

    pub(crate) fn format_while(&mut self, r#while: &While) -> fmt::Result {
        let outer = self.begin_header_site(r#while);
        self.format_condition_header("while", &r#while.condition, Some("do"))?;
        self.end_site(outer)?;
        writeln!(self.output)?;

        self.format_loop_body(&r#while.block.lock())?;
        write!(self.output, "end")
    }

    pub(crate) fn format_repeat(&mut self, r#repeat: &Repeat) -> fmt::Result {
        writeln!(self.output, "repeat")?;
        self.format_loop_body(&repeat.block.lock())?;
        self.format_condition_header("until", &repeat.condition, None)
    }

    pub(crate) fn format_numeric_for(&mut self, numeric_for: &NumericFor) -> fmt::Result {
        let outer = self.begin_header_site(numeric_for);
        write!(self.output, "for ")?;
        self.format_local(&numeric_for.counter, "iteration_binding")?;
        write!(self.output, " = ")?;
        self.format_rvalue(&numeric_for.initial)?;
        write!(self.output, ", ")?;
        self.format_rvalue(&numeric_for.limit)?;
        let skip_step = if let RValue::Literal(Literal::Number(n)) = numeric_for.step {
            n == 1.0
        } else {
            false
        };
        if !skip_step {
            write!(self.output, ", ")?;
            self.format_rvalue(&numeric_for.step)?;
        }
        write!(self.output, " do")?;
        self.end_site(outer)?;
        writeln!(self.output)?;
        self.format_loop_body(&numeric_for.block.lock())?;
        write!(self.output, "end")
    }

    pub(crate) fn format_generic_for(&mut self, generic_for: &GenericFor) -> fmt::Result {
        let outer = self.begin_header_site(generic_for);
        write!(self.output, "for ")?;
        for (index, local) in generic_for.res_locals.iter().enumerate() {
            if index != 0 { write!(self.output, ", ")?; }
            self.format_local(local, "iteration_binding")?;
        }
        write!(self.output, " in ")?;
        // The VM fills a missing state or control with nil: `next, t, nil` is
        // `next, t`, unless the value before the nils gives all its results
        // there (`(f()), nil, nil`).
        let right = &generic_for.right;
        let values = right.iter().rposition(|value| !matches!(value, RValue::Literal(Literal::Nil))).map_or(1, |last| last + 1);
        let shown = if matches!(right.get(values - 1), Some(RValue::Call(_) | RValue::MethodCall(_)
            | RValue::VarArg(_) | RValue::Select(_)))
        {
            right.len()
        } else {
            values.min(right.len())
        };
        for (i, rvalue) in generic_for.right[..shown].iter().enumerate() {
            if i != 0 {
                write!(self.output, ", ")?;
            }
            if i + 1 == shown {
                self.format_filling_tail(rvalue)?;
            } else {
                self.format_rvalue(rvalue)?;
            }
        }
        write!(self.output, " do")?;
        self.end_site(outer)?;
        writeln!(self.output)?;
        self.format_loop_body(&generic_for.block.lock())?;
        write!(self.output, "end")
    }

    pub(crate) fn format_return(&mut self, r#return: &Return) -> fmt::Result {
        let multiline = self.layout_budget.is_none() && r#return.values.len() > 1
            && !self.fits_flat(|preview| preview.format_return(r#return));
        write!(self.output, "return")?;
        if multiline { self.indentation_level += 1; }
        for (i, rvalue) in r#return.values.iter().enumerate() {
            if multiline {
                if i != 0 { write!(self.output, ",")?; }
                self.line_break()?;
                self.indent()?;
            } else if i == 0 {
                write!(self.output, " ")?;
            } else {
                write!(self.output, ", ")?;
            }
            // The FINAL value spreads (`return (two())` yields ONE value, not two;
            // C5): see `format_spread_tail`. Non-last values are already
            // arity-truncated by the trailing comma.
            if i + 1 == r#return.values.len() && Self::is_spread_sensitive(rvalue) {
                self.format_spread_tail(rvalue)?;
            } else if r#return.values.len() == 1 {
                self.format_hanging_value(rvalue)?;
            } else {
                self.format_rvalue(rvalue)?;
            }
        }

        if multiline { self.indentation_level -= 1; }
        Ok(())
    }

    fn format_statement(&mut self, statement: &Statement) -> fmt::Result {
        let start = self.emission_map.as_ref().and_then(|_| self.current_position());
        let result = self.format_statement_inner(statement);
        self.record_statement(statement, start, result)
    }

    fn record_statement(&mut self, statement: &Statement, start: Option<SourcePosition>, result: fmt::Result) -> fmt::Result {
        if result.is_ok() {
            if let (Some(start), Some(end)) = (start, self.current_position()) {
                if let Some(map) = self.emission_map.as_mut() {
                    map.region("statement", || {
                        statement.values().into_iter().map(RcLocal::stable_id)
                            .collect::<std::collections::BTreeSet<_>>().into_iter().collect()
                    }, SourceSpan { start, end }, crate::node_origins::statement(statement));
                }
            }
        }
        result
    }

    fn format_statement_inner(&mut self, statement: &Statement) -> fmt::Result {
        #[cfg(test)]
        FORMAT_WORK.with(|work| {
            let mut count = work.get();
            count.statements += 1;
            work.set(count);
        });
        self.indent()?;
        self.format_statement_text(statement)
    }

    /// A statement that continues the current line.
    fn format_statement_on_line(&mut self, statement: &Statement) -> fmt::Result {
        let start = self.emission_map.as_ref().and_then(|_| self.current_position());
        let result = self.format_statement_text(statement);
        self.record_statement(statement, start, result)
    }

    fn format_statement_text(&mut self, statement: &Statement) -> fmt::Result {
        match statement {
            Statement::Assign(assign) => self.format_assign(assign),
            Statement::If(r#if) => self.format_if(r#if),
            Statement::While(r#while) => self.format_while(r#while),
            Statement::Repeat(repeat) => self.format_repeat(repeat),
            Statement::NumericFor(numeric_for) => self.format_numeric_for(numeric_for),
            Statement::GenericFor(generic_for) => self.format_generic_for(generic_for),
            Statement::Call(call) => self.format_call(call),
            Statement::MethodCall(method_call) => self.format_method_call_as(method_call, false),
            Statement::Return(r#return) => self.format_return(r#return),
            Statement::Comment(comment) => self.format_comment(comment),
            _ => {
                let start = self.current_position();
                write!(self.output, "{}", statement)?;
                if !statement.values().is_empty() {
                    self.record_opaque(start, "statement_display_fallback");
                }
                Ok(())
            }
        }
    }
}
