//! Link closure inputs in lexical order. Constructor captures are rewritten
//! before entering their function, so each incoming local maps directly to its
//! final cell rather than requiring a rewrite of every descendant afterwards.

use by_address::ByAddress;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use triomphe::Arc;

use crate::{Block, Function, LocalRw, RValue, RcLocal, Statement, Traverse, Upvalue};

/// The locals each lifted function reads its upvalues through, by slot.
pub type Inputs = FxHashMap<ByAddress<Arc<Mutex<Function>>>, Vec<RcLocal>>;

pub fn link_upvalues(body: &mut Block, upvalues: &mut Inputs) {
    link_block(body, upvalues, &FxHashMap::default(), &mut FxHashMap::default());
}

/// Gives each function of `twins` the body of its twin, linked to the
/// captures of its closure, where one closure makes it. Whether any did.
pub fn take_twins(body: &Block, twins: Vec<(Arc<Mutex<Function>>, Arc<Mutex<Function>>, Vec<RcLocal>)>) -> bool {
    take_twins_observing(body, twins, |_| {})
}

/// Report the input index only after a body and its parameters are both
/// installed. A trace may follow that choice but cannot influence it.
pub fn take_twins_observing(
    body: &Block,
    twins: Vec<(Arc<Mutex<Function>>, Arc<Mutex<Function>>, Vec<RcLocal>)>,
    mut installed: impl FnMut(usize),
) -> bool {
    if twins.is_empty() { return false; }
    let mut captures: FxHashMap<usize, Option<Vec<RcLocal>>> = twins.iter().map(|(original, _, _)| (Arc::as_ptr(original).addr(), None)).collect();
    let mut shared = rustc_hash::FxHashSet::default();
    crate::functions::each_ref(body, |body| {
        body.any_statement(&mut |statement| {
            crate::functions::closures(statement, &mut |closure| {
                let at = Arc::as_ptr(&closure.function.0).addr();
                let Some(found) = captures.get_mut(&at) else { return };
                let locals = closure.upvalues.iter().map(|capture| {
                    let (Upvalue::Copy(local) | Upvalue::Ref(local)) = capture;
                    local.clone()
                }).collect::<Vec<_>>();
                if found.as_ref().is_some_and(|known| *known != locals) { shared.insert(at); }
                found.get_or_insert(locals);
            });
            false
        });
    });
    let mut taken = false;
    for (index, (original, twin, inputs)) in twins.into_iter().enumerate() {
        let at = Arc::as_ptr(&original).addr();
        let Some(Some(locals)) = captures.remove(&at).filter(|_| !shared.contains(&at)) else { continue };
        if locals.len() != inputs.len() { continue; }
        let mut twin = twin.lock();
        if twin.body.0.is_empty() { continue; }
        let renames = inputs.into_iter().zip(locals).collect::<FxHashMap<_, _>>();
        link_block(&mut twin.body, &mut Inputs::default(), &renames, &mut Linked::default());
        let mut original = original.lock();
        original.body = std::mem::take(&mut twin.body);
        original.parameters = std::mem::take(&mut twin.parameters);
        installed(index);
        taken = true;
    }
    taken
}

/// [`link_upvalues`] for the function literals a function kept aside, Luau
/// having inlined every call of them ([`Function::orphans`]): their captures
/// are locals of that function, as `locals` renames them, and their bodies
/// read them.
pub fn link_orphans(orphans: &mut [(RcLocal, crate::Closure)], upvalues: &mut Inputs) {
    link_orphan_list(orphans, upvalues, &FxHashMap::default(), &mut FxHashMap::default());
}

fn link_orphan_list(
    orphans: &mut [(RcLocal, crate::Closure)],
    upvalues: &mut Inputs,
    locals: &FxHashMap<RcLocal, RcLocal>,
    linked: &mut Linked,
) {
    for (_, closure) in orphans {
        for capture in &mut closure.upvalues {
            let (Upvalue::Copy(local) | Upvalue::Ref(local)) = capture;
            replace(local, locals);
        }
        // Its body may read the function's own inputs: those Luau's inlining
        // gave it in place of its captures.
        link_closure(closure, upvalues, locals, linked);
    }
}

/// The captures each function body was linked to, by function.
type Linked = FxHashMap<ByAddress<Arc<Mutex<Function>>>, Vec<RcLocal>>;

