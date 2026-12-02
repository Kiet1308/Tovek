//! A multiple assignment to existing locals from one call.
//!
//! `x, y = f()` into locals or upvalues compiles to a call into fresh
//! registers followed by one store per target, which the lifter shows as
//! temporaries:
//!
//! ```lua
//! local v3, v4 = pcall(load)            -->  v, v2 = pcall(load)
//! v = v3
//! v2 = v4
//! ```
//!
//! When every temporary is generated and read only by its store, and the
//! stores directly follow the call, the multiple assignment does the same: the
//! call runs once, then every target takes its value, with nothing in between.
//! Folding first lets naming see the call's results land in the targets
//! (`success, result = pcall(load)`).
//!
//! Where only some of the results pass through a temporary, the rest are in
//! their targets already:
//!
//! ```lua
//! local v3                              -->  v, v2 = pcall(load)
//! v, v3 = pcall(load)
//! v2 = v3
//! ```
//!
//! A swap `a, b = b, a` is split the same way, through one temporary:
//!
//! ```lua
//! local v3 = left                       -->  left, right = right, left
//! left = right
//! right = v3
//! ```


use crate::{inline_temps::Usages, Block, LValue, RValue, RcLocal, Statement};

pub fn fold_tuple_copies(block: &mut Block) {
    // The shape is rare; count usage only when some block contains it.
    if crate::functions::any(block, has_shape) {
        let usage = crate::inline_temps::collect_usage(block);
        crate::functions::each(block, |body, _| fold_block(body, &usage));
    }
}

