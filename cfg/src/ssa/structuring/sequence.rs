//! Merge two adjacent tests while preserving short-circuit destinations,
//! branch arguments and the conditional evaluation of the second operand.
//! The proposal records the exact edges inspected on the unchanged graph.

use ast::{Reduce, UnaryOperation};
use petgraph::{
    stable_graph::{EdgeIndex, NodeIndex},
    visit::EdgeRef,
};
use rustc_hash::FxHashMap;

use super::{Function, skip_over_node};

#[derive(Debug)]
pub struct ConditionalSequencePattern {
    first_node: NodeIndex,
    second_node: NodeIndex,
    first_short: EdgeIndex,
    second_short: EdgeIndex,
    continuation: EdgeIndex,
    assign: bool,
    inverted: bool,
    final_condition: ast::RValue,
}

type Arguments = [(ast::RcLocal, ast::RValue)];

/// The unique destination and its last incoming value. Repeated keys
/// on a hand-built edge use the same last-value rule as the keyed view.
pub(super) fn sole_argument(arguments: &Arguments) -> Option<(&ast::RcLocal, &ast::RValue)> {
    let ((key, value), rest) = arguments.split_last()?;
    rest.iter()
        .all(|(other, _)| other == key)
        .then_some((key, value))
}

/// Each destination on the second edge must carry its value from the first.
/// Test short rows without building a table. The wide case
/// bounds the work for branches carrying a large phi row.
fn arguments_agree(first: &Arguments, second: &Arguments) -> bool {
    if first.len().min(second.len()) <= 4 {
        second.iter().all(|(key, value)| {
            first
                .iter()
                .rev()
                .find(|(other, _)| other == key)
                .is_some_and(|(_, found)| found == value)
        })
    } else {
        let by_key: FxHashMap<_, _> = first.iter().map(|(key, value)| (key, value)).collect();
        second
            .iter()
            .all(|(key, value)| by_key.get(key).is_some_and(|&found| found == value))
    }
}

/// The second condition can be used directly, or can be the one value
/// this block computes and then tests. A parallel store or a write to a
/// captured cell would become observable on the skipped path.
fn conditional_operand<'a>(
    block: &'a ast::Block,
    first: &Arguments,
    second: &Arguments,
    captured: &impl Fn(&ast::RcLocal) -> bool,
) -> Option<(&'a ast::RValue, bool)> {
    match &block.0[..] {
        [ast::Statement::If(test)] if arguments_agree(first, second) => {
            Some((&test.condition, false))
        }
        [ast::Statement::Assign(assign), ast::Statement::If(test)] => {
            let [ast::LValue::Local(written)] = &assign.left[..] else {
                return None;
            };
            let [value] = &assign.right[..] else {
                return None;
            };
            if assign.compound
                || test.condition.as_local() != Some(written)
                || captured(written)
                || assign.reads_own_target()
            {
                return None;
            }
            if !first.is_empty() || !second.is_empty() {
                let (parameter, _) = sole_argument(first)?;
                let [(other, ast::RValue::Local(source))] = second else {
                    return None;
                };
                if parameter != other || written != source {
                    return None;
                }
            }
            Some((value, true))
        }
        _ => None,
    }
}