fn link_block(body: &mut Block, upvalues: &mut Inputs, locals: &FxHashMap<RcLocal, RcLocal>, linked: &mut Linked) {
    for statement in &mut body.0 {
        // Statements reading a local that is no expression of theirs.
        let apart = matches!(statement, Statement::SetList(_) | Statement::NumForInit(_) | Statement::NumForNext(_)
            | Statement::GenericForInit(_) | Statement::GenericForNext(_));
        if !locals.is_empty() {
            if apart {
                statement.visit_local_reads_mut(&mut |local| {
                    replace(local, locals);
                    true
                });
            }
            statement.visit_local_writes_mut(&mut |local| {
                replace(local, locals);
                true
            });
        }
        let replaces = !locals.is_empty() && !apart;
        statement.traverse_rvalues(&mut |value| {
            if let RValue::Local(local) = value && replaces {
                replace(local, locals);
            }
            if let RValue::Closure(closure) = value {
                if replaces {
                    for capture in &mut closure.upvalues {
                        let (Upvalue::Copy(local) | Upvalue::Ref(local)) = capture;
                        replace(local, locals);
                    }
                }
                let captures = closure.upvalues.iter().map(|capture| {
                    let (Upvalue::Copy(local) | Upvalue::Ref(local)) = capture;
                    local.clone()
                }).collect::<Vec<_>>();
                if let Some(first) = linked.get(&closure.function) && *first != captures {
                    // Copies of one statement share their closure's body
                    // (the structurer copied a tail into several arms). This
                    // copy captures other locals (each copy of a cell its own,
                    // `restructure` `copied_cell_renames`), but the body was
                    // linked to the first copy's: it gets a body of its own.
                    let renames = first.iter().zip(&captures)
                        .filter(|(first, capture)| first != capture)
                        .map(|(first, capture)| (first.clone(), capture.clone()))
                        .collect::<FxHashMap<_, _>>();
                    let clone = ByAddress(crate::materialize_value_captures::clone_function_tree(
                        &closure.function.0, &mut FxHashMap::default()));
                    crate::replace_locals::replace_locals(&mut clone.lock().body, &renames);
                    if let Some(inputs) = upvalues.get(&closure.function).cloned() {
                        upvalues.insert(clone.clone(), inputs);
                    }
                    linked.insert(clone.clone(), captures);
                    closure.function = clone;
                    return;
                }
                linked.insert(closure.function.clone(), captures);
                link_closure(closure, upvalues, &FxHashMap::default(), linked);
            }
        });
        visit_blocks(statement, |block| link_block(block, upvalues, locals, linked));
    }
}

/// Links the body of `closure`'s function to its captures (and to `outer`,
/// renames of locals around it the body reads), and the literals it kept
/// aside to its locals.
fn link_closure(closure: &mut crate::Closure, upvalues: &mut Inputs, outer: &FxHashMap<RcLocal, RcLocal>, linked: &mut Linked) {
    // A function the lifter wrote itself, already in source form, has no
    // bytecode inputs.
    let inputs = upvalues.get(&closure.function).map_or(&[][..], Vec::as_slice);
    let mut locals: FxHashMap<RcLocal, RcLocal> = inputs.iter().zip(&closure.upvalues).map(|(old, capture)| {
        let (Upvalue::Copy(new) | Upvalue::Ref(new)) = capture;
        (old.clone(), new.clone())
    }).collect();
    for (old, new) in outer {
        locals.entry(old.clone()).or_insert_with(|| new.clone());
    }
    link_block(&mut closure.function.lock().body, upvalues, &locals, linked);
    let mut orphans = std::mem::take(&mut closure.function.lock().orphans);
    link_orphan_list(&mut orphans, upvalues, &locals, linked);
    closure.function.lock().orphans = orphans;
}

fn replace(local: &mut RcLocal, locals: &FxHashMap<RcLocal, RcLocal>) {
    if let Some(new) = locals.get(local) {
        new.inherit_source_bindings(local);
        *local = new.clone();
    }
}

