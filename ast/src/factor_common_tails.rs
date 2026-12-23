//! Factor duplicated structured continuations out of conditional branches.
//!
//! Luau's inliner turns an early `return` from the callee into a jump to the
//! caller continuation.  When the CFG is converted back to a tree, that shared
//! continuation can be cloned into several branches.  Besides bloating output,
//! the clones prevent the de-inliner from seeing the original helper body.
//!
//! This pass performs the structured equivalent of CFG cross-jumping.  It is
//! deliberately exact: statements must be bit-for-bit structurally equal (local
//! identity included), and a branch/parent overlap is removed only when the
//! shared continuation is guaranteed to transfer control.

use crate::{
    deinline::{
        collect_declared_locals, unify_call, unify_local, unify_lvalue, unify_rvalue, Bindings, MatchCtx,
    },
    Block, Call, Continue, LValue, RValue, Return, Select, Statement, Traverse,
};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use triomphe::Arc;

/// Remove exact duplicate continuations throughout `body`, including closures.
/// Returns whether the AST changed.
pub fn factor_common_tails(body: &mut Block) -> bool {
    {
        let _span = crate::telemetry::Span::new("TAIL_UNSHARE");
        unshare_blocks(body);
    }
    let _span = crate::telemetry::Span::new("TAIL_SCAN");
    let mut changed = false;
    crate::functions::each_inner_first(body, |body| {
        changed |= factor_block::<true>(&mut body.0, Some(Tail::Return), FactorMode::WholeChunk);
    });
    changed
}

/// Factor only this function's structured blocks. The parallel lifter calls
/// this before declarations; nested closure functions are owned by separate
/// workers and must not be inspected or mutated through their bodies here.
pub fn factor_function_tails(body: &mut Block, protected: &FxHashSet<crate::RcLocal>) -> bool {
    {
        let _span = crate::telemetry::Span::new("TAIL_UNSHARE_FUNCTION");
        unshare_in_function(body);
    }
    let _span = crate::telemetry::Span::new("TAIL_SCAN_FUNCTION");
    factor_block::<true>(
        &mut body.0,
        Some(Tail::Return),
        FactorMode::BeforeDeclarations(protected),
    )
}

#[derive(Clone, Copy)]
enum FactorMode<'a> {
    WholeChunk,
    BeforeDeclarations(&'a FxHashSet<crate::RcLocal>),
}

/// The statement that is a semantic NO-OP when appended to a block in tail
/// position: falling off the end of a function body returns nothing (`return`),
/// falling off the end of a `while`/`for` body starts the next iteration
/// (`continue`). A `repeat` body is excluded (`continue` there jumps to the
/// `until` condition with extra scoping rules). Tail position propagates to both
/// arms of an `if` that is the LAST statement of a tail block.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tail {
    Return,
    Continue,
}

impl Tail {
    fn statement(self) -> Statement {
        match self {
            Tail::Return => Statement::Return(Return::default()),
            Tail::Continue => Statement::Continue(Continue {}),
        }
    }
}

/// Give every statement owner a private nested-block tree before owner-local
/// rewrites. Luau inlining can leave shallow-cloned statements sharing these
/// Arcs; truncating one arm while it is shared would silently mutate siblings.
pub(crate) fn unshare_blocks(body: &mut Block) {
    crate::functions::each(body, |body, _| unshare_in_function(body));
}

fn unshare_in_function(body: &mut Block) {
    for statement in &mut body.0 {
        match statement {
            Statement::If(node) => {
                ensure_unique(&mut node.then_block);
                ensure_unique(&mut node.else_block);
                unshare_in_function(&mut node.then_block.lock());
                unshare_in_function(&mut node.else_block.lock());
            }
            Statement::While(node) => {
                ensure_unique(&mut node.block);
                unshare_in_function(&mut node.block.lock());
            }
            Statement::Repeat(node) => {
                ensure_unique(&mut node.block);
                unshare_in_function(&mut node.block.lock());
            }
            Statement::NumericFor(node) => {
                ensure_unique(&mut node.block);
                unshare_in_function(&mut node.block.lock());
            }
            Statement::GenericFor(node) => {
                ensure_unique(&mut node.block);
                unshare_in_function(&mut node.block.lock());
            }
            _ => {}
        }
    }
}

fn ensure_unique(block: &mut Arc<Mutex<Block>>) {
    if Arc::strong_count(block) > 1 {
        let clone = crate::simplify_gotos::dc_block(&block.lock());
        *block = Arc::new(Mutex::new(clone));
    }
}

// The false specialization is exercised by differential tests as the original
// full-rescan algorithm. Release callers instantiate only the dirty-range path.
fn factor_block<const DIRTY_ONLY: bool>(stmts: &mut Vec<Statement>, tail: Option<Tail>, mode: FactorMode<'_>) -> bool {
    let mut changed = false;

    // Work bottom-up.  Shrinking an inner continuation often exposes a larger
    // common tail in its parent on the next local fixed-point iteration.
    let n = stmts.len();
    crate::telemetry::count("tail_initial_child_visits", n as u64);
    for (index, stmt) in stmts.iter_mut().enumerate() {
        changed |= factor_children::<DIRTY_ONLY>(stmt, tail.filter(|_| index + 1 == n), mode);
    }

    loop {
        let Some(action) = find_action(stmts, tail, mode) else {
            break;
        };
        let before_len = stmts.len();
        let at = action.at();
        apply_action(stmts, action);
        crate::telemetry::count("tail_actions", 1);
        changed = true;

        // Every action mutates only this if's arms and inserts a contiguous
        // tail immediately after it (or inserts nothing for ReuseParent).
        // Revisit that interval, including the changed if's new tail context.
        // Other statements retain their child trees and tail contexts, already
        // at a fixed point from the bottom-up walk. Unsharing at the entrypoint
        // is essential: no sibling block owner may change through these arms.
        // Closure identities/captures are unchanged; matching does not inspect
        // shared closure bodies, whose root context is always Return.
        // Keep scanning the ENTIRE parent: moved statements can match a new
        // following continuation, and an earlier if can now reuse this region.
        let n = stmts.len();
        let dirty_end = at + 1 + (n - before_len);
        let revisit = if DIRTY_ONLY { at..dirty_end } else { 0..n };
        crate::telemetry::count("tail_revisited_children", revisit.len() as u64);
        crate::telemetry::count("tail_skipped_children", (n - revisit.len()) as u64);
        for index in revisit {
            changed |= factor_children::<DIRTY_ONLY>(&mut stmts[index], tail.filter(|_| index + 1 == n), mode);
        }
    }

    changed
}