pub(super) fn match_conditional_sequence(
    function: &Function,
    node: NodeIndex,
    captured: &impl Fn(&ast::RcLocal) -> bool,
) -> Option<ConditionalSequencePattern> {
    let first = &function.block(node)?.last()?.as_if()?.condition;
    let (yes, no) = function.conditional_edges(node)?;
    for (enter, short, enter_if_true) in [(yes, no, true), (no, yes, false)] {
        let next = enter.target();
        if !enter.weight().arguments.is_empty()
            || function.entry() == &Some(next)
            || function.predecessor_blocks(next).nth(1).is_some()
        {
            continue;
        }
        let Some((yes, no)) = function.conditional_edges(next) else {
            continue;
        };
        // A structural diamond has one short edge and one continuation.
        // Filtering by argument compatibility first can hide a second edge.
        let (skip, continuation, skip_if_true) = match (
            yes.target() == short.target(),
            no.target() == short.target(),
        ) {
            (true, false) => (yes, no, true),
            (false, true) => (no, yes, false),
            _ => continue,
        };
        let Some((second, assign)) = conditional_operand(
            function.block(next)?,
            &short.weight().arguments,
            &skip.weight().arguments,
            captured,
        ) else {
            continue;
        };

        // An OR skips on true and an AND skips on false. If the first
        // test enters on that same truth value, negate its operand and
        // invert the resulting test so its original edge labels still fit.
        let inverted = enter_if_true == skip_if_true;
        let left = if inverted {
            ast::Unary::new(first.clone(), UnaryOperation::Not).into()
        } else {
            first.clone()
        };
        let op = if skip_if_true {
            ast::BinaryOperation::Or
        } else {
            ast::BinaryOperation::And
        };
        return Some(ConditionalSequencePattern {
            first_node: node,
            second_node: next,
            first_short: short.id(),
            second_short: skip.id(),
            continuation: continuation.id(),
            assign,
            inverted,
            final_condition: ast::Binary::new(left, second.clone(), op).into(),
        });
    }
    None
}

