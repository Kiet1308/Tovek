//! Recover a terminal Boolean choice split by the compiler into successive
//! returns. Both a nested elseif and two forward guards execute exactly one
//! test at a time and return exactly one value.

use crate::{
    Block, If, IfExpression, Literal, RValue, Return, ReturnSite, Statement, source_lines,
};

struct Arm {
    site: ReturnSite,
    header: u32,
    line: Option<u32>,
}

fn arm(branch: &If) -> Option<Arm> {
    let block = branch.then_block.lock();
    let [Statement::Return(result)] = &block[..] else {
        return None;
    };
    arm_of(branch, result)
}

fn arm_of(branch: &If, result: &Return) -> Option<Arm> {
    let [value @ (RValue::Binary(_) | RValue::Unary(_))] = &result.values[..] else {
        return None;
    };
    if result.site.address == 0 || !crate::is_boolean(value) {
        return None;
    }
    let lines = source_lines::value(value);
    let lines = if lines.known() {
        lines
    } else {
        result.node_origin.1
    };
    let line = lines.first();
    if lines.last() != line {
        return None;
    }
    Some(Arm {
        site: result.site,
        header: source_lines::condition(branch).last()?,
        line,
    })
}

fn fallback(result: &Return) -> Option<(bool, ReturnSite)> {
    let [RValue::Literal(Literal::Boolean(value))] = &result.values[..] else {
        return None;
    };
    Some((*value, result.site))
}

// Inspect without copying expressions on the marking walk. Lock sibling
// blocks one at a time: the CFG can give both guards a shared empty else.
/// `emit` gets the first condition as the chain has it, and whether negated.
fn inspect<T>(tail: &[Statement], emit: impl FnOnce((&If, bool), &Return, &If, bool, ReturnSite) -> T) -> Option<T> {
    let [Statement::If(first), rest @ ..] = tail else {
        return None;
    };
    let finish = |a: Arm, negated: bool, result: &Return, second: &If, (value, site): (bool, ReturnSite)| {
        // The first and final arms join at one actual RETURN. At higher
        // optimization levels the middle value may return early from the
        // same register, but then it must have its own source row.
        if a.site.address != site.address
            || a.site.register != site.register
            || a.header.checked_add(1)? != a.line?
        {
            return None;
        }
        let b = arm(second)?;
        if b.site.register != site.register
            || b.site.address > site.address
            || a.line?.checked_add(1)? != b.header
            || match b.line {
                Some(row) => b.header.checked_add(1)? != row,
                None => b.site.address != site.address,
            }
        {
            return None;
        }
        let origin = if b.site.address == site.address {
            site
        } else {
            ReturnSite::default()
        };
        Some(emit((first, negated), result, second, value, origin))
    };
    let own = |branch: &If| match &branch.then_block.lock()[..] {
        [Statement::Return(result)] => Some(result.clone()),
        _ => None,
    };
    match rest {
        [Statement::If(second), Statement::Return(ret)] => {
            let otherwise = fallback(ret)?;
            if !first.else_block.lock().is_empty() {
                return None;
            }
            if !second.else_block.lock().is_empty() {
                return None;
            }
            finish(arm(first)?, false, &own(first)?, second, otherwise)
        }
        // The tests that are no `not` stand first, though the source has the
        // other arm above them.
        [Statement::Return(result)] if first.else_block.lock().is_empty() => {
            let block = first.then_block.lock();
            let [Statement::If(second), Statement::Return(ret)] = &block[..] else {
                return None;
            };
            if !second.else_block.lock().is_empty() {
                return None;
            }
            finish(arm_of(first, result)?, true, result, second, fallback(ret)?)
        }
        [] => {
            let a = arm(first)?;
            let rest = first.else_block.lock();
            let [Statement::If(second)] = &rest[..] else {
                return None;
            };
            let otherwise = {
                let last = second.else_block.lock();
                let [Statement::Return(ret)] = &last[..] else {
                    return None;
                };
                fallback(ret)?
            };
            finish(a, false, &own(first)?, second, otherwise)
        }
        _ => None,
    }
}

pub(super) fn candidate(tail: &[Statement]) -> bool {
    inspect(tail, |_, _, _, _, _| ()).is_some()
}

