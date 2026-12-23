//! Compiler copies can retain the fallback of an inner select after
//! structuring has factored the helper's identical outer fallback.
//!
//! In `a and b and (x or y or k) or k`, removing the inner `or k`
//! preserves every evaluation of a, b, x and y. If k is false or nil it
//! might originally be evaluated twice. Require the same total literal at
//! both positions. The operands of each short-circuit chain stay ordered.

use super::{Bindings, MatchCtx, unify_returned_value};
use crate::{BinaryOperation as Op, RValue};

fn pair(value: &RValue, op: Op) -> Option<(&RValue, &RValue)> {
    let RValue::Binary(binary) = value else {
        return None;
    };
    (binary.operation == op).then_some((&binary.left, &binary.right))
}

fn chain<'a>(value: &'a RValue, op: Op, out: &mut Vec<&'a RValue>, depth: usize) -> Option<()> {
    if depth > 12 || out.len() == 12 {
        return None;
    }
    if let Some((left, right)) = pair(value, op) {
        chain(left, op, out, depth + 1)?;
        chain(right, op, out, depth + 1)
    } else {
        out.push(value);
        Some(())
    }
}

pub(super) fn hosted(
    target: &super::Target,
    current: Option<super::FnPtr>,
    pattern: &RValue,
    site: &RValue,
) -> Option<Bindings> {
    // Reject unrelated expression families before looking up evidence.
    pair(pattern, Op::Or)?;
    pair(site, Op::Or)?;
    if !eligible(target, current) || !super::charge_unify(target, &[]) {
        return None;
    }
    let bound = bind(&target.ctx(), pattern, site)?;
    // The copy count alone cannot distinguish a written lookalike in
    // the same caller. Require the matched operand to carry evidence too.
    fn located(value: &RValue, lines: crate::source_lines::SourceLines) -> bool {
        use crate::Traverse;
        crate::node_origins::value(value).is_some_and(|o| o.1.overlaps(lines))
            || !value.visit_rvalues(&mut |child| !located(child, lines))
    }
    located(site, target.own_lines).then_some(bound)
}

fn bind(ctx: &MatchCtx, pattern: &RValue, site: &RValue) -> Option<Bindings> {
    let (left, fallback @ RValue::Literal(_)) = pair(pattern, Op::Or)? else {
        return None;
    };
    let (right, other) = pair(site, Op::Or)?;
    if fallback != other || !crate::effects::intrinsic(fallback, &|_| false).is_total_pure() {
        return None;
    }
    pair(left, Op::And)?;
    pair(right, Op::And)?;
    let mut expected = Vec::new();
    let mut actual = Vec::new();
    chain(left, Op::And, &mut expected, 0)?;
    chain(right, Op::And, &mut actual, 0)?;
    if expected.len() != actual.len() || expected.len() < 3 {
        return None;
    }
    let (a, b) = (expected.pop()?, actual.pop()?);
    pair(a, Op::Or)?;
    pair(b, Op::Or)?;
    chain(a, Op::Or, &mut expected, 0)?;
    chain(b, Op::Or, &mut actual, 0)?;
    if actual.pop()? != fallback || expected.len() != actual.len() {
        return None;
    }
    let mut result = Bindings::default();
    for (p, c) in expected.into_iter().zip(actual) {
        unify_returned_value(ctx, p, c, &mut result).ok()?;
    }
    // This rule never infers another constant or an omitted parameter.
    exact(&result).then_some(result)
}

fn exact(b: &Bindings) -> bool {
    b.truths.is_empty() && !b.folded && !b.truth_folded && b.equations.is_empty()
}

/// In the statement form each failed guard stores k. The successful
/// branch stores the first value and retries only while the slot is
/// falsy. Treat the slot as scratch only if no other code observes it.
fn plain_store(statement: &crate::Statement) -> Option<(&crate::RcLocal, &RValue)> {
    let assign = statement.as_assign()?;
    let ([crate::LValue::Local(dst)], [value]) = (&assign.left[..], &assign.right[..]) else {
        return None;
    };
    (!assign.prefix && !assign.parallel && !assign.compound).then_some((dst, value))
}

struct Stores<'a> {
    ctx: MatchCtx<'a>,
    dst: crate::RcLocal,
    fallback: &'a RValue,
    bindings: Bindings,
}