/// `tail` is the tail context of `stmt`'s own position: `Some` only when `stmt`
/// is the last statement of a tail block (so its `if` arms are tail blocks too).
fn factor_children<const DIRTY_ONLY: bool>(stmt: &mut Statement, tail: Option<Tail>, mode: FactorMode<'_>) -> bool {
    match stmt {
        Statement::If(node) => {
            factor_block::<DIRTY_ONLY>(&mut node.then_block.lock().0, tail, mode)
                | factor_block::<DIRTY_ONLY>(&mut node.else_block.lock().0, tail, mode)
        }
        Statement::While(node) => {
            factor_block::<DIRTY_ONLY>(&mut node.block.lock().0, Some(Tail::Continue), mode)
        }
        Statement::Repeat(node) => factor_block::<DIRTY_ONLY>(&mut node.block.lock().0, None, mode),
        Statement::NumericFor(node) => {
            factor_block::<DIRTY_ONLY>(&mut node.block.lock().0, Some(Tail::Continue), mode)
        }
        Statement::GenericFor(node) => {
            factor_block::<DIRTY_ONLY>(&mut node.block.lock().0, Some(Tail::Continue), mode)
        }
        _ => false,
    }
}

#[derive(Clone, Debug)]
enum Action {
    /// Both arms end in the same sequence.  Move one copy after the `if`.
    MergeArms { at: usize, count: usize },
    /// Tail-position `if` (the last statement of a tail block) whose ENTIRE else
    /// arm or a suffix `S` is duplicated at the end of one or more LEAF paths of the then arm
    /// (a leaf = the deepest arm block reached by descending through
    /// last-statement `if`s). Hoist `S` after the `if`: strip it from the leaves
    /// that end with it (they now fall through into the hoisted copy) and append
    /// the tail terminator to every other fall-through leaf (a semantic no-op in
    /// tail position, keeping those paths away from `S`). This is the structured
    /// inverse of the CFG-to-tree cloning of a multi-entry shared continuation
    /// (a `continue`-guarded fall-through in the source), which `MergeArms`
    /// cannot see because the clones sit at different nesting depths.
    HoistLeafTails {
        at: usize,
        count: usize,
        /// Leaf paths of the then arm as then/else choices from the arm's own
        /// last `if` downwards, with whether the leaf ends in `S` (strip) or
        /// needs the terminator.
        leaves: Vec<(Vec<bool>, bool)>,
        terminator: Tail,
    },
    /// One or both arms end in the terminal prefix immediately following the
    /// `if`.  Let those arms fall through to the parent copy instead.
    ReuseParent {
        at: usize,
        then_count: usize,
        else_count: usize,
    },
}

fn should_factor_tail(stmts: &[Statement], mode: FactorMode<'_>) -> bool {
    let FactorMode::BeforeDeclarations(protected) = mode else {
        return true;
    };
    // An early pass is needed only for duplicated local definitions. Factoring
    // a shared return, call, property store, or captured-cell cleanup has no
    // declaration benefit and can prevent the existing guard normalization.
    stmts.iter().any(|stmt| match stmt {
        Statement::Assign(assign) => assign
            .left
            .iter()
            .filter_map(LValue::as_local)
            .any(|local| !protected.contains(local)),
        Statement::If(node) => {
            should_factor_tail(&node.then_block.lock().0, mode)
                || should_factor_tail(&node.else_block.lock().0, mode)
        }
        Statement::While(node) => should_factor_tail(&node.block.lock().0, mode),
        Statement::Repeat(node) => should_factor_tail(&node.block.lock().0, mode),
        Statement::NumericFor(node) => should_factor_tail(&node.block.lock().0, mode),
        Statement::GenericFor(node) => should_factor_tail(&node.block.lock().0, mode),
        _ => false,
    })
}

impl Action {
    fn at(&self) -> usize {
        match self {
            Self::MergeArms { at, .. } | Self::HoistLeafTails { at, .. } | Self::ReuseParent { at, .. } => *at,
        }
    }
}

fn find_action(stmts: &[Statement], tail: Option<Tail>, mode: FactorMode<'_>) -> Option<Action> {
    for at in (0..stmts.len()).rev() {
        let Statement::If(node) = &stmts[at] else {
            continue;
        };
        let then_block = node.then_block.lock();
        let else_block = node.else_block.lock();
        if let Some(terminator) = tail
            && at + 1 == stmts.len()
            && should_factor_tail(&else_block.0, mode)
            && !(else_block.len() == 1 && crate::source_lines::ends_in_written_return(&then_block))
            && let Some(leaves) = find_leaf_hoist(&then_block.0, &else_block.0)
        {
            return Some(Action::HoistLeafTails {
                at,
                count: else_block.len(),
                leaves,
                terminator,
            });
        }

        // A nested guard may bypass only the shared suffix of the other
        // arm. Preserve the private prefix. The bypass can take a continue
        // only where falling through already advances the enclosing loop.
        if tail == Some(Tail::Continue)
            && at + 1 == stmts.len()
            && else_block.len() > 1
            && let Some((Statement::If(split), prefix)) = then_block.0.split_last()
            && !has_local_declaration(prefix)
        {
            let yes = common_suffix_len(&split.then_block.lock().0, &else_block.0);
            let no = common_suffix_len(&split.else_block.lock().0, &else_block.0);
            let count = yes.max(no);
            let (private, suffix) = else_block.0.split_at(else_block.len() - count);
            if !private.is_empty() && count > 0 && !has_local_declaration(private)
                && should_factor_tail(suffix, mode)
                && let Some(leaves) = find_leaf_hoist(&then_block.0, suffix)
            {
                return Some(Action::HoistLeafTails {
                    at, count, leaves, terminator: Tail::Continue,
                });
            }
        }

        // Prefer an already-present parent continuation over manufacturing a
        // second adjacent copy by first merging the arm tails.
        let parent = &stmts[at + 1..];
        if !parent.is_empty() {
            let overlap = |arm: &Block| match terminal_parent_overlap(&arm.0, parent) {
                1 if crate::source_lines::ends_in_written_returns(arm) => 0,
                count => count,
            };
            let then_count = overlap(&then_block);
            let else_count = overlap(&else_block);
            if (then_count > 0 || else_count > 0)
                && should_factor_tail(&parent[..then_count.max(else_count)], mode)
            {
                return Some(Action::ReuseParent {
                    at,
                    then_count,
                    else_count,
                });
            }
        }

        let common = common_suffix_len(&then_block.0, &else_block.0);
        let written = common == 1 && [&then_block, &else_block].iter().any(|arm| crate::source_lines::ends_in_written_returns(arm));
        if common > 0 && !written && should_factor_tail(&then_block.0[then_block.len() - common..], mode) {
            let then_prefix = &then_block.0[..then_block.0.len() - common];
            let else_prefix = &else_block.0[..else_block.0.len() - common];
            // A local declared before the shared tail is branch-scoped: moving a
            // use of it outside the branch would produce invalid Lua. The common
            // compiler-generated continuations use hoisted locals, so the gate
            // stays, but for `return a, b` of locals declared before the `if`,
            // which the compiler copies into every arm of the source's
            // `if ... a = ... else a = ... end return a, b`.
            let tail = &then_block.0[then_block.len() - common..];
            let scoped = has_local_declaration(then_prefix) || has_local_declaration(else_prefix);
            if !scoped || returns_locals(tail) && !mentions_declared(tail, [then_prefix, else_prefix]) {
                return Some(Action::MergeArms { at, count: common });
            }
        }
    }
    None
}

