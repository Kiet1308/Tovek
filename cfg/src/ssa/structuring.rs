use ast::{LocalRw, Reduce, UnaryOperation};

use itertools::Itertools;
use petgraph::{
    stable_graph::{EdgeIndex, NodeIndex},
    visit::{DfsPostOrder, EdgeRef, NodeIndexable},
};
use rustc_hash::FxHashMap;
use tuple::Map;

use crate::{
    block::{BlockEdge, BranchType},
    dominators::Dominators,
    function::Function,
};

#[derive(Debug)]
pub enum PatternOperator {
    And,
    Or,
}

impl From<PatternOperator> for ast::BinaryOperation {
    fn from(val: PatternOperator) -> Self {
        match val {
            PatternOperator::And => ast::BinaryOperation::And,
            PatternOperator::Or => ast::BinaryOperation::Or,
        }
    }
}

#[derive(Debug)]
pub struct ConditionalAssignmentPattern {
    assigner: NodeIndex,
    next: NodeIndex,
    tested_local: ast::RcLocal,
    assigned_local: ast::RcLocal,
    assigned_value: ast::RValue,
    parameter: ast::RcLocal,
    operator: PatternOperator,
}

type ConditionalSequenceConfiguration = (bool, bool);

#[derive(Debug)]
pub struct ConditionalSequencePattern {
    first_node: NodeIndex,
    second_node: NodeIndex,
    short_circuit: NodeIndex,
    assign: bool,
    inverted: bool,
    final_condition: ast::RValue,
}

#[derive(Debug)]
pub struct GenericForNextPattern {
    body_node: NodeIndex,
    res_locals: Vec<ast::RcLocal>,
    // generator is not necessarily a local in Luau
    // it is commonly something like: `generator or __get_builtin("iter")`
    generator: ast::RValue,
    state: ast::RcLocal,
    internal_control: ast::RcLocal,
}

fn simplify_condition(function: &mut Function, node: NodeIndex) -> bool {
    let block = function.block_mut(node).unwrap();
    if let Some(if_stat) = block.last_mut().and_then(|s| s.as_if_mut()) {
        if let Some(unary) = if_stat.condition.as_unary()
            && unary.operation == UnaryOperation::Not
        {
            if_stat.condition = *unary.value.clone();
            let (then_edge, else_edge) = function.conditional_edges(node).unwrap().map(|e| e.id());
            let (then_edge, else_edge) = function.graph_mut().index_twice_mut(then_edge, else_edge);
            then_edge.branch_type = BranchType::Else;
            else_edge.branch_type = BranchType::Then;
            return true;
        } else if let Some(binary) = if_stat.condition.as_binary() {
            if binary.left.as_literal().is_some() && binary.right.as_literal().is_none() {
                if_stat.condition = ast::Binary::new(
                    *binary.right.clone(),
                    *binary.left.clone(),
                    match binary.operation {
                        ast::BinaryOperation::Equal => ast::BinaryOperation::Equal,
                        ast::BinaryOperation::NotEqual => ast::BinaryOperation::NotEqual,
                        ast::BinaryOperation::LessThan => ast::BinaryOperation::GreaterThan,
                        ast::BinaryOperation::LessThanOrEqual => {
                            ast::BinaryOperation::GreaterThanOrEqual
                        }
                        ast::BinaryOperation::GreaterThan => ast::BinaryOperation::LessThan,
                        ast::BinaryOperation::GreaterThanOrEqual => {
                            ast::BinaryOperation::LessThanOrEqual
                        }
                        _ => return false,
                    },
                )
                .into();
                return true;
            }
        }
    }
    false
}

fn single_assign(block: &ast::Block) -> Option<&ast::Assign> {
    if block.len() == 1
        && let Some(assign) = block.last().unwrap().as_assign()
        && assign.left.len() == 1
    {
        Some(assign)
    } else {
        None
    }
}

/// Match edge transports without cloning their expression trees. Collecting
/// into a map preserves the original distinct-key count and last-value-wins
/// behavior even for hand-built edges with repeated destinations.
fn argument_refs(arguments: &[(ast::RcLocal, ast::RValue)]) -> FxHashMap<&ast::RcLocal, &ast::RValue> {
    arguments.iter().map(|(local, value)| (local, value)).collect()
}

