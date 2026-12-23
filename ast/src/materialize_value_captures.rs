use by_address::ByAddress;
use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};
use triomphe::Arc;

use crate::{
    Assign, Block, Function, LocalRw, RValue, RcLocal, Statement, Traverse, Upvalue,
    replace_locals::replace_locals, simplify_gotos::dc_block,
};

/// Materialize a by-value (`Upvalue::Copy`) capture of a LOOP-MUTATED local as an
/// explicit per-iteration snapshot `local snap = L`, redirecting the closure to
/// read `snap`.
///
/// Luau emits a value-capture (`LCT_VAL`) only for a local that is never mutated
/// after the closure is created, so a value-captured local that the decompiler
/// shows as mutated by the ENCLOSING LOOP has been coalesced onto the loop
/// variable. The rendered closure then captures that variable by reference (Lua
/// closures are by-ref) and every instance reads its final value:
///
/// ```text
///   for i = 1, 3 do t[i] = function() return i end end   -- prints 3,3,3 not 1,2,3
/// ```
///
/// Snapshotting restores the per-iteration binding faithfully — a value capture IS
/// a snapshot of the value at closure-creation time — WITHOUT an SSA-level "don't
/// coalesce" guard (which strands loop-carried copies the restructurer cannot
/// lower, or a write-back that clobbers the source). It is scoped to the enclosing
/// loop's mutated locals so stable upvalues (a module config captured by value) are
/// left untouched. `local snap = L` is itself captured, so `inline_temps` /
/// `copy_cleanup` (which refuse to touch a captured local) leave it intact.
///
/// Precondition (SSA destruction's invariant I1): the statement creating a
/// closure never writes, into a by-value capture's variable, a value other
/// than the captured one. So `L = function() ... L ... end` always captures
/// the closure itself, and only writes after the creating statement can need
/// a snapshot: no AST shape could tell the two meanings of that statement apart.
pub fn materialize_value_captures(block: &mut Block) {
    if crate::functions::any_creating(block, |body, _| may_rewrite(body)) {
        // A shared function is told by its owners.
        crate::functions::unowned(block, |block| {
            materialize_in_block(block, &FxHashSet::default(), &[]);
        });
    }
}

/// Whether a closure of this function captures by value a local the function
/// writes other than by declaring it before, which every rewrite needs.
/// `copied`: the locals captured so far; `stored`: those written.
fn may_rewrite(body: &Block) -> bool {
    fn scan(block: &Block, in_loop: bool, copied: &mut FxHashSet<u64>, stored: &mut FxHashSet<u64>) -> bool {
        block.0.iter().any(|statement| {
            let mut found = false;
            crate::functions::closures(statement, &mut |closure| {
                for upvalue in &closure.upvalues {
                    if let Upvalue::Copy(local) = upvalue {
                        found |= stored.contains(&local.stable_id());
                        copied.insert(local.stable_id());
                    }
                }
            });
            let is_loop = matches!(statement, Statement::NumericFor(_) | Statement::GenericFor(_));
            // `loop_mutated_set` takes the variables of a loop in a loop for stored.
            let declares = is_loop && !in_loop || matches!(statement, Statement::Assign(assign) if assign.prefix);
            found = found || !statement.visit_local_writes(&mut |local| {
                if !declares {
                    stored.insert(local.stable_id());
                }
                !copied.contains(&local.stable_id())
            });
            let in_loop = in_loop || is_loop || matches!(statement, Statement::While(_) | Statement::Repeat(_));
            crate::functions::child_blocks(statement, &mut |child| found = found || scan(child, in_loop, copied, stored));
            found
        })
    }
    scan(body, false, &mut FxHashSet::default(), &mut FxHashSet::default())
}