impl Stores<'_> {
    fn guard(
        &mut self,
        block: &[crate::Statement],
        guards: &[&RValue],
        values: &[&RValue],
    ) -> Option<()> {
        use crate::{LocalRw, Statement};
        let Some((first, rest)) = guards.split_first() else {
            return self.choices(block, values);
        };
        let [Statement::If(branch)] = block else {
            return None;
        };
        {
            let alternative = branch.else_block.lock();
            let [only] = &alternative.0[..] else {
                return None;
            };
            if plain_store(only)? != (&self.dst, self.fallback) {
                return None;
            }
        }
        if branch
            .condition
            .any_local_read(&mut |read| *read == self.dst)
        {
            return None;
        }
        unify_returned_value(&self.ctx, first, &branch.condition, &mut self.bindings).ok()?;
        self.guard(&branch.then_block.lock().0, rest, values)
    }

    fn choices(&mut self, block: &[crate::Statement], expected: &[&RValue]) -> Option<()> {
        use crate::{LocalRw, Statement, UnaryOperation};
        let (store, after) = block.split_first()?;
        let (dst, value) = plain_store(store)?;
        if *dst != self.dst || value.any_local_read(&mut |read| read == dst) {
            return None;
        }
        let Some((pattern, rest)) = expected.split_first() else {
            return (after.is_empty() && value == self.fallback).then_some(());
        };
        unify_returned_value(&self.ctx, pattern, value, &mut self.bindings).ok()?;
        let [Statement::If(retry)] = after else {
            return None;
        };
        let RValue::Unary(test) = &retry.condition else {
            return None;
        };
        if test.operation != UnaryOperation::Not
            || !matches!(test.value.as_ref(), RValue::Local(v) if v == dst)
            || !retry.else_block.lock().0.is_empty()
        {
            return None;
        }
        self.choices(&retry.then_block.lock().0, rest)
    }
}

fn eligible(t: &super::Target, current: Option<super::FnPtr>) -> bool {
    !t.evidence
        && t.fold.is_none()
        && t.inferred.is_none()
        && t.written_params.is_empty()
        && t.unread.is_empty()
        && t.lines
            .as_ref()
            .is_some_and(|lines| lines.copies_at_any_depth(current, t.proto) > 0)
}

