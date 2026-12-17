//! Copies of a helper called with a constant it only compares.
//!
//! `if bit == 0 then A else B end` leaves `A` alone in the copy for
//! `encode(coder, index, 0)`, and nothing of the argument. Each constant the
//! body compares a parameter with gives a variant of its own, specialized as
//! Luau compiled it and matched exactly. Line evidence admits its copies, as
//! those of a helper below the readability floor: in a function all of them
//! or none.

use super::*;

/// The most constants one parameter is tried with.
const MAX_CONSTANTS: usize = 8;

/// The variants of `t` for constants its parameters are compared with.
pub(super) fn variants(t: &Target, common: &TargetCommon, raw: &[Statement]) -> Vec<Target> {
    if t.loop_exit_at.is_some() || t.cps_loop_return || !t.returns.is_empty() {
        return Vec::new();
    }
    let mut variants = Vec::new();
    for param in t.param_order.iter().filter(|param| t.params.contains(*param)) {
        let Some(constants) = compared_constants(&t.pat, param) else { continue };
        let patterns: Vec<(Literal, Vec<Statement>)> = constants
            .into_iter()
            .map(|constant| {
                let mut pattern = canon(&t.pat);
                specialize_block(&mut pattern, &FxHashMap::from_iter([(param.clone(), RValue::Literal(constant.clone()))]));
                let pattern = canonical::detached(pattern, true);
                (constant, pattern)
            })
            .collect();
        for (index, (constant, pattern)) in patterns.iter().enumerate() {
            let shaped = match t.kind {
                TKind::Value => !pattern.is_empty() && value_leaf_shape(pattern),
                TKind::Void => !pattern.is_empty() && !block_has_return(pattern),
            };
            // One shape for two constants says nothing of the argument.
            let distinct = patterns.iter().enumerate()
                .all(|(other, (_, shape))| other == index || !crate::factor_common_tails::block_alpha_eq(pattern, shape));
            if !shaped || !distinct {
                continue;
            }
            // With the other arm gone, a local read in both may be read once,
            // which the copy then evaluates in place.
            for pattern in std::iter::once(pattern.clone()).chain(fold_site_temps(t, pattern)) {
                let (value_anchor, prefix_len) = value_anchor_of(t.kind, &pattern, None);
                let mut variant = common.target(t.kind, pattern, raw);
                variant.value_anchor = value_anchor;
                variant.prefix_len = prefix_len;
                variant.falls_off = t.falls_off;
                variant.single_valued = t.single_valued;
                variant.specializable = false;
                variant.truth_params = Vec::new();
                variant.optional_params = Vec::new();
                variant.inferred = Some((param.clone(), InferredTruth::Compared));
                variant.compared = Some(constant.clone());
                variant.evidence = true;
                variant.hosted = can_host_value(&variant);
                variants.push(variant);
            }
        }
    }
    variants
}

/// The constants `pattern` compares `param` with, if it reads it for nothing
/// else. A flag compared with zero alone is one or zero.
fn compared_constants(pattern: &[Statement], param: &RcLocal) -> Option<Vec<Literal>> {
    let mut constants: Vec<Literal> = Vec::new();
    let reads = compared_reads(pattern, param, &mut constants);
    if reads == 0 || reads != count_local_reads(pattern, param) || constants.len() > MAX_CONSTANTS {
        return None;
    }
    if let [Literal::Number(zero)] = constants.as_slice()
        && *zero == 0.0
    {
        constants.push(Literal::Number(1.0));
    }
    Some(constants)
}

fn compared_reads(stmts: &[Statement], param: &RcLocal, constants: &mut Vec<Literal>) -> usize {
    fn in_value(value: &RValue, param: &RcLocal, constants: &mut Vec<Literal>) -> usize {
        if matches!(value, RValue::Closure(_)) {
            return 0;
        }
        if let RValue::Binary(binary) = value
            && matches!(binary.operation, BinaryOperation::Equal | BinaryOperation::NotEqual)
            && let (RValue::Local(local), RValue::Literal(constant @ (Literal::Number(_) | Literal::String(_))))
                | (RValue::Literal(constant @ (Literal::Number(_) | Literal::String(_))), RValue::Local(local)) =
                (binary.left.as_ref(), binary.right.as_ref())
            && local == param
        {
            if !constants.contains(constant) {
                constants.push(constant.clone());
            }
            return 1;
        }
        let mut reads = 0;
        value.visit_rvalues(&mut |child| {
            reads += in_value(child, param, constants);
            true
        });
        reads
    }
    let mut reads = 0;
    for statement in stmts {
        visit_stmt_rvalues(statement, &mut |value| {
            reads += in_value(value, param, constants);
            true
        });
        for block in nested_blocks(statement) {
            reads += compared_reads(&block.lock().0, param, constants);
        }
    }
    reads
}