/// `loop_mutated`: the locals the enclosing loops write, which a closure made
/// in one may outlive; `later`: for each enclosing block, the locals written
/// after the statement holding this one ([`RcLocal::stable_id`]). A `Copy`
/// capture of a local either holds is the C6 bug: the closure, by reference in
/// source, would see the later write (a loop's next iteration, or a value
/// coalescing put in the same local after the closure was made).
///
/// Statements run last to first, so the writes after each one are known when
/// it runs, and a nested block hands its writes up instead of being walked
/// again at every level. Returns the locals `block` writes, nested blocks
/// included, closure bodies aside.
fn materialize_in_block(
    block: &mut Block,
    loop_mutated: &FxHashSet<RcLocal>,
    later: &[&FxHashSet<u64>],
) -> FxHashSet<u64> {
    let mut written_after = FxHashSet::default();
    let mut index = block.0.len();
    while index > 0 {
        index -= 1;
        let mutated = |local: &RcLocal| {
            let id = local.stable_id();
            loop_mutated.contains(local)
                || written_after.contains(&id)
                || later.iter().any(|writes| writes.contains(&id))
        };
        // Closure bodies are a fresh scope: their own loops, not this one.
        let mut functions = Vec::new();
        let mut captures_by_value = false;
        let mut snapshots_needed = false;
        block.0[index].post_traverse_rvalues(&mut |rvalue| -> Option<()> {
            if let RValue::Closure(closure) = rvalue {
                for upvalue in &closure.upvalues {
                    if let Upvalue::Copy(local) = upvalue {
                        captures_by_value = true;
                        snapshots_needed |= mutated(local);
                    }
                }
                functions.push(closure.function.clone());
            }
            None
        });
        for function in functions {
            materialize_in_block(&mut function.lock().body, &FxHashSet::default(), &[]);
        }
        // Nested control flow: an `if` inherits the enclosing loop; a nested loop
        // adds its own mutated locals to the enclosing set. A closure in the
        // nested loop may capture an outer loop variable, so replacing the set
        // would lose the snapshot requirement for that variable.
        let nested_loop = |block: &Block, variables: &[RcLocal]| {
            let mut mutated = loop_mutated_set(block, variables);
            mutated.extend(loop_mutated.iter().cloned());
            mutated
        };
        let nested_writes = match &block.0[index] {
            Statement::If(_) | Statement::While(_) | Statement::Repeat(_) | Statement::NumericFor(_)
            | Statement::GenericFor(_) => {
                let chain = later.iter().copied().chain([&written_after]).collect::<Vec<_>>();
                match &block.0[index] {
                    Statement::If(r#if) => {
                        let mut writes = materialize_in_block(&mut r#if.then_block.lock(), loop_mutated, &chain);
                        writes.extend(materialize_in_block(&mut r#if.else_block.lock(), loop_mutated, &chain));
                        writes
                    }
                    Statement::While(r#while) => {
                        let mutated = nested_loop(&r#while.block.lock(), &[]);
                        materialize_in_block(&mut r#while.block.lock(), &mutated, &chain)
                    }
                    Statement::Repeat(repeat) => {
                        let mutated = nested_loop(&repeat.block.lock(), &[]);
                        materialize_in_block(&mut repeat.block.lock(), &mutated, &chain)
                    }
                    // A `for` binds its variables anew on every trip, as a
                    // `local` does: only writes in its body change them.
                    Statement::NumericFor(numeric_for) => {
                        let mutated = nested_loop(&numeric_for.block.lock(), &[]);
                        materialize_in_block(&mut numeric_for.block.lock(), &mutated, &chain)
                    }
                    Statement::GenericFor(generic_for) => {
                        let mutated = nested_loop(&generic_for.block.lock(), &[]);
                        materialize_in_block(&mut generic_for.block.lock(), &mutated, &chain)
                    }
                    _ => unreachable!(),
                }
            }
            _ => FxHashSet::default(),
        };

        if captures_by_value && let Some(target) = captures_own_fresh_binding(&block.0, index) {
            let Statement::Assign(assign) = &mut block.0[index] else { unreachable!() };
            let RValue::Closure(closure) = &mut assign.right[0] else { unreachable!() };
            for upvalue in &mut closure.upvalues {
                if matches!(upvalue, Upvalue::Copy(local) if *local == target) {
                    *upvalue = Upvalue::Ref(target.clone());
                }
            }
        }
        // Snapshot mutated value-captures, declared right before the
        // statement that creates the closure.
        // A self capture assigned to an existing binding must also get
        // its own declaration. The fresh-binding case above has already
        // converted the self capture to a reference.
        let may_capture_self = captures_by_value && matches!(&block.0[index],
            Statement::Assign(assign) if matches!(assign.right.as_slice(), [RValue::Closure(_)]));
        let snapshots = if snapshots_needed || may_capture_self {
            snapshot_value_captures(&mut block.0[index], &mutated)
        } else {
            Vec::new()
        };
        // Still a write of the same locals when a self capture moved its
        // closure into the statements before it.
        block.0[index].visit_local_writes(&mut |local| {
            written_after.insert(local.stable_id());
            true
        });
        written_after.extend(nested_writes);
        for snapshot in snapshots.into_iter().rev() {
            block.0.insert(index, snapshot);
        }
    }
    written_after
}

/// Loop variable(s) plus every local assigned in the loop body OUTSIDE a
/// nested closure (a closure's writes are to its own private copy of a
/// captured value). A `local` statement in the body binds its locals anew on
/// every trip: a closure of one trip keeps that trip's binding, which only a
/// later assignment changes (also counted after the closure, as
/// `written_after`), so the declaration alone is no write of the loop.
fn loop_mutated_set(block: &Block, loop_vars: &[RcLocal]) -> FxHashSet<RcLocal> {
    let mut set: FxHashSet<RcLocal> = loop_vars.iter().cloned().collect();
    collect_written_outside_closures(block, &mut set);
    set
}

fn collect_written_outside_closures(block: &Block, set: &mut FxHashSet<RcLocal>) {
    for statement in &block.0 {
        if !matches!(statement, Statement::Assign(assign) if assign.prefix) {
            for written in statement.values_written() {
                set.insert(written.clone());
            }
        }
        match statement {
            Statement::If(r#if) => {
                collect_written_outside_closures(&r#if.then_block.lock(), set);
                collect_written_outside_closures(&r#if.else_block.lock(), set);
            }
            Statement::While(r#while) => {
                collect_written_outside_closures(&r#while.block.lock(), set)
            }
            Statement::Repeat(repeat) => {
                collect_written_outside_closures(&repeat.block.lock(), set)
            }
            Statement::NumericFor(numeric_for) => {
                collect_written_outside_closures(&numeric_for.block.lock(), set)
            }
            Statement::GenericFor(generic_for) => {
                collect_written_outside_closures(&generic_for.block.lock(), set)
            }
            _ => {}
        }
    }
}

/// For every `Upvalue::Copy(L)` in a closure embedded in `statement`'s expressions
/// where `L` is `mutated` (written again while the closure may run), replace
/// `L` with a fresh `snap` in the closure body and the upvalue, returning the
/// `local snap = L` declarations to insert.
fn snapshot_value_captures(statement: &mut Statement, mutated: &dyn Fn(&RcLocal) -> bool) -> Vec<Statement> {
    let mut snapshots = Vec::new();
    if let Some(mut definition) = define_self_capture(statement) {
        snapshots = snapshot_value_captures(&mut definition[1], mutated);
        snapshots.extend(definition);
        return snapshots;
    }
    statement.post_traverse_rvalues(&mut |rvalue| -> Option<()> {
        if let RValue::Closure(closure) = rvalue {
            let to_snapshot: Vec<(usize, RcLocal)> = closure
                .upvalues
                .iter()
                .enumerate()
                .filter_map(|(i, upvalue)| match upvalue {
                    Upvalue::Copy(local) if mutated(local) => {
                        Some((i, local.clone()))
                    }
                    _ => None,
                })
                .collect();
            // De-inline duplicates a region by SHALLOW-cloning the `RValue::Closure`,
            // so sibling duplicates can share one Function Arc while keeping separate
            // `upvalues` vectors. Snapshotting mutates the function body recursively;
            // sharing would leak the L->snap rename to siblings (which do not receive
            // this instance's declaration). Clone the entire function/closure tree,
            // including nested closure bodies, before applying the map. A memo preserves
            // recursive closure graphs without minting duplicate nodes indefinitely.
            // A body only this closure holds is renamed in place: a clone would
            // share its parameters with the dropped original, and a parameter
            // nothing reads would no longer look unused.
            if !to_snapshot.is_empty() && Arc::strong_count(&closure.function.0) > 1 {
                let mut memo = FxHashMap::default();
                closure.function = ByAddress(clone_function_tree(&closure.function.0, &mut memo));
            }
            for (upvalue_index, local) in to_snapshot {
                let snap = RcLocal::default();
                let mut map: FxHashMap<RcLocal, RcLocal> = FxHashMap::default();
                map.insert(local.clone(), snap.clone());
                replace_locals(&mut closure.function.lock().body, &map);
                closure.upvalues[upvalue_index] = Upvalue::Copy(snap.clone());
                let mut declaration = Assign::new(vec![snap.into()], vec![RValue::Local(local)]);
                declaration.prefix = true;
                snapshots.push(declaration.into());
            }
        }
        None
    });
    snapshots
}

/// `L = function() ... L ... end` capturing `L` by value, where `L` is declared
/// in this block and assigned nowhere else: each run of the block has its own
/// `L`, holding this closure, so capturing it by reference is the same.
fn captures_own_fresh_binding(statements: &[Statement], index: usize) -> Option<RcLocal> {
    let Statement::Assign(assign) = &statements[index] else { return None };
    let [crate::LValue::Local(target)] = assign.left.as_slice() else { return None };
    let [RValue::Closure(closure)] = assign.right.as_slice() else { return None };
    if !closure.upvalues.iter().any(|upvalue| matches!(upvalue, Upvalue::Copy(local) if local == target)) {
        return None;
    }
    let declares = |statement: &Statement| matches!(statement, Statement::Assign(declaration)
        if declaration.prefix && declaration.right.is_empty()
            && declaration.left.iter().any(|left| matches!(left, crate::LValue::Local(local) if local == target)));
    if !assign.prefix && !statements[..index].iter().any(declares) {
        return None;
    }
    let mut writes = 0;
    count_writes(statements, target, &declares, &mut writes);
    (writes == 1).then(|| target.clone())
}

/// Assignments to `local` in `statements` and their nested blocks, closure
/// bodies aside, bare declarations (`declares`) not counted.
fn count_writes(statements: &[Statement], local: &RcLocal, declares: &dyn Fn(&Statement) -> bool, writes: &mut usize) {
    for statement in statements {
        if !declares(statement) {
            *writes += statement.values_written().into_iter().filter(|written| *written == local).count();
        }
        match statement {
            Statement::If(node) => {
                count_writes(&node.then_block.lock().0, local, declares, writes);
                count_writes(&node.else_block.lock().0, local, declares, writes);
            }
            Statement::While(node) => count_writes(&node.block.lock().0, local, declares, writes),
            Statement::Repeat(node) => count_writes(&node.block.lock().0, local, declares, writes),
            Statement::NumericFor(node) => count_writes(&node.block.lock().0, local, declares, writes),
            Statement::GenericFor(node) => count_writes(&node.block.lock().0, local, declares, writes),
            _ => {}
        }
    }
}

/// `L = function() ... L ... end` capturing `L` by value captures itself: the
/// VM stores the closure before it reads the captures, so no snapshot taken
/// before the statement holds it. The closure gets a binding of its own that
/// nothing else assigns, `local own; own = function() ... own ... end`, and
/// the statement assigns that (`L = own`). Returns the two statements to put
/// before it.
fn define_self_capture(statement: &mut Statement) -> Option<[Statement; 2]> {
    let Statement::Assign(assign) = statement else { return None };
    let [crate::LValue::Local(target)] = assign.left.as_slice() else { return None };
    let [RValue::Closure(closure)] = assign.right.as_mut_slice() else { return None };
    if !closure.upvalues.iter().any(|upvalue| matches!(upvalue, Upvalue::Copy(local) if local == target)) {
        return None;
    }
    let target = target.clone();
    let own = RcLocal::default();
    // The body may be shared with de-inline duplicates (see below).
    closure.function = ByAddress(clone_function_tree(&closure.function.0, &mut FxHashMap::default()));
    replace_locals(&mut closure.function.lock().body, &FxHashMap::from_iter([(target.clone(), own.clone())]));
    for upvalue in &mut closure.upvalues {
        if matches!(upvalue, Upvalue::Copy(local) if *local == target) {
            *upvalue = Upvalue::Ref(own.clone());
        }
    }
    let closure = std::mem::replace(&mut assign.right[0], RValue::Local(own.clone()));
    let mut declaration = Assign::new(vec![own.clone().into()], Vec::new());
    declaration.prefix = true;
    Some([declaration.into(), Assign::new(vec![own.into()], vec![closure]).into()])
}

/// Deep-clone a Function and every nested closure body while preserving RcLocal
/// identities. Materialization runs after upvalue linking, so fresh Function
/// addresses are safe here (later passes build any identity maps from the cloned
/// tree). The memo also handles a recursive closure graph if one is synthesized.
pub(crate) fn clone_function_tree(
    function: &Arc<Mutex<Function>>,
    memo: &mut FxHashMap<*const Mutex<Function>, Arc<Mutex<Function>>>,
) -> Arc<Mutex<Function>> {
    let key = Arc::as_ptr(function);
    if let Some(existing) = memo.get(&key) {
        return existing.clone();
    }

    // Install a placeholder before descending so a self/mutually recursive
    // closure graph resolves back to the same clone instead of recursing forever.
    let clone = Arc::new(Mutex::new(Function::default()));
    memo.insert(key, clone.clone());

    let (
        bytecode_proto_id,
        bytecode_function_id,
        closure_constant,
        retain_for_reconstruction,
        named_store_fold,
        inlined_by_compiler,
        keeps_snapshots,
        orphans,
        native,
        name,
        parameters,
        parameter_annotations,
        return_annotation,
        source_lines,
        parameter_name_hints,
        is_variadic,
        mut body,
    ) = {
        let source = function.lock();
        (
            source.bytecode_proto_id,
            source.bytecode_function_id.clone(),
            source.closure_constant,
            source.retain_for_reconstruction,
            source.named_store_fold,
            source.inlined_by_compiler,
            source.keeps_snapshots,
            source.orphans.clone(),
            source.native,
            source.name.clone(),
            source.parameters.clone(),
            source.parameter_annotations.clone(),
            source.return_annotation.clone(),
            source.source_lines,
            source.parameter_name_hints.clone(),
            source.is_variadic,
            dc_block(&source.body),
        )
    };
    remint_nested_closures(&mut body, memo);
    *clone.lock() = Function {
        bytecode_proto_id,
        bytecode_function_id,
        closure_constant,
        retain_for_reconstruction,
        named_store_fold,
        inlined_by_compiler,
        keeps_snapshots,
        orphans,
        native,
        name,
        unnamed: false,
        parameters,
        parameter_annotations,
        return_annotation,
        source_lines,
        parameter_name_hints,
        is_variadic,
        // A copy made after lowering: nothing asks whether it may change.
        lowered: false,
        body,
    };
    clone
}

fn remint_nested_closures(
    block: &mut Block,
    memo: &mut FxHashMap<*const Mutex<Function>, Arc<Mutex<Function>>>,
) {
    for statement in &mut block.0 {
        statement.traverse_rvalues(&mut |rvalue| {
            if let RValue::Closure(closure) = rvalue {
                closure.function = ByAddress(clone_function_tree(&closure.function.0, memo));
            }
        });
        match statement {
            Statement::If(node) => {
                remint_nested_closures(&mut node.then_block.lock(), memo);
                remint_nested_closures(&mut node.else_block.lock(), memo);
            }
            Statement::While(node) => remint_nested_closures(&mut node.block.lock(), memo),
            Statement::Repeat(node) => remint_nested_closures(&mut node.block.lock(), memo),
            Statement::NumericFor(node) => remint_nested_closures(&mut node.block.lock(), memo),
            Statement::GenericFor(node) => remint_nested_closures(&mut node.block.lock(), memo),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::materialize_value_captures;
    use crate::{
        Assign, Block, Closure, Function, Literal, LValue, Local, NumericFor, RValue, RcLocal,
        Return, Statement, Upvalue,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_owned())))
    }

    fn number(value: f64) -> RValue {
        Literal::Number(value).into()
    }

    #[test]
    fn recursive_value_assigned_into_an_outer_slot_keeps_its_own_identity() {
        let slot = local("fallback");
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function {
                body: Block(vec![Return::new(vec![RValue::Local(slot.clone())]).into()]),
                ..Function::default()
            }))),
            upvalues: vec![Upvalue::Copy(slot.clone())],
        };
        let mut block = Block(vec![
            Assign::new(vec![LValue::Local(slot.clone())], vec![closure.into()]).into(),
        ]);
        materialize_value_captures(&mut block);
        assert_eq!(block.0.len(), 3);
        let own = block.0[0].as_assign().unwrap().left[0].as_local().unwrap();
        assert_ne!(own, &slot);
        let definition = block.0[1].as_assign().unwrap();
        let RValue::Closure(saved) = &definition.right[0] else { unreachable!() };
        assert!(matches!(&saved.upvalues[0], Upvalue::Ref(local) if local == own));
        let copy = block.0[2].as_assign().unwrap();
        assert_eq!(copy.left[0].as_local(), Some(&slot));
        assert!(matches!(&copy.right[0], RValue::Local(local) if local == own));
    }

    /// `local x; for i = 1, 3 do x = i; for j = 1, 3 do slot = function()
    /// return x end end end`: `x` outlives the outer loop, which writes it, so
    /// the inner closure snapshots it. A `for` variable itself is new on every
    /// trip and is copied as it is ([`a_for_variable_needs_no_snapshot`]).
    #[test]
    fn nested_loop_preserves_enclosing_mutated_capture_snapshot() {
        let outer_counter = local("i");
        let carried = local("x");
        let inner_counter = local("j");
        let destination = local("slot");
        let function = Arc::new(Mutex::new(Function {
            body: Block(vec![Return::new(vec![RValue::Local(carried.clone())]).into()]),
            ..Function::default()
        }));
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(function),
            upvalues: vec![Upvalue::Copy(carried.clone())],
        });
        let inner = NumericFor::new(
            number(1.0),
            number(3.0),
            number(1.0),
            inner_counter,
            Block(vec![
                Assign::new(vec![LValue::Local(destination)], vec![closure]).into(),
            ]),
        );
        let outer = NumericFor::new(
            number(1.0),
            number(3.0),
            number(1.0),
            outer_counter.clone(),
            Block(vec![
                Assign::new(vec![LValue::Local(carried.clone())], vec![RValue::Local(outer_counter)]).into(),
                Statement::NumericFor(Box::new(inner)).into(),
            ]),
        );
        let mut block = Block(vec![Statement::NumericFor(Box::new(outer)).into()]);

        materialize_value_captures(&mut block);

        let outer = block[0].as_numeric_for().unwrap();
        let outer_body = outer.block.lock();
        let inner = outer_body[1].as_numeric_for().unwrap();
        let inner_body = inner.block.lock();
        let Statement::Assign(snapshot) = &inner_body[0] else {
            panic!("expected a snapshot declaration before the closure assignment");
        };
        let LValue::Local(snapshot_local) = &snapshot.left[0] else {
            panic!("expected the snapshot to declare a local");
        };
        assert!(snapshot.prefix);
        assert_eq!(snapshot.right, vec![RValue::Local(carried)]);
        let Statement::Assign(assignment) = &inner_body[1] else {
            panic!("expected the closure assignment after the snapshot");
        };
        let RValue::Closure(closure) = &assignment.right[0] else {
            panic!("expected closure assignment");
        };
        assert_eq!(closure.upvalues, vec![Upvalue::Copy(snapshot_local.clone())]);
        assert!(matches!(
            closure.function.lock().body[0],
            Statement::Return(ref ret) if ret.values == vec![RValue::Local(snapshot_local.clone())]
        ));
    }

    /// `for i = 1, 3 do slot = function() return i end end`: Luau gives every
    /// trip its own `i` (the closures return 1, 2, 3), so the copy needs no
    /// snapshot.
    #[test]
    fn a_for_variable_needs_no_snapshot() {
        let counter = local("i");
        let destination = local("slot");
        let function = Arc::new(Mutex::new(Function {
            body: Block(vec![Return::new(vec![RValue::Local(counter.clone())]).into()]),
            ..Function::default()
        }));
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(function),
            upvalues: vec![Upvalue::Copy(counter.clone())],
        });
        let looped = NumericFor::new(number(1.0), number(3.0), number(1.0), counter,
            Block(vec![Assign::new(vec![LValue::Local(destination)], vec![closure]).into()]));
        let mut block = Block(vec![Statement::NumericFor(Box::new(looped)).into()]);
        materialize_value_captures(&mut block);
        assert_eq!(block[0].as_numeric_for().unwrap().block.lock().len(), 1);
    }

    /// `for i = 1, 3 do local function h() end; slot = function() return h
    /// end end`: the `local` statement binds `h` anew on every trip, so the
    /// closure keeps its trip's `h` without a snapshot (one would make Luau
    /// stop sharing the literal, as `h`'s own literal lets it). Assigned again
    /// in the body, `h` is a write of the loop, and gets its snapshot.
    #[test]
    fn a_local_the_loop_body_declares_needs_no_snapshot() {
        let run = |assigned_again: bool| -> Block {
            let counter = local("i");
            let bound = local("h");
            let destination = local("slot");
            let literal = |body: Block, upvalues: Vec<Upvalue>| {
                RValue::Closure(Closure {
                    node_origin: Default::default(),
                    function: ByAddress(Arc::new(Mutex::new(Function { body, ..Function::default() }))),
                    upvalues,
                })
            };
            let mut declaration = Assign::new(vec![LValue::Local(bound.clone())], vec![literal(Block(vec![]), vec![])]);
            declaration.prefix = true;
            let reads_bound = Block(vec![Return::new(vec![RValue::Local(bound.clone())]).into()]);
            let mut body = vec![
                declaration.into(),
                Assign::new(vec![LValue::Local(destination)], vec![literal(reads_bound, vec![Upvalue::Copy(bound.clone())])])
                    .into(),
            ];
            if assigned_again {
                body.push(Assign::new(vec![LValue::Local(bound)], vec![number(1.0)]).into());
            }
            let r#for = NumericFor::new(number(1.0), number(3.0), number(1.0), counter, Block(body));
            let mut block = Block(vec![Statement::NumericFor(Box::new(r#for)).into()]);
            materialize_value_captures(&mut block);
            let body = block[0].as_numeric_for().unwrap().block.lock().clone();
            body
        };
        assert_eq!(run(false).len(), 2, "no snapshot of a local the body declares");
        assert_eq!(run(true).len(), 4, "a snapshot of one the body assigns again");
    }

    /// A body only its closure holds is renamed where it is: a copy would
    /// share the parameters with the dropped original, and an unused one would
    /// no longer read as `_`.
    #[test]
    fn an_unshared_body_is_renamed_in_place() {
        let counter = local("i");
        let carried = local("x");
        let unused = local("unused");
        let slot = local("slot");
        let function = Arc::new(Mutex::new(Function {
            parameters: vec![unused.clone()],
            body: Block(vec![Return::new(vec![RValue::Local(carried.clone())]).into()]),
            ..Function::default()
        }));
        let identity = Arc::as_ptr(&function) as usize;
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(function),
            upvalues: vec![Upvalue::Copy(carried.clone())],
        });
        let body = Block(vec![
            Assign::new(vec![LValue::Local(carried)], vec![RValue::Local(counter.clone())]).into(),
            Assign::new(vec![LValue::Local(slot)], vec![closure]).into(),
        ]);
        let loop_statement = NumericFor::new(number(1.0), number(2.0), number(1.0), counter, body);
        let mut block = Block(vec![Statement::NumericFor(Box::new(loop_statement)).into()]);

        materialize_value_captures(&mut block);

        let outer = block[0].as_numeric_for().unwrap();
        let body = outer.block.lock();
        let RValue::Closure(closure) = &body[2].as_assign().unwrap().right[0] else {
            panic!("expected the closure after its snapshot");
        };
        assert_eq!(Arc::as_ptr(&closure.function.0) as usize, identity);
        assert_eq!(Arc::count(&unused.0 .0), 2);
    }

    #[test]
    fn shared_nested_closure_bodies_are_cloned_before_snapshot_rename() {
        let loop_counter = local("i");
        let counter = local("x");
        let first_slot = local("first");
        let second_slot = local("second");
        let nested_function = Arc::new(Mutex::new(Function {
            body: Block(vec![Return::new(vec![RValue::Local(counter.clone())]).into()]),
            ..Function::default()
        }));
        let outer_function = Arc::new(Mutex::new(Function {
            body: Block(vec![
                Return::new(vec![RValue::Closure(Closure {
                    node_origin: Default::default(),
                    function: ByAddress(nested_function.clone()),
                    upvalues: vec![Upvalue::Copy(counter.clone())],
                })])
                .into(),
            ]),
            ..Function::default()
        }));
        let make_closure = || {
            RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(outer_function.clone()),
                upvalues: vec![Upvalue::Copy(counter.clone())],
            })
        };
        let loop_body = Block(vec![
            Assign::new(vec![LValue::Local(counter.clone())], vec![RValue::Local(loop_counter.clone())]).into(),
            Assign::new(vec![LValue::Local(first_slot)], vec![make_closure()]).into(),
            Assign::new(vec![LValue::Local(second_slot)], vec![make_closure()]).into(),
        ]);
        let loop_statement = NumericFor::new(
            number(1.0),
            number(2.0),
            number(1.0),
            loop_counter,
            loop_body,
        );
        let mut block = Block(vec![Statement::NumericFor(Box::new(loop_statement)).into()]);

        materialize_value_captures(&mut block);

        let outer = block[0].as_numeric_for().unwrap();
        let body = outer.block.lock();
        let first = body[2].as_assign().unwrap();
        let second = body[4].as_assign().unwrap();
        let RValue::Closure(first_outer) = &first.right[0] else {
            panic!("expected first outer closure");
        };
        let RValue::Closure(second_outer) = &second.right[0] else {
            panic!("expected second outer closure");
        };
        assert!(!Arc::ptr_eq(&first_outer.function.0, &second_outer.function.0));
        let Upvalue::Copy(first_snapshot) = &first_outer.upvalues[0] else {
            panic!("expected first snapshot capture");
        };
        let Upvalue::Copy(second_snapshot) = &second_outer.upvalues[0] else {
            panic!("expected second snapshot capture");
        };

        let nested_function = |outer: &RValue| {
            let RValue::Closure(outer) = outer else {
                unreachable!()
            };
            let function = outer.function.lock();
            let Statement::Return(ret) = &function.body[0] else {
                panic!("expected nested closure return");
            };
            let RValue::Closure(nested) = &ret.values[0] else {
                panic!("expected nested closure");
            };
            nested.function.0.clone()
        };
        let first_nested = nested_function(&first.right[0]);
        let second_nested = nested_function(&second.right[0]);
        assert!(!Arc::ptr_eq(&first_nested, &second_nested));
        assert!(matches!(
            first_nested.lock().body[0],
            Statement::Return(ref ret) if ret.values[0] == RValue::Local(first_snapshot.clone())
        ));
        assert!(matches!(
            second_nested.lock().body[0],
            Statement::Return(ref ret) if ret.values[0] == RValue::Local(second_snapshot.clone())
        ));
    }
}