pub(super) fn assigned(
    t: &super::Target,
    statement: &crate::Statement,
    current: Option<super::FnPtr>,
) -> Option<super::Hit> {
    let branch = statement.as_if()?;
    let pattern = t.hosted_value()?;
    let (left, fallback @ RValue::Literal(_)) = pair(pattern, Op::Or)? else {
        return None;
    };
    if !eligible(t, current)
        || !t.locals.is_empty()
        || !crate::effects::intrinsic(fallback, &|_| false).is_total_pure()
    {
        return None;
    }
    let dst = {
        let alternative = branch.else_block.lock();
        let [only] = &alternative.0[..] else {
            return None;
        };
        let (dst, value) = plain_store(only)?;
        if value != fallback
            || !t.captures.uncaptured(dst)
            || !t.captures.register_of(dst, current.map(|p| p as usize))
        {
            return None;
        }
        dst.clone()
    };
    let region = std::slice::from_ref(statement);
    if !super::charge_window(t, region)
        || !super::charge_unify(t, region)
        || super::block_has_closure(region)
        || super::block_has_closure(&t.pat)
    {
        return None;
    }
    let mut guards = Vec::new();
    chain(left, Op::And, &mut guards, 0)?;
    if guards.len() < 3 {
        return None;
    }
    let last = guards.pop()?;
    pair(last, Op::Or)?;
    let mut choices = Vec::new();
    chain(last, Op::Or, &mut choices, 0)?;
    let mut stores = Stores {
        ctx: t.ctx(),
        dst: dst.clone(),
        fallback,
        bindings: Bindings {
            // No terminal-store exemption. The private result slot stays
            // in the region's write set during argument motion checks.
            result: Some(dst.clone()),
            ..Bindings::default()
        },
    };
    stores.guard(region, &guards, &choices)?;
    if !exact(&stores.bindings) || super::helper_overlap(region, t.own_lines) != Some(true) {
        return None;
    }
    let unified = super::finish_unified(t, region, stores.bindings, current)?;
    if !unified.callee_locals.is_empty() || unified.result.as_ref() != Some(&dst) {
        return None;
    }
    Some(super::Hit {
        assign: true,
        mode: "site_guarded_fallback",
        ..super::Hit::call(t, 1, unified, vec![dst])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Assign, Binary, Block, Global, If, Literal, RcLocal, Statement, Unary, UnaryOperation,
    };

    fn binary(left: RValue, right: RValue, op: Op) -> RValue {
        Binary::new(left, right, op).into()
    }

    fn zero() -> RValue {
        Literal::Number(0.0).into()
    }

    fn name(label: &str) -> RValue {
        Global::from(label).into()
    }

    fn store(dst: &RcLocal, source: RValue) -> Statement {
        Assign::new(vec![dst.clone().into()], vec![source]).into()
    }

    fn context<'a>(locals: &'a super::super::FxHashSet<RcLocal>) -> MatchCtx<'a> {
        MatchCtx {
            params: locals,
            locals,
            captures: None,
            fold: None,
            statement: true,
        }
    }

    #[test]
    fn fallback_identity_and_operand_order_are_required() {
        let empty = Default::default();
        let ctx = context(&empty);
        let literal = |n| RValue::Literal(Literal::Number(n));
        let choices = || binary(name("first"), name("second"), Op::Or);
        let pattern = binary(
            binary(
                name("guard"),
                binary(name("valid"), choices(), Op::And),
                Op::And,
            ),
            zero(),
            Op::Or,
        );
        let candidate = |outer, inner, flip| {
            let (a, b) = if flip {
                ("valid", "guard")
            } else {
                ("guard", "valid")
            };
            let selected = binary(name("first"), binary(name("second"), inner, Op::Or), Op::Or);
            binary(
                binary(binary(name(a), name(b), Op::And), selected, Op::And),
                outer,
                Op::Or,
            )
        };
        assert!(bind(&ctx, &pattern, &candidate(zero(), zero(), false)).is_some());
        assert!(bind(&ctx, &pattern, &candidate(zero(), zero(), true)).is_none());
        for different in [
            literal(-0.0),
            literal(1.0),
            name("fallback"),
            Literal::Nil.into(),
        ] {
            assert!(bind(&ctx, &pattern, &candidate(zero(), different.clone(), false)).is_none());
            assert!(bind(&ctx, &pattern, &candidate(different, zero(), false)).is_none());
        }
        let global = candidate(name("fallback"), name("fallback"), false);
        assert!(bind(&ctx, &global, &global).is_none());
    }

    #[test]
    fn private_store_chain_refuses_changed_reads_writes_polarity_and_continuation() {
        let empty = Default::default();
        let dst = RcLocal::default();
        let other = RcLocal::default();
        let proven = |mutation| {
            let read = |s| {
                if mutation == s {
                    other.clone()
                } else {
                    dst.clone()
                }
            };
            let retry = |expression, body| {
                Statement::If(If::new(expression, Block(body), Block::default()))
            };
            let test = |local: RcLocal| Unary::new(local.into(), UnaryOperation::Not).into();
            let condition = if mutation == 1 {
                dst.clone().into()
            } else {
                test(read(2))
            };
            let mut end = vec![store(
                &read(3),
                if mutation == 4 {
                    Literal::Number(-0.0).into()
                } else {
                    zero()
                },
            )];
            if mutation == 5 {
                end.push(store(&other, zero()));
            }
            let second = if mutation == 6 {
                dst.clone().into()
            } else {
                name("second")
            };
            let chain = vec![
                store(&dst, name("first")),
                retry(
                    condition,
                    vec![store(&read(7), second), retry(test(dst.clone()), end)],
                ),
            ];
            let branch = Statement::If(If::new(
                name("guard"),
                Block(chain),
                Block(vec![store(&read(8), zero())]),
            ));
            let mut sites = Stores {
                ctx: context(&empty),
                dst: dst.clone(),
                fallback: &zero(),
                bindings: Bindings::default(),
            };
            let expected = if mutation == 6 {
                dst.clone().into()
            } else {
                name("second")
            };
            sites
                .guard(&[branch], &[&name("guard")], &[&name("first"), &expected])
                .is_some()
        };
        assert!(proven(0));
        for mutation in 1..=8 {
            assert!(!proven(mutation), "mutation {mutation}");
        }
    }
}