pub(super) fn choice(tail: &[Statement]) -> Option<Statement> {
    inspect(tail, |(first, negated), result, second, last, site| {
        let condition = first.condition.clone();
        let condition = if negated { crate::flatten_guards::negate(condition) } else { condition };
        let block = second.then_block.lock();
        let middle = block[0].as_return().unwrap().values[0].clone();
        let rest = IfExpression::new(second.condition.clone(), middle, Literal::Boolean(last).into());
        let value = IfExpression::new(condition, result.values[0].clone(), rest.into());
        Return {
            site,
            ..Return::new(vec![value.into()])
        }
        .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binary, BinaryOperation, Global, source_lines::SourceLines};

    fn scalar(value: RValue, pc: u32) -> Return {
        Return {
            site: ReturnSite {
                address: pc,
                register: 3,
                last: pc == 29,
            },
            ..Return::new(vec![value])
        }
    }

    fn guard(name: &str, row: u32, value_row: u32, pc: u32) -> If {
        let mut value = Binary::new(
            Global::from("x").into(),
            Global::from("y").into(),
            BinaryOperation::Equal,
        )
        .into();
        source_lines::seed_value(&mut value, SourceLines::at(value_row));
        let mut branch = If::new(
            Global::from(name).into(),
            Block(vec![scalar(value, pc).into()]),
            Block::default(),
        );
        branch.node_origin.1 = SourceLines::at(row);
        branch
    }

    fn sample(case: &str) -> Block {
        let mut a = guard("first", 10, 11, 29);
        let mut b = guard("second", 12, 13, 27);
        let mut end = scalar(Literal::Boolean(false).into(), 29);
        if case == "nested" {
            b = guard("second", 12, 0, 29);
            b.else_block.lock().push(end.into());
            a.else_block.lock().push(b.into());
            return Block(vec![a.into()]);
        }
        if case == "turned" {
            let first = a.then_block.lock().pop().unwrap();
            a.then_block.lock().extend([b.into(), end.into()]);
            return Block(vec![a.into(), first]);
        }
        match case {
            "shared" => b.else_block = a.else_block.clone(),
            "nil" => end.values[0] = Literal::Nil.into(),
            "multiple" => end.values.push(Literal::Nil.into()),
            "register" => end.site.register = 1,
            "other_exit" => end.site.address = 33,
            "no_site" => b = guard("second", 12, 13, 0),
            "late" => b = guard("second", 12, 13, 31),
            "gap" => b = guard("second", 13, 14, 27),
            "missing" => b = guard("second", 12, 0, 27),
            "unknown" => a.node_origin.1 = SourceLines::default(),
            "extra" => a.then_block.lock().push(Return::default().into()),
            "wrong_arm" => b.then_block.lock()[0] = scalar(Global::from("flag").into(), 27).into(),
            "else" => b.else_block.lock().push(Return::default().into()),
            "too_wide" => b.condition = Global::from("A".repeat(126).as_str()).into(),
            "long" => b.condition = Global::from("A".repeat(99).as_str()).into(),
            _ => {}
        }
        Block(vec![a.into(), b.into(), end.into()])
    }

    #[test]
    fn joins_only_supported_return_sites_and_preserves_shared_pc() {
        for case in [
            "nested",
            "flat",
            "shared",
            "turned",
            "nil",
            "multiple",
            "register",
            "other_exit",
            "no_site",
            "late",
            "gap",
            "missing",
            "unknown",
            "extra",
            "wrong_arm",
            "else",
        ] {
            let block = sample(case);
            let expected = matches!(case, "nested" | "flat" | "shared" | "turned");
            assert_eq!(candidate(&block), expected, "{case}");
            let result = choice(&block);
            assert_eq!(result.is_some(), expected, "{case}");
            if let Some(Statement::Return(result)) = result {
                assert_eq!(result.values.len(), 1);
                assert_eq!(result.site.address, if case == "nested" { 29 } else { 0 });
                let RValue::IfExpression(choice) = &result.values[0] else { panic!("{case}") };
                assert_eq!(choice.condition.to_string(), if case == "turned" { "not first" } else { "first" });
            }
        }
    }

    #[test]
    fn preview_counts_the_outer_depth_before_choosing_elseif_breaks() {
        let mut block = sample("flat");
        let Statement::If(second) = &mut block[1] else {
            unreachable!()
        };
        second.condition = Global::from("a".repeat(96).as_str()).into();
        let result = choice(&block).unwrap();
        assert!(super::super::lays_out(&result, 1));
        let selected = Block(vec![result]);
        assert!(selected.to_string().contains("a then x == y"));
        let mut text = String::new();
        crate::formatter::Formatter::format_at_depth(&selected, &mut text, Default::default(), 1)
            .unwrap();
        assert!(text.contains("a\n\t\tthen x == y"), "{text}");
    }

    #[test]
    fn wraps_long_elseif_before_then_and_declines_an_overlong_test() {
        for case in ["long", "too_wide"] {
            let mut block = sample(case);
            super::super::readable_conditionals(&mut block);
            if case == "too_wide" {
                assert!(matches!(block[0], Statement::If(_)));
            } else {
                let text = block.to_string();
                assert!(
                    text.starts_with("return if first")
                        && text.contains("\n\tthen x == y\n\telse false"),
                    "{text}"
                );
                assert!(
                    text.lines()
                        .all(|line| line.replace('\t', "    ").len() <= 120)
                );
                super::super::readable_conditionals(&mut block);
                assert_eq!(text, block.to_string());
            }
        }
    }
}
