//! Presentation constraints chosen while values are still SSA definitions.
//! No graph, evaluation order, capture group or close proof is changed here.
use ast::{LocalRw, RcLocal, Statement, Traverse};
use petgraph::visit::{EdgeRef, IntoEdgeReferences};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{function::Function, ssa::construct::RegisterGroups};

/// Mark the joins of a variable's value with the one an arm without an `else`
/// stores into its register: `if x == nil then x = y end`. `a and b` and `a or
/// b` test the value they keep, or hold a boolean first, and the arms of an
/// `if` expression each load the result. A closure captures a variable
/// assigned again by reference: one captured by value holds the result.
fn mark_conditional_stores(function: &Function, registers: &RegisterGroups) {
    let mut held = FxHashSet::default();
    if function.may_hold_closures {
        for (_, block) in function.blocks() {
            for statement in block.iter() {
                statement.traverse_rvalues_ref(&mut |value| if let ast::RValue::Closure(closure) = value {
                    held.extend(closure.upvalues.iter().filter_map(|upvalue| match upvalue {
                        ast::Upvalue::Copy(local) => Some(local.clone()),
                        ast::Upvalue::Ref(_) => None,
                    }));
                });
            }
        }
    }
    for (node, block) in function.blocks() {
        let Some(Statement::If(branch)) = block.last() else { continue };
        let Some((then_edge, else_edge)) = function.conditional_edges(node) else { continue };
        for (arm, past) in [(then_edge, else_edge), (else_edge, then_edge)] {
            let Some(stored) = function.unconditional_edge(arm.target()).filter(|stored| stored.target() == past.target()) else { continue };
            if arm.target() == past.target() || function.predecessor_blocks(arm.target()).count() != 1 { continue; }
            for (parameter, value) in &past.weight().arguments {
                let Some(kept) = value.as_local() else { continue };
                let store = stored.weight().arguments.iter().find(|(other, _)| other == parameter).and_then(|(_, value)| value.as_local());
                let register = registers.get(parameter);
                if register.is_none() || registers.get(kept) != register || store.is_none_or(|store| store == kept || registers.get(store) != register) {
                    continue;
                }
                let tested = match &branch.condition {
                    ast::RValue::Unary(unary) => unary.value.as_local(),
                    condition => condition.as_local(),
                };
                let boolean = block.iter().any(|statement| matches!(statement, Statement::Assign(assign)
                    if assign.left.first().and_then(|left| left.as_local()) == Some(kept)
                        && matches!(assign.right[..], [ast::RValue::Literal(ast::Literal::Boolean(_))])));
                if tested == Some(kept) || boolean || held.contains(parameter) { continue; }
                parameter.0.lock().4.assigned = true;
            }
        }
    }
}

/// Mark the values a comparison loads a boolean for: `a == b and c` loads
/// `false` on the line of the comparison, `a == b or c` loads `true`. A variable
/// is declared above.
fn mark_boolean_operands(function: &Function, registers: &RegisterGroups) {
    let mut operands = FxHashSet::default();
    let mut variables = Vec::new();
    for (node, block) in function.blocks() {
        let Some(Statement::If(branch)) = block.last() else { continue };
        let Some((then_edge, else_edge)) = function.conditional_edges(node) else { continue };
        let Some(line) = branch.node_origin.1.first() else { continue };
        for (parameter, value) in then_edge.weight().arguments.iter().chain(&else_edge.weight().arguments) {
            let Some(value) = value.as_local() else { continue };
            if registers.get(parameter).is_none() || registers.get(parameter) != registers.get(value) { continue; }
            let loaded = block.iter().find_map(|statement| match statement {
                Statement::Assign(assign) if assign.left.first().and_then(|left| left.as_local()) == Some(value)
                    && matches!(assign.right[..], [ast::RValue::Literal(ast::Literal::Boolean(_))]) => Some(assign.node_origin.1),
                _ => None,
            });
            let Some(loaded) = loaded else { continue };
            if loaded.first() == Some(line) && ast::is_boolean(&branch.condition) {
                operands.insert(parameter.clone());
                if function.inlined_elsewhere || function.globals.is_copied(loaded) { parameter.0.lock().4.copied = true; }
            } else if loaded.last().is_some_and(|above| above < line) && !function.globals.is_copied(loaded) {
                variables.push(parameter);
            }
        }
    }
    for parameter in variables {
        if !function.inlined_elsewhere && !operands.contains(parameter) { parameter.0.lock().4.assigned = true; }
    }
    for parameter in operands { parameter.0.lock().4.operand = true; }
}