fn visit_blocks(statement: &mut Statement, mut visit: impl FnMut(&mut Block)) {
    match statement {
        Statement::If(value) => {
            visit(&mut value.then_block.lock());
            visit(&mut value.else_block.lock());
        }
        Statement::While(value) => visit(&mut value.block.lock()),
        Statement::Repeat(value) => visit(&mut value.block.lock()),
        Statement::NumericFor(value) => visit(&mut value.block.lock()),
        Statement::GenericFor(value) => visit(&mut value.block.lock()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BindingOrigin, Closure, If, Literal, Local, Return, SourceBinding};

    // Exact old bottom-up scheduling, including propagation through descendant
    // closures and merging diagnostic evidence on every replaced occurrence.
    fn reference(body: &mut Block, upvalues: &Inputs) {
        for statement in &mut body.0 {
            statement.traverse_rvalues(&mut |value| {
                if let RValue::Closure(closure) = value {
                    let locals = upvalues[&closure.function].iter().zip(&closure.upvalues)
                        .map(|(old, capture)| {
                            let (Upvalue::Copy(new) | Upvalue::Ref(new)) = capture;
                            (old.clone(), new.clone())
                        }).collect::<FxHashMap<_, _>>();
                    let mut function = closure.function.lock();
                    reference(&mut function.body, upvalues);
                    crate::replace_locals::replace_locals(&mut function.body, &locals);
                }
            });
            visit_blocks(statement, |block| reference(block, upvalues));
        }
    }

    fn fixture(depth: usize, captures: bool) -> (Block, Inputs) {
        fn descend(level: usize, depth: usize, capture: &RcLocal, inputs: &mut Inputs, captures: bool) -> RValue {
            let incoming = RcLocal::default();
            incoming.0.lock().add_source_binding(SourceBinding {
                origin: BindingOrigin::DebugUpvalue { prototype: level, slot: 0 },
                name: format!("capture{level}"),
            });
            incoming.record_definition_lineage();
            for offset in 0..8 {
                incoming.0.lock().3.as_mut().unwrap().add(10_000 + level as u64 * 8 + offset);
            }
            incoming.0.lock().4.separate_from_parameter = level % 2 == 1;
            let mut values = vec![incoming.clone().into()];
            if level < depth {
                values.push(descend(level + 1, depth, &incoming, inputs, captures));
            }
            let body = vec![If::new(Literal::Boolean(true).into(),
                vec![Return::new(values).into()].into(), Block::default()).into()].into();
            let function = ByAddress(Arc::new(Mutex::new(Function { body, ..Default::default() })));
            inputs.insert(function.clone(), if captures { vec![incoming] } else { vec![] });
            Closure { node_origin: Default::default(), function,
                upvalues: if !captures { vec![] } else if level % 2 == 0 {
                    vec![Upvalue::Copy(capture.clone())]
                } else { vec![Upvalue::Ref(capture.clone())] } }.into()
        }
        crate::reset_local_ids();
        let cell = RcLocal::default();
        cell.0.lock().0 = Some("cell".into());
        cell.0.lock().4.parameter = true;
        cell.record_definition_lineage();
        let mut inputs = Inputs::default();
        let closure = descend(0, depth, &cell, &mut inputs, captures);
        (vec![Return::new(vec![cell.into(), closure.clone(), closure]).into()].into(), inputs)
    }

    fn snapshot(body: &mut Block) -> Vec<(u64, Local, usize)> {
        let mut result = Vec::new();
        for statement in &mut body.0 {
            for local in statement.values_read().into_iter().chain(statement.values_written()) {
                result.push((local.stable_id(), local.0.lock().clone(), Arc::count(&local.0.0)));
            }
            statement.traverse_rvalues(&mut |value| {
                if let RValue::Closure(closure) = value {
                    result.extend(snapshot(&mut closure.function.lock().body));
                }
            });
            visit_blocks(statement, |block| result.extend(snapshot(block)));
        }
        result
    }

    #[test]
    fn copies_capturing_other_cells_get_a_body_each() {
        // Two copies of one closure statement share the function body; each
        // captures its own cell (a structurer copy). Each body must read its
        // own copy's cell once linked.
        let input = RcLocal::default();
        let function = ByAddress(Arc::new(Mutex::new(Function {
            body: vec![Return::new(vec![input.clone().into()]).into()].into(),
            ..Default::default()
        })));
        let mut inputs = Inputs::default();
        inputs.insert(function.clone(), vec![input]);
        let (first, second) = (RcLocal::default(), RcLocal::default());
        let closure = |cell: &RcLocal| -> RValue {
            Closure { node_origin: Default::default(), function: function.clone(),
                upvalues: vec![Upvalue::Ref(cell.clone())] }.into()
        };
        let mut body: Block = vec![Return::new(vec![closure(&first), closure(&second)]).into()].into();
        link_upvalues(&mut body, &mut inputs);
        let Statement::Return(r#return) = &body.0[0] else { unreachable!() };
        let read = |value: &RValue| {
            let RValue::Closure(closure) = value else { unreachable!() };
            let body = closure.function.lock().body.clone();
            let Statement::Return(inner) = &body.0[0] else { unreachable!() };
            inner.values[0].as_local().unwrap().clone()
        };
        assert_eq!(read(&r#return.values[0]), first);
        assert_eq!(read(&r#return.values[1]), second);
        assert_eq!(inputs.len(), 2, "the copy's body keeps the inputs' name evidence");
    }

    #[test]
    fn top_down_linking_matches_bottom_up_cells_evidence_owners_and_format() {
        for captures in [false, true] {
            for depth in [0, 1, 3, 20, 40] {
                let (mut old, old_inputs) = fixture(depth, captures);
                reference(&mut old, &old_inputs);
                let expected = snapshot(&mut old);
                let expected_text = old.to_string();
                let (mut new, mut new_inputs) = fixture(depth, captures);
                link_upvalues(&mut new, &mut new_inputs);
                assert_eq!(snapshot(&mut new), expected, "depth={depth} captures={captures}");
                assert_eq!(new.to_string(), expected_text);
            }
        }
    }
}