fn match_conditional_sequence(
    function: &Function,
    node: NodeIndex,
    captured: &impl Fn(&ast::RcLocal) -> bool,
) -> Option<ConditionalSequencePattern> {
    // TODO: check if len() == 1?
    let block = function.block(node).unwrap();
    if let Some(r#if) = block.last().and_then(|s| s.as_if()) {
        let first_condition = &r#if.condition;
        let test_pattern = |second_conditional, other, other_args: &[(ast::RcLocal, ast::RValue)]| {
            let second_block = function.block(second_conditional).unwrap();
            if second_block.len() <= 2
                && let Some(second_conditional_if) = second_block.last().and_then(|s| s.as_if())
            {
                let other_args = argument_refs(other_args);
                let second_conditional_successors = function.edges(second_conditional).collect_vec();
                if second_conditional_successors.len() == 2
                    && let Ok(edge_to_other) = second_conditional_successors
                        .iter()
                        .filter(|&s| {
                            s.target() == other
                                && s.weight()
                                    .arguments
                                    .iter()
                                    .all(|(p, _)| other_args.contains_key(p))
                        })
                        .exactly_one()
                {
                    if second_block.len() == 2 {
                        if let ast::Statement::Assign(assign) = &second_block[0] {
                            // Ordinary SSA definitions cannot be read on the
                            // skipped path except through the checked phi edge.
                            // Captured versions share storage: hoisting this
                            // write would change the cell even when skipped.
                            let values_written = assign.values_written();
                            if values_written.len() == 1
                                && !captured(values_written[0])
                                && !assign.reads_own_target()
                                && second_conditional_if.condition
                                    == values_written[0].clone().into()
                            {
                                let valid = if other_args.len() == 1
                                    && let Ok((_, ast::RValue::Local(local))) =
                                        edge_to_other.weight().arguments.iter().exactly_one()
                                    && local == values_written[0]
                                {
                                    true
                                } else {
                                    other_args.is_empty()
                                };
                                if valid {
                                    assert!(assign.right.len() == 1);
                                    return Some((assign.right[0].clone(), true));
                                }
                            }
                        }
                        return None;
                    } else if second_block.len() == 1
                        && edge_to_other
                            .weight()
                            .arguments
                            .iter()
                            .all(|(k, v)| other_args.get(k).is_some_and(|rv| *rv == v))
                    {
                        return Some((second_conditional_if.condition.clone(), false));
                    }
                }
            }
            None
        };
        let first_terminator = function.conditional_edges(node).unwrap();
        let (then_edge, else_edge) = first_terminator;
        if function.predecessor_blocks(then_edge.target()).count() == 1
            && then_edge.weight().arguments.is_empty()
            && let Some((second_condition, assign)) =
                test_pattern(then_edge.target(), else_edge.target(), &else_edge.weight().arguments)
        {
            let second_terminator = function.conditional_edges(then_edge.target()).unwrap();
            if second_terminator.0.target() == else_edge.target() {
                Some(ConditionalSequencePattern {
                    first_node: node,
                    second_node: then_edge.target(),
                    short_circuit: else_edge.target(),
                    assign,
                    inverted: true,
                    final_condition: ast::Binary::new(
                        ast::Unary::new(first_condition.clone(), ast::UnaryOperation::Not).into(),
                        second_condition,
                        ast::BinaryOperation::Or,
                    )
                    .into(),
                })
            } else {
                Some(ConditionalSequencePattern {
                    first_node: node,
                    second_node: then_edge.target(),
                    short_circuit: else_edge.target(),
                    assign,
                    inverted: false,
                    final_condition: ast::Binary::new(
                        first_condition.clone(),
                        second_condition,
                        ast::BinaryOperation::And,
                    )
                    .into(),
                })
            }
        } else if function.predecessor_blocks(else_edge.target()).count() == 1
            && else_edge.weight().arguments.is_empty()
            && let Some((second_condition, assign)) =
                test_pattern(else_edge.target(), then_edge.target(), &then_edge.weight().arguments)
        {
            let second_terminator = function.conditional_edges(else_edge.target()).unwrap();
            if first_terminator.0.target() == second_terminator.0.target() {
                Some(ConditionalSequencePattern {
                    first_node: node,
                    second_node: else_edge.target(),
                    short_circuit: then_edge.target(),
                    assign,
                    inverted: false,
                    final_condition: ast::Binary::new(
                        first_condition.clone(),
                        second_condition,
                        ast::BinaryOperation::Or,
                    )
                    .into(),
                })
            } else {
                Some(ConditionalSequencePattern {
                    first_node: node,
                    second_node: else_edge.target(),
                    short_circuit: then_edge.target(),
                    assign,
                    inverted: true,
                    final_condition: ast::Binary::new(
                        ast::Unary::new(first_condition.clone(), ast::UnaryOperation::Not).into(),
                        second_condition,
                        ast::BinaryOperation::And,
                    )
                    .into(),
                })
            }
        } else {
            None
        }
    } else {
        None
    }
}