/// Leaf paths of `then_block` (see `Action::HoistLeafTails`) with their strip /
/// terminate decision against `S = else_block`, when the hoist pays off: at least
/// one leaf ends in `S`, and the statements removed outweigh the terminators
/// added. `None` when any leaf path is empty (its fall-through cannot be given a
/// terminator without inventing an arm) or `S` is empty.
fn find_leaf_hoist(then_block: &[Statement], else_block: &[Statement]) -> Option<Vec<(Vec<bool>, bool)>> {
    if then_block.is_empty() || !is_hoistable_tail(else_block) {
        return None;
    }
    let mut decided: Vec<(Vec<bool>, bool)> = Vec::new();
    let mut strips = 0usize;
    let mut terminators = 0usize;
    if !collect_leaves(
        then_block,
        else_block,
        &mut Vec::new(),
        &mut decided,
        &mut strips,
        &mut terminators,
    ) {
        return None;
    }
    if trace_on() {
        eprintln!(
            "FCT-LEAF else_len={} leaves={} strips={} terminators={} else_weight={}",
            else_block.len(),
            decided.len(),
            strips,
            terminators,
            else_block.iter().map(statement_weight).sum::<usize>(),
        );
    }
    if strips == 0 {
        return None;
    }
    let weight: usize = else_block.iter().map(statement_weight).sum();
    (weight * strips > terminators).then_some(decided)
}

/// Descend through last-statement `if`s collecting the leaf decisions. A block
/// whose suffix already equals `tail` is a STRIP leaf (no further descent — the
/// copy's own inner `if`s are not paths of their own); otherwise a block ending
/// in an `if` descends into both arms, and any other block is a TERMINATE leaf
/// (unless it already terminates). `false` when a leaf block is empty.
fn collect_leaves(
    block: &[Statement],
    tail: &[Statement],
    path: &mut Vec<bool>,
    out: &mut Vec<(Vec<bool>, bool)>,
    strips: &mut usize,
    terminators: &mut usize,
) -> bool {
    let Some(last) = block.last() else {
        return false;
    };
    let count = tail.len();
    if block.len() >= count
        && !has_local_declaration(&block[..block.len() - count])
        && block_alpha_eq(tail, &block[block.len() - count..])
    {
        out.push((path.clone(), true));
        *strips += 1;
        return true;
    }
    if let Statement::If(node) = last {
        path.push(true);
        let ok_then = collect_leaves(&node.then_block.lock().0, tail, path, out, strips, terminators);
        path.pop();
        if !ok_then {
            return false;
        }
        path.push(false);
        let ok_else = collect_leaves(&node.else_block.lock().0, tail, path, out, strips, terminators);
        path.pop();
        return ok_else;
    }
    if !sequence_terminates(block) {
        *terminators += 1;
    }
    out.push((path.clone(), false));
    true
}

/// Recursive statement count — the size a hoisted copy saves.
fn statement_weight(stmt: &Statement) -> usize {
    1 + match stmt {
        Statement::If(node) => {
            node.then_block.lock().0.iter().map(statement_weight).sum::<usize>()
                + node.else_block.lock().0.iter().map(statement_weight).sum::<usize>()
        }
        Statement::While(node) => node.block.lock().0.iter().map(statement_weight).sum(),
        Statement::Repeat(node) => node.block.lock().0.iter().map(statement_weight).sum(),
        Statement::NumericFor(node) => node.block.lock().0.iter().map(statement_weight).sum(),
        Statement::GenericFor(node) => node.block.lock().0.iter().map(statement_weight).sum(),
        _ => 0,
    }
}

/// Navigate `path` (then/else choices from `block`'s last `if` downwards) to the
/// leaf block and apply `f` to it.
fn with_leaf(block: &mut Vec<Statement>, path: &[bool], f: &mut dyn FnMut(&mut Vec<Statement>)) {
    match path.split_first() {
        None => f(block),
        Some((&choose_then, rest)) => {
            let Some(Statement::If(node)) = block.last_mut() else {
                unreachable!("leaf path must follow last-statement ifs")
            };
            let arm = if choose_then {
                &node.then_block
            } else {
                &node.else_block
            };
            with_leaf(&mut arm.lock().0, rest, f);
        }
    }
}

/// `MEDAL_TRACE_FCT=1`: print every applied action (and each leaf-hoist
/// decision) to stderr.
fn trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MEDAL_TRACE_FCT").is_some())
}

fn apply_action(stmts: &mut Vec<Statement>, action: Action) {
    if trace_on() {
        eprintln!(
            "FCT {:?} at block of {} stmts:\n{}",
            action,
            stmts.len(),
            crate::Block(stmts.clone())
        );
    }
    match action {
        Action::HoistLeafTails {
            at,
            count,
            leaves,
            terminator,
        } => {
            let hoisted = {
                let Statement::If(node) = &mut stmts[at] else {
                    unreachable!()
                };
                let mut hoisted = {
                    let mut arm = node.else_block.lock();
                    let keep = arm.len() - count;
                    arm.0.split_off(keep)
                };
                let mut then_block = node.then_block.lock();
                for (path, strip) in &leaves {
                    with_leaf(&mut then_block.0, path, &mut |leaf| {
                        if *strip {
                            let len = leaf.len() - count;
                            carry_rebuilt(&mut hoisted, &leaf[len..]);
                            leaf.truncate(len);
                        } else if !sequence_terminates(leaf) {
                            leaf.push(terminator.statement());
                        }
                    });
                }
                hoisted
            };
            stmts.extend(hoisted);
        }
        Action::MergeArms { at, count } => {
            let moved = {
                let Statement::If(node) = &mut stmts[at] else {
                    unreachable!()
                };
                let mut then_block = node.then_block.lock();
                let mut else_block = node.else_block.lock();
                let split = then_block.0.len() - count;
                let mut moved = then_block.0.split_off(split);
                let else_len = else_block.0.len() - count;
                carry_rebuilt(&mut moved, &else_block.0[else_len..]);
                else_block.0.truncate(else_len);
                moved
            };
            stmts.splice(at + 1..at + 1, moved);
        }
        Action::ReuseParent {
            at,
            then_count,
            else_count,
        } => {
            let (head, parent) = stmts.split_at_mut(at + 1);
            let Statement::If(node) = &mut head[at] else {
                unreachable!()
            };
            if then_count > 0 {
                let mut block = node.then_block.lock();
                let len = block.0.len() - then_count;
                carry_rebuilt(&mut parent[..then_count], &block.0[len..]);
                block.0.truncate(len);
            }
            if else_count > 0 {
                let mut block = node.else_block.lock();
                let len = block.0.len() - else_count;
                carry_rebuilt(&mut parent[..else_count], &block.0[len..]);
                block.0.truncate(len);
            }
        }
    }
}