/// Combining the two tests leaves only one edge to the short target.
/// Keep its earlier value unless the new expression itself accounts for
/// the difference. For example, a shared phi carrying a literal true on
/// the first edge must not be overwritten with an unrelated later local
/// (QuickTeleport's isGroundHit).
pub(super) fn apply_conditional_sequence(
    function: &mut Function,
    pattern: ConditionalSequencePattern,
) -> bool {
    let (first, second) = function
        .graph_mut()
        .index_twice_mut(pattern.first_short, pattern.second_short);
    let left = pattern.final_condition.as_binary().unwrap().left.as_ref();
    // This rewrite previously used find, so for a duplicated destination
    // the *first* row wins here, even though matching uses its last value.
    let wide = (first.arguments.len().min(second.arguments.len()) > 4).then(|| {
        second
            .arguments
            .iter()
            .rev()
            .map(|entry| (&entry.0, entry))
            .collect::<FxHashMap<_, _>>()
    });
    let replacement = |key: &ast::RcLocal| match &wide {
        Some(by_key) => by_key.get(key).copied(),
        None => second.arguments.iter().find(|(other, _)| other == key),
    };
    if first.arguments.iter().any(|(key, value)| {
        replacement(key).is_some_and(|(_, later)| later != value && left != value)
    }) {
        return false;
    }
    for arg in &mut first.arguments {
        if let Some(new_arg) = replacement(&arg.0) {
            *arg = new_arg.clone();
        }
    }

    assert!(skip_over_node(
        function,
        pattern.first_node,
        pattern.continuation
    ));
    let mut removed = function.remove_block(pattern.second_node).unwrap();
    if pattern.assign {
        removed[0].as_assign_mut().unwrap().right[0] = pattern.final_condition.reduce();
    } else {
        let test = removed.last_mut().unwrap().as_if_mut().unwrap();
        test.condition = pattern.final_condition.reduce_condition();
    }
    if pattern.inverted {
        let test = removed.last_mut().unwrap().as_if_mut().unwrap();
        test.condition =
            ast::Unary::new(test.condition.clone(), UnaryOperation::Not).reduce_condition();
    }
    let block = function.block_mut(pattern.first_node).unwrap();
    block.pop();
    block.extend(removed.0);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{BlockEdge, BranchType};
    use itertools::Itertools;
    fn two_conditions() -> (Function, [NodeIndex; 4], ast::RcLocal) {
        let mut f = Function::new(0);
        let [first, second, short, other] = std::array::from_fn(|_| f.new_block());
        let test = ast::RcLocal::default();
        f.set_entry(first);
        for (node, condition) in [(first, ast::RcLocal::default()), (second, test.clone())] {
            f.block_mut(node).unwrap().push(
                ast::If::new(condition.into(), Default::default(), Default::default()).into(),
            );
        }
        f.set_edges(
            first,
            vec![
                (second, BlockEdge::new(BranchType::Then)),
                (short, BlockEdge::new(BranchType::Else)),
            ],
        );
        f.set_edges(
            second,
            vec![
                (other, BlockEdge::new(BranchType::Then)),
                (short, BlockEdge::new(BranchType::Else)),
            ],
        );
        (f, [first, second, short, other], test)
    }

    #[test]
    fn short_circuit_may_not_hoist_the_other_target_of_a_guarded_assignment() {
        let (mut f, [first, second, ..], tested) = two_conditions();
        let assign = ast::Assign::new(
            vec![tested.into(), ast::Global::from("published").into()],
            vec![ast::Call::new(ast::Global::from("read").into(), vec![]).into()],
        );
        f.block_mut(second).unwrap().insert(0, assign.into());
        // On the short path even overwriting the global with nil is observable.
        assert!(match_conditional_sequence(&f, first, &|_| false).is_none());
    }

    #[test]
    fn short_circuit_requires_one_distinct_continuation_before_matching_arguments() {
        let (mut f, [first, second, short, ..], tested) = two_conditions();
        // Filtering by argument shape before testing uniqueness could select
        // a single edge even though both arms lead to the same destination.
        f.set_edges(
            second,
            vec![
                (short, BlockEdge::new(BranchType::Then)),
                (
                    short,
                    BlockEdge {
                        branch_type: BranchType::Else,
                        arguments: vec![(tested, ast::Literal::Nil.into())],
                    },
                ),
            ],
        );
        assert!(match_conditional_sequence(&f, first, &|_| false).is_none());
    }

    #[test]
    fn short_circuit_preserves_destination_and_conditional_reads_in_all_four_orientations() {
        fn eval(expr: &ast::RValue, read: &mut impl FnMut(&ast::RcLocal) -> bool) -> bool {
            use ast::{BinaryOperation as Op, RValue};
            match expr {
                RValue::Local(key) => read(key),
                RValue::Unary(op) if op.operation == UnaryOperation::Not => !eval(&op.value, read),
                RValue::Binary(op) if op.operation == Op::Or => {
                    eval(&op.left, read) || eval(&op.right, read)
                }
                RValue::Binary(op) if op.operation == Op::And => {
                    eval(&op.left, read) && eval(&op.right, read)
                }
                _ => panic!("unexpected condition {expr:?}"),
            }
        }
        let bits = [false, true];
        for (enter, skip, store) in itertools::iproduct!(bits, bits, bits) {
            let (mut f, [first, second, short, other], tested) = two_conditions();
            let a = f.block(first).unwrap()[0]
                .as_if()
                .unwrap()
                .condition
                .as_local()
                .unwrap()
                .clone();
            let b = if store {
                ast::RcLocal::default()
            } else {
                tested.clone()
            };
            if store {
                let definition =
                    ast::Assign::new(vec![tested.clone().into()], vec![b.clone().into()]);
                f.block_mut(second).unwrap().insert(0, definition.into());
            }
            for (node, yes, no) in [
                (
                    first,
                    if enter { second } else { short },
                    if enter { short } else { second },
                ),
                (
                    second,
                    if skip { short } else { other },
                    if skip { other } else { short },
                ),
            ] {
                f.set_edges(
                    node,
                    vec![
                        (yes, BlockEdge::new(BranchType::Then)),
                        (no, BlockEdge::new(BranchType::Else)),
                    ],
                );
            }
            if store {
                assert!(match_conditional_sequence(&f, first, &|key| key == &tested).is_none());
            }
            let proposed = match_conditional_sequence(&f, first, &|_| false).unwrap();
            assert!(apply_conditional_sequence(&mut f, proposed));
            assert!(f.block(second).is_none());
            let block = f.block(first).unwrap();
            let (yes, no) = f.conditional_edges(first).unwrap();
            for (left, right) in itertools::iproduct!(bits, bits) {
                let mut reads = Vec::new();
                let mut saved = None;
                let mut result = None;
                for statement in block.iter() {
                    let mut read = |key: &ast::RcLocal| {
                        if key == &a {
                            reads.push(0);
                            left
                        } else if key == &b {
                            reads.push(1);
                            right
                        } else {
                            assert_eq!(key, &tested);
                            saved.unwrap()
                        }
                    };
                    match statement {
                        ast::Statement::Assign(assign) => {
                            saved = Some(eval(&assign.right[0], &mut read))
                        }
                        ast::Statement::If(branch) => {
                            result = Some(eval(&branch.condition, &mut read))
                        }
                        _ => panic!(),
                    }
                }
                let target = if result.unwrap() {
                    yes.target()
                } else {
                    no.target()
                };
                assert_eq!(
                    target,
                    if left != enter || right == skip {
                        short
                    } else {
                        other
                    }
                );
                assert_eq!(reads, if left == enter { vec![0, 1] } else { vec![0] });
            }
        }
    }

    #[test]
    fn borrowed_argument_maps_preserve_duplicate_destinations_and_match_choice() {
        let [parameter, other] = std::array::from_fn(|_| ast::RcLocal::default());
        for count in [0, 1, 3, 64] {
            let arguments: Vec<_> = (0..count)
                .map(|index| {
                    (
                        if index % 3 == 0 {
                            other.clone()
                        } else {
                            parameter.clone()
                        },
                        ast::Literal::Number(index as f64).into(),
                    )
                })
                .collect();
            let expected: FxHashMap<_, _> = arguments.iter().cloned().collect();
            let selected = sole_argument(&arguments);
            assert_eq!(selected, expected.iter().exactly_one().ok());
            let last = expected.into_iter().collect_vec();
            assert!(arguments_agree(&arguments, &last));
            assert_eq!(arguments_agree(&arguments, &arguments), count <= 1);
        }

        // A repeated destination must use the final value when checking the
        // second conditional's transport, exactly as the old owned map did.
        for matching_last in [false, true] {
            let mut function = Function::new(0);
            let [first, second, short, other] = std::array::from_fn(|_| function.new_block());
            function.set_entry(first);
            for node in [first, second] {
                function.block_mut(node).unwrap().push(
                    ast::If::new(
                        ast::RcLocal::default().into(),
                        Default::default(),
                        Default::default(),
                    )
                    .into(),
                );
            }
            let last = if matching_last { 2.0 } else { 3.0 };
            function.set_edges(
                first,
                vec![
                    (second, BlockEdge::new(BranchType::Then)),
                    (
                        short,
                        BlockEdge {
                            branch_type: BranchType::Else,
                            arguments: vec![
                                (parameter.clone(), ast::Literal::Number(1.0).into()),
                                (parameter.clone(), ast::Literal::Number(last).into()),
                            ],
                        },
                    ),
                ],
            );
            function.set_edges(
                second,
                vec![
                    (
                        short,
                        BlockEdge {
                            branch_type: BranchType::Then,
                            arguments: vec![(parameter.clone(), ast::Literal::Number(2.0).into())],
                        },
                    ),
                    (other, BlockEdge::new(BranchType::Else)),
                ],
            );
            assert_eq!(
                match_conditional_sequence(&function, first, &|_| false).is_some(),
                matching_last
            );
        }
    }

    #[test]
    fn wide_reordered_rows_move_by_binding_and_an_unrelated_difference_rejects_the_whole_merge() {
        for mismatch in [false, true] {
            let (mut f, [first, second, short, _], _) = two_conditions();
            let rows = (0..128)
                .map(|n| {
                    (
                        ast::RcLocal::default(),
                        ast::RValue::from(ast::Literal::Number(n as f64)),
                    )
                })
                .collect_vec();
            let [early, late] =
                [first, second].map(|node| f.conditional_edges(node).unwrap().1.id());
            f.graph_mut()[early].arguments = rows.clone();
            f.graph_mut()[late].arguments = rows.iter().rev().cloned().collect();
            if mismatch {
                f.graph_mut()[late].arguments[31].1 = ast::Literal::Nil.into();
            }
            let proposal = match_conditional_sequence(&f, first, &|_| false);
            assert_eq!(proposal.is_some(), !mismatch);
            if let Some(proposal) = proposal {
                assert!(apply_conditional_sequence(&mut f, proposal));
            }
            assert_eq!(f.graph()[early].arguments, rows);
            assert_eq!(f.graph().edge_endpoints(early), Some((first, short)));
            assert_eq!(f.block(second).is_some(), mismatch);
        }
    }
}