pub fn structure_conditionals(function: &mut Function, captured: &impl Fn(&ast::RcLocal) -> bool) -> bool {
    structure_conditionals_with_changes(function, captured).changed
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConditionalChanges {
    /// Any rewrite: preserves the existing outer fixed-point termination rule.
    pub changed: bool,
    /// A rewrite may have changed graph adjacency, invalidating dominators.
    pub topology_changed: bool,
}

pub fn structure_conditionals_with_changes(function: &mut Function, captured: &impl Fn(&ast::RcLocal) -> bool) -> ConditionalChanges {
    let mut did_structure = false;
    let mut topology_changed = false;
    // TODO: does this need to be in dfs post order?
    let mut dfs = DfsPostOrder::new(function.graph(), function.entry().unwrap());
    while let Some(node) = dfs.next(function.graph()) {
        if simplify_condition(function, node) {
            did_structure = true;
        }
        if structure_bool_conditional(function, node, captured) {
            did_structure = true;
            topology_changed = true;
        }

        if let Some(pattern) = match_conditional_sequence(function, node, captured)
            // TODO: can we continue?
            && &Some(pattern.second_node) != function.entry()
        {
            let second_to_sc_edges = function
                .edges(pattern.second_node)
                .filter(|e| e.target() == pattern.short_circuit)
                .collect::<Vec<_>>();
            assert!(second_to_sc_edges.len() == 1);
            let second_to_sc_args = second_to_sc_edges[0].weight().arguments.clone();
            let first_to_sc_edges = function
                .edges(pattern.first_node)
                .filter(|e| e.target() == pattern.short_circuit)
                .collect::<Vec<_>>();
            assert!(first_to_sc_edges.len() == 1);
            let first_to_sc_edge = first_to_sc_edges[0].id();
            // Merging `first` and `second` collapses both of their edges to the
            // short-circuit node into a single edge, so the merged edge can only
            // carry ONE set of arguments. The rewrite below overwrites `first`'s
            // arguments with `second`'s. That is only sound when `first`'s value
            // for a shared parameter is the same as `second`'s (a genuine
            // short-circuit) — otherwise `first` carried a *distinct* early-exit
            // result that would be silently destroyed.
            //
            // The signature of such a distinct early exit is a constant literal
            // on `first`'s edge that differs from `second`'s value, e.g.
            // `if (A or B) then return true` lifts to `first -> sc(X = true)`
            // while the fall-through computes `X = CanCollide and ...`. Clobbering
            // `X = true` turns `(A or B) or rest` into `not (A or B) and rest`
            // (observed: QuickTeleport `isGroundHit` excluding floor-hitbox parts).
            // When that happens, bail out and leave the conditional for
            // `structure_bool_conditional` / `make_bool_conditional`, which
            // reconstruct it as a correct `or`/`and`.
            let clobber_destroys_value = function
                .graph()
                .edge_weight(first_to_sc_edge)
                .unwrap()
                .arguments
                .iter()
                .any(|(k, v)| {
                    second_to_sc_args
                            .iter()
                            .find(|(k2, _)| k2 == k)
                            .is_some_and(|(_, v2)| v2 != v)
                        // The only differing value an and/or merge can retain
                        // is its own short-circuit operand. An unrelated local
                        // is just as observable as a differing literal.
                        && pattern.final_condition.as_binary()
                            .is_none_or(|binary| binary.left.as_ref() != v)
                });
            if !clobber_destroys_value {
                for arg in &mut function
                    .graph_mut()
                    .edge_weight_mut(first_to_sc_edge)
                    .unwrap()
                    .arguments
                {
                    if let Some(new_arg) = second_to_sc_args.iter().find(|(k, _)| k == &arg.0) {
                        *arg = new_arg.clone();
                    }
                }

                let second_terminator = function.conditional_edges(pattern.second_node).unwrap();
                let other_edge = if second_terminator.0.target() == pattern.short_circuit {
                    second_terminator.1
                } else {
                    second_terminator.0
                };
                let other_edge = other_edge.id();
                assert!(skip_over_node(function, pattern.first_node, other_edge));

                let mut removed_block = function.remove_block(pattern.second_node).unwrap();
                let first_node = pattern.first_node;
                if pattern.assign {
                    let assign = removed_block.first_mut().unwrap().as_assign_mut().unwrap();
                    assign.right = vec![pattern.final_condition.reduce()];
                } else {
                    let removed_if = removed_block.last_mut().unwrap().as_if_mut().unwrap();
                    removed_if.condition = pattern.final_condition.reduce_condition();
                }
                if pattern.inverted {
                    let removed_if = removed_block.last_mut().unwrap().as_if_mut().unwrap();
                    // TODO: unnecessary clone?
                    removed_if.condition =
                        ast::Unary::new(removed_if.condition.clone(), UnaryOperation::Not)
                            .reduce_condition();
                }
                let first_block = function.block_mut(first_node).unwrap();
                first_block.pop();
                first_block.extend(removed_block.0);
                did_structure = true;
                topology_changed = true;
            }
        }

        if try_remove_unnecessary_condition(function, node) {
            did_structure = true;
            topology_changed = true;
        }
    }

    ConditionalChanges { changed: did_structure, topology_changed }
}

/// The value-exact `and`/`or` form of the select ending at `node`'s `if`
/// (`ast::select_value`, shared with the de-inliners).
fn make_bool_conditional(
    function: &mut Function,
    node: NodeIndex,
    then_value: ast::RValue,
    else_value: ast::RValue,
    result: &ast::RcLocal,
) -> Option<ast::RValue> {
    // A helper and its copies keep one form until they are compared.
    let copied = |value: &ast::RValue| function.globals.is_copied(ast::source_lines::value(value));
    let compared = function.inlined_elsewhere || copied(&then_value) || copied(&else_value);
    let block = function.block_mut(node).unwrap();
    let r#if = block.last_mut().unwrap().as_if_mut().unwrap();
    let roles = result.0.lock().4;
    let select = if roles.operand && !roles.copied {
        ast::select_operand
    } else if compared {
        ast::select_value
    } else {
        ast::select_value_or_expression
    };
    select(&mut r#if.condition, then_value, else_value)
}

/// The local a collapsed conditional's value is assigned to in its head. The
/// target's phi parameter itself once the collapsed blocks are all its
/// predecessors: the phi then reads only that parameter and goes. While
/// another predecessor keeps the phi, a second definition of the parameter
/// would leave SSA form, which destruction relies on: it joined a value live
/// across that definition (`c, a = a, c` after `if a then a = ... end`
/// printed as `a = c; c = a`).
fn collapsed_value_local(
    function: &Function,
    param: &ast::RcLocal,
    target: NodeIndex,
    collapsed: &[NodeIndex],
) -> ast::RcLocal {
    if function.predecessor_blocks(target).all(|predecessor| collapsed.contains(&predecessor)) {
        param.clone()
    } else {
        let local = ast::RcLocal::default();
        local.inherit_source_bindings(param);
        local
    }
}

/// `local = value`, decided on `lines`.
fn selected(local: ast::RcLocal, value: ast::RValue, lines: ast::source_lines::SourceLines) -> ast::Statement {
    let mut assign = ast::Assign::new(vec![local.into()], vec![value]);
    assign.node_origin.1 = lines;
    assign.into()
}

// TODO: `return if g then true else false` in luau?
// local a; if g then a = true else a = false end; return a -> return g and true or false
// local a; if g then a = false else a = true end; return a -> return not g
// local a; if g == 1 then a = true else a = false end; return a -> return g == 1
/// Collapses an `if` whose arms only choose the value of one phi into a
/// select (`c and x or y`) bound to a local, which the edges pass to the phi.
/// A captured version (`captured`) shares its cell with the other versions
/// of its group: an arm assigning one writes the cell that closures see. The
/// collapse drops the arm, so its write survives only where the phi it
/// feeds is a cell version too (the edge or the select then writes the
/// cell); an arm writing a cell into a plain phi is kept.
fn structure_bool_conditional(
    function: &mut Function,
    node: NodeIndex,
    captured: &impl Fn(&ast::RcLocal) -> bool,
) -> bool {
    let match_triangle = |assigner, next, next_args: &[(ast::RcLocal, ast::RValue)]| {
        if let Some(edge_to_next) = function.unconditional_edge(assigner)
            && edge_to_next.target() == next
            && let next_args = argument_refs(next_args)
            && edge_to_next.weight().arguments.iter().all(|(p, _)| next_args.contains_key(p))
            && let Some(assign) = single_assign(function.block(assigner).unwrap())
            // TODO: allow multiple unused (excl. first) locals in left
            && assign.left.len() == 1 && assign.right.len() == 1
            && let ast::LValue::Local(assigned_local) = &assign.left[0]
            // In SSA the only other use the assigned local can have is its own
            // closure's self capture, which pins the value to this block.
            && !assign.reads_own_target()
            && next_args.len() == 1 && let Ok((param, ast::RValue::Local(arg))) = edge_to_next.weight().arguments.iter().exactly_one()
            && arg == assigned_local
            && (!captured(assigned_local) || captured(param))
        {
            // TODO: unnecessary clone
            Some((param, assign.right[0].clone(), (*next_args[param]).clone()))
        } else {
            None
        }
    };

    if let Some(ast::Statement::If(_)) = function.block(node).unwrap().last() {
        let (then_edge, else_edge) = function.conditional_edges(node).unwrap();
        if then_edge.target() == else_edge.target() {
            if let Ok((res_local, then_value, else_value)) = then_edge
                .weight()
                .arguments
                .iter()
                .filter_map(|(p, a)| {
                    else_edge
                        .weight()
                        .arguments
                        .iter()
                        .find(|(p1, _)| p == p1)
                        .map(|(_, a1)| (p, a, a1))
                })
                .exactly_one()
            {
                // A variable the source assigns, not one value.
                if res_local.0.lock().4.assigned { return false; }
                let res_local = collapsed_value_local(function, res_local, then_edge.target(), &[node]);
                let (then_edge, else_edge) = (then_edge.id(), else_edge.id());
                // TODO: unnecessary clones
                let then_value = then_value.clone();
                let else_value = else_value.clone();

                if let Some(res) = make_bool_conditional(function, node, then_value, else_value, &res_local) {
                    function
                        .graph_mut()
                        .edge_weight_mut(then_edge)
                        .unwrap()
                        .arguments[0]
                        .1 = res_local.clone().into();
                    function
                        .graph_mut()
                        .edge_weight_mut(else_edge)
                        .unwrap()
                        .arguments[0]
                        .1 = res_local.clone().into();
                    let block = function.block_mut(node).unwrap();
                    let r#if = block.last_mut().unwrap().as_if_mut().unwrap();
                    r#if.condition = res_local.clone().into();
                    let lines = r#if.node_origin.1;
                    let pos = block.len() - 1;
                    block.insert(
                        pos,
                        selected(res_local, res, lines),
                    );
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else if then_edge.weight().arguments.is_empty()
            && function
                .predecessor_blocks(then_edge.target())
                .exactly_one()
                .is_ok()
            && let Some((res_local, then_value, else_value)) =
                match_triangle(then_edge.target(), else_edge.target(), &else_edge.weight().arguments)
        {
            let then_block = then_edge.target();
            // A variable the source assigns, not one value.
            if res_local.0.lock().4.assigned { return false; }
            let res_local = collapsed_value_local(function, res_local, else_edge.target(), &[node, then_block]);
            let (then_edge, else_edge) = (
                function.unconditional_edge(then_block).unwrap().id(),
                else_edge.id(),
            );
            if let Some(res) = make_bool_conditional(function, node, then_value, else_value, &res_local) {
                function
                    .graph_mut()
                    .edge_weight_mut(then_edge)
                    .unwrap()
                    .arguments[0]
                    .1 = res_local.clone().into();
                function
                    .graph_mut()
                    .edge_weight_mut(else_edge)
                    .unwrap()
                    .arguments[0]
                    .1 = res_local.clone().into();
                skip_over_node(function, node, then_edge);
                if function.predecessor_blocks(then_block).next().is_none() {
                    function.remove_block(then_block);
                }
                let block = function.block_mut(node).unwrap();
                let r#if = block.last_mut().unwrap().as_if_mut().unwrap();
                r#if.condition = res_local.clone().into();
                let lines = r#if.node_origin.1;
                let pos = block.len() - 1;
                block.insert(
                    pos,
                    selected(res_local, res, lines),
                );
                true
            } else {
                false
            }
        } else if else_edge.weight().arguments.is_empty()
            && function
                .predecessor_blocks(else_edge.target())
                .exactly_one()
                .is_ok()
            && let Some((res_local, else_value, then_value)) =
                match_triangle(else_edge.target(), then_edge.target(), &then_edge.weight().arguments)
        {
            let else_block = else_edge.target();
            // A variable the source assigns, not one value.
            if res_local.0.lock().4.assigned { return false; }
            let res_local = collapsed_value_local(function, res_local, then_edge.target(), &[node, else_block]);
            let (then_edge, else_edge) = (
                then_edge.id(),
                function.unconditional_edge(else_block).unwrap().id(),
            );
            if let Some(res) = make_bool_conditional(function, node, then_value, else_value, &res_local) {
                function
                    .graph_mut()
                    .edge_weight_mut(then_edge)
                    .unwrap()
                    .arguments[0]
                    .1 = res_local.clone().into();
                function
                    .graph_mut()
                    .edge_weight_mut(else_edge)
                    .unwrap()
                    .arguments[0]
                    .1 = res_local.clone().into();
                skip_over_node(function, node, else_edge);
                if function.predecessor_blocks(else_block).next().is_none() {
                    function.remove_block(else_block);
                }
                let block = function.block_mut(node).unwrap();
                let r#if = block.last_mut().unwrap().as_if_mut().unwrap();
                r#if.condition = res_local.clone().into();
                let lines = r#if.node_origin.1;
                let pos = block.len() - 1;
                block.insert(
                    pos,
                    selected(res_local, res, lines),
                );
                true
            } else {
                false
            }
        } else if function.predecessor_blocks(then_edge.target()).exactly_one().is_ok()
            && let Ok(then_next) = function.successor_blocks(then_edge.target()).exactly_one()
            && function.predecessor_blocks(else_edge.target()).exactly_one().is_ok()
            && let Ok(else_next) = function.successor_blocks(else_edge.target()).exactly_one()
            && then_next == else_next
            && let Some(then_assign) = single_assign(function.block(then_edge.target()).unwrap())
            // TODO: allow multiple unused (excl. first) locals in left
            && then_assign.left.len() == 1 && then_assign.right.len() == 1
            && let Some(else_assign) = single_assign(function.block(else_edge.target()).unwrap())
            // TODO: allow multiple unused (excl. first) locals in left
            && else_assign.left.len() == 1 && else_assign.right.len() == 1
            && let Ok((then_param, ast::RValue::Local(then_arg))) = then_edge.weight().arguments.iter().exactly_one()
            && let Ok((else_param, ast::RValue::Local(else_arg))) = else_edge.weight().arguments.iter().exactly_one()
            && then_param == else_param
            && then_assign.left[0].as_local() == Some(then_arg)
            && else_assign.left[0].as_local() == Some(else_arg)
            && (captured(then_param) || !captured(then_arg) && !captured(else_arg))
            // As in `match_triangle`: no arm may be a self-capturing closure.
            && !then_assign.reads_own_target()
            && !else_assign.reads_own_target()
        {
            // TODO: make sure then_arg and else_arg arent used outside their respective assigner blocks
            // and the arguments passed to next
            let then_value = then_assign.right[0].clone();
            let else_value = else_assign.right[0].clone();
            let then_block = then_edge.target();
            let else_block = else_edge.target();
            // A variable the source assigns, not one value.
            if then_param.0.lock().4.assigned { return false; }
            let res_local = collapsed_value_local(function, then_param, then_next, &[node, then_block, else_block]);
            let (then_edge, else_edge) = (
                function.unconditional_edge(then_block).unwrap().id(),
                function.unconditional_edge(else_block).unwrap().id(),
            );
            if let Some(res) = make_bool_conditional(function, node, then_value, else_value, &res_local) {
                function
                    .graph_mut()
                    .edge_weight_mut(then_edge)
                    .unwrap()
                    .arguments[0]
                    .1 = res_local.clone().into();
                function
                    .graph_mut()
                    .edge_weight_mut(else_edge)
                    .unwrap()
                    .arguments[0]
                    .1 = res_local.clone().into();
                skip_over_node(function, node, then_edge);
                if function.predecessor_blocks(then_block).next().is_none() {
                    function.remove_block(then_block);
                }
                skip_over_node(function, node, else_edge);
                if function.predecessor_blocks(else_block).next().is_none() {
                    function.remove_block(else_block);
                }
                let block = function.block_mut(node).unwrap();
                let r#if = block.last_mut().unwrap().as_if_mut().unwrap();
                r#if.condition = res_local.clone().into();
                let lines = r#if.node_origin.1;
                let pos = block.len() - 1;
                block.insert(
                    pos,
                    selected(res_local, res, lines),
                );
                true
            } else {
                false
            }
        } else {
            false
        }
    } else {
        false
    }
    //todo!();
}

/// Redirect each eligible `before -> skip` edge through the selected
/// `skip -> after` edge. Concatenating the two lists preserves the exact
/// parameter sequence of the latter iff the first list is empty. In
/// particular never discard a value on one arm of a parallel branch.
fn skip_over_node(function: &mut Function, before: NodeIndex, outgoing: EdgeIndex) -> bool {
    let (skip, after) = function.graph().edge_endpoints(outgoing).unwrap();
    let mut edges = function.successor_blocks(before).detach();
    let mut changed = false;
    while let Some((incoming, target)) = edges.next(function.graph()) {
        if target != skip || !function.graph()[incoming].arguments.is_empty() {
            continue;
        }
        // The cursor has advanced. Reattach at the head, leaving every
        // unvisited edge (including another edge to `skip`) in place.
        let arguments = function.graph()[outgoing].arguments.clone();
        let mut edge = function.graph_mut().remove_edge(incoming).unwrap();
        edge.arguments = arguments;
        function.graph_mut().add_edge(before, after, edge);
        changed = true;
    }
    changed
}

fn try_remove_unnecessary_condition(function: &mut Function, node: NodeIndex) -> bool {
    let block = function.block(node).unwrap();
    if !block.is_empty()
        && block.last().unwrap().as_if().is_some()
        && let Some((then_edge, else_edge)) = function.conditional_edges(node)
        && then_edge.target() == else_edge.target()
        && then_edge.weight().arguments == else_edge.weight().arguments
    {
        let target = then_edge.target();
        function.usages = None;
        // TODO: check if this works (+ restructuring/src/jump.rs)
        let cond = function
            .block_mut(node)
            .unwrap()
            .pop()
            .unwrap()
            .into_if()
            .unwrap()
            .condition;
        let new_stat = match cond {
            ast::RValue::Call(call) => Some(call.into()),
            ast::RValue::MethodCall(method_call) => Some(method_call.into()),
            // Keep the condition as `local _ = cond` unless it is provably total:
            // a relational/arithmetic/index/length condition still RAISES on a type
            // mismatch even with no side effect, and dropping it loses that error
            // (C11). `is_total_pure` is stricter than `!has_side_effects()`.
            cond if !ast::is_total_pure(&cond) => Some(
                ast::Assign {
                    node_origin: Default::default(),
                    left: vec![ast::RcLocal::default().into()],
                    right: vec![cond],
                    prefix: true,
                    parallel: false, compound: false,
                }
                .into(),
            ),
            _ => None,
        };
        function.block_mut(node).unwrap().extend(new_stat);
        // Keep the first outgoing edge's exact expressions and origins.
        // Removal order also determines the next stable edge index.
        let [first, second] = {
            let mut edges = function.edges(node);
            std::array::from_fn(|_| edges.next().unwrap().id())
        };
        let graph = function.graph_mut();
        let mut kept = graph.remove_edge(first).unwrap();
        graph.remove_edge(second).unwrap();
        kept.branch_type = BranchType::Unconditional;
        graph.add_edge(node, target, kept);
        true
    } else {
        false
    }
}

// TODO: same as in structurer
fn is_for_next(function: &Function, node: NodeIndex) -> bool {
    function
        .block(node)
        .unwrap()
        .first()
        .map(|s| {
            matches!(
                s,
                ast::Statement::GenericForNext(_) | ast::Statement::NumForNext(_)
            )
        })
        .unwrap_or(false)
}

fn is_for_body_edge(function: &Function, before: NodeIndex, body: NodeIndex) -> bool {
    function
        .block(before)
        .and_then(|block| block.first())
        .is_some_and(|statement| matches!(statement, ast::Statement::GenericForNext(_) | ast::Statement::NumForNext(_)))
        && function.edges(before).any(|edge| edge.target() == body && edge.weight().branch_type == BranchType::Then)
}

// TODO: REFACTOR: same as match_jump in restructure, maybe can use some common code?
// TODO: STYLE: rename to merge_blocks or something
/// Whether `node` joins a loop's own exit with an exit from inside its body
/// (a `break`): one predecessor is a loop header dominating another.
fn joins_loop_exits(function: &Function, dominators: &Dominators, node: NodeIndex) -> bool {
    let dominated_by = |node: NodeIndex, by: NodeIndex| {
        dominators.dominators(node).is_some_and(|mut chain| chain.any(|dominator| dominator == by))
    };
    let predecessors = || function.predecessor_blocks(node);
    predecessors().any(|header| {
        function.predecessor_blocks(header).any(|latch| dominated_by(latch, header))
            && predecessors().any(|exit| exit != header && dominated_by(exit, header))
    })
}

/// `dominators` are those of `function`; missing, they are computed when first
/// asked for. Until then only the entry took in blocks it alone leads to, which
/// leaves dominance between the other blocks as it was.
pub fn structure_jumps(function: &mut Function, dominators: &mut Option<Dominators>) -> bool {
    fn known<'a>(function: &Function, dominators: &'a mut Option<Dominators>) -> &'a Dominators {
        dominators.get_or_insert_with(|| {
            let _timer = ast::prof::Timer::new(&ast::prof::F_SIMPLE_FAST);
            Dominators::new(function.graph(), function.entry().unwrap())
        })
    }
    let mut did_structure = false;
    // This pass only removes nodes. Scan the initial bound in stable
    // index order and reuse one predecessor snapshot across rewrites.
    let mut predecessors = Vec::new();
    for index in 0..function.graph().node_bound() {
        let node = NodeIndex::new(index);
        if function.block(node).is_some()
            && let Some(jump) = function.unconditional_edge(node)
            && let jump_target = jump.target()
            && jump_target != node
            && !is_for_next(function, jump_target)
        {
            let jump_edge = jump.id();
            let block = function.block(node).unwrap();
            // TODO: block_is_no_op?
            // An empty join of a loop's exits passing values on (`a, c = c, a`
            // or `local n = 0` after `for ... if x then break end end`, folded
            // into the next phi) holds the copies once; skipped, both the
            // `break` and the loop's own exit would carry them, which no
            // structure can place.
            let shared_transfer = block.is_empty() && !jump.weight().arguments.is_empty()
                && function.predecessor_blocks(node).nth(1).is_some()
                && joins_loop_exits(function, known(function, dominators), node);
            if block.is_empty() && !shared_transfer {
                let mut remove = true;
                predecessors.clear();
                predecessors.extend(function.predecessor_blocks(node));
                for &pred in &predecessors {
                    known(function, dominators);
                    // An empty block immediately after FORGLOOP/FORNLOOP is the
                    // compiler's unconditional-break body.  Collapsing it
                    // rewires the Then arm to the follow block and erases the
                    // source-level `break` port before provenance-aware loop
                    // structuring sees it.  Keep this adapter intact; the
                    // region pass will consume it as a body-side break.
                    let did = if is_for_body_edge(function, pred, node) {
                        false
                    } else {
                        skip_over_node(function, pred, jump_edge)
                            | try_remove_unnecessary_condition(function, pred)
                    };
                    if did {
                        did_structure = true;
                    }
                    remove &= did;
                }
                if remove && function.entry() != &Some(node) {
                    function.remove_block(node);
                    continue;
                }
            }
            if function.predecessor_blocks(jump_target).count() == 1
                // TODO: remove args or smthn idk
                && function.graph().edge_weight(jump_edge).unwrap().arguments.is_empty()
                // The entry dominates whatever it leads to.
                && (function.entry() == &Some(node)
                    || known(function, dominators)
                        .dominators(jump_target)
                        .map(|mut d| d.contains(&node))
                        .unwrap_or(false))
            {
                // assert!(function.graph().edge_weight(jump_edge).unwrap().arguments.is_empty());
                let edges = function.remove_edges(jump_target);
                let body = function.remove_block(jump_target).unwrap();
                if &Some(jump_target) == function.entry() {
                    function.set_entry(node);
                }
                let block = function.block_mut(node).unwrap();
                let offset = block.len();
                if block.is_empty() { *block = body; } else { block.extend(body.0); }
                if let Some(usages) = &mut function.usages { usages.merge(jump_target, node, offset); }
                function.set_edges(node, edges);
                did_structure = true;
            }
        }
    }
    did_structure
}

#[cfg(test)]
mod tests {
    use super::make_bool_conditional;
    use crate::function::Function;
    use ast::{
        Binary, BinaryOperation, Block, If, Literal, Local, RValue, RcLocal, Unary, UnaryOperation,
    };

    fn rclocal(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    // RcLocal identity is keyed on a creation-order id copied by Clone, so the
    // condition and the then-value must reference the *same* RcLocal instances
    // (as they do in real SSA) for structural equality to hold — hence `lv`
    // clones a shared local rather than minting a fresh one.
    fn lv(local: &RcLocal) -> RValue {
        RValue::Local(local.clone())
    }

    fn and(left: RValue, right: RValue) -> RValue {
        Binary::new(left, right, BinaryOperation::And).into()
    }

    fn not(value: RValue) -> RValue {
        Unary::new(value, UnaryOperation::Not).into()
    }

    // Build a one-block function whose block ends in `if <condition>`, run
    // make_bool_conditional, and return the rendered result expression (if any).
    fn run(condition: RValue, then_value: RValue, else_value: RValue) -> Option<String> {
        let mut function = Function::new(0);
        let node = function.new_block();
        *function.block_mut(node).unwrap() =
            Block(vec![
                If::new(condition, Block::default(), Block::default()).into()
            ]);
        function.set_entry(node);
        make_bool_conditional(&mut function, node, then_value, else_value, &ast::RcLocal::default()).map(|r| r.to_string())
    }

    // The boolean-reduction bug this fix targets: when the then-value is the whole
    // `and`-chain condition, the legacy path only matched the chain's right operand
    // (v2), so this produced `not (v0 and v1 and v2) and X or (v0 and v1 and v2)`
    // (or, with a non-truthy else, was not transformed at all). It must now collapse
    // to the clean `(v0 and v1 and v2) or else`.
    #[test]
    fn whole_and_chain_collapses_with_non_truthy_else() {
        let (v0, v1, v2, d) = (rclocal("v0"), rclocal("v1"), rclocal("v2"), rclocal("d"));
        let chain = || and(and(lv(&v0), lv(&v1)), lv(&v2));
        assert_eq!(
            run(chain(), chain(), lv(&d)),
            Some("v0 and v1 and v2 or d".to_string())
        );
    }

    #[test]
    fn whole_and_chain_collapses_with_truthy_else() {
        let (v0, v1, v2) = (rclocal("v0"), rclocal("v1"), rclocal("v2"));
        let chain = || and(and(lv(&v0), lv(&v1)), lv(&v2));
        let x: RValue = Literal::String(b"X".to_vec()).into();
        assert_eq!(
            run(chain(), chain(), x),
            Some("v0 and v1 and v2 or \"X\"".to_string())
        );
    }

    // Using the raw condition (not reduce_condition) keeps De Morgan chains clean:
    // `(not a and not b) or d` reduces to `not (a or b) or d`, not the verbose
    // `not (a or b or (a or b)) or d` an `X and X` collapse would leave behind.
    #[test]
    fn de_morgan_chain_stays_clean() {
        let (a, b, d) = (rclocal("a"), rclocal("b"), rclocal("d"));
        let chain = || and(not(lv(&a)), not(lv(&b)));
        assert_eq!(
            run(chain(), chain(), lv(&d)),
            Some("not (a or b) or d".to_string())
        );
    }

    // GUARD: a side-effecting condition (a global read can fire __index) must NOT
    // collapse even when it equals the then-value — `if g then g else d` is kept,
    // because `g or d` would evaluate `g` once instead of twice.
    #[test]
    fn side_effecting_condition_does_not_collapse() {
        let d = rclocal("d");
        let glob = || RValue::Global(ast::Global::from("g"));
        assert_eq!(run(glob(), glob(), lv(&d)), None);
    }

    // The then-value unrelated to the condition (and a non-truthy else) is left
    // untransformed — the early-return must not misfire.
    #[test]
    fn unrelated_then_value_is_not_transformed() {
        let (v0, v1, v2, e, d) = (
            rclocal("v0"),
            rclocal("v1"),
            rclocal("v2"),
            rclocal("e"),
            rclocal("d"),
        );
        let chain = and(and(lv(&v0), lv(&v1)), lv(&v2));
        assert_eq!(run(chain, lv(&e), lv(&d)), None);
    }

    // A local condition is safe to reuse. Equality is deliberately kept when it
    // would be evaluated twice: `__eq` may be a metamethod with side effects or
    // a changing result, so `if a == b then a == b else e end` cannot become
    // `(a == b) or e` without changing observable behaviour.
    #[test]
    fn single_local_and_comparison_conditions_collapse() {
        let (v, d) = (rclocal("v"), rclocal("d"));
        assert_eq!(run(lv(&v), lv(&v), lv(&d)), Some("v or d".to_string()));

        let (a, b, e) = (rclocal("a"), rclocal("b"), rclocal("e"));
        let eq = || Binary::new(lv(&a), lv(&b), BinaryOperation::Equal).into();
        assert_eq!(run(eq(), eq(), lv(&e)), None);
    }

    // The expression keeps an eager snapshot instead of exposing a borrowed local.
    #[test]
    fn then_condition_and_else_all_equal_keep_logical_snapshot() {
        let v = rclocal("v");
        assert_eq!(run(lv(&v), lv(&v), lv(&v)), Some("v or v".to_string()));
    }

    // No-regression boundary: matching only the right operand (v2, not the whole
    // chain) must still go through the legacy path, not be swallowed by the
    // early-return (which fires only on whole-condition equality).
    #[test]
    fn right_operand_match_uses_legacy_path() {
        let (v0, v1, v2) = (rclocal("v0"), rclocal("v1"), rclocal("v2"));
        let chain = and(and(lv(&v0), lv(&v1)), lv(&v2));
        let x: RValue = Literal::String(b"X".to_vec()).into();
        let out = run(chain, lv(&v2), x).unwrap();
        // still references the full chain, i.e. not wrongly collapsed to `v2 or "X"`
        assert!(out.contains("v0") && out.contains("v1"));
    }

    // Symmetric case: else-value == condition -> `condition and then_value`.
    // `if (a and b) then c else (a and b)` => `a and b and c`.
    #[test]
    fn else_equals_condition_collapses_to_and() {
        let (a, b, c) = (rclocal("a"), rclocal("b"), rclocal("c"));
        let chain = || and(lv(&a), lv(&b));
        assert_eq!(
            run(chain(), lv(&c), chain()),
            Some("a and b and c".to_string())
        );
    }

    #[test]
    fn else_equals_condition_single_local() {
        let (a, x) = (rclocal("a"), rclocal("x"));
        // `if a then x else a` => `a and x` (x need not be truthy)
        assert_eq!(run(lv(&a), lv(&x), lv(&a)), Some("a and x".to_string()));
    }

    // GUARD (symmetric): a side-effecting condition equal to the else-value must
    // NOT collapse (`g and x` would read `g` once instead of twice).
    #[test]
    fn side_effecting_else_condition_does_not_collapse() {
        let x = rclocal("x");
        let glob = || RValue::Global(ast::Global::from("g"));
        assert_eq!(run(glob(), lv(&x), glob()), None);
    }
}

#[cfg(test)]
mod edge_argument_regressions {
    use super::*;

    #[test]
    fn redirect_only_empty_incoming_rows_even_with_parallel_edges_and_self_loops() {
        let local = ast::RcLocal::default();
        for count in 1..=5 {
            for mask in 0..1usize << count {
                for cycle in [false, true] {
                    let mut f = Function::new(0);
                    let [before, skip, exit] = std::array::from_fn(|_| f.new_block());
                    let after = if cycle { before } else { exit };
                    f.set_entry(before);
                    let next = BlockEdge {
                        arguments: vec![(local.clone(), ast::Literal::Number(-1.0).into())],
                        ..Default::default()
                    };
                    let outgoing = f.graph_mut().add_edge(skip, after, next);
                    let mut incoming = Vec::new();
                    for i in 0..count {
                        let mut edge = BlockEdge::new(if i % 2 == 0 { BranchType::Then } else { BranchType::Else });
                        if mask & (1 << i) != 0 {
                            edge.arguments.push((local.clone(), ast::Literal::Number(i as f64).into()));
                        }
                        incoming.push(f.graph_mut().add_edge(before, skip, edge));
                    }
                    let untouched = f.graph_mut().add_edge(before, exit, BlockEdge::default());
                    let changed = skip_over_node(&mut f, before, outgoing);
                    assert_eq!(changed, mask.count_ones() != count as u32);
                    assert_eq!(f.graph().edge_endpoints(untouched), Some((before, exit)));
                    assert_eq!(f.graph().edge_endpoints(outgoing), Some((skip, after)));
                    for (i, edge) in incoming.into_iter().enumerate() {
                        let moved = mask & (1 << i) == 0;
                        let target = if moved { after } else { skip };
                        assert_eq!(f.graph().edge_endpoints(edge), Some((before, target)));
                        let weight = &f.graph()[edge];
                        assert_eq!(weight.branch_type, if i % 2 == 0 { BranchType::Then } else { BranchType::Else });
                        let number = if moved { -1.0 } else { i as f64 };
                        assert_eq!(weight.arguments, vec![(local.clone(), ast::Literal::Number(number).into())]);
                    }
                }
            }
        }
    }

    #[test]
    fn borrowed_argument_maps_preserve_duplicate_destinations_and_match_choice() {
        let [parameter, other] = std::array::from_fn(|_| ast::RcLocal::default());
        for count in [0, 1, 3, 64] {
            let arguments: Vec<_> = (0..count).map(|index| (
                if index % 3 == 0 { other.clone() } else { parameter.clone() },
                ast::Literal::Number(index as f64).into(),
            )).collect();
            let expected: FxHashMap<_, _> = arguments.iter().cloned().collect();
            let actual = argument_refs(&arguments);
            assert_eq!(actual.len(), expected.len());
            for (local, value) in expected { assert_eq!(actual[&local], &value); }
        }

        // A repeated destination must use the final value when checking the
        // second conditional's transport, exactly as the old owned map did.
        for matching_last in [false, true] {
            let mut function = Function::new(0);
            let [first, second, short, other] = std::array::from_fn(|_| function.new_block());
            function.set_entry(first);
            for node in [first, second] {
                function.block_mut(node).unwrap().push(ast::If::new(
                    ast::RcLocal::default().into(), Default::default(), Default::default(),
                ).into());
            }
            let last = if matching_last { 2.0 } else { 3.0 };
            function.set_edges(first, vec![
                (second, BlockEdge::new(BranchType::Then)),
                (short, BlockEdge { branch_type: BranchType::Else, arguments: vec![
                    (parameter.clone(), ast::Literal::Number(1.0).into()),
                    (parameter.clone(), ast::Literal::Number(last).into()),
                ] }),
            ]);
            function.set_edges(second, vec![
                (short, BlockEdge { branch_type: BranchType::Then, arguments: vec![
                    (parameter.clone(), ast::Literal::Number(2.0).into()),
                ] }),
                (other, BlockEdge::new(BranchType::Else)),
            ]);
            assert_eq!(match_conditional_sequence(&function, first, &|_| false).is_some(), matching_last);
        }
    }

    #[test]
    fn conditional_expression_changes_preserve_dominance_until_an_edge_changes() {
        let local = ast::RcLocal::default();
        for condition in [
            ast::Unary::new(local.clone().into(), UnaryOperation::Not).into(),
            ast::Binary::new(ast::Literal::Number(1.0).into(), local.clone().into(), ast::BinaryOperation::LessThan).into(),
            ast::Literal::Boolean(true).into(),
        ] {
            let literal = matches!(condition, ast::RValue::Literal(_));
            let mut function = Function::new(0);
            let entry = function.new_block();
            let then_node = function.new_block();
            let else_node = function.new_block();
            function.set_entry(entry);
            function.block_mut(entry).unwrap().push(ast::If::new(condition, Default::default(), Default::default()).into());
            function.block_mut(then_node).unwrap().push(ast::Return::new(vec![ast::Literal::Number(1.0).into(), local.clone().into()]).into());
            function.block_mut(else_node).unwrap().push(ast::Return::new(vec![ast::Literal::Number(2.0).into(), local.clone().into()]).into());
            function.set_edges(entry, vec![(then_node, BlockEdge::new(BranchType::Then)),
                (if literal { then_node } else { else_node }, BlockEdge::new(BranchType::Else))]);
            let before = petgraph::algo::dominators::simple_fast(function.graph(), entry);
            let changes = structure_conditionals_with_changes(&mut function, &|_| false);
            assert!(changes.changed);
            assert_eq!(changes.topology_changed, literal);
            if !changes.topology_changed {
                let after = petgraph::algo::dominators::simple_fast(function.graph(), entry);
                for node in [entry, then_node, else_node] {
                    assert_eq!(before.immediate_dominator(node), after.immediate_dominator(node));
                }
                assert!(!structure_conditionals_with_changes(&mut function, &|_| false).changed);
            }
        }
    }

    #[test]
    fn review_nonliteral_edge_argument() {
        // Valid SSA: if a then t=b; if t then return 99 else return t
        //            else return x. x is not the first condition a.
        let [a, b, x, t, p] = std::array::from_fn::<_, 5, _>(|_| ast::RcLocal::default());
        let mut f = Function::new(0);
        f.parameters = vec![a.clone(), b.clone(), x.clone()];
        let first = f.new_block();
        let second = f.new_block();
        let sc = f.new_block();
        let other = f.new_block();
        f.set_entry(first);
        f.block_mut(first)
            .unwrap()
            .push(ast::If::new(a.clone().into(), Default::default(), Default::default()).into());
        f.block_mut(second)
            .unwrap()
            .push(ast::Assign::new(vec![t.clone().into()], vec![b.clone().into()]).into());
        f.block_mut(second)
            .unwrap()
            .push(ast::If::new(t.clone().into(), Default::default(), Default::default()).into());
        f.block_mut(sc)
            .unwrap()
            .push(ast::Return::new(vec![p.clone().into()]).into());
        f.block_mut(other)
            .unwrap()
            .push(ast::Return::new(vec![ast::Literal::Number(99.0).into()]).into());
        f.set_edges(
            first,
            vec![
                (second, BlockEdge::new(BranchType::Then)),
                (
                    sc,
                    BlockEdge {
                        branch_type: BranchType::Else,
                        arguments: vec![(p.clone(), x.clone().into())],
                    },
                ),
            ],
        );
        f.set_edges(
            second,
            vec![
                (other, BlockEdge::new(BranchType::Then)),
                (
                    sc,
                    BlockEdge {
                        branch_type: BranchType::Else,
                        arguments: vec![(p.clone(), t.clone().into())],
                    },
                ),
            ],
        );
        let candidate = match_conditional_sequence(&f, first, &|_| false).is_some();
        let changed = structure_conditionals(&mut f, &|_| false);
        let edge = f.edges(first).find(|e| e.target() == sc).unwrap();
        let overwritten = edge.weight().arguments[0].1 != x.clone().into();
        println!(
            "REVIEW conditional candidate={candidate} changed={changed} first_arg_overwritten={overwritten}"
        );
        println!("REVIEW merged block: {}", f.block(first).unwrap());
        assert!(candidate);
        assert!(
            !overwritten,
            "short-circuit merge discarded an unrelated local"
        );
    }
}

#[cfg(test)]
mod self_capture_collapses {
    use super::*;

    fn closure(upvalues: Vec<ast::Upvalue>) -> ast::RValue {
        ast::Closure { node_origin: Default::default(), function: Default::default(), upvalues }.into()
    }

    /// `if c then d = <value> end` (the else arm when `in_else`) joining into
    /// `return phi`, where the skipped edge passes `other`. Returns whether
    /// the head took the collapsed value `c and <value> or other`.
    fn collapses(in_else: bool, value: impl FnOnce(&ast::RcLocal) -> ast::RValue) -> bool {
        let [condition, other, d, phi] = std::array::from_fn::<_, 4, _>(|_| ast::RcLocal::default());
        let value = value(&d);
        let mut function = Function::new(0);
        function.parameters = vec![condition.clone(), other.clone()];
        let entry = function.new_block();
        let arm = function.new_block();
        let join = function.new_block();
        function.set_entry(entry);
        function.block_mut(entry).unwrap().push(ast::If::new(condition.into(), Default::default(), Default::default()).into());
        function.block_mut(arm).unwrap().push(ast::Assign::new(vec![d.clone().into()], vec![value]).into());
        function.block_mut(join).unwrap().push(ast::Return::new(vec![phi.clone().into()]).into());
        function.set_edges(arm, vec![(join, BlockEdge {
            branch_type: BranchType::Unconditional,
            arguments: vec![(phi.clone(), d.into())],
        })]);
        let (arm_branch, skip_branch) = if in_else { (BranchType::Else, BranchType::Then) } else { (BranchType::Then, BranchType::Else) };
        let skip = BlockEdge { branch_type: skip_branch, arguments: vec![(phi, other.into())] };
        let mut edges = vec![(arm, BlockEdge::new(arm_branch)), (join, skip)];
        if in_else {
            edges.reverse();
        }
        function.set_edges(entry, edges);
        structure_conditionals(&mut function, &|_| false);
        function.block(entry).unwrap().iter().any(|statement| statement.as_assign().is_some())
    }

    /// `local function f() ... f ... end` in one arm: its closure is the only
    /// definition of `f`, so the arm stays a block of its own.
    #[test]
    fn self_capturing_closure_arm_stays_in_its_block() {
        for in_else in [false, true] {
            assert!(!collapses(in_else, |d| closure(vec![ast::Upvalue::Copy(d.clone())])), "in_else={in_else}");
        }
    }

    /// An ordinary closure arm still becomes `c and function() ... end or y`.
    #[test]
    fn closure_capturing_another_local_still_collapses() {
        for in_else in [false, true] {
            let captured = ast::RcLocal::default();
            assert!(collapses(in_else, |_| closure(vec![ast::Upvalue::Copy(captured.clone())])), "in_else={in_else}");
        }
    }
}