/// `kept` and `dropped` are equal copies of a tail, and the merge keeps the
/// first. Call equality ignores `rebuilt`, so the copy dropped may hold the
/// calls a de-inliner rebuilt: each kept call takes its twin's `rebuilt`, and
/// the merged tail keeps their site comments and counts. Equal copies have
/// equal shapes, so the two walks meet the calls in the same order.
fn carry_rebuilt(kept: &mut [Statement], dropped: &[Statement]) {
    let mut producers = Vec::new();
    calls(dropped, &mut |call| producers.push(call.rebuilt));
    if producers.iter().all(Option::is_none) {
        return;
    }
    let mut producers = producers.into_iter();
    calls_mut(kept, &mut |call| {
        if let Some(Some(producer)) = producers.next() {
            call.rebuilt.get_or_insert(producer);
        }
    });
}

/// Every call in `stmts`, function bodies included, in tree order.
fn calls(stmts: &[Statement], visit: &mut dyn FnMut(&Call)) {
    for statement in stmts {
        if let Statement::Call(call) = statement {
            visit(call);
        }
        statement.traverse_rvalues_ref(&mut |value| match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => visit(call),
            RValue::Closure(closure) => calls(&closure.function.lock().body.0, visit),
            _ => {}
        });
        for_each_child(statement, &mut |block| calls(&block.lock().0, visit));
    }
}

/// [`calls`], mutable.
fn calls_mut(stmts: &mut [Statement], visit: &mut dyn FnMut(&mut Call)) {
    for statement in stmts {
        if let Statement::Call(call) = statement {
            visit(call);
        }
        statement.traverse_rvalues(&mut |value| match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => visit(call),
            RValue::Closure(closure) => calls_mut(&mut closure.function.lock().body.0, visit),
            _ => {}
        });
        for_each_child(statement, &mut |block| calls_mut(&mut block.lock().0, visit));
    }
}

/// The nested blocks of a block statement.
fn for_each_child(statement: &Statement, visit: &mut dyn FnMut(&Arc<Mutex<Block>>)) {
    match statement {
        Statement::If(node) => {
            visit(&node.then_block);
            visit(&node.else_block);
        }
        Statement::While(node) => visit(&node.block),
        Statement::Repeat(node) => visit(&node.block),
        Statement::NumericFor(node) => visit(&node.block),
        Statement::GenericFor(node) => visit(&node.block),
        _ => {}
    }
}

fn common_suffix_len(a: &[Statement], b: &[Statement]) -> usize {
    let limit = a.len().min(b.len());
    (1..=limit)
        .rev()
        .find(|&count| {
            let suffix = &a[a.len() - count..];
            is_hoistable_tail(suffix) && block_alpha_eq(suffix, &b[b.len() - count..])
        })
        .unwrap_or(0)
}

/// A tail worth (and safe to) hoist: a trailing (same-line) comment annotates the
/// statement BEFORE it — it is not a statement of its own — so a tail that STARTS
/// at one would carry the annotation away from its statement (the de-inliner's
/// `-- inlined by Luau -O2` marker migrated from both reconstructed calls to the
/// `end` of the enclosing `if`), and a trivia-only tail merges no code at all.
fn is_hoistable_tail(suffix: &[Statement]) -> bool {
    !matches!(suffix.first(), Some(Statement::Comment(c)) if c.trailing)
        && suffix
            .iter()
            .any(|s| !matches!(s, Statement::Empty(_) | Statement::Comment(_)))
}

/// Length of the branch suffix equal to a prefix of the parent continuation,
/// provided that equal prefix always transfers control.  We select the longest
/// terminal prefix so one rewrite removes as much duplicated code as possible.
fn terminal_parent_overlap(branch: &[Statement], parent: &[Statement]) -> usize {
    let limit = branch.len().min(parent.len());
    let mut best = 0;
    for count in 1..=limit {
        let branch_tail = &branch[branch.len() - count..];
        let parent_head = &parent[..count];
        if block_alpha_eq(branch_tail, parent_head) && sequence_terminates(parent_head) {
            best = count;
        }
    }
    best
}

fn sequence_terminates(stmts: &[Statement]) -> bool {
    let Some(last) = stmts
        .iter()
        .rev()
        .find(|stmt| !matches!(stmt, Statement::Empty(_) | Statement::Comment(_)))
    else {
        return false;
    };
    match last {
        Statement::Return(_) | Statement::Break(_) | Statement::Continue(_) => true,
        Statement::If(node) => {
            sequence_terminates(&node.then_block.lock().0)
                && sequence_terminates(&node.else_block.lock().0)
        }
        _ => false,
    }
}

/// `return a, b`: one return of locals only.
fn returns_locals(tail: &[Statement]) -> bool {
    matches!(tail, [Statement::Return(node)] if !node.values.is_empty()
        && node.values.iter().all(|value| matches!(value, RValue::Local(_))))
}

/// Whether `tail` reads or writes a local some statement of `prefixes` declares.
fn mentions_declared(tail: &[Statement], prefixes: [&[Statement]; 2]) -> bool {
    let mut declared = FxHashSet::default();
    for prefix in prefixes {
        crate::deinline::collect_declared_locals(prefix, &mut declared);
    }
    if declared.is_empty() {
        return false;
    }
    let mut mentioned = FxHashSet::default();
    crate::deinline::collect_reads(tail, &mut mentioned);
    crate::deinline::collect_written(tail, &mut mentioned);
    mentioned.iter().any(|local| declared.contains(local))
}

fn has_local_declaration(stmts: &[Statement]) -> bool {
    stmts.iter().any(|stmt| match stmt {
        Statement::Assign(assign) if assign.prefix => assign
            .left
            .iter()
            .any(|left| matches!(left, LValue::Local(_))),
        _ => false,
    })
}

/// Alpha-equivalence for one continuation.  Only locals declared inside the
/// pattern continuation may be renamed; every external/upvalue local must retain
/// pointer identity.  The shared de-inline unifier supplies bit-exact literals,
/// injective local bindings and exhaustive expression matching.
pub(crate) fn block_alpha_eq(pattern: &[Statement], candidate: &[Statement]) -> bool {
    block_alpha_eq_impl(pattern, candidate, &FxHashSet::default())
}

