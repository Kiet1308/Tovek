//! Choose one SSA parameter from two branch values. The edges which
//! transport that parameter may be the head edges themselves, or the
//! outgoing edges of private assignment blocks. Resolve each arm before
//! editing either one, then apply exactly the same checks to both.

use ast::{RValue, RcLocal, Statement};
use petgraph::{
    stable_graph::{EdgeIndex, EdgeReference, NodeIndex},
    visit::EdgeRef,
};

use super::{
    BlockEdge, BranchType, Function, collapsed_value_local, make_bool_conditional, selected,
    skip_over_node,
};

struct Arm<'a> {
    /// One private definition on the way to the join.
    via: Option<NodeIndex>,
    join: NodeIndex,
    transport: EdgeIndex,
    parameter: &'a RcLocal,
    value: &'a RValue,
}

impl<'a> Arm<'a> {
    fn read(
        f: &'a Function,
        enter: EdgeReference<'a, BlockEdge>,
        captured: &impl Fn(&RcLocal) -> bool,
    ) -> Option<Self> {
        let node = enter.target();
        if let [(parameter, value)] = &f.graph()[enter.id()].arguments[..] {
            return Some(Self {
                via: None,
                join: node,
                transport: enter.id(),
                parameter,
                value,
            });
        }
        if !enter.weight().arguments.is_empty()
            || f.entry() == &Some(node)
            || f.predecessor_blocks(node).nth(1).is_some()
        {
            return None;
        }
        let [Statement::Assign(assign)] = &f.block(node)?.0[..] else {
            return None;
        };
        let [ast::LValue::Local(target)] = &assign.left[..] else {
            return None;
        };
        let [value] = &assign.right[..] else {
            return None;
        };
        let exit = f.unconditional_edge(node)?;
        let [(parameter, RValue::Local(source))] = &f.graph()[exit.id()].arguments[..] else {
            return None;
        };
        if source != target
            || exit.weight().branch_type != BranchType::Unconditional
            || assign.compound
            || assign.reads_own_target()
            || (captured(target) && !captured(parameter))
        {
            return None;
        }
        Some(Self {
            via: Some(node),
            join: exit.target(),
            transport: exit.id(),
            parameter,
            value,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Automatic,
    Expression,
    Declaration,
}

/// A literal may travel directly on a branch edge. Only recover a
/// one-line expression when the other value and its use agree with that
/// layout. A result on an earlier line gets its own binding so that later
/// operand lowering does not reintroduce an anonymous temporary.
fn constant_choice(
    f: &Function,
    head: NodeIndex,
    test: &ast::If,
    yes: &Arm<'_>,
    no: &Arm<'_>,
    captured: &impl Fn(&RcLocal) -> bool,
) -> Option<Form> {
    let via = match (yes.via, no.via) {
        (None, Some(v)) if literal(yes.value) => Some(v),
        (Some(v), None) if literal(no.value) => Some(v),
        (None, None)
            if literal(yes.value)
                && no.value.as_local().is_some()
                && matches!(&test.condition, RValue::Binary(_)) =>
        {
            None
        }
        _ => return None,
    };
    // A pre-existing short circuit may already share the literal
    // fallback. Preserve its value and let the Boolean pass collapse
    // both tests together instead of emitting the fallback twice.
    if [yes.value, no.value].iter().any(|value| {
        matches!(value, RValue::Binary(node) if matches!(node.operation,
            ast::BinaryOperation::Or | ast::BinaryOperation::And))
    }) || f.inlined_elsewhere
        || yes.join == head
        || captured(yes.parameter)
        || f.predecessor_blocks(yes.join).nth(2).is_some()
        || [&test.condition, yes.value, no.value]
            .iter()
            .any(|v| v.nests_deeper_than(ast::MAX_INLINED_DEPTH - 2))
    {
        return None;
    }
    let line = test.node_origin.1.first()?;
    if test.node_origin.1.last() != Some(line) {
        return None;
    }
    if let Some(v) = via {
        let span = ast::source_lines::statement(&f.block(v)?[0]);
        if span.first() != Some(line) || span.last() != Some(line) {
            return None;
        }
    }
    let first = f.block(yes.join)?.first()?;
    let next = ast::source_lines::statement(first).first()?;
    if next > line && !f.globals.is_copied(test.node_origin.1) {
        return Some(Form::Declaration);
    }
    if next != line {
        return None;
    }
    let single = |args: &[RValue]| matches!(args, [RValue::Local(x)] if x == yes.parameter);
    match first {
        Statement::Return(r) if single(&r.values) => Some(Form::Expression),
        Statement::Assign(a) if a.left.len() == 1 && a.left[0].as_local().is_some() => match &a
            .right[..]
        {
            [RValue::MethodCall(m) | RValue::Select(ast::Select::MethodCall(m))]
                if single(&m.arguments) =>
            {
                Some(Form::Expression)
            }
            [RValue::Call(c) | RValue::Select(ast::Select::Call(c))] if single(&c.arguments) => {
                Some(Form::Expression)
            }
            _ => None,
        },
        _ => None,
    }
}

struct Choice {
    parameter: RcLocal,
    join: NodeIndex,
    inputs: [RValue; 2],
    transports: [EdgeIndex; 2],
    remove: [Option<NodeIndex>; 2],
    form: Form,
}

impl Choice {
    fn propose(
        f: &Function,
        head: NodeIndex,
        captured: &impl Fn(&RcLocal) -> bool,
        luau: bool,
    ) -> Option<Self> {
        let test = f.block(head)?.last()?.as_if()?;
        let (yes, no) = f.conditional_edges(head)?;
        let then_arm = Arm::read(f, yes, captured)?;
        let else_arm = Arm::read(f, no, captured)?;
        let join = then_arm.join;
        let param = then_arm.parameter;
        if join != else_arm.join || param != else_arm.parameter || param.0.lock().4.assigned {
            return None;
        }
        let remove = [then_arm.via, else_arm.via];
        // A jump Luau left with both targets in one place hands the join one
        // value twice: nothing is chosen, and the parameter is that value.
        if remove == [None, None] && then_arm.value == else_arm.value {
            return None;
        }
        // A full diamond must compute a private value, not perform two
        // alternative writes through distinct cells. Decline loop headers.
        let mut form = Form::Automatic;
        if luau && let Some(kind) = constant_choice(f, head, test, &then_arm, &else_arm, captured) {
            form = kind;
        }
        if let [Some(a), Some(b)] = remove {
            if join == head || captured(param) {
                return None;
            }
            if luau {
                // Two private assignments on the test's own line are strong
                // evidence of a single conditional value. Keep a multiline
                // branch, a shared elseif tail or a helper copy structured.
                let lines = test.node_origin.1;
                let line = lines.first()?;
                if lines.last() != Some(line)
                    || f.inlined_elsewhere
                    || f.globals.is_copied(lines)
                    || f.predecessor_blocks(join).nth(2).is_some()
                {
                    return None;
                }
                for arm in [a, b] {
                    let span = ast::source_lines::statement(&f.block(arm)?[0]);
                    if span.first() != Some(line) || span.last() != Some(line) {
                        return None;
                    }
                }
                form = Form::Expression;
            }
            if [&test.condition, then_arm.value, else_arm.value]
                .into_iter()
                .any(|value| value.nests_deeper_than(ast::MAX_INLINED_DEPTH - 2))
            {
                return None;
            }
        }
        Some(Self {
            parameter: param.clone(),
            join,
            inputs: [then_arm.value.clone(), else_arm.value.clone()],
            transports: [then_arm.transport, else_arm.transport],
            remove,
            form,
        })
    }

    fn apply(self, f: &mut Function, head: NodeIndex) -> bool {
        let Self {
            parameter,
            join,
            inputs: [yes, no],
            transports,
            remove,
            form,
        } = self;
        let value = if form != Form::Automatic {
            let branch = f
                .block_mut(head)
                .unwrap()
                .last_mut()
                .unwrap()
                .as_if_mut()
                .unwrap();
            let condition = std::mem::replace(&mut branch.condition, ast::Literal::Nil.into());
            let mut select = ast::IfExpression::from_scalar_arms(condition, yes, no);
            select.node_origin = branch.node_origin.snapshot();
            select.into()
        } else {
            let Some(value) = make_bool_conditional(f, head, yes, no, &parameter) else {
                return false;
            };
            value
        };
        // A failed expression check cannot mint a local. The new version
        // inherits the same binding roles consulted by the expression check.
        let collapsed = [head, remove[0].unwrap_or(head), remove[1].unwrap_or(head)];
        let result = collapsed_value_local(f, &parameter, join, &collapsed);
        if form == Form::Declaration {
            result.0.lock().4.declared = true;
        }
        // Both rows were checked to have exactly this one destination.
        for transport in transports {
            f.graph_mut()[transport].arguments[0].1 = result.clone().into();
        }
        for (via, transport) in remove.into_iter().zip(transports) {
            if let Some(via) = via {
                assert!(skip_over_node(f, head, transport));
                debug_assert!(f.predecessor_blocks(via).next().is_none());
                f.remove_block(via);
            }
        }
        let block = f.block_mut(head).unwrap();
        let test = block.last_mut().unwrap().as_if_mut().unwrap();
        test.condition = result.clone().into();
        let lines = test.node_origin.1;
        let position = block.len() - 1;
        block.insert(position, selected(result, value, lines));
        true
    }
}

fn literal(value: &ast::RValue) -> bool {
    matches!(
        value,
        ast::RValue::Literal(ast::Literal::String(_) | ast::Literal::Number(_))
    )
}

pub(super) fn collapse(
    f: &mut Function,
    head: NodeIndex,
    captured: &impl Fn(&RcLocal) -> bool,
    luau: bool,
) -> bool {
    Choice::propose(f, head, captured, luau).is_some_and(|choice| choice.apply(f, head))
}

#[cfg(test)]
mod tests {
    use super::super::structure_conditionals;
    use super::*;
    fn selection(
        via: [bool; 2],
    ) -> (
        Function,
        NodeIndex,
        NodeIndex,
        ast::RcLocal,
        [ast::RcLocal; 2],
    ) {
        let mut f = Function::new(0);
        let head = f.new_block();
        let join = f.new_block();
        f.set_entry(head);
        let condition = ast::RcLocal::default();
        let parameter = ast::RcLocal::default();
        let definitions = std::array::from_fn(|_| ast::RcLocal::default());
        f.block_mut(head)
            .unwrap()
            .push(ast::If::new(condition.into(), Default::default(), Default::default()).into());
        let edges = [BranchType::Then, BranchType::Else]
            .into_iter()
            .enumerate()
            .map(|(i, branch_type)| {
                let value: ast::RValue = ast::Literal::Number((i + 1) as f64).into();
                if !via[i] {
                    return (
                        join,
                        BlockEdge {
                            branch_type,
                            arguments: vec![(parameter.clone(), value)],
                        },
                    );
                }
                let arm = f.new_block();
                let local = definitions[i].clone();
                let assign = ast::Assign::new(vec![local.clone().into()], vec![value]);
                f.block_mut(arm).unwrap().push(assign.into());
                let transfer = BlockEdge {
                    arguments: vec![(parameter.clone(), local.into())],
                    ..Default::default()
                };
                f.set_edges(arm, vec![(join, transfer)]);
                (arm, BlockEdge::new(branch_type))
            })
            .collect();
        f.set_edges(head, edges);
        (f, head, join, parameter, definitions)
    }

    #[test]
    fn both_direct_triangle_and_diamond_arms_use_their_join_rows() {
        for via in [[false, false], [false, true], [true, false], [true, true]] {
            let (mut f, head, join, parameter, _) = selection(via);
            assert!(structure_conditionals(&mut f, &|_| false), "arms {via:?}");
            assert_eq!(f.graph().node_count(), 2);
            let edge = f.unconditional_edge(head).unwrap();
            assert_eq!(edge.target(), join);
            let [(param, ast::RValue::Local(value))] = &edge.weight().arguments[..] else {
                panic!()
            };
            assert_eq!(param, &parameter);
            assert_eq!(value, &parameter);
            let [ast::Statement::Assign(assign)] = &f.block(head).unwrap().0[..] else {
                panic!()
            };
            assert_eq!(assign.left[0].as_local(), Some(&parameter));
            let expr = assign.right[0].as_binary().unwrap();
            assert_eq!(expr.operation, ast::BinaryOperation::Or);
            assert_eq!(*expr.right, ast::Literal::Number(2.0).into());
            assert_eq!(
                *expr.left.as_binary().unwrap().right,
                ast::Literal::Number(1.0).into()
            );
        }
    }

    #[test]
    fn direct_constants_keep_only_the_proved_scalar_position() {
        use ast::source_lines::SourceLines;
        for case in [
            "return",
            "save",
            "missing",
            "multi",
            "mixed",
            "captured",
            "helper",
            "lua51",
            "other_use",
            "call",
        ] {
            let (mut f, head, join, param, _) = selection([false, true]);
            let arm = f.conditional_edges(head).unwrap().1.target();
            let at = SourceLines::at;
            let test = f.block_mut(head).unwrap()[0].as_if_mut().unwrap();
            test.node_origin.1 = at(if case == "missing" { 0 } else { 7 });
            let rhs = f.block_mut(arm).unwrap()[0].as_assign_mut().unwrap();
            rhs.node_origin.1 = at(if case == "multi" { 8 } else { 7 });
            if case == "mixed" {
                rhs.right[0] = ast::Binary::new(
                    ast::Global::from("a").into(),
                    ast::Literal::Number(1.0).into(),
                    ast::BinaryOperation::Or,
                )
                .into();
            }
            let used = if case == "other_use" {
                RcLocal::default()
            } else {
                param.clone()
            };
            let mut result: Statement = if case == "call" {
                let call = ast::Call::new(ast::Global::from("use").into(), vec![used.into()]);
                ast::Assign::new(vec![RcLocal::default().into()], vec![call.into()]).into()
            } else {
                ast::Return::new(vec![used.into()]).into()
            };
            ast::source_lines::seed_statement(&mut result, at(if case == "save" { 9 } else { 7 }));
            f.block_mut(join).unwrap().push(result);
            f.inlined_elsewhere = case == "helper";
            let captured = |local: &RcLocal| case == "captured" && local == &param;
            let before = param.0.lock().4;
            let plan = Choice::propose(&f, head, &captured, case != "lua51").unwrap();
            assert_eq!(param.0.lock().4, before);
            assert_eq!(plan.form == Form::Declaration, case == "save", "{case}");
            assert_eq!(
                plan.form == Form::Expression,
                matches!(case, "return" | "call"),
                "{case}"
            );
            if plan.form != Form::Automatic {
                assert!(plan.apply(&mut f, head));
                assert_eq!(param.0.lock().4.declared, case == "save");
            }
        }
    }

    #[test]
    fn luau_diamond_uses_the_source_line_only_after_transport_and_capture_checks() {
        for (other_line, captured, copied, allowed) in [
            (14, false, false, true),
            (15, false, false, false),
            (0, false, false, false),
            (14, true, false, false),
            (14, false, true, false),
        ] {
            let (mut f, head, _, param, _) = selection([true, true]);
            f.inlined_elsewhere = copied;
            let (yes, no) = f.conditional_edges(head).unwrap();
            let arms = [yes.target(), no.target()];
            let at = ast::source_lines::SourceLines::at;
            f.block_mut(head).unwrap()[0]
                .as_if_mut()
                .unwrap()
                .node_origin
                .1 = at(14);
            for (arm, line) in arms.into_iter().zip([14, other_line]) {
                let assign = f.block_mut(arm).unwrap()[0].as_assign_mut().unwrap();
                assign.node_origin.1 = at(line);
                // Both arms can be falsy. A boolean short-circuit spelling
                // could evaluate the wrong arm when the first one is nil.
                assign.right[0] = ast::Literal::Nil.into();
            }
            let changed = super::super::structure_luau_conditionals(&mut f, &|local| {
                captured && local == &param
            });
            assert_eq!(changed.changed, allowed);
            assert_eq!(changed.topology_changed, allowed);
            if allowed {
                let assign = f.block(head).unwrap()[0].as_assign().unwrap();
                let RValue::IfExpression(node) = &assign.right[0] else {
                    panic!()
                };
                assert_eq!(node.node_origin.1.first(), Some(14));
            } else {
                assert!(arms.iter().all(|&arm| f.block(arm).is_some()));
            }
        }
    }

    #[test]
    fn no_arm_may_rewrite_an_unrelated_transport_slot() {
        let (mut f, head, _, _, _) = selection([false, false]);
        let yes = f.conditional_edges(head).unwrap().0.id();
        let other = ast::RcLocal::default();
        f.graph_mut()[yes]
            .arguments
            .insert(0, (other, ast::Literal::Number(77.0).into()));
        let rows = f.graph()[yes].arguments.clone();
        assert!(!collapse(&mut f, head, &|_| false, true));
        assert_eq!(f.graph()[yes].arguments, rows);
    }

    #[test]
    fn dedicated_arm_cannot_erase_a_captured_store_or_a_shared_predecessor() {
        for via in [[true, false], [false, true], [true, true]] {
            let (mut f, head, _, _, definitions) = selection(via);
            let i = usize::from(!via[0]);
            assert!(!collapse(
                &mut f,
                head,
                &|local| local == &definitions[i],
                false
            ));
            let (yes, no) = f.conditional_edges(head).unwrap();
            let node = [yes.target(), no.target()][i];
            let other = f.new_block();
            f.set_edges(other, vec![(node, BlockEdge::default())]);
            assert!(!collapse(&mut f, head, &|_| false, false));
            assert!(f.block(node).is_some());
        }
    }

    #[test]
    fn result_gets_its_own_version_when_a_third_path_reaches_the_join() {
        let (mut f, head, join, parameter, _) = selection([true, true]);
        let bypass = f.new_block();
        f.set_edges(
            bypass,
            vec![(
                join,
                BlockEdge {
                    arguments: vec![(parameter.clone(), ast::Literal::Nil.into())],
                    ..Default::default()
                },
            )],
        );
        assert!(structure_conditionals(&mut f, &|_| false));
        let dest = f.block(head).unwrap()[0].as_assign().unwrap().left[0]
            .as_local()
            .unwrap();
        assert_ne!(dest, &parameter);
        let row = f.unconditional_edge(head).unwrap();
        assert_eq!(&row.weight().arguments[0].0, &parameter);
        assert_eq!(row.weight().arguments[0].1.as_local(), Some(dest));
        assert_eq!(
            f.unconditional_edge(bypass).unwrap().weight().arguments[0].1,
            ast::Literal::Nil.into()
        );
    }
    #[test]
    fn a_refused_select_cannot_consume_a_version_or_mutate_the_condition() {
        let (mut f, head, join, parameter, _) = selection([false, false]);
        let bypass = f.new_block();
        f.set_edges(
            bypass,
            vec![(
                join,
                BlockEdge {
                    arguments: vec![(parameter.clone(), ast::Literal::Nil.into())],
                    ..Default::default()
                },
            )],
        );
        let (yes, no) = f.conditional_edges(head).unwrap();
        for (id, key) in [(yes.id(), "alpha"), (no.id(), "beta")] {
            f.graph_mut()[id].arguments[0].1 = ast::Global::from(key).into();
        }
        let before = ast::current_local_id();
        let condition = f.block(head).unwrap()[0].as_if().unwrap().condition.clone();
        assert!(!collapse(&mut f, head, &|_| false, true));
        assert_eq!(ast::current_local_id(), before);
        assert_eq!(
            f.block(head).unwrap()[0].as_if().unwrap().condition,
            condition
        );
        assert_eq!(f.graph().edge_count(), 3);
    }
}