/// Mark the values of the registers a dead nil load precedes
/// ([`ast::local::BindingRoles::declared_nil`]).
pub fn mark_declared_nils(function: &Function, registers: &RegisterGroups) {
    mark_conditional_stores(function, registers);
    mark_boolean_operands(function, registers);
    let mut unread = FxHashMap::default();
    let mut initial = FxHashSet::default();
    for (node, block) in function.blocks() {
        if let Some(Statement::If(branch)) = block.last() {
            for statement in block.iter() {
                if let Statement::Assign(assign) = statement
                    && let ([ast::LValue::Local(local)], [value]) = (assign.left.as_slice(), assign.right.as_slice())
                {
                    match value {
                        ast::RValue::Literal(ast::Literal::Nil) => { unread.insert(local.clone(), node); }
                        // `a == b and c` loads a boolean first, `a or b` tests it.
                        ast::RValue::Literal(ast::Literal::Boolean(_)) => {}
                        _ if branch.condition.any_local_read(&mut |read| read == local) => {}
                        _ if function.globals.is_copied(assign.node_origin.1) => {}
                        _ => { initial.insert(local.clone()); }
                    }
                }
            }
        }
    }
    if unread.is_empty() && initial.is_empty() { return; }
    // Joins of a value of the same register.
    let joins = || function.graph().edge_weights().flat_map(|edge| &edge.arguments).filter_map(|(parameter, value)| {
        let value = value.as_local()?;
        (registers.get(parameter)? == registers.get(value)?).then_some((parameter, value))
    });
    // A nil loaded before the branches that keep it declares the result too:
    // `if c then f() else nil` loads it in the arm.
    let mut declared = joins().filter(|(_, value)| unread.contains_key(*value)).map(|(parameter, _)| parameter.clone())
        .collect::<FxHashSet<_>>();
    // So is a value evaluated before the branches that keep it.
    if !function.inlined_elsewhere && joins().any(|(_, value)| initial.contains(value)) {
        let alike = same_value_parameters(function);
        // `a and b or c` tests a value it may give.
        let chains = function.graph().edge_references().filter_map(|edge| {
            let Some(Statement::If(branch)) = function.block(edge.source())?.last() else { return None };
            edge.weight().arguments.iter().find(|(_, value)| *value == branch.condition).map(|(parameter, _)| parameter.clone())
        }).collect::<FxHashSet<_>>();
        for (parameter, value) in joins().filter(|(_, value)| initial.contains(*value)) {
            if alike.contains_key(parameter) || chains.contains(parameter) { continue; }
            parameter.0.lock().4.assigned = true;
            value.0.lock().4.assigned = true;
        }
    }
    if unread.is_empty() { return; }
    let mut read = |local: &RcLocal| { unread.remove(local); true };
    for (_, block) in function.blocks() {
        block.iter().for_each(|statement| { statement.visit_local_reads(&mut read); });
    }
    for edge in function.graph().edge_weights() {
        edge.arguments.iter().for_each(|(_, value)| { value.visit_local_reads(&mut read); });
    }
    for (local, node) in unread {
        let Some(register) = registers.get(&local) else { continue };
        let mut seen = FxHashSet::from_iter([node]);
        let mut pending = vec![node];
        while let Some(node) = pending.pop() {
            for successor in function.successor_blocks(node) {
                // shortcut: 64 blocks of branches, follow more if a longer chain matters.
                if seen.len() == 64 || !seen.insert(successor) { continue; }
                let joined = function.edges_to_block(successor).flat_map(|(_, edge)| &edge.arguments)
                    .find(|(parameter, _)| registers.get(parameter) == Some(register));
                match joined {
                    Some((parameter, _)) => { declared.insert(parameter.clone()); }
                    None => pending.push(successor),
                }
            }
        }
    }
    let mut known = 0;
    while known != declared.len() {
        known = declared.len();
        let joined = joins().filter(|(_, value)| declared.contains(*value)).map(|(parameter, _)| parameter.clone()).collect::<Vec<_>>();
        declared.extend(joined);
    }
    for local in declared {
        local.0.lock().4.declared_nil = true;
    }
}