/// Return the injective local-renaming proof so callers that relax identity for
/// selected destinations can validate the mapped candidate cells as well.
pub(crate) fn block_alpha_bindings_with_locals(
    pattern: &[Statement],
    candidate: &[Statement],
    localizable: &FxHashSet<crate::RcLocal>,
) -> Option<Bindings> {
    if pattern.len() != candidate.len() {
        return None;
    }
    let params = FxHashSet::default();
    let mut locals = FxHashSet::default();
    collect_declared_locals(pattern, &mut locals);
    locals.extend(localizable.iter().cloned());
    let ctx = MatchCtx {
        params: &params,
        locals: &locals,
        captures: None,
        fold: None,
        statement: false,
    };
    let mut bindings = Bindings::default();
    alpha_block(pattern, candidate, &ctx, &mut bindings).then_some(bindings)
}

/// [`block_alpha_bindings_with_locals`] where each of `params` in `pattern`
/// stands for whatever value `candidate` has there.
pub(crate) fn block_bindings_with_params(
    pattern: &[Statement],
    candidate: &[Statement],
    params: &FxHashSet<crate::RcLocal>,
) -> Option<Bindings> {
    let mut locals = FxHashSet::default();
    collect_declared_locals(pattern, &mut locals);
    let ctx = MatchCtx { params, locals: &locals, captures: None, fold: None, statement: false };
    let mut bindings = Bindings::default();
    alpha_block(pattern, candidate, &ctx, &mut bindings).then_some(bindings)
}

fn block_alpha_eq_impl(
    pattern: &[Statement],
    candidate: &[Statement],
    extra_locals: &FxHashSet<crate::RcLocal>,
) -> bool {
    block_alpha_bindings_with_locals(pattern, candidate, extra_locals).is_some()
}

fn alpha_block(
    pattern: &[Statement],
    candidate: &[Statement],
    ctx: &MatchCtx,
    bindings: &mut Bindings,
) -> bool {
    pattern.len() == candidate.len()
        && pattern
            .iter()
            .zip(candidate)
            .all(|(left, right)| alpha_stmt(left, right, ctx, bindings))
}

fn alpha_values(
    pattern: &[RValue],
    candidate: &[RValue],
    ctx: &MatchCtx,
    bindings: &mut Bindings,
) -> bool {
    pattern.len() == candidate.len()
        && pattern
            .iter()
            .zip(candidate)
            .all(|(left, right)| unify_rvalue(ctx, left, right, bindings).is_ok())
}

fn alpha_arc_eq(
    pattern: &Arc<Mutex<Block>>,
    candidate: &Arc<Mutex<Block>>,
    ctx: &MatchCtx,
    bindings: &mut Bindings,
) -> bool {
    if Arc::ptr_eq(pattern, candidate) {
        return true;
    }
    alpha_block(&pattern.lock().0, &candidate.lock().0, ctx, bindings)
}