fn has_shape(block: &Block) -> bool {
    block.0.windows(2).any(|pair| tuple(&pair[0]).is_some_and(|(_, temporaries)| copied_from(&pair[1], &temporaries, line(&pair[0])).is_some()))
        || block.0.windows(3).any(|triple| swap_shape(triple).is_some())
        || block.0.iter().any(|statement| {
            match statement {
                Statement::If(r#if) => has_shape(&r#if.then_block.lock()) || has_shape(&r#if.else_block.lock()),
                Statement::While(r#while) => has_shape(&r#while.block.lock()),
                Statement::Repeat(repeat) => has_shape(&repeat.block.lock()),
                Statement::NumericFor(numeric_for) => has_shape(&numeric_for.block.lock()),
                Statement::GenericFor(generic_for) => has_shape(&generic_for.block.lock()),
                _ => false,
            }
        })
}

fn fold_block(block: &mut Block, usage: &Usages) {
    for statement in &mut block.0 {
        match statement {
            Statement::If(r#if) => {
                fold_block(&mut r#if.then_block.lock(), usage);
                fold_block(&mut r#if.else_block.lock(), usage);
            }
            Statement::While(r#while) => fold_block(&mut r#while.block.lock(), usage),
            Statement::Repeat(repeat) => fold_block(&mut repeat.block.lock(), usage),
            Statement::NumericFor(numeric_for) => fold_block(&mut numeric_for.block.lock(), usage),
            Statement::GenericFor(generic_for) => fold_block(&mut generic_for.block.lock(), usage),
            _ => {}
        }
    }
    let mut index = 0;
    while index < block.0.len() {
        if let Some(targets) = targets(&block.0, index, usage) {
            block.0.drain(index + 1..=index + targets.len());
            let Statement::Assign(assign) = &mut block.0[index] else { unreachable!() };
            assign.left = targets;
            assign.prefix = false;
        } else if let Some(stored) = stored(&block.0, index, usage) {
            block.0.drain(index + 1..=index + stored.len());
            let Statement::Assign(assign) = &mut block.0[index] else { unreachable!() };
            let mut temporaries = Vec::new();
            for (slot, target) in stored {
                temporaries.push(std::mem::replace(&mut assign.left[slot], target));
            }
            for at in (0..index).rev() {
                let Statement::Assign(declaration) = &mut block.0[at] else { continue };
                if !bare(declaration) { continue; }
                declaration.left.retain(|local| !temporaries.contains(local));
                if declaration.left.is_empty() {
                    block.0.remove(at);
                    index -= 1;
                }
            }
        } else if let Some((temporary, first, second)) = block.0.get(index..index + 3).and_then(swap_shape)
            && !temporary.has_source_binding()
            && !temporary.preserve_binding()
            && usage.get(temporary).is_some_and(|usage| usage.reads == 1 && usage.writes == 1 && !usage.captured)
        {
            let (first, second) = (first.clone(), second.clone());
            block.0.drain(index + 1..index + 3);
            let Statement::Assign(assign) = &mut block.0[index] else { unreachable!() };
            assign.left = vec![LValue::Local(first.clone()), LValue::Local(second.clone())];
            assign.right = vec![RValue::Local(second), RValue::Local(first)];
            assign.prefix = false;
        }
        index += 1;
    }
}

/// `local t = a; a = b; b = t` for distinct locals: (t, a, b).
fn swap_shape(statements: &[Statement]) -> Option<(&RcLocal, &RcLocal, &RcLocal)> {
    let [Statement::Assign(save), Statement::Assign(shift), Statement::Assign(restore)] = statements else {
        return None;
    };
    fn copy(assign: &crate::Assign) -> Option<(&RcLocal, &RcLocal)> {
        match (assign.left.as_slice(), assign.right.as_slice()) {
            ([LValue::Local(target)], [RValue::Local(source)]) if !assign.parallel => Some((target, source)),
            _ => None,
        }
    }
    let ((temporary, first), (shifted, second), (restored, saved)) = (copy(save)?, copy(shift)?, copy(restore)?);
    let distinct = first != second && temporary != first && temporary != second;
    (save.prefix && !shift.prefix && !restore.prefix && distinct && shifted == first && restored == second && saved == temporary)
        .then_some((temporary, first, second))
}

/// `local t`.
fn bare(declaration: &crate::Assign) -> bool {
    declaration.prefix && declaration.right.is_empty()
}

/// The locals `t1, t2, ... = <call or ...>` assigns, if it is that, and
/// whether it declares them.
fn tuple(statement: &Statement) -> Option<(bool, Vec<&RcLocal>)> {
    let Statement::Assign(assign) = statement else { return None };
    let [value] = assign.right.as_slice() else { return None };
    if assign.parallel
        || assign.left.len() < 2
        || !matches!(value, RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_) | RValue::Select(_))
    {
        return None;
    }
    Some((assign.prefix, assign.left.iter().map(LValue::as_local).collect::<Option<_>>()?))
}

fn is_temporary(local: &RcLocal, usage: &Usages, writes: usize) -> bool {
    !local.has_source_binding()
        && !local.preserve_binding()
        && usage.get(local).is_some_and(|usage| usage.reads == 1 && usage.writes == writes && !usage.captured)
}

/// `target = t` for one of `temporaries`: (target, position of `t`). A field
/// of a local stored on the line of the call (`ok, state.value = f()`) too.
fn copied_from<'a>(statement: &'a Statement, temporaries: &[&RcLocal], line: Option<u32>) -> Option<(&'a LValue, usize)> {
    let Statement::Assign(copy) = statement else { return None };
    let ([target], [RValue::Local(source)]) = (copy.left.as_slice(), copy.right.as_slice()) else {
        return None;
    };
    let stored = match target {
        LValue::Local(target) => !temporaries.contains(&target),
        LValue::Index(index) => line.is_some() && copy.node_origin.1.first() == line
            && matches!(&*index.left, RValue::Local(object) if !temporaries.contains(&object))
            && matches!(&*index.right, RValue::Literal(_)),
        _ => false,
    };
    if copy.prefix || copy.parallel || !stored {
        return None;
    }
    Some((target, temporaries.iter().position(|temporary| *temporary == source)?))
}

/// The line of a statement.
fn line(statement: &Statement) -> Option<u32> {
    crate::node_origins::statement(statement).and_then(|origin| origin.1.first())
}

/// The targets, in declaration order, of a tuple declaration at `index` whose
/// generated temporaries are each stored once into a distinct local by the
/// statements right after it and read nowhere else.
fn targets(stmts: &[Statement], index: usize, usage: &Usages) -> Option<Vec<LValue>> {
    let (true, temporaries) = tuple(&stmts[index])? else { return None };
    let copies = stmts.get(index + 1..=index + temporaries.len())?;
    let mut targets: Vec<Option<&LValue>> = vec![None; temporaries.len()];
    for copy in copies {
        let (target, slot) = copied_from(copy, &temporaries, line(&stmts[index]))?;
        if targets[slot].is_some() || targets.contains(&Some(target)) {
            return None;
        }
        targets[slot] = Some(target);
    }
    temporaries.iter().all(|temporary| is_temporary(temporary, usage, 1))
        .then(|| targets.into_iter().map(|target| target.unwrap().clone()).collect())
}

/// Which of the locals a tuple at `index` assigns the statements right after
/// it store elsewhere, and where: generated ones the block declares above.
fn stored(stmts: &[Statement], index: usize, usage: &Usages) -> Option<Vec<(usize, LValue)>> {
    let (false, locals) = tuple(&stmts[index])? else { return None };
    let mut stored: Vec<(usize, LValue)> = Vec::new();
    for (target, slot) in stmts[index + 1..].iter().map_while(|statement| copied_from(statement, &locals, line(&stmts[index]))) {
        let declared = stmts[..index].iter().any(|statement| matches!(statement, Statement::Assign(declaration)
            if bare(declaration) && declaration.left.iter().any(|left| left.as_local() == Some(locals[slot]))));
        if !declared || !is_temporary(locals[slot], usage, 2) || stored.iter().any(|(_, other)| other == target) { break; }
        stored.push((slot, target.clone()));
    }
    (!stored.is_empty()).then_some(stored)
}

#[cfg(test)]
mod tests {
    use super::fold_tuple_copies;
    use crate::{Assign, Block, Call, Global, LValue, Local, RValue, RcLocal};

    fn declare(temporaries: &[&RcLocal]) -> crate::Statement {
        let mut declaration = Assign::new(
            temporaries.iter().map(|temporary| LValue::Local((*temporary).clone())).collect(),
            vec![Call::new(RValue::Global(Global::from("pcall")), vec![RValue::Global(Global::from("load"))]).into()],
        );
        declaration.prefix = true;
        declaration.into()
    }

    fn copy(target: &RcLocal, source: &RcLocal) -> crate::Statement {
        Assign::new(vec![LValue::Local(target.clone())], vec![RValue::Local(source.clone())]).into()
    }

    #[test]
    fn stores_right_after_a_tuple_call_become_one_assignment() {
        let (ready, store) = (RcLocal::new(Local::new(Some("ready".into()))), RcLocal::new(Local::new(Some("store".into()))));
        let (first, second) = (RcLocal::new(Local::new(None)), RcLocal::new(Local::new(None)));
        let mut block = Block(vec![declare(&[&first, &second]), copy(&store, &second), copy(&ready, &first)]);
        fold_tuple_copies(&mut block);
        assert_eq!(block.to_string(), "ready, store = pcall(load)");
    }

    #[test]
    fn the_result_that_passes_through_a_temporary_is_stored_at_once() {
        let (ready, store) = (RcLocal::new(Local::new(Some("ready".into()))), RcLocal::new(Local::new(Some("store".into()))));
        let temporary = RcLocal::new(Local::new(None));
        let mut call = declare(&[&ready, &temporary]);
        call.as_assign_mut().unwrap().prefix = false;
        let mut declaration = Assign::new(vec![LValue::Local(temporary.clone())], Vec::new());
        declaration.prefix = true;
        let mut block = Block(vec![declaration.into(), call, copy(&store, &temporary)]);
        fold_tuple_copies(&mut block);
        assert_eq!(block.to_string(), "ready, store = pcall(load)");
    }

    #[test]
    fn a_swap_through_a_temporary_becomes_one_assignment() {
        let (left, right) = (RcLocal::new(Local::new(Some("left".into()))), RcLocal::new(Local::new(Some("right".into()))));
        let temporary = RcLocal::new(Local::new(None));
        let mut save = Assign::new(vec![LValue::Local(temporary.clone())], vec![RValue::Local(left.clone())]);
        save.prefix = true;
        let mut block = Block(vec![save.into(), copy(&left, &right), copy(&right, &temporary)]);
        fold_tuple_copies(&mut block);
        assert_eq!(block.to_string(), "left, right = right, left");
    }

    #[test]
    fn a_temporary_read_elsewhere_keeps_the_declaration() {
        let (ready, store) = (RcLocal::new(Local::new(Some("ready".into()))), RcLocal::new(Local::new(Some("store".into()))));
        let (first, second) = (RcLocal::new(Local::new(None)), RcLocal::new(Local::new(None)));
        let mut block = Block(vec![
            declare(&[&first, &second]),
            copy(&ready, &first),
            copy(&store, &second),
            Call::new(RValue::Global(Global::from("print")), vec![RValue::Local(second.clone())]).into(),
        ]);
        fold_tuple_copies(&mut block);
        assert!(block.to_string().starts_with("local "), "{block}");
    }
}