/// The block parameters every edge fills with one value or themselves.
fn same_value_parameters(function: &Function) -> FxHashMap<RcLocal, RcLocal> {
    let mut alike: FxHashMap<RcLocal, RcLocal> = FxHashMap::default();
    loop {
        let mut values: FxHashMap<&RcLocal, Option<&RcLocal>> = FxHashMap::default();
        for (parameter, value) in function.graph().edge_weights().flat_map(|edge| &edge.arguments) {
            let value = value.as_local().map(|value| alike.get(value).unwrap_or(value));
            if value == Some(parameter) { continue; }
            values.entry(parameter).and_modify(|known| if *known != value { *known = None }).or_insert(value);
        }
        let found = values.into_iter().filter_map(|(parameter, value)| Some((parameter.clone(), value?.clone())))
            .collect::<FxHashMap<_, _>>();
        if found.len() <= alike.len() { return alike; }
        alike = found;
    }
}

/// A selected value returned alongside a predicate derived from it deserves
/// its own result binding. Keep the parameter spelling for the incoming value.
/// This bounded rule deliberately leaves ordinary parameter updates alone.
pub fn preserve_conditional_results(function: &Function, captured: &FxHashSet<RcLocal>) {
    let _phase = ast::telemetry::Span::new("F_PRESERVE_BINDINGS");
    if function.graph().node_count() > 512 { return; }
    // Every select result requires a terminal If with exactly two tagged
    // outgoing edges. Refuse this common no-op before scanning local operands.
    if !function.blocks().any(|(node, block)| matches!(block.last(), Some(Statement::If(_)))
        && function.conditional_edges(node).is_some())
    {
        ast::telemetry::count("binding_preservation_no_branch", 1);
        return;
    }
    // So is a result no return hands on.
    let returned = function.blocks().flat_map(|(_, block)| block.iter()).filter_map(Statement::as_return)
        .flat_map(|ret| ret.values.iter().filter_map(|value| value.as_local())).map(RcLocal::stable_id)
        .collect::<FxHashSet<_>>();
    if returned.is_empty() { return; }
    let (mut results, dropped) = crate::provenance::select_results(function, "binding_preservation");
    results.retain(|result| returned.contains(&result.binding));
    if dropped != 0 || results.is_empty() { return; }
    let moved = function.moved_temporaries.iter().sum::<usize>();
    let mut locals = FxHashSet::default();
    for (_, block) in function.blocks() {
        for statement in block.iter() {
            let mut collect = |local: &RcLocal| {
                locals.insert(local.stable_id());
                locals.len() + moved <= 160
            };
            if !statement.visit_local_reads(&mut collect) || !statement.visit_local_writes(&mut collect) {
                return;
            }
        }
    }
    // Splitting can increase register pressure; retain headroom for the emitter.
    if locals.len() + moved > 160 { return; }
    let mut reads = results.iter().map(|result| (result.binding, 0usize)).collect::<FxHashMap<_, _>>();
    for (_, block) in function.blocks() {
        for statement in block.iter() {
            statement.visit_local_reads(&mut |local| {
                if let Some(reads) = reads.get_mut(&local.stable_id()) { *reads += 1; }
                true
            });
        }
    }
    for result in results {
        let join = petgraph::stable_graph::NodeIndex::new(result.join);
        let Some(parameter) = function.edges_to_block(join)
            .flat_map(|(_, e)| &e.arguments).map(|(p, _)| p)
            .find(|p| p.stable_id() == result.binding) else { continue; };
        if captured.contains(parameter) || parameter.has_source_binding()
            || parameter.0.lock().4.parameter { continue; }
        // SSA identity makes observations in later dominated blocks refer to
        // this definition. A lone return or plain reassignment is insufficient.
        if reads[&result.binding] >= 2 {
            let mut local = parameter.0.lock();
            local.4.conditional_result = true;
            // Normalizing one optional argument (e.g. index = #items) keeps
            // that argument's role. A new selected role is justified when
            // choosing between two distinct incoming parameter identities.
            local.4.separate_from_parameter = [result.then_value, result.else_value].iter()
                .all(|id| function.parameters.iter().any(|p| p.stable_id() == *id));
        }
    }
}

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;

    /// `x = nil; if c then x = 1 else x = 2 end`, the nil read or not.
    #[test]
    fn a_dead_nil_before_the_branches_declares_their_result() {
        for (nil, read) in [(true, false), (true, true), (false, false)] {
            let mut function = Function::new(0);
            let [branch, yes, no, join] = std::array::from_fn(|_| function.new_block());
            function.set_entry(branch);
            let [condition, loaded, first, second, result] = std::array::from_fn(|_| RcLocal::new(Local::new(None)));
            let load = if nil { ast::Literal::Nil } else { ast::Literal::Boolean(false) };
            function.block_mut(branch).unwrap().extend([
                ast::Assign::new(vec![loaded.clone().into()], vec![load.into()]).into(),
                If::new(condition.into(), Block::default(), Block::default()).into(),
            ]);
            if read {
                function.block_mut(yes).unwrap().push(Return::new(vec![loaded.clone().into()]).into());
            }
            for (from, to, kind, value) in [(branch, yes, BranchType::Then, None), (branch, no, BranchType::Else, None),
                (yes, join, BranchType::Unconditional, Some(&first)), (no, join, BranchType::Unconditional, Some(&second))] {
                function.graph_mut().add_edge(from, to, BlockEdge {
                    branch_type: kind,
                    arguments: value.map(|value| (result.clone(), value.clone().into())).into_iter().collect(),
                });
            }
            let registers = RegisterGroups::from_iter([&loaded, &first, &second, &result].map(|local| (local.clone(), 3)));
            mark_declared_nils(&function, &registers);
            assert_eq!(result.0.lock().4.declared_nil, nil && !read);
        }
    }
    use crate::block::{BlockEdge, BranchType};
    use ast::{Block, If, Local, Return};

    #[test]
    fn candidate_gates_and_numeric_census_match_legacy_presentation_roles() {
        for seed in 0..96usize {
            let mut function = Function::new(0);
            let [branch, yes, no, join] = std::array::from_fn(|_| function.new_block());
            function.set_entry(branch);
            let locals = (0..4).map(|_| RcLocal::new(Local::new(None))).collect::<Vec<_>>();
            function.parameters = locals[1..3].to_vec();
            if seed % 5 != 0 {
                function.block_mut(branch).unwrap().push(If::new(locals[0].clone().into(),
                    Block::default(), Block::default()).into());
            }
            let mut add = |from, to, kind, value: Option<&RcLocal>| {
                function.graph_mut().add_edge(from, to, BlockEdge {
                    branch_type: kind,
                    arguments: value.map(|value| vec![(locals[3].clone(), value.clone().into())]).unwrap_or_default(),
                });
            };
            add(branch, yes, BranchType::Then, None);
            add(branch, no, BranchType::Else, None);
            add(yes, join, BranchType::Unconditional, Some(&locals[1]));
            add(no, join, BranchType::Unconditional, Some(&locals[if seed % 3 == 0 { 1 } else { 2 }]));
            if seed % 11 == 0 { add(branch, yes, BranchType::Then, None); }
            let mut returned = vec![locals[3].clone().into(); 1 + seed % 3];
            let extra = if seed % 4 == 0 { 157 + seed % 3 } else { seed % 9 };
            returned.extend((0..extra).map(|_| RcLocal::default().into()));
            function.block_mut(join).unwrap().push(Return::new(returned).into());
            if seed % 13 == 0 { locals[3].0.lock().4.parameter = true; }
            let captured = if seed % 7 == 0 { FxHashSet::from_iter([locals[3].clone()]) } else { FxHashSet::default() };
            let initial = locals.iter().map(|local| local.0.lock().clone()).collect::<Vec<_>>();
            let next = ast::current_local_id();
            reference::preserve_conditional_results(&function, &captured);
            let expected = locals.iter().map(|local| local.0.lock().clone()).collect::<Vec<_>>();
            for (local, data) in locals.iter().zip(initial) { *local.0.lock() = data; }
            preserve_conditional_results(&function, &captured);
            assert_eq!(locals.iter().map(|local| local.0.lock().clone()).collect::<Vec<_>>(), expected, "seed={seed}");
            assert_eq!(ast::current_local_id(), next);
        }
    }
}