fn alpha_stmt(a: &Statement, b: &Statement, ctx: &MatchCtx, bindings: &mut Bindings) -> bool {
    match (a, b) {
        (Statement::Empty(_), Statement::Empty(_)) => true,
        (Statement::Comment(x), Statement::Comment(y)) => x == y,
        (Statement::Call(x), Statement::Call(y)) => {
            unify_call(ctx, x, y, bindings).is_ok()
        }
        (Statement::MethodCall(x), Statement::MethodCall(y)) => {
            x.method == y.method
                && unify_rvalue(ctx, &x.value, &y.value, bindings).is_ok()
                && alpha_values(&x.arguments, &y.arguments, ctx, bindings)
        }
        (Statement::Assign(x), Statement::Assign(y)) => {
            x.prefix == y.prefix
                && x.parallel == y.parallel
                && x.compound == y.compound
                && x.left.len() == y.left.len()
                && x.left
                    .iter()
                    .zip(&y.left)
                    .all(|(left, right)| unify_lvalue(ctx, left, right, bindings).is_ok())
                && alpha_values(&x.right, &y.right, ctx, bindings)
        }
        (Statement::If(x), Statement::If(y)) => {
            unify_rvalue(ctx, &x.condition, &y.condition, bindings).is_ok()
                && alpha_arc_eq(&x.then_block, &y.then_block, ctx, bindings)
                && alpha_arc_eq(&x.else_block, &y.else_block, ctx, bindings)
        }
        (Statement::While(x), Statement::While(y)) => {
            unify_rvalue(ctx, &x.condition, &y.condition, bindings).is_ok()
                && alpha_arc_eq(&x.block, &y.block, ctx, bindings)
        }
        (Statement::Repeat(x), Statement::Repeat(y)) => {
            unify_rvalue(ctx, &x.condition, &y.condition, bindings).is_ok()
                && alpha_arc_eq(&x.block, &y.block, ctx, bindings)
        }
        (Statement::NumericFor(x), Statement::NumericFor(y)) => {
            unify_rvalue(ctx, &x.initial, &y.initial, bindings).is_ok()
                && unify_rvalue(ctx, &x.limit, &y.limit, bindings).is_ok()
                && unify_rvalue(ctx, &x.step, &y.step, bindings).is_ok()
                && unify_local(ctx, &x.counter, &y.counter, bindings).is_ok()
                && alpha_arc_eq(&x.block, &y.block, ctx, bindings)
        }
        (Statement::GenericFor(x), Statement::GenericFor(y)) => {
            x.res_locals.len() == y.res_locals.len()
                && x.res_locals
                    .iter()
                    .zip(&y.res_locals)
                    .all(|(left, right)| unify_local(ctx, left, right, bindings).is_ok())
                && alpha_values(&x.right, &y.right, ctx, bindings)
                && alpha_arc_eq(&x.block, &y.block, ctx, bindings)
        }
        (Statement::Return(x), Statement::Return(y)) => {
            alpha_values(&x.values, &y.values, ctx, bindings)
        }
        (Statement::Continue(_), Statement::Continue(_))
        | (Statement::Break(_), Statement::Break(_)) => true,
        (Statement::SetList(x), Statement::SetList(y)) => {
            unify_local(ctx, &x.object_local, &y.object_local, bindings).is_ok()
                && x.index == y.index
                && alpha_values(&x.values, &y.values, ctx, bindings)
                && match (&x.tail, &y.tail) {
                    (Some(left), Some(right)) => unify_rvalue(ctx, left, right, bindings).is_ok(),
                    (None, None) => true,
                    _ => false,
                }
        }
        // Low-level/goto/close nodes should not survive to this pass.  Refusing
        // equality is safer than cross-jumping across labels or close boundaries.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, Call, Global, If, Literal, RcLocal, Return};

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    fn call(name: &str) -> Statement {
        Statement::Call(Call::new(global(name), Vec::new()))
    }

    fn ret(name: &str) -> Statement {
        Statement::Return(Return::new(vec![global(name)]))
    }

    fn cond_if(then_stmts: Vec<Statement>, else_stmts: Vec<Statement>) -> Statement {
        Statement::If(If::new(
            RValue::Literal(Literal::Boolean(true)),
            Block(then_stmts),
            Block(else_stmts),
        ))
    }

    /// A merged tail keeps the calls a de-inliner rebuilt, whichever arm
    /// held them: `Call` equality ignores `rebuilt`, and the merge keeps the
    /// then arm's copy.
    #[test]
    fn a_merged_tail_keeps_the_rebuilt_attribute_of_either_copy() {
        let helper = RcLocal::new(crate::Local::new(Some("helper".into())));
        let source = Statement::Call(Call::new(helper.clone().into(), Vec::new()));
        let rebuilt = Statement::Call(Call::new(helper.clone().into(), Vec::new()).reconstructed(crate::call_origins::Kind::StatementDeinline));
        let mut body = Block(vec![cond_if(vec![call("left"), source], vec![call("right"), rebuilt])]);
        assert!(factor_common_tails(&mut body));
        let Some(Statement::Call(merged)) = body.0.last() else { panic!("{body}") };
        assert_eq!(merged.rebuilt, Some(crate::call_origins::Kind::StatementDeinline));
        assert!(body.to_string().ends_with("helper() -- inferred equivalent call"), "{body}");
    }

    #[test]
    fn tails_do_not_merge_distinct_native_or_grouped_call_paths() {
        for grouped in [false, true] {
            for shape in 0..3 {
                let ordinary = Call::new(global("callee"), vec![Literal::Number(1.0).into()]);
                let mut distinct = ordinary.clone();
                if grouped { distinct.group_callee = true; } else { distinct.builtin_fastcall = Some((54, 2)); }
                let statement = |call| match shape {
                    0 => Statement::Call(call),
                    1 => Return::new(vec![RValue::Call(call)]).into(),
                    _ => Return::new(vec![Select::Call(call).into()]).into(),
                };
                for same in [false, true] {
                    let left = statement(distinct.clone());
                    let right = statement(if same { distinct.clone() } else { ordinary.clone() });
                    assert_eq!(block_alpha_eq(std::slice::from_ref(&left), std::slice::from_ref(&right)), same);
                    let mut body = Block(vec![If::new(global("choose"),
                        Block(vec![call("left"), left]), Block(vec![call("right"), right])).into()]);
                    assert_eq!(factor_common_tails(&mut body), same, "grouped={grouped}, shape={shape}, same={same}");
                    if !same { assert_eq!(body.0.len(), 1); }
                }
            }
        }
    }

    #[test]
    fn merges_identical_arm_suffix() {
        let mut body = Block(vec![cond_if(
            vec![call("left"), call("shared")],
            vec![call("right"), call("shared")],
        )]);

        assert!(factor_common_tails(&mut body));
        assert_eq!(body.0.len(), 2);
        assert!(block_alpha_eq(&body.0[1..], &[call("shared")]));
        let Statement::If(node) = &body.0[0] else {
            panic!()
        };
        assert_eq!(node.then_block.lock().0.len(), 1);
        assert_eq!(node.else_block.lock().0.len(), 1);
    }

    #[test]
    fn function_pass_leaves_child_function_bodies_untouched() {
        let child = crate::Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(Arc::new(Mutex::new(crate::Function {
                body: Block(vec![cond_if(vec![call("left"), call("shared")], vec![
                    call("right"),
                    call("shared"),
                ])]),
                ..Default::default()
            }))),
            upvalues: vec![],
        };
        let local = RcLocal::default();
        let assignment: Statement =
            Assign::new(vec![LValue::Local(local)], vec![global("value")]).into();
        let mut body = Block(vec![
            cond_if(vec![call("a"), assignment.clone()], vec![
                call("b"),
                assignment,
            ]),
            Statement::Return(Return::new(vec![RValue::Closure(child.clone())])),
        ]);
        assert!(factor_function_tails(&mut body, &FxHashSet::default()));
        assert_eq!(body.len(), 3);
        // The same closure can be under construction in another lifter worker.
        // Parent factoring must not alter its tree or depend on its completion.
        assert_eq!(child.function.0.lock().body.len(), 1);
        assert!(factor_common_tails(&mut body));
        assert_eq!(child.function.0.lock().body.len(), 2);
    }

    #[test]
    fn factoring_before_declarations_keeps_a_cloned_tail_local_in_its_arm() {
        let local = RcLocal::default();
        let tail = cond_if(
            vec![
                Assign::new(vec![LValue::Local(local.clone())], vec![global("value")]).into(),
                Call::new(global("sink"), vec![RValue::Local(local)]).into(),
            ],
            vec![],
        );
        let mut body = Block(vec![cond_if(
            vec![cond_if(vec![tail.clone()], vec![ret("done")])],
            vec![tail],
        )]);
        assert!(factor_function_tails(&mut body, &FxHashSet::default()));
        let root = Arc::new(Mutex::new(body));
        crate::local_declarations::LocalDeclarer::default()
            .declare_locals(root.clone(), &FxHashSet::default());
        let root = root.lock();
        assert_eq!(
            root.len(),
            2,
            "the local must not be hoisted before both owners"
        );
        let tail = root[1].as_if().unwrap();
        assert!(tail.then_block.lock()[0].as_assign().unwrap().prefix);
    }

    #[test]
    fn early_factoring_preserves_guard_cleanup_of_an_existing_cell() {
        let cell = RcLocal::default();
        let cleanup: Statement =
            Assign::new(vec![LValue::Local(cell.clone())], vec![Literal::Nil.into()]).into();
        let mut body = Block(vec![cond_if(vec![cleanup.clone(), ret("done")], vec![
            call("work"),
            cleanup,
            ret("done"),
        ])]);
        assert!(!factor_function_tails(
            &mut body,
            &[cell].into_iter().collect()
        ));
        assert_eq!(body.len(), 1);
        assert!(factor_common_tails(&mut body));
    }

    #[test]
    fn reuses_terminal_parent_continuation() {
        let mut body = Block(vec![
            cond_if(vec![call("left"), ret("value")], vec![call("right")]),
            ret("value"),
        ]);

        assert!(factor_common_tails(&mut body));
        let Statement::If(node) = &body.0[0] else {
            panic!()
        };
        assert_eq!(node.then_block.lock().0.len(), 1);
        assert_eq!(body.0.len(), 2);
    }

    #[test]
    fn keeps_nonterminal_parent_overlap() {
        let original = cond_if(vec![call("left"), call("shared")], Vec::new());
        let mut body = Block(vec![original.clone(), call("shared")]);

        assert!(!factor_common_tails(&mut body));
        assert!(block_alpha_eq(&body.0[..1], &[original]));
    }

    #[test]
    fn keeps_branch_scoped_dependency_inside_arms() {
        let local = RcLocal::default();
        let declaration = Statement::Assign(Assign {
            node_origin: Default::default(),
            left: vec![LValue::Local(local.clone())],
            right: vec![RValue::Literal(Literal::Number(1.0))],
            prefix: true,
            parallel: false, compound: false,
        });
        let other_declaration = Statement::Assign(Assign {
            node_origin: Default::default(),
            left: vec![LValue::Local(local.clone())],
            right: vec![RValue::Literal(Literal::Number(2.0))],
            prefix: true,
            parallel: false, compound: false,
        });
        let use_local = Statement::Call(Call::new(global("print"), vec![RValue::Local(local)]));
        let mut body = Block(vec![cond_if(
            vec![declaration.clone(), use_local.clone()],
            vec![other_declaration, use_local],
        )]);

        assert!(!factor_common_tails(&mut body));
        assert_eq!(body.0.len(), 1);
    }

    #[test]
    fn reaches_fixed_point_through_nested_tail() {
        let inner = cond_if(vec![call("work"), ret("done")], Vec::new());
        let mut body = Block(vec![
            cond_if(vec![inner, ret("done")], vec![call("other"), ret("done")]),
            ret("done"),
        ]);

        assert!(factor_common_tails(&mut body));
        assert_eq!(body.0.len(), 2);
        let Statement::If(outer) = &body.0[0] else {
            panic!()
        };
        assert_eq!(outer.then_block.lock().0.len(), 1);
        assert_eq!(outer.else_block.lock().0.len(), 1);
    }

    #[test]
    fn alpha_does_not_map_hoisted_external_destinations() {
        let pattern_temp = RcLocal::default();
        let candidate_temp = RcLocal::default();
        let assign = |local: &RcLocal| {
            Statement::Assign(Assign {
                node_origin: Default::default(),
                left: vec![LValue::Local(local.clone())],
                right: vec![global("source")],
                prefix: false,
                parallel: false, compound: false,
            })
        };
        let use_temp = |local: &RcLocal| {
            Statement::Call(Call::new(global("use"), vec![RValue::Local(local.clone())]))
        };

        assert!(!block_alpha_eq(
            &[assign(&pattern_temp), use_temp(&pattern_temp)],
            &[assign(&candidate_temp), use_temp(&candidate_temp)],
        ));
        assert!(!block_alpha_eq(
            &[use_temp(&pattern_temp), assign(&pattern_temp)],
            &[use_temp(&candidate_temp), assign(&candidate_temp)],
        ));
    }

    #[test]
    fn unshares_arc_backed_blocks_before_owner_local_rewrite() {
        let shared = Arc::new(Mutex::new(Block(vec![call("work"), ret("done")])));
        let make_owner = || {
            let mut node = If::new(
                RValue::Literal(Literal::Boolean(true)),
                Block::default(),
                Block::default(),
            );
            node.then_block = shared.clone();
            Statement::If(node)
        };
        let mut body = Block(vec![make_owner(), make_owner()]);

        unshare_blocks(&mut body);

        let (Statement::If(first), Statement::If(second)) = (&body.0[0], &body.0[1]) else {
            panic!()
        };
        assert!(!Arc::ptr_eq(&first.then_block, &second.then_block));
        assert_eq!(first.then_block.lock().0.len(), 2);
        assert_eq!(second.then_block.lock().0.len(), 2);
    }

    fn loop_body(stmts: Vec<Statement>) -> Statement {
        Statement::While(crate::While::new(
            RValue::Literal(Literal::Boolean(true)),
            Block(stmts),
        ))
    }

    #[test]
    fn hoists_leaf_tail_out_of_nested_arms_with_continue() {
        // while true do
        //   if c then
        //     if d then a else b; S end        -- S cloned into a leaf
        //   else S end
        // end
        let big_tail = vec![call("s1"), call("s2"), call("s3")];
        let inner = cond_if(vec![call("a")], vec![call("b"), call("s1"), call("s2"), call("s3")]);
        let mut body = Block(vec![loop_body(vec![cond_if(vec![inner], big_tail.clone())])]);

        assert!(factor_common_tails(&mut body));
        let Statement::While(w) = &body.0[0] else {
            panic!()
        };
        let stmts = &w.block.lock().0;
        assert_eq!(stmts.len(), 1 + 3, "S hoisted once after the if");
        assert!(block_alpha_eq(&stmts[1..], &big_tail));
        let Statement::If(outer) = &stmts[0] else {
            panic!()
        };
        assert!(outer.else_block.lock().0.is_empty(), "the else copy moved out");
        let then = outer.then_block.lock();
        let Statement::If(inner) = &then.0[0] else {
            panic!()
        };
        // the non-S leaf got the loop terminator; the S leaf was stripped and falls through
        assert!(block_alpha_eq(
            &inner.then_block.lock().0,
            &[call("a"), Statement::Continue(Continue {})]
        ));
        assert!(block_alpha_eq(&inner.else_block.lock().0, &[call("b")]));
    }

    #[test]
    fn hoists_a_partial_tail_past_a_nested_bypass() {
        // while true do
        //   if c then if d then a else b; S end   -- `a` bypasses S
        //   else p; S end                         -- `p` is private to this arm
        // end
        let tail = [call("s1"), call("s2"), call("s3")];
        let arm = |name| [vec![call(name)], tail.to_vec()].concat();
        let shape = |private| cond_if(vec![cond_if(vec![call("a")], arm("b"))], [vec![private], tail.to_vec()].concat());
        let mut body = Block(vec![loop_body(vec![shape(call("p"))])]);
        assert!(factor_common_tails(&mut body));
        let expected = Block(vec![loop_body([
            vec![cond_if(
                vec![cond_if(vec![call("a"), Statement::Continue(Continue {})], vec![call("b")])],
                vec![call("p")],
            )],
            tail.to_vec(),
        ].concat())]);
        assert_eq!(body.to_string(), expected.to_string());

        // A local declared by the private prefix must not lose its scope.
        let declaration = Assign {
            node_origin: Default::default(), left: vec![LValue::Local(RcLocal::default())],
            right: vec![global("value")], prefix: true, parallel: false, compound: false,
        };
        let mut scoped = Block(vec![loop_body(vec![shape(declaration.into())])]);
        assert!(!factor_common_tails(&mut scoped));
        // Outside a loop there is no `continue` to take.
        let mut plain = Block(vec![shape(call("p"))]);
        assert!(!factor_common_tails(&mut plain));
    }

    #[test]
    fn compound_and_plain_writes_are_different_tails() {
        // `t[k()] += 1` evaluates its key once, the plain form twice.
        let write = |compound| Statement::Assign(Assign {
            node_origin: Default::default(), left: vec![LValue::Global(Global::from("total"))],
            right: vec![global("step")], prefix: false, parallel: false, compound,
        });
        assert!(block_alpha_eq(&[write(true)], &[write(true)]));
        assert!(!block_alpha_eq(&[write(true)], &[write(false)]));
        assert!(!block_alpha_eq(&[write(false)], &[write(true)]));
    }

    #[test]
    fn leaf_hoist_needs_tail_position() {
        // Same shape but the `if` is followed by another statement: falling
        // through the arms no longer reaches the end of the loop body.
        let inner = cond_if(vec![call("a")], vec![call("b"), call("s1"), call("s2"), call("s3")]);
        let mut body = Block(vec![loop_body(vec![
            cond_if(vec![inner], vec![call("s1"), call("s2"), call("s3")]),
            call("after"),
        ])]);
        assert!(!factor_common_tails(&mut body));
    }

    #[test]
    fn leaf_hoist_skips_repeat_bodies() {
        let inner = cond_if(vec![call("a")], vec![call("b"), call("s1"), call("s2"), call("s3")]);
        let mut body = Block(vec![Statement::Repeat(crate::Repeat::new(
            RValue::Literal(Literal::Boolean(true)),
            Block(vec![cond_if(vec![inner], vec![call("s1"), call("s2"), call("s3")])]),
        ))]);
        assert!(!factor_common_tails(&mut body));
    }

    #[test]
    fn trailing_marker_stays_with_its_statement() {
        let marker = || Statement::Comment(crate::Comment::trailing("inlined".to_string()));
        let mut body = Block(vec![cond_if(
            vec![call("left"), marker()],
            vec![call("right"), marker()],
        )]);
        assert!(!factor_common_tails(&mut body));
        assert_eq!(body.0.len(), 1);
    }

    fn assert_same_fixed_point(mut body: Block, tail: Option<Tail>, mode: FactorMode<'_>) {
        unshare_blocks(&mut body);
        let mut reference = crate::simplify_gotos::dc_block(&body);
        let expected_changed = factor_block::<false>(&mut reference.0, tail, mode);
        let actual_changed = factor_block::<true>(&mut body.0, tail, mode);
        assert_eq!(actual_changed, expected_changed);
        // Block equality includes structured-container identity; the oracle
        // intentionally owns different containers. Debug retains local IDs,
        // statement/value kinds, literals and structure without Arc addresses.
        assert_eq!(format!("{body:?}"), format!("{reference:?}"));
        assert!(!factor_block::<true>(&mut body.0, tail, mode));
    }

    #[test]
    fn dirty_tail_revisits_new_parent_adjacency_and_earlier_candidates() {
        // Hoisting the common inner if creates a NEW parent continuation for
        // that if; revisiting only the original if (or scanning only earlier
        // parent statements) misses its ReuseParent opportunity.
        let inner = cond_if(vec![call("work"), ret("done")], vec![call("other")]);
        let outer = cond_if(vec![call("left"), inner.clone()], vec![call("right"), inner]);
        let body = Block(vec![
            cond_if(vec![call("prefix"), outer.clone(), ret("done")], vec![call("alternative")]),
            outer,
            ret("done"),
        ]);
        for tail in [None, Some(Tail::Return), Some(Tail::Continue)] {
            assert_same_fixed_point(crate::simplify_gotos::dc_block(&body), tail, FactorMode::WholeChunk);
        }
    }

    #[test]
    fn dirty_tail_matches_full_rescan_on_generated_structured_trees() {
        // A fixed seed generates both refusals and overlapping opportunities.
        // This oracle differs in scheduling at EVERY recursive block; it keeps
        // the original full child walk after each committed action.
        fn next(seed: &mut u64) -> usize {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (*seed >> 32) as usize
        }
        fn generate(seed: &mut u64, depth: usize, local: &RcLocal) -> Block {
            let mut statements = Vec::new();
            for _ in 0..next(seed) % 4 {
                let choice = next(seed) % if depth > 0 { 9 } else { 4 };
                let statement = match choice {
                    0 => call(if next(seed) % 2 == 0 { "work" } else { "other" }),
                    1 => ret("done"),
                    2 => Statement::Assign(Assign {
                        node_origin: Default::default(),
                        left: vec![LValue::Local(local.clone())], right: vec![global("source")],
                        prefix: next(seed) % 2 == 0, parallel: false, compound: false,
                    }),
                    3 => Statement::Comment(crate::Comment::trailing("inferred call".to_string())),
                    4 => loop_body(generate(seed, depth - 1, local).0),
                    5 => Statement::Repeat(crate::Repeat::new(global("stop"), generate(seed, depth - 1, local))),
                    _ => {
                        let left = generate(seed, depth - 1, local);
                        let right = generate(seed, depth - 1, local);
                        let shared = generate(seed, depth - 1, local);
                        let mut a = left.0;
                        let mut b = right.0;
                        a.extend(crate::simplify_gotos::dc_block(&shared).0);
                        b.extend(shared.0);
                        cond_if(a, b)
                    }
                };
                statements.push(statement);
            }
            Block(statements)
        }
        let mut seed = 0xc01d_cafe_0102_0304;
        let local = RcLocal::default();
        let protected = [local.clone()].into_iter().collect();
        let unprotected = FxHashSet::default();
        for _ in 0..1200 {
            let body = generate(&mut seed, 3, &local);
            for tail in [None, Some(Tail::Return), Some(Tail::Continue)] {
                for mode in [FactorMode::WholeChunk, FactorMode::BeforeDeclarations(&protected),
                             FactorMode::BeforeDeclarations(&unprotected)] {
                    assert_same_fixed_point(crate::simplify_gotos::dc_block(&body), tail, mode);
                }
            }
        }
    }

    #[test]
    fn dirty_tail_keeps_shared_closure_identity_and_body_fixed_point() {
        fn make() -> (Block, crate::Closure) {
            let child = crate::Closure {
                node_origin: Default::default(),
                function: by_address::ByAddress(Arc::new(Mutex::new(crate::Function {
                    body: Block(vec![cond_if(vec![call("left"), ret("done")], vec![call("right"), ret("done")])]),
                    ..Default::default()
                }))), upvalues: vec![],
            };
            let use_child: Statement = Call::new(global("use"), vec![RValue::Closure(child.clone())]).into();
            (Block(vec![use_child.clone(), cond_if(vec![use_child.clone(), ret("done")], vec![ret("done")]),
                        use_child, ret("done")]), child)
        }
        // Construct independent closure graphs: ordinary dc_block deliberately
        // retains function identities and would not isolate this comparison.
        let (mut body, child) = make();
        let (mut reference, reference_child) = make();
        unshare_blocks(&mut body);
        unshare_blocks(&mut reference);
        let expected = factor_block::<false>(&mut reference.0, Some(Tail::Return), FactorMode::WholeChunk);
        assert_eq!(factor_block::<true>(&mut body.0, Some(Tail::Return), FactorMode::WholeChunk), expected);
        assert_eq!(body.to_string(), reference.to_string());
        assert_eq!(format!("{:?}", child.function.0.lock().body), format!("{:?}", reference_child.function.0.lock().body));
        assert_eq!(Arc::strong_count(&child.function.0), Arc::strong_count(&reference_child.function.0));
    }
}
