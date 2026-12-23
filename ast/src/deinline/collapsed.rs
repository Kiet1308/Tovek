//! Copies of a value helper that constant arguments left as one expression.
//!
//! `local s = seed or 0; local k = scale or 1; if raw then return N end
//! return N * 0.5 + 0.5` inlined for `noise(x, 2, 50)` holds no declaration
//! and no branch: Luau bound `s` and `k` to constants, folded what they feed
//! and dropped the arm. Neither a specialization nor a fold variant has that
//! shape alone. The pattern here is the returned value with each such
//! declaration put in place and, where the body ends in a branch on a
//! parameter, that parameter given a constant. Each match is proven by its
//! constant-fold equations and admitted by line evidence, as any fold
//! variant; every parameter a removed declaration read must be a constant.

use super::*;

/// The largest value a collapsed pattern may grow to.
const MAX_NODES: usize = 400;

/// The collapsed variants of `t`.
pub(super) fn variants(
    t: &Target,
    common: &TargetCommon,
    raw: &[Statement],
    pure: &std::rc::Rc<fold::PureHelpers>,
) -> Vec<Target> {
    if t.kind != TKind::Value || t.loop_exit_at.is_some() || t.cps_loop_return || !t.returns.is_empty() {
        return Vec::new();
    }
    let Some((last, declarations)) = t.pat.split_last() else { return Vec::new() };
    let mut found = Vec::new();
    match last {
        Statement::Return(_) if !declarations.is_empty() => {
            found.extend(collapse(&t.pat, &t.params, pure).map(|(value, constants)| (None, value, constants)));
        }
        Statement::If(_) if inlinable(declarations, &t.params, pure).is_some() => {
            for param in &t.truth_params {
                // A flag after a parameter with a default (`scale = scale or
                // 1`) is as optional: left out where `nil` gives the same.
                let falsy = match falsy_truth(t, param) {
                    InferredTruth::False if t.trailing(param) && follows_default(t, declarations, param) => InferredTruth::Omitted,
                    falsy => falsy,
                };
                let [on, off] = [InferredTruth::True, falsy]
                    .map(|truth| collapse(&specialized_pattern(t, param, truth), &t.params, pure).map(|found| (truth, found)));
                // One shape for both constants says nothing of the argument.
                if let (Some((_, (a, _))), Some((_, (b, _)))) = (&on, &off)
                    && rvalue_exact_eq(a, b)
                {
                    continue;
                }
                found.extend(on.into_iter().chain(off).map(|(truth, (value, constants))| (Some((param.clone(), truth)), value, constants)));
            }
        }
        _ => {}
    }
    found
        .into_iter()
        .filter_map(|(inferred, value, constants)| {
            let mut variant = common.target(t.kind, vec![Return::new(vec![value.clone()]).into()], raw);
            variant.single_valued = t.single_valued;
            variant.specializable = false;
            variant.truth_params = Vec::new();
            variant.optional_params = t.optional_params.clone();
            variant.inferred = inferred;
            variant.evidence = true;
            variant.hosted_only = true;
            variant.fold = Some(pure.clone());
            variant.fold_roots = vec![value];
            variant.constant_params = constants;
            variant.hosted = can_host_value(&variant);
            variant.hosted.then_some(variant)
        })
        .collect()
}

/// Whether `declarations` give the parameter before `param` a default.
fn follows_default(t: &Target, declarations: &[Statement], param: &RcLocal) -> bool {
    let before = t.param_order.iter().take_while(|other| *other != param).last();
    declarations.iter().any(|declaration| {
        matches!(declaration, Statement::Assign(assign)
            if matches!(assign.right.as_slice(), [RValue::Binary(binary)]
                if binary.operation == BinaryOperation::Or
                    && matches!(binary.right.as_ref(), RValue::Literal(_))
                    && matches!(binary.left.as_ref(), RValue::Local(local) if Some(local) == before)))
    })
}

/// The value `pattern` returns with its declarations put in place, and the
/// parameters they read.
fn collapse(pattern: &[Statement], params: &FxHashSet<RcLocal>, pure: &fold::PureHelpers) -> Option<(RValue, Vec<RcLocal>)> {
    let (Statement::Return(ret), declarations) = pattern.split_last()? else { return None };
    let [value] = ret.values.as_slice() else { return None };
    let values = inlinable(declarations, params, pure)?;
    let constants = params.iter().filter(|param| values.values().any(|value| fold::reads(value, param) > 0)).cloned().collect();
    let mut value = value.clone();
    (put_in_place(&mut value, &values) && value_nodes(&value) <= MAX_NODES).then_some((value, constants))
}

/// The values of `declarations`, if each declares one local with a value
/// Luau folds for constant arguments.
fn inlinable(declarations: &[Statement], params: &FxHashSet<RcLocal>, pure: &fold::PureHelpers) -> Option<FxHashMap<RcLocal, RValue>> {
    let mut values = FxHashMap::default();
    for declaration in declarations {
        let Statement::Assign(assign) = declaration else { return None };
        let ([LValue::Local(local)], [value]) = (assign.left.as_slice(), assign.right.as_slice()) else { return None };
        let mut value = value.clone();
        if !assign.prefix
            || params.contains(local)
            || !put_in_place(&mut value, &values)
            || value_nodes(&value) > MAX_NODES
            || !fold::foldable(&value, &|local| params.contains(local), pure)
            || values.insert(local.clone(), value).is_some()
        {
            return None;
        }
    }
    Some(values)
}

/// Replaces each read of a local in `values`; whether no function literal
/// keeps `value` from being one expression.
fn put_in_place(value: &mut RValue, values: &FxHashMap<RcLocal, RValue>) -> bool {
    match value {
        RValue::Closure(_) => return false,
        RValue::Local(local) => {
            if let Some(replacement) = values.get(local) {
                *value = replacement.clone();
            }
            return true;
        }
        _ => {}
    }
    value.visit_rvalues_mut(&mut |child| put_in_place(child, values))
}
