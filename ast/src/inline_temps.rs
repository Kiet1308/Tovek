use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;

mod usage;
#[cfg(test)]
mod chain_probe;
#[cfg(test)]
mod legacy_clone;
#[cfg(test)]
mod owned_tests;
use usage::SubtreeUsage;

use crate::{
    Block, Call, LValue, LocalRw, MethodCall, RValue, RcLocal, Select, SideEffects, Statement,
    Traverse,
};

#[derive(Default)]
pub(crate) struct Usage {
    pub(crate) reads: usize,
    pub(crate) writes: usize,
    pub(crate) captured: bool,
    /// Some `local` statement declares it.
    pub(crate) declared: bool,
}

/// [`Usage`] by local, as [`collect_usage`] counts it.
#[derive(Default)]
pub(crate) struct Usages(FxHashMap<u64, (RcLocal, Usage)>);

impl Usages {
    fn at(&mut self, local: &RcLocal) -> &mut Usage {
        &mut self.0.entry(local.stable_id()).or_insert_with(|| (local.clone(), Usage::default())).1
    }

    /// Counts a use of a local counted already.
    fn known(&mut self, local: &RcLocal, count: impl FnOnce(&mut Usage)) {
        if let Some((_, usage)) = self.0.get_mut(&local.stable_id()) {
            count(usage);
        }
    }

    pub(crate) fn get(&self, local: &RcLocal) -> Option<&Usage> {
        self.0.get(&local.stable_id()).map(|(_, usage)| usage)
    }

    fn remove(&mut self, local: &RcLocal) {
        self.0.remove(&local.stable_id());
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&RcLocal, &Usage)> {
        self.0.values().map(|(local, usage)| (local, usage))
    }

    pub(crate) fn into_iter(self) -> impl Iterator<Item = (RcLocal, Usage)> {
        self.0.into_values()
    }
}

struct MotionFacts {
    captured: FxHashSet<RcLocal>,
    /// Captured locals written only by their declaration (or a recursive
    /// function's installation): the same value at every read.
    stable_captured: FxHashSet<RcLocal>,
    /// Captured locals no write reaches once a closure captures them
    /// (`settled_before_capture`): a call cannot change them, not even by
    /// resuming a suspended coroutine of the declaring function.
    callback_stable: FxHashSet<RcLocal>,
    numbers: FxHashSet<RcLocal>,
    rebuild_call_chains: bool,
    uses: Option<SingleUses>,
    /// Those of `uses` inlined: the only locals whose counts changed.
    inlined: std::cell::RefCell<Vec<RcLocal>>,
}

/// The candidates the whole chunk declares, writes once and reads once, and
/// the functions declaring them. A successful substitution moves its
/// initializer exactly once: all *other* locals retain their counts.
struct SingleUses {
    locals: FxHashSet<RcLocal>,
    functions: crate::functions::Marked,
}

impl SingleUses {
    /// `None` where a function is created in two places: its locals count twice.
    fn of(block: &Block, usage: &Usages, rebuild_call_chains: bool) -> Option<Self> {
        if !crate::functions::unshared(block) {
            return None;
        }
        let mut locals = FxHashSet::default();
        let functions = crate::functions::marked(block, |body| {
            let before = locals.len();
            // Any value may be an operand within a constructor.
            let operands = rebuild_call_chains && body.any_statement(&mut crate::rebuild_table_literals::waits_for_fields);
            body.any_statement(&mut |statement| {
                if let Some((local, replacement)) = candidate_decl(statement)
                    && (operands || may_inline(local, replacement, rebuild_call_chains))
                    && usage.get(local).is_some_and(|usage| usage.reads == 1 && usage.writes == 1 && !usage.captured)
                {
                    locals.insert(local.clone());
                }
                false
            });
            locals.len() > before
        });
        Some(Self { locals, functions })
    }
}

/// Whether [`SingleUses::of`] may find one. A local no closure captures is
/// used in its own function alone: only the functions declaring a candidate
/// are counted, not the closures in them.
fn may_hold_single_use(block: &Block) -> bool {
    let mut usage = Usages::default();
    let declaring = crate::functions::marked(block, |body| {
        let mut declares = false;
        body.any_statement(&mut |statement| {
            if let Some((local, _)) = candidate_decl(statement).filter(|(local, replacement)| may_inline(local, replacement, false)) {
                usage.at(local);
                declares = true;
            }
            false
        });
        declares
    });
    let mut count = |body: &Block| {
        body.any_statement(&mut |statement| {
            crate::functions::values(statement, &mut |value| match value {
                RValue::Local(local) => usage.known(local, |usage| usage.reads += 1),
                RValue::Closure(closure) => for upvalue in &closure.upvalues {
                    let (crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local)) = upvalue;
                    usage.known(local, |usage| usage.captured = true);
                },
                _ => {}
            });
            match statement {
                Statement::SetList(list) => usage.known(&list.object_local, |usage| usage.reads += 1),
                Statement::GenericForNext(next) => usage.known(&next.control, |usage| usage.reads += 1),
                _ => {}
            }
            statement.visit_local_writes(&mut |local| {
                usage.known(local, |usage| usage.writes += 1);
                true
            });
            false
        });
    };
    if declaring.body().own {
        count(block);
    }
    crate::functions::any_function(block, |function, body| {
        if declaring.get(&function.0).is_some_and(|mark| mark.own) {
            count(&body.body);
        }
        false
    });
    usage.iter().any(|(_, usage)| usage.reads == 1 && usage.writes == 1 && !usage.captured)
}

/// Whether some declaration is one `inline_at` may take, were it read once.
fn may_inline_any(block: &Block, rebuild_call_chains: bool) -> bool {
    crate::functions::any(block, |body| body.any_statement(&mut |statement| candidate_decl(statement)
        .is_some_and(|(local, replacement)| may_inline(local, replacement, rebuild_call_chains))))
}

/// What `inline_at` asks of a declaration alone, whatever reads it. Moving a
/// value into a declaration never makes it one this refused.
fn may_inline(local: &RcLocal, replacement: &RValue, rebuild_call_chains: bool) -> bool {
    match replacement {
        RValue::Table(_) => true,
        RValue::Call(_) | RValue::MethodCall(_) | RValue::Index(_)
        | RValue::Select(Select::Call(_) | Select::MethodCall(_)) => rebuild_call_chains,
        RValue::Binary(_) => rebuild_call_chains && is_generated_temp(local),
        RValue::Unary(_) if rebuild_call_chains && is_generated_temp(local) => true,
        value => is_movable_single_value(value) && (is_generated_temp(local) || local.has_source_binding()),
    }
}

impl MotionFacts {
    /// A captured cell written after its capture: any call may change it.
    fn callback_may_write(&self, local: &RcLocal) -> bool {
        self.captured.contains(local) && !self.callback_stable.contains(local)
    }

    fn total_numeric(&self, value: &RValue) -> bool {
        self.rebuild_call_chains && crate::numeric_facts::total(value, &self.numbers)
    }

    fn candidate_effects(&self, value: &RValue) -> crate::effects::Summary {
        let capture = |local: &RcLocal| self.callback_may_write(local);
        if self.total_numeric(value) {
            crate::effects::Summary {
                effects: if value.any_local_read(&mut |local| capture(local)) { crate::effects::Effects::CAPTURE_READ }
                    else { crate::effects::Effects::default() },
                nodes: 0, exhausted: false,
            }
        } else { crate::effects::summarize(value, &capture) }
    }
}

/// Inline generated, single-use local temporaries back into their use sites.
///
/// This pass is intentionally conservative. It only removes locals named like
/// `v`, `v2`, ... and only moves expressions that are single-value and cheap to
/// relocate. Calls, method calls, varargs, selects, indexes, and closures are
/// left alone because inlining them can alter multi-return behavior, evaluation
/// order, capture semantics, or error behavior.
pub fn inline_single_use_temps(block: &mut Block) -> bool {
    // Set of locals captured by ANY closure, computed ONCE over the whole tree
    // (`collect_usage` already recurses into every nested block + closure). A
    // snapshot of a captured local must not be moved past a side-effecting
    // statement — the call may invoke a closure that mutates the cell (C10:
    // `local captured = source; bump(); return captured` -> `bump(); return
    // source` returned 99 not 1, because `bump` mutates the upvalue `source`).
    // The per-block usage recomputed during recursion is BLIND to a capturing
    // closure in a sibling/enclosing scope, so the whole-program set is threaded
    // down (mirrors `eliminate_nil`). The existing `does_not_move_captured_*`
    // tests pin this captured-dependency protection.
    if if crate::functions::unshared(block) { !may_hold_single_use(block) } else { !may_inline_any(block, false) } {
        return false;
    }
    let usage = collect_usage(block);
    let uses = SingleUses::of(block, &usage, false);
    if uses.as_ref().is_some_and(|uses| uses.functions.is_empty()) {
        return false;
    }
    let mut facts = motion_facts(block, &usage, false);
    facts.uses = uses;
    inline_in_block(block, &facts)
}

/// Joint leaf-to-root fixed point for declarative UI trees. The capture and
/// single-write facts are invariant under these monotone statement removals, so
/// compute them once instead of rescanning the whole function between every
/// table-rebuild layer.
pub fn rebuild_ui_expression_trees(block: &mut Block) -> bool {
    let constructors = crate::functions::any(block, crate::rebuild_table_literals::declares_constructor);
    if !constructors && !may_inline_any(block, true) {
        return false;
    }
    let mut usage = collect_usage(block);
    let mut uses = SingleUses::of(block, &usage, true);
    if !constructors && uses.as_ref().is_some_and(|uses| uses.functions.is_empty()) {
        return false;
    }
    let mut facts = motion_facts(block, &usage, true);
    let mut any_changed = false;
    loop {
        #[cfg(test)]
        chain_probe::record_round();
        let selected = constructors && crate::rebuild_table_literals::fold_constructor_selects(block, &usage);
        // A value folded within a constructor goes into it as an operand,
        // before the table moves below what computes it.
        let rebuilt = selected || crate::rebuild_table_literals::rebuild_with_captured(block, &facts.captured, &facts.stable_captured);
        if rebuilt {
            usage = collect_usage(block);
        }
        facts.uses = if rebuilt || any_changed { SingleUses::of(block, &usage, true) } else { uses.take() };
        let inlined = inline_in_block(block, &facts);
        for local in facts.inlined.take() {
            usage.remove(&local);
        }
        // A key folded from a temp can repeat a listed one; merged, the
        // constructor may absorb the stores that follow it.
        let merged = inlined && crate::rebuild_table_literals::merge_repeated_keys(block);
        any_changed |= rebuilt | inlined;
        if !rebuilt && !inlined && !merged {
            return any_changed;
        }
    }
}

/// Those of the `captured` locals `stmts` (and `parameters`, before them)
/// declare whose every write precedes the first statement capturing them:
/// `local scope; if c then scope = a else scope = b end; local function f()
/// ... scope ... end`. Once captured such a cell never changes, so no call can
/// change it, not even one resuming the declaring function suspended in a
/// coroutine. The capturing statement itself may only install a closure
/// (`f = function`). Needs a function tree without `goto`, which could repeat
/// an earlier write.
fn settled_before_capture(
    stmts: &[Statement],
    parameters: &[RcLocal],
    captured: &FxHashSet<RcLocal>,
    out: &mut FxHashSet<RcLocal>,
) {
    for statement in stmts {
        crate::functions::child_blocks(statement, &mut |child| settled_before_capture(&child.0, &[], captured, out));
    }
    let declared = stmts.iter().filter_map(|statement| match statement {
        Statement::Assign(assign) if assign.prefix => Some(assign.left.iter()),
        _ => None,
    });
    let declared: Vec<&RcLocal> = parameters.iter().chain(declared.flatten().filter_map(LValue::as_local))
        .filter(|local| captured.contains(local)).collect();
    if declared.is_empty() {
        return;
    }
    // One pass: where each local is first captured and last written.
    let mut first_capture: FxHashMap<RcLocal, usize> = FxHashMap::default();
    let mut last_write: FxHashMap<RcLocal, usize> = FxHashMap::default();
    let mut written = FxHashSet::default();
    for (index, statement) in stmts.iter().enumerate() {
        statement_captures(statement, &mut |local| {
            if captured.contains(local) {
                first_capture.entry(local.clone()).or_insert(index);
            }
        });
        crate::deinline::collect_written(std::slice::from_ref(statement), &mut written);
        for local in written.drain().filter(|local| captured.contains(local)) {
            last_write.insert(local, index);
        }
    }
    let settled = |local: &RcLocal| {
        let Some(&capture) = first_capture.get(local) else { return false };
        match last_write.get(local) {
            None => true,
            Some(&write) if write < capture => true,
            // The capturing statement may only install the closure, which
            // itself must not write the local (`recurse = function ... f(function(v)
            // recurse = v end) ... end`).
            Some(&write) => write == capture && matches!(&stmts[capture], Statement::Assign(assign)
                if matches!(assign.left.as_slice(), [LValue::Local(target)] if target == local)
                    && matches!(assign.right.as_slice(), [RValue::Closure(closure)] if {
                        let mut inner = FxHashSet::default();
                        crate::deinline::collect_written(&closure.function.lock().body.0, &mut inner);
                        !inner.contains(local)
                    })),
        }
    };
    out.extend(declared.into_iter().filter(|local| settled(local)).cloned());
}

/// The locals closures created by `statement` capture, at any depth of its
/// blocks (a nested closure captures through its parent).
fn statement_captures(statement: &Statement, visit: &mut impl FnMut(&RcLocal)) {
    collect_closures_in_statement(statement, &mut |closure| {
        for upvalue in &closure.upvalues {
            let (crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local)) = upvalue;
            visit(local);
        }
    });
    let mut nested = |block: &Block| block.0.iter().for_each(|statement| statement_captures(statement, visit));
    match statement {
        Statement::If(node) => {
            nested(&node.then_block.lock());
            nested(&node.else_block.lock());
        }
        Statement::While(node) => nested(&node.block.lock()),
        Statement::Repeat(node) => nested(&node.block.lock()),
        Statement::NumericFor(node) => nested(&node.block.lock()),
        Statement::GenericFor(node) => nested(&node.block.lock()),
        _ => {}
    }
}

#[cfg(test)]
fn collect_motion_facts(block: &Block, rebuild_call_chains: bool) -> MotionFacts {
    motion_facts(block, &collect_usage(block), rebuild_call_chains)
}

fn motion_facts(block: &Block, usage: &Usages, rebuild_call_chains: bool) -> MotionFacts {
    let goto = crate::functions::any(block, |body| body.any_statement(&mut |statement|
        matches!(statement, Statement::Goto(_) | Statement::Label(_))));
    let mut captured = FxHashSet::default();
    let mut stable_captured = FxHashSet::default();
    for (local, usage) in usage.iter().filter(|(_, usage)| usage.captured) {
        captured.insert(local.clone());
        if usage.declared && usage.writes == 1 {
            stable_captured.insert(local.clone());
        }
    }
    if !captured.is_empty() {
        crate::functions::each_creating(block, |body, _| recursive_functions(body, usage, goto, &mut stable_captured));
    }
    let mut callback_stable = stable_captured.clone();
    if rebuild_call_chains {
        let unsettled: FxHashSet<RcLocal> = captured.difference(&stable_captured).cloned().collect();
        if !unsettled.is_empty() && !(goto && crate::simplify_gotos::function_tree_has_goto_or_label(block)) {
            crate::functions::each_creating(block, |body, parameters|
                settled_before_capture(&body.0, parameters, &unsettled, &mut callback_stable));
        }
    }
    MotionFacts {
        captured,
        stable_captured,
        callback_stable,
        numbers: if rebuild_call_chains { crate::numeric_facts::collect(block, usage) }
            else { FxHashSet::default() },
        rebuild_call_chains,
        uses: None,
        inlined: Default::default(),
    }
}

/// A recursive function has a nil predeclaration followed immediately by
/// closure installation. There is no executed expression between the two
/// writes, and constructing the closure does not run its body. With no
/// further writes, every later read sees that installed function. Keep
/// non-adjacent, conditional, loop-carried and reassigned cells unknown.
fn recursive_functions(block: &Block, usage: &Usages, chunk_has_goto: bool, stable: &mut FxHashSet<RcLocal>) {
    for pair in block.0.windows(2) {
        let (Statement::Assign(decl), Statement::Assign(init)) = (&pair[0], &pair[1]) else { continue; };
        if !decl.prefix || decl.parallel || decl.left.len() != 1
            || !(decl.right.is_empty() || matches!(decl.right.as_slice(), [RValue::Literal(crate::Literal::Nil)]))
            || init.prefix || init.parallel || init.left.len() != 1
            || !matches!(init.right.as_slice(), [RValue::Closure(_)]) { continue; }
        let LValue::Local(local) = &decl.left[0] else { continue; };
        if init.left[0].as_local() == Some(local) && usage.get(local).is_some_and(|u| u.captured && u.writes == 2)
            && !(chunk_has_goto && crate::simplify_gotos::function_tree_has_goto_or_label(block))
        {
            stable.insert(local.clone());
        }
    }
    for statement in &block.0 {
        crate::functions::child_blocks(statement, &mut |child| recursive_functions(child, usage, chunk_has_goto, stable));
    }
}

#[cfg(test)]
fn collect_stable_declared_locals_reference(
    block: &Block,
    usage: &Usages,
    stable: &mut FxHashSet<RcLocal>,
) {
    // A recursive function has a nil predeclaration followed immediately by
    // closure installation. There is no executed expression between the two
    // writes, and constructing the closure does not run its body. With no
    // further writes, every later read sees that installed function. Keep
    // non-adjacent, conditional, loop-carried and reassigned cells unknown.
    if !crate::simplify_gotos::function_tree_has_goto_or_label(block) {
        for pair in block.0.windows(2) {
            let (Statement::Assign(decl), Statement::Assign(init)) = (&pair[0], &pair[1]) else { continue; };
            if !decl.prefix || decl.parallel || decl.left.len() != 1
                || !(decl.right.is_empty() || matches!(decl.right.as_slice(), [RValue::Literal(crate::Literal::Nil)]))
                || init.prefix || init.parallel || init.left.len() != 1
                || !matches!(init.right.as_slice(), [RValue::Closure(_)]) { continue; }
            let LValue::Local(local) = &decl.left[0] else { continue; };
            if init.left[0].as_local() == Some(local) && usage.get(local).is_some_and(|u| u.writes == 2) {
                stable.insert(local.clone());
            }
        }
    }
    for statement in &block.0 {
        if let Statement::Assign(assign) = statement
            && assign.prefix
        {
            stable.extend(assign.left.iter().filter_map(|left| {
                let LValue::Local(local) = left else {
                    return None;
                };
                usage
                    .get(local)
                    .is_some_and(|usage| usage.writes == 1)
                    .then(|| local.clone())
            }));
        }

        let mut functions = Vec::new();
        collect_closures_in_statement(statement, &mut |closure| {
            functions.push(closure.function.clone())
        });
        for function in functions {
            collect_stable_declared_locals_reference(&function.lock().body, usage, stable);
        }

        match statement {
            Statement::If(node) => {
                collect_stable_declared_locals_reference(&node.then_block.lock(), usage, stable);
                collect_stable_declared_locals_reference(&node.else_block.lock(), usage, stable);
            }
            Statement::While(node) => {
                collect_stable_declared_locals_reference(&node.block.lock(), usage, stable)
            }
            Statement::Repeat(node) => {
                collect_stable_declared_locals_reference(&node.block.lock(), usage, stable)
            }
            Statement::NumericFor(node) => {
                collect_stable_declared_locals_reference(&node.block.lock(), usage, stable)
            }
            Statement::GenericFor(node) => {
                collect_stable_declared_locals_reference(&node.block.lock(), usage, stable)
            }
            _ => {}
        }
    }
}


/// `block` is the body of the chunk, whose function has no upvalues.
fn inline_in_block(block: &mut Block, facts: &MotionFacts) -> bool {
    if facts.uses.as_ref().is_some_and(|uses| uses.functions.is_empty()) {
        return false;
    }
    if let Some(uses) = &facts.uses {
        let mut changed = false;
        uses.functions.each_and_snapshots(block, |body, upvalues, snapshots| {
            changed |= inline_in_block_with_usage(body, facts, &mut None, &Upvalues::of(upvalues, snapshots));
        });
        return changed;
    }
    let mut usage = if cfg!(feature = "reference-temp-census") { None } else { SubtreeUsage::new(block) };
    inline_in_block_with_usage(block, facts, &mut usage, &Upvalues::default())
}

/// The locals a function reads as upvalues.
#[derive(Default)]
struct Upvalues {
    ids: FxHashSet<u64>,
    /// Where Luau puts the function's code in place of a call they are
    /// registers of the caller, and it read one before a call there.
    snapshots: bool,
}

impl Upvalues {
    fn of(upvalues: &[crate::Upvalue], snapshots: bool) -> Self {
        let ids = upvalues.iter().map(|upvalue| {
            let (crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local)) = upvalue;
            local.stable_id()
        }).collect();
        Self { ids, snapshots }
    }

    fn has(&self, local: &RcLocal) -> bool { self.ids.contains(&local.stable_id()) }
}

/// `upvalues`: the locals the function owning `block` reads as upvalues;
/// any other local it reads is one of its registers.
fn inline_in_block_with_usage(block: &mut Block, facts: &MotionFacts, usage: &mut Option<SubtreeUsage>,
    upvalues: &Upvalues) -> bool {
    let mut changed = inline_nested_blocks(block, facts, usage, upvalues);
    changed |= inline_current_block_with_usage(block, facts, usage.as_mut(), upvalues);
    changed
}

/// Stable statement positions let us update the sole use without renumbering
/// every later statement. A successful substitution moves its initializer
/// exactly once: all *other* locals retain their read/write counts, including
/// reads/captures inside a moved closure. Only the removed binder disappears.
#[cfg(test)]
fn inline_current_block(block: &mut Block, facts: &MotionFacts) -> bool {
    inline_current_block_with_usage(block, facts, None, &Upvalues::default())
}

fn inline_current_block_with_usage(block: &mut Block, facts: &MotionFacts, mut usage: Option<&mut SubtreeUsage>,
    upvalues: &Upvalues) -> bool {
    // Descendant usage is irrelevant when this block cannot remove a binder.
    if !block.iter().any(|statement| candidate_decl(statement).is_some_and(|(local, _)| match &facts.uses {
        Some(uses) => uses.locals.contains(local),
        None => !facts.captured.contains(local),
    })) { return false; }
    let scope = usage.as_ref().map(|usage| usage.scope(block));
    let fallback = (usage.is_none() && facts.uses.is_none()).then(|| collect_usage(block));
    let mut declarations = FxHashMap::default();
    for (index, statement) in block.iter().enumerate() {
        if let Some((local, _)) = candidate_decl(statement)
            && !facts.captured.contains(local)
            && match usage.as_deref_mut() {
                _ if let Some(uses) = &facts.uses => uses.locals.contains(local),
                Some(usage) => usage.single_use(scope.unwrap(), local),
                None => fallback.as_ref().unwrap().get(local).is_some_and(|u| u.reads == 1 && u.writes == 1),
            }
        {
            declarations.insert(local.clone(), index);
        }
    }
    if declarations.is_empty() { return false; }
    let mut uses = FxHashMap::default();
    for (index, statement) in block.iter().enumerate() {
        for_each_inlineable_direct_rvalue(statement, &mut |value| {
            collect_candidate_uses(value, index, &declarations, &mut uses);
        });
        if facts.rebuild_call_chains
            && let Statement::Assign(assign) = statement
            && !assign.prefix && !assign.parallel && assign.left.len() == 1 && assign.right.len() == 1
            && let LValue::Index(indexed) = &assign.left[0]
            && let RValue::Local(local) = indexed.right.as_ref()
            && declarations.contains_key(local)
        {
            uses.insert(local.clone(), index);
        }
    }
    let mut work = InlineWorklist::new(block.len());
    for &index in declarations.values() { work.pending.insert(index); }
    let mut removed = vec![false; block.len()];
    let mut changed = false;
    let mut motion = MotionQueries::new(block.len());
    let regions = facts.rebuild_call_chains.then(|| crate::rebuild_table_literals::ConstructorRegions::of(block));
    while let Some(index) = work.pending.pop_first() {
        let Some((local, replacement)) = candidate_decl(&block[index]) else { continue; };
        let local = local.clone();
        let Some(&use_index) = uses.get(&local).filter(|&&at| at > index) else { continue; };
        // Only sole-use candidate dependencies need a position update. Gather
        // before mutating the destination; other reads retain their indices.
        let mut moved = Vec::new();
        replacement.visit_local_reads(&mut |read| {
            if declarations.contains_key(read) && uses.get(read) == Some(&index) { moved.push(read.clone()); }
            true
        });
        let operand = regions.as_ref().is_some_and(|regions| regions.joins(index, use_index));
        if !inline_at(block, index, use_index, facts, &mut motion, upvalues, operand) {
            work.set_use(index, Some(use_index));
            continue;
        }
        changed = true;
        if let Some(usage) = usage.as_deref_mut() { usage.remove(scope.unwrap(), &local); }
        facts.inlined.borrow_mut().push(local.clone());
        removed[index] = true;
        block[index] = crate::Empty {}.into();
        motion.after_inline(block, index, use_index, &local, facts);
        declarations.remove(&local);
        uses.remove(&local);
        work.set_use(index, None);
        for read in moved {
            uses.insert(read.clone(), use_index);
            if let Some(&declaration) = declarations.get(&read) {
                work.set_use(declaration, None);
                work.pending.insert(declaration);
            }
        }
        // A failed candidate can change only when its initializer, sole use,
        // or intervening motion window changes. Query both touched positions,
        // then retry in source order just like the former restart-from-zero.
        work.changed_at(index);
        work.changed_at(use_index);
    }
    if changed {
        let mut index = 0;
        block.0.retain(|_| { let keep = !removed[index]; index += 1; keep });
    }
    changed
}

fn collect_candidate_uses(
    value: &RValue,
    index: usize,
    declarations: &FxHashMap<RcLocal, usize>,
    uses: &mut FxHashMap<RcLocal, usize>,
) {
    if let RValue::Local(local) = value && declarations.contains_key(local) {
        uses.insert(local.clone(), index);
    }
    value.visit_rvalues(&mut |child| { collect_candidate_uses(child, index, declarations, uses); true });
}

/// Max-endpoint segment tree over parked (previously refused) declarations.
/// Pending candidates already observe the latest tree when they run, so they
/// must not be enumerated again for every earlier rewrite. Point invalidation
/// visits only refused declarations whose [declaration, use] interval covers the edit,
/// rather than repeatedly rescanning every earlier, permanently refused temp.
struct InlineWorklist {
    pending: BTreeSet<usize>,
    max_use: Vec<usize>,
    size: usize,
}

impl InlineWorklist {
    fn new(len: usize) -> Self {
        let size = len.next_power_of_two();
        Self { pending: BTreeSet::new(), max_use: vec![0; size * 2], size }
    }

    fn set_use(&mut self, declaration: usize, use_index: Option<usize>) {
        let mut node = self.size + declaration;
        let endpoint = use_index.filter(|&index| index > declaration).map_or(0, |index| index + 1);
        if self.max_use[node] == endpoint { return; }
        self.max_use[node] = endpoint;
        while node > 1 {
            node /= 2;
            self.max_use[node] = self.max_use[node * 2].max(self.max_use[node * 2 + 1]);
        }
    }

    fn changed_at(&mut self, index: usize) { self.visit(1, 0, self.size, index); }

    fn visit(&mut self, node: usize, start: usize, end: usize, index: usize) {
        if start > index || self.max_use[node] <= index { return; }
        if end - start == 1 {
            self.pending.insert(start);
            self.max_use[node] = 0;
            return;
        }
        let middle = (start + end) / 2;
        self.visit(node * 2, start, middle, index);
        self.visit(node * 2 + 1, middle, end, index);
        self.max_use[node] = self.max_use[node * 2].max(self.max_use[node * 2 + 1]);
    }
}

fn inline_nested_blocks(block: &mut Block, facts: &MotionFacts, usage: &mut Option<SubtreeUsage>,
    upvalues: &Upvalues) -> bool {
    let mut changed = false;
    for statement in &mut block.0 {
        changed |= inline_nested_in_statement(statement, facts, usage, upvalues);
    }
    changed
}

fn inline_nested_in_statement(statement: &mut Statement, facts: &MotionFacts, usage: &mut Option<SubtreeUsage>,
    upvalues: &Upvalues) -> bool {
    // With `uses`, `inline_in_block` reaches each function on its own.
    let closures_changed = facts.uses.is_none() && inline_closures_in_statement(statement, facts, usage);
    let blocks_changed = match statement {
        Statement::If(r#if) => {
            // A shallow-cloned branch can share its body with the other arm.
            // End each lock's temporary lifetime before entering the next arm.
            let then_changed = inline_in_block_with_usage(&mut r#if.then_block.lock(), facts, usage, upvalues);
            let else_changed = inline_in_block_with_usage(&mut r#if.else_block.lock(), facts, usage, upvalues);
            then_changed | else_changed
        }
        Statement::While(r#while) => inline_in_block_with_usage(&mut r#while.block.lock(), facts, usage, upvalues),
        Statement::Repeat(repeat) => inline_in_block_with_usage(&mut repeat.block.lock(), facts, usage, upvalues),
        Statement::NumericFor(numeric_for) => inline_in_block_with_usage(&mut numeric_for.block.lock(), facts, usage, upvalues),
        Statement::GenericFor(generic_for) => inline_in_block_with_usage(&mut generic_for.block.lock(), facts, usage, upvalues),
        _ => false,
    };
    closures_changed | blocks_changed
}

fn inline_closures_in_statement(statement: &mut Statement, facts: &MotionFacts, usage: &mut Option<SubtreeUsage>) -> bool {
    let mut functions = Vec::new();
    statement.post_traverse_rvalues(&mut |rvalue| -> Option<()> {
        if let RValue::Closure(closure) = rvalue {
            let snapshots = closure.function.lock().keeps_snapshots;
            functions.push((closure.function.clone(), Upvalues::of(&closure.upvalues, snapshots)));
        }
        None
    });
    functions.into_iter().fold(false, |changed, (function, upvalues)| {
        inline_in_block_with_usage(&mut function.lock().body, facts, usage, &upvalues) | changed
    })
}

/// `operand`: a part of one constructor with its use, where no statement and
/// so no local of the source stands.
fn inline_at(block: &mut Block, index: usize, use_index: usize, facts: &MotionFacts, motion: &mut MotionQueries,
    upvalues: &Upvalues, operand: bool) -> bool {
    let Some((local, replacement)) = candidate_decl(&block[index]) else { return false; };
    #[cfg(test)]
    chain_probe::record_attempt(replacement);
    if replacement.nests_deeper_than(crate::MAX_INLINED_DEPTH) {
        return false;
    }
    let local = local.clone();
    let brief = reads_better_in_place(&local, replacement, &block[use_index]);
    let generated = brief || is_generated_temp(&local);
    let named_table = !generated && matches!(&replacement, RValue::Table(_));
    if replacement.any_local_read(&mut |read| *read == local) {
        return false;
    }

    // A call used as another call's callee is always adjusted to one
    // result, just like its original single-local initializer. Reuse the
    // ordinary motion/order/conditional guards; never inline it into a
    // multret argument or a branch that may not execute.
    let call_callee = facts.rebuild_call_chains
        && !is_service_or_require_handle(&replacement)
        && matches!(
            &replacement,
            RValue::Call(_)
                | RValue::MethodCall(_)
                | RValue::Select(Select::Call(_) | Select::MethodCall(_))
        )
        && is_call_callee_use(&block.0[use_index], &local);
    // Field aliases and scalar calls need the same evaluation-position
    // proof as curried callees. Recorded bindings stay protected.
    let ordered_alias = facts.rebuild_call_chains && !is_service_or_require_handle(&replacement) && matches!(&replacement,
        RValue::Index(_) | RValue::Select(Select::Call(_) | Select::MethodCall(_)))
        // An item of a constructor's list, rebuilt as a call of one result.
        || facts.rebuild_call_chains && matches!(&replacement, RValue::Call(call) if call.one_result)
            && !crate::set_list::kept_apart(&block.0[use_index])
            && is_list_item_use(&block.0[use_index], &local);
    // Operators may throw or dispatch metamethods. A generated snapshot
    // can still fold into its original evaluation position, using the same
    // motion and conditional proofs as call/field aliases below. Meaningful
    // names and recorded source bindings remain declarations.
    let ordered_operator = facts.rebuild_call_chains && generated
        && matches!(&replacement, RValue::Binary(_) | RValue::Unary(_));
    // A generated table built for one place (`scope:PrimaryButton({ ...,
    // [OnEvent("Activated")] = fn })`) may hold calls of its own; it folds
    // under the same motion and evaluation-position proofs as a call.
    let ordered_table = facts.rebuild_call_chains && generated && matches!(&replacement, RValue::Table(_));
    // A sole-use import forwarded into a named table field gains no
    // readable role from an extra alias: the destination already names it.
    // This only admits a candidate; the ordinary source-binding, capture,
    // motion and evaluation-position checks below still decide legality.
    let import_field_store = facts.rebuild_call_chains
        && is_service_or_require_handle(&replacement)
        && is_named_field_store_use(&block.0[use_index], &local);
    let named_function = crate::assignment_preserves_function_name(&block.0[use_index], &local)
        || (matches!(&replacement, RValue::Closure(_))
            && crate::local::constructor_preserves_function_name(&block.0[use_index], &local));
    // What a comparison tested as a value is now: a helper's call.
    let predicate = matches!(&replacement, RValue::Call(_) | RValue::MethodCall(_) | RValue::Select(_))
        && local.0.lock().4.assigned && !local.has_source_binding();
    let source = local.preserve_binding() && (!operand || { let local = local.0.lock(); !local.2.is_empty() || local.4.declared });
    if source && !brief && !named_function && !predicate {
        crate::telemetry::count("inline_refused_source_binding", 1);
        return false;
    }
    if !operand && !call_callee && !ordered_alias && !ordered_operator && !ordered_table && !import_field_store
        && ((!generated && !named_table && !named_function) || !is_movable_single_value(&replacement))
    {
        crate::telemetry::count("inline_refused_expression_role", 1);
        return false;
    }
    if !operand && named_table && !is_declarative_table_use(&block.0[use_index], &local) {
        return false;
    }
    if forwards_table_into_prefix(replacement, &block.0[use_index], &local) {
        return false;
    }
    if spreads_into_iterator(&block.0[use_index], &local, replacement) {
        return false;
    }
    if !motion.allows(block, replacement, index + 1, use_index, facts) {
        crate::telemetry::count("inline_refused_intervening_statement", 1);
        return false;
    }
    let sinks = |inlined: bool| crate::evaluation_order::can_sink_with_summary(&block.0[use_index], &local, &replacement,
        &|l| facts.callback_may_write(l), &|l| inlined || !upvalues.has(l), facts.candidate_effects(&replacement));
    if !sinks(false) || upvalues.snapshots && !sinks(true) {
        crate::telemetry::count("inline_refused_evaluation_position", 1);
        return false;
    }
    let numeric = facts.total_numeric(replacement);
    let (prefix, suffix) = block.0.split_at_mut(use_index);
    let replacement = &mut prefix[index].as_assign_mut().unwrap().right[0];
    let statement = &mut suffix[0];
    if facts.rebuild_call_chains
        && matches!(&replacement, RValue::Local(_) | RValue::Literal(_))
        && replace_single_index_key_use(statement, &local, replacement, facts)
    {
        return true;
    }
    #[cfg(test)]
    let replaced = if legacy_clone::enabled() {
        legacy_clone::replace_direct_rvalue_use(statement, &local, replacement, facts)
    } else {
        replace_direct_rvalue_use(statement, &local, replacement, facts, upvalues)
    };
    #[cfg(not(test))]
    let replaced = replace_direct_rvalue_use(statement, &local, replacement, facts, upvalues);
    if replaced {
        crate::telemetry::count("inline_accepted", 1);
        if numeric { crate::telemetry::count("inline_accepted_numeric_proof", 1); }
        return true;
    }
    crate::telemetry::count("inline_refused_arity_or_context", 1);
    false
}

#[cfg(test)]
fn inline_once_full_rescan(block: &mut Block, facts: &MotionFacts) -> bool {
    let mut motion = MotionQueries::new(0);
    motion.reference = true;
    let usage = collect_usage(block);
    for index in 0..block.len() {
        let Some((local, _)) = candidate_decl(&block[index]) else { continue; };
        if !usage.get(local).is_some_and(|u| u.reads == 1 && u.writes == 1)
            || facts.captured.contains(local) { continue; }
        let Some(use_index) = (index + 1..block.len()).find(|&use_index|
            inlineable_direct_rvalue_read_count(&block[use_index], local) > 0
                || (facts.rebuild_call_chains && is_single_index_key_use(&block[use_index], local)))
        else { continue; };
        if inline_at(block, index, use_index, facts, &mut motion, &Upvalues::default(), false) { block.0.remove(index); return true; }
    }
    false
}

/// Whether `local` is a list item of a constructor of `statement`.
fn is_list_item_use(statement: &Statement, local: &RcLocal) -> bool {
    fn listed(value: &RValue, local: &RcLocal) -> bool {
        matches!(value, RValue::Table(table)
            if table.0.iter().any(|(key, item)| key.is_none() && matches!(item, RValue::Local(read) if read == local)))
            || !value.visit_rvalues(&mut |child| !listed(child, local))
    }
    let mut found = match statement {
        Statement::SetList(list) => list.values.iter().any(|value| matches!(value, RValue::Local(read) if read == local)),
        _ => false,
    };
    for_each_inlineable_direct_rvalue(statement, &mut |value| found |= listed(value, local));
    found
}

fn is_declarative_table_use(statement: &Statement, local: &RcLocal) -> bool {
    match statement {
        Statement::Return(return_) => return_.values.iter().any(|value| {
            matches!(value, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(value, local)
        }),
        Statement::Call(call) => call.arguments.iter().any(|value| {
            matches!(value, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(value, local)
        }),
        Statement::MethodCall(call) => call.arguments.iter().any(|value| {
            matches!(value, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(value, local)
        }),
        Statement::Assign(assign) => assign
            .right
            .iter()
            .any(|value| declarative_table_use_in_value(value, local)),
        Statement::SetList(set_list) => {
            set_list
                .values
                .iter()
                .chain(set_list.tail.iter())
                .any(|value| {
                    matches!(value, RValue::Local(read) if read == local)
                        || declarative_table_use_in_value(value, local)
                })
        }
        _ => false,
    }
}

fn declarative_table_use_in_value(value: &RValue, local: &RcLocal) -> bool {
    match value {
        RValue::Call(call) => call.arguments.iter().any(|argument| {
            matches!(argument, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(argument, local)
        }),
        RValue::MethodCall(call) => call.arguments.iter().any(|argument| {
            matches!(argument, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(argument, local)
        }),
        RValue::Table(table) => table.0.iter().any(|(key, table_value)| {
            key.as_ref().is_some_and(|key| {
                matches!(key, RValue::Local(read) if read == local)
                    || declarative_table_use_in_value(key, local)
            }) || matches!(table_value, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(table_value, local)
        }),
        RValue::IfExpression(if_expression) => {
            declarative_table_use_in_value(&if_expression.then_value, local)
                || declarative_table_use_in_value(&if_expression.else_value, local)
        }
        RValue::Select(Select::Call(call)) => call.arguments.iter().any(|argument| {
            matches!(argument, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(argument, local)
        }),
        RValue::Select(Select::MethodCall(call)) => call.arguments.iter().any(|argument| {
            matches!(argument, RValue::Local(read) if read == local)
                || declarative_table_use_in_value(argument, local)
        }),
        _ => false,
    }
}

fn candidate_decl(statement: &Statement) -> Option<(&RcLocal, &RValue)> {
    let Statement::Assign(assign) = statement else {
        return None;
    };
    if !assign.prefix || assign.parallel || assign.left.len() != 1 || assign.right.len() != 1 {
        return None;
    }
    let LValue::Local(local) = &assign.left[0] else {
        return None;
    };
    Some((local, &assign.right[0]))
}

/// The last iterator expression of a generic `for` is adjusted to the
/// generator/state/control triple: a call moved there from `local t = f()`
/// would spread every result of `f` where the local held only the first.
fn spreads_into_iterator(statement: &Statement, local: &RcLocal, replacement: &RValue) -> bool {
    matches!(replacement, RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_) | RValue::Select(_))
        && matches!(statement, Statement::GenericFor(generic_for)
            if matches!(generic_for.right.last(), Some(RValue::Local(read)) if read == local))
}

/// `x.Name = local`, or `{ Name = local }` in a constructor: the field names
/// the value.
fn is_named_field_store_use(statement: &Statement, local: &RcLocal) -> bool {
    fn is_name_key(key: &RValue) -> bool {
        matches!(key, RValue::Literal(crate::Literal::String(key))
            if std::str::from_utf8(key).ok().is_some_and(crate::valid_source_name))
    }
    fn in_constructor(value: &RValue, local: &RcLocal) -> bool {
        let RValue::Table(table) = value else { return false };
        table.0.iter().any(|(key, value)| {
            (matches!(value, RValue::Local(read) if read == local) && key.as_ref().is_some_and(is_name_key))
                || in_constructor(value, local)
        })
    }
    let store = matches!(statement, Statement::Assign(assign)
        if !assign.prefix && !assign.parallel && assign.left.len() == 1 && assign.right.len() == 1
            && matches!(&assign.right[0], RValue::Local(read) if read == local)
            && matches!(&assign.left[0], LValue::Index(index) if is_name_key(&index.right)));
    let mut field = false;
    for_each_inlineable_direct_rvalue(statement, &mut |value| field |= in_constructor(value, local));
    store || field
}

/// Whether moving `replacement` into `statement` puts a table constructor
/// where it reads badly or breaks: the base of an index write (`local t =
/// {}; t.k = v` -> `({}).k = v`) stores to a temporary nobody can read,
/// deleting the field (the `t = {} t.a = 1` -> `t = { a = 1 }` fold builds
/// the constructor instead); a callee or receiver, also through one of its
/// fields, reads worse than the binding (`({ Init = function() ... end
/// }).Init()`). A lookup stays (`({ Gold = "G", Exp = "E" })[kind]`).
///
/// `local` is read once in `statement`.
pub fn forwards_table_into_prefix(replacement: &RValue, statement: &Statement, local: &RcLocal) -> bool {
    if !matches!(replacement, RValue::Table(_)) {
        return false;
    }
    let read = |value: &RValue| matches!(value, RValue::Local(read) if read == local);
    let called = |callee: &RValue| read(callee) || matches!(callee, RValue::Index(index) if read(&index.left));
    let mut found = match statement {
        Statement::Call(call) => called(&call.value).then_some(true),
        Statement::MethodCall(call) => read(&call.value).then_some(true),
        _ => None,
    };
    statement.visit_lvalues(&mut |left| {
        if let LValue::Index(index) = left && found.is_none() {
            found = if read(&index.left) { Some(true) } else { read_as_prefix(&index.left, local).or_else(|| read_as_prefix(&index.right, local)) };
        }
        found.is_none()
    });
    if found.is_none() {
        statement.visit_rvalues(&mut |value| {
            found = read_as_prefix(value, local);
            found.is_none()
        });
    }
    found == Some(true)
}

/// Where `value` reads `local`, whether as a callee or receiver, or the
/// table of a callee ([`forwards_table_into_prefix`]). The values of a node
/// are tested before any is entered: the parts of a large constructor fold
/// into it one by one, and the read of the next is one of its own values.
fn read_as_prefix(value: &RValue, local: &RcLocal) -> Option<bool> {
    let read = |value: &RValue| matches!(value, RValue::Local(read) if read == local);
    if read(value) {
        return Some(false);
    }
    let prefix = match value {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => {
            read(&call.value) || matches!(&*call.value, RValue::Index(index) if read(&index.left))
        }
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => read(&call.value),
        _ => false,
    };
    if prefix || !value.visit_rvalues(&mut |child| !read(child)) {
        return Some(prefix);
    }
    let mut found = None;
    value.visit_rvalues(&mut |child| {
        found = read_as_prefix(child, local);
        found.is_none()
    });
    found
}

fn is_call_callee_use(statement: &Statement, local: &RcLocal) -> bool {
    fn in_value(value: &RValue, local: &RcLocal) -> bool {
        let is_callee = match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                matches!(call.value.as_ref(), RValue::Local(read) if read == local)
            }
            _ => false,
        };
        is_callee || !value.visit_rvalues(&mut |child| !in_value(child, local))
    }
    let mut found = matches!(statement, Statement::Call(call)
        if matches!(call.value.as_ref(), RValue::Local(read) if read == local));
    for_each_inlineable_direct_rvalue(statement, &mut |value| found |= in_value(value, local));
    found
}

fn is_single_index_key_use(statement: &Statement, local: &RcLocal) -> bool {
    matches!(statement, Statement::Assign(assign)
        if !assign.prefix && !assign.parallel && assign.left.len() == 1 && assign.right.len() == 1
            && matches!(&assign.left[0], LValue::Index(index)
                if matches!(index.right.as_ref(), RValue::Local(read) if read == local)))
}

fn replace_single_index_key_use(
    statement: &mut Statement,
    local: &RcLocal,
    replacement: &RValue,
    facts: &MotionFacts,
) -> bool {
    if !is_single_index_key_use(statement, local) {
        return false;
    }
    let Statement::Assign(assign) = statement else {
        unreachable!()
    };
    let LValue::Index(index) = &mut assign.left[0] else {
        unreachable!()
    };
    if !can_replace_after_prior_effects(
        replacement,
        rvalue_evaluation_order_barrier(&index.left, facts),
        facts,
    ) {
        return false;
    }
    #[cfg(test)]
    chain_probe::record_copy(replacement);
    *index.right = replacement.clone();
    true
}

pub(crate) fn collect_usage(block: &Block) -> Usages {
    let mut usage = Usages::default();
    collect_usage_in_block(block, &mut usage);
    usage
}

fn collect_usage_in_block(block: &Block, usage: &mut Usages) {
    for statement in &block.0 {
        collect_usage_in_statement(statement, usage);
    }
}

pub(crate) fn collect_usage_in_statement(statement: &Statement, usage: &mut Usages) {
    crate::functions::values(statement, &mut |value| match value {
        RValue::Local(local) => usage.at(local).reads += 1,
        RValue::Closure(closure) => {
            for upvalue in &closure.upvalues {
                let (crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local)) = upvalue;
                let entry = usage.at(local);
                entry.reads += 1;
                entry.captured = true;
            }
            collect_usage_in_block(&closure.function.lock().body, usage);
        }
        _ => {}
    });
    match statement {
        // Reads that are no expressions.
        Statement::SetList(list) => usage.at(&list.object_local).reads += 1,
        Statement::GenericForNext(next) => usage.at(&next.control).reads += 1,
        _ => {}
    }
    let declares = matches!(statement, Statement::Assign(assign) if assign.prefix);
    statement.visit_local_writes(&mut |local| {
        let entry = usage.at(local);
        entry.writes += 1;
        entry.declared |= declares;
        true
    });
    crate::functions::child_blocks(statement, &mut |block| collect_usage_in_block(block, usage));
}

#[cfg(test)]
fn inlineable_direct_rvalue_read_count(statement: &Statement, local: &RcLocal) -> usize {
    let mut count = 0;
    for_each_inlineable_direct_rvalue(statement, &mut |rvalue| {
        count += rvalue_read_count(rvalue, local);
    });
    count
}

#[cfg(test)]
fn rvalue_read_count(rvalue: &RValue, local: &RcLocal) -> usize {
    let mut count = usize::from(matches!(rvalue, RValue::Local(read) if read == local));
    rvalue.visit_rvalues(&mut |child| { count += rvalue_read_count(child, local); true });
    count
}

/// Every closure a statement creates, store addresses included
/// (`handlers[function() x = 5 end] = true`): a census, unlike the
/// positions [`for_each_direct_rvalue`] offers for inlining.
pub(crate) fn collect_closures_in_statement(statement: &Statement, f: &mut impl FnMut(&crate::Closure)) {
    for_each_direct_rvalue(statement, &mut |rvalue| {
        collect_closures_in_rvalue(rvalue, f)
    });
    statement.visit_lvalues(&mut |lvalue| {
        lvalue.visit_rvalues(&mut |rvalue| {
            collect_closures_in_rvalue(rvalue, f);
            true
        })
    });
}

fn collect_closures_in_rvalue(rvalue: &RValue, f: &mut impl FnMut(&crate::Closure)) {
    if let RValue::Closure(closure) = rvalue {
        f(closure);
    }
    rvalue.visit_rvalues(&mut |child| { collect_closures_in_rvalue(child, f); true });
}

/// `upvalues`: the locals the statement's function reads as upvalues.
fn replace_direct_rvalue_use(
    statement: &mut Statement,
    local: &RcLocal,
    replacement: &mut RValue,
    facts: &MotionFacts,
    upvalues: &Upvalues,
) -> bool {
    let mut before_side_effects = match &*statement {
        Statement::Assign(assign) => assign
            .left
            .iter()
            .any(|left| lvalue_evaluation_order_barrier(left, facts, &|local| !upvalues.has(local))),
        _ => false,
    };
    let mut replaced = false;
    for_each_inlineable_direct_rvalue_mut(statement, &mut |rvalue| {
        if replaced {
            return;
        }
        if replace_first_rvalue_use(
            rvalue,
            local,
            replacement,
            facts,
            &mut before_side_effects,
            false,
        ) {
            replaced = true;
        } else if rvalue_evaluation_order_barrier(rvalue, facts) {
            before_side_effects = true;
        }
    });
    replaced
}

fn replace_first_rvalue_use(
    rvalue: &mut RValue,
    local: &RcLocal,
    replacement: &mut RValue,
    facts: &MotionFacts,
    before_side_effects: &mut bool,
    conditionally_evaluated: bool,
) -> bool {
    #[cfg(test)]
    chain_probe::record_destination_visit();
    if matches!(rvalue, RValue::Local(read) if read == local) {
        // The caller has already proved this exact use with can_sink_with_summary.
        // Closure construction does not execute its body: captures can commute
        // with earlier capture reads. The older boolean barrier below cannot
        // distinguish those reads from callbacks/writes, which the position
        // proof still rejects. Keep the independent conditional-use refusal.
        if (!matches!(&replacement, RValue::Closure(_))
            && !can_replace_after_prior_effects(&replacement, *before_side_effects, facts))
            || (conditionally_evaluated && rvalue_evaluation_order_barrier(&replacement, facts))
        {
            return false;
        }
        // All eligibility, motion and exact-use guards have succeeded.
        // The caller removes this declaration before its next analysis;
        // rejected searches never detach or mutate the initializer.
        // Moving retains descendant ancestry; only this root is inlined.
        #[cfg(test)]
        chain_probe::record_transfer(replacement);
        *rvalue = std::mem::replace(replacement, crate::Literal::Nil.into());
        crate::node_origins::inlined(rvalue);
        return true;
    }

    // A declaration initializer is evaluated unconditionally. Moving it into
    // the right arm of `and`/`or`, or either value arm of an if-expression,
    // must not make calls/global reads/captured-cell reads conditional. Keep the
    // ordinary left-to-right barrier accounting, but explicitly carry whether
    // the current subtree may be skipped.
    if let RValue::Binary(binary) = rvalue
        && matches!(
            binary.operation,
            crate::BinaryOperation::And | crate::BinaryOperation::Or
        )
    {
        if replace_first_rvalue_use(
            &mut binary.left,
            local,
            replacement,
            facts,
            before_side_effects,
            conditionally_evaluated,
        ) {
            return true;
        }
        if rvalue_evaluation_order_barrier(&binary.left, facts) {
            *before_side_effects = true;
        }
        return replace_first_rvalue_use(
            &mut binary.right,
            local,
            replacement,
            facts,
            before_side_effects,
            true,
        );
    }

    if let RValue::IfExpression(if_expression) = rvalue {
        if replace_first_rvalue_use(
            &mut if_expression.condition,
            local,
            replacement,
            facts,
            before_side_effects,
            conditionally_evaluated,
        ) {
            return true;
        }
        if rvalue_evaluation_order_barrier(&if_expression.condition, facts) {
            *before_side_effects = true;
        }

        // At most one read exists globally for an inline candidate. Scanning
        // the then arm first can therefore only make the else-arm check more
        // conservative; it cannot move two copies of the initializer.
        if replace_first_rvalue_use(
            &mut if_expression.then_value,
            local,
            replacement,
            facts,
            before_side_effects,
            true,
        ) {
            return true;
        }
        if rvalue_evaluation_order_barrier(&if_expression.then_value, facts) {
            *before_side_effects = true;
        }
        return replace_first_rvalue_use(
            &mut if_expression.else_value,
            local,
            replacement,
            facts,
            before_side_effects,
            true,
        );
    }

    for child in rvalue.rvalues_mut() {
        if replace_first_rvalue_use(
            child,
            local,
            replacement,
            facts,
            before_side_effects,
            conditionally_evaluated,
        ) {
            return true;
        }
        if rvalue_evaluation_order_barrier(child, facts) {
            *before_side_effects = true;
        }
    }
    false
}

fn for_each_direct_rvalue(statement: &Statement, f: &mut impl FnMut(&RValue)) {
    match statement {
        Statement::Call(call) => for_each_call_rvalue(call, f),
        Statement::MethodCall(method_call) => for_each_method_call_rvalue(method_call, f),
        Statement::Assign(assign) => assign.right.iter().for_each(f),
        Statement::If(r#if) => f(&r#if.condition),
        Statement::While(r#while) => f(&r#while.condition),
        Statement::Repeat(repeat) => f(&repeat.condition),
        Statement::NumForInit(init) => {
            f(&init.counter.1);
            f(&init.limit.1);
            f(&init.step.1);
        }
        Statement::NumForNext(next) => {
            f(&next.counter.1);
            f(&next.limit);
            f(&next.step);
        }
        Statement::NumericFor(numeric_for) => {
            f(&numeric_for.initial);
            f(&numeric_for.limit);
            f(&numeric_for.step);
        }
        Statement::GenericForInit(init) => init.0.right.iter().for_each(f),
        Statement::GenericForNext(next) => {
            f(&next.generator);
            f(&next.state);
        }
        Statement::GenericFor(generic_for) => generic_for.right.iter().for_each(f),
        Statement::Return(return_) => return_.values.iter().for_each(f),
        Statement::SetList(set_list) => {
            set_list.values.iter().for_each(&mut *f);
            if let Some(tail) = &set_list.tail {
                f(tail);
            }
        }
        Statement::Empty(_)
        | Statement::Goto(_)
        | Statement::Label(_)
        | Statement::Continue(_)
        | Statement::Break(_)
        | Statement::Close(_)
        | Statement::Comment(_) => {}
    }
}

fn for_each_direct_rvalue_mut(statement: &mut Statement, f: &mut impl FnMut(&mut RValue)) {
    match statement {
        Statement::Call(call) => for_each_call_rvalue_mut(call, f),
        Statement::MethodCall(method_call) => for_each_method_call_rvalue_mut(method_call, f),
        Statement::Assign(assign) => assign.right.iter_mut().for_each(f),
        Statement::If(r#if) => f(&mut r#if.condition),
        Statement::While(r#while) => f(&mut r#while.condition),
        Statement::Repeat(repeat) => f(&mut repeat.condition),
        Statement::NumForInit(init) => {
            f(&mut init.counter.1);
            f(&mut init.limit.1);
            f(&mut init.step.1);
        }
        Statement::NumForNext(next) => {
            f(&mut next.counter.1);
            f(&mut next.limit);
            f(&mut next.step);
        }
        Statement::NumericFor(numeric_for) => {
            f(&mut numeric_for.initial);
            f(&mut numeric_for.limit);
            f(&mut numeric_for.step);
        }
        Statement::GenericForInit(init) => init.0.right.iter_mut().for_each(f),
        Statement::GenericForNext(next) => {
            f(&mut next.generator);
            f(&mut next.state);
        }
        Statement::GenericFor(generic_for) => generic_for.right.iter_mut().for_each(f),
        Statement::Return(return_) => return_.values.iter_mut().for_each(f),
        Statement::SetList(set_list) => {
            set_list.values.iter_mut().for_each(&mut *f);
            if let Some(tail) = &mut set_list.tail {
                f(tail);
            }
        }
        Statement::Empty(_)
        | Statement::Goto(_)
        | Statement::Label(_)
        | Statement::Continue(_)
        | Statement::Break(_)
        | Statement::Close(_)
        | Statement::Comment(_) => {}
    }
}

fn for_each_inlineable_direct_rvalue(statement: &Statement, f: &mut impl FnMut(&RValue)) {
    match statement {
        Statement::While(_) | Statement::Repeat(_) => {}
        _ => for_each_direct_rvalue(statement, f),
    }
}

fn for_each_inlineable_direct_rvalue_mut(
    statement: &mut Statement,
    f: &mut impl FnMut(&mut RValue),
) {
    match statement {
        Statement::While(_) | Statement::Repeat(_) => {}
        _ => for_each_direct_rvalue_mut(statement, f),
    }
}

fn for_each_call_rvalue(call: &Call, f: &mut impl FnMut(&RValue)) {
    f(&call.value);
    call.arguments.iter().for_each(f);
}

fn for_each_call_rvalue_mut(call: &mut Call, f: &mut impl FnMut(&mut RValue)) {
    f(&mut call.value);
    call.arguments.iter_mut().for_each(f);
}

fn for_each_method_call_rvalue(method_call: &MethodCall, f: &mut impl FnMut(&RValue)) {
    f(&method_call.value);
    method_call.arguments.iter().for_each(f);
}

fn for_each_method_call_rvalue_mut(method_call: &mut MethodCall, f: &mut impl FnMut(&mut RValue)) {
    f(&mut method_call.value);
    method_call.arguments.iter_mut().for_each(f);
}

pub(crate) fn is_generated_temp(local: &RcLocal) -> bool {
    let local = local.0.lock();
    !local.preserve_binding() && is_numbered(&local)
}

/// `v`, `v2`, ...: no name was found.
pub(crate) fn is_numbered(local: &crate::Local) -> bool {
    local.0.as_deref().and_then(|name| name.strip_prefix('v')).is_some_and(|rest| rest.bytes().all(|c| c.is_ascii_digit()))
}

/// The source gave a value a line of its own, but no name is known for it: a
/// short one says more where it is read (`p[hash(list, i) + 1]`) than `v5`
/// does. Longer ones, and any the statement would grow too long with, keep
/// their line.
fn reads_better_in_place(local: &RcLocal, value: &RValue, statement: &Statement) -> bool {
    const VALUE: usize = 8;
    const STATEMENT: usize = 24;
    let nameless = {
        let local = local.0.lock();
        local.4.declared && !local.4.assigned && !local.4.conditional_result && local.2.is_empty() && is_numbered(&local)
    };
    fn weigh(value: &RValue, left: &mut usize) -> bool {
        if *left == 0 || matches!(value, RValue::Table(_) | RValue::Closure(_) | RValue::IfExpression(_)) {
            return false;
        }
        *left -= 1;
        value.visit_rvalues(&mut |child| weigh(child, left))
    }
    // A call is hard to make out within a text.
    fn in_text(value: &RValue, local: &RcLocal) -> bool {
        matches!(value, RValue::MethodCall(text) | RValue::Select(Select::MethodCall(text)) if crate::formatter::prints_as_interpolation(text))
            && value.any_local_read(&mut |read| read == local)
            || !value.visit_rvalues(&mut |child| !in_text(child, local))
    }
    let mut room = STATEMENT;
    nameless && weigh(value, &mut { VALUE })
        && (!value.has_side_effects() || statement.visit_rvalues(&mut |value| !in_text(value, local)))
        && statement.visit_rvalues(&mut |value| {
            let mut own = room;
            let fits = match value {
                // What a constructor or function holds stands on its lines.
                RValue::Table(_) | RValue::Closure(_) => true,
                value => weigh(value, &mut own),
            };
            room = own;
            fits
        })
}

pub(crate) fn is_movable_single_value(rvalue: &RValue) -> bool {
    match rvalue {
        RValue::Local(_) | RValue::Literal(_) => true,
        // A constructor or closure always produces exactly one value. Its
        // children/body do not need to be individually "movable": the complete
        // object is relocated as one evaluation, with ordering and captured-cell
        // dependencies checked by the gates below.
        RValue::Table(_) | RValue::Closure(_) => true,
        RValue::Unary(unary) => !rvalue.has_side_effects() && is_movable_single_value(&unary.value),
        RValue::IfExpression(if_expression) => {
            !rvalue.has_side_effects()
                && is_movable_single_value(&if_expression.condition)
                && is_movable_single_value(&if_expression.then_value)
                && is_movable_single_value(&if_expression.else_value)
        }
        RValue::Global(_)
        | RValue::Index(_)
        | RValue::Binary(_)
        | RValue::Call(_)
        | RValue::MethodCall(_)
        | RValue::VarArg(_)
        | RValue::Select(_) => false,
    }
}

/// Readability protection shared with SSA: module/service handles retain their
/// named header declaration. This is a refusal, never an API purity assumption.
pub fn is_service_or_require_handle(rvalue: &RValue) -> bool {
    match rvalue {
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) =>
            call.method == "GetService" && matches!(call.arguments.first(), Some(RValue::Literal(crate::Literal::String(_)))),
        RValue::Call(call) | RValue::Select(Select::Call(call)) =>
            matches!(&*call.value, RValue::Global(global) if global.0.as_slice() == b"require"),
        _ => false,
    }
}

#[cfg(test)]
thread_local! {
    static MOTION_STATEMENTS_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MOTION_INDEX_STATEMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

const MUTATES_ENVIRONMENT: u8 = 1;
const OBSERVABLE_STATEMENT: u8 = 2;
const EVALUATION_BARRIER: u8 = 4;

struct MotionRequirements {
    reads: FxHashSet<RcLocal>,
    barriers: u8,
}

impl MotionRequirements {
    fn new(value: &RValue, facts: &MotionFacts) -> Self {
        let mut reads = FxHashSet::default();
        value.visit_local_reads(&mut |local| { reads.insert(local.clone()); true });
        let barriers = u8::from(contains_global(value)) * MUTATES_ENVIRONMENT
            | u8::from(reads_motion_sensitive_capture(value, facts)) * OBSERVABLE_STATEMENT
            | u8::from(!facts.total_numeric(value) && crate::is_observable(value)) * EVALUATION_BARRIER;
        Self { reads, barriers }
    }

    fn allows_scan(&self, statements: &[Statement], facts: &MotionFacts) -> bool {
        statements.iter().all(|statement| {
            #[cfg(test)]
            MOTION_STATEMENTS_SCANNED.with(|count| count.set(count.get() + 1));
            !statement_writes_any_local(statement, &self.reads)
                && (self.barriers & MUTATES_ENVIRONMENT == 0 || !statement_may_mutate_global_or_environment(statement))
                && (self.barriers & OBSERVABLE_STATEMENT == 0 || !crate::statement_is_observable(statement))
                && (self.barriers & EVALUATION_BARRIER == 0 || !statement_evaluation_order_barrier(statement, facts))
        })
    }
}

/// Pay at most two block-lengths of direct motion scans before constructing
/// indexes. Adjacent/short windows stay cheap; many distant aliases cannot
/// restart quadratic scans. Index predicates are exactly the legacy guards.
struct MotionQueries {
    remaining_scan: usize,
    index: Option<MotionIndex>,
    #[cfg(test)]
    reference: bool,
}

impl MotionQueries {
    fn new(len: usize) -> Self {
        Self { remaining_scan: len.saturating_mul(2), index: None,
            #[cfg(test)] reference: false }
    }

    fn allows(&mut self, block: &Block, value: &RValue, start: usize, end: usize, facts: &MotionFacts) -> bool {
        #[cfg(test)]
        if self.reference { return can_move_between_reference(value, &block.0[start..end], facts); }
        if start == end { return true; }
        let requirements = MotionRequirements::new(value, facts);
        if requirements.reads.is_empty() && requirements.barriers == 0 { return true; }
        if self.index.is_none() && end - start <= self.remaining_scan {
            self.remaining_scan -= end - start;
            return requirements.allows_scan(&block.0[start..end], facts);
        }
        self.index.get_or_insert_with(|| MotionIndex::new(block, facts)).allows(&requirements, start, end)
    }

    fn after_inline(&mut self, block: &Block, declaration: usize, use_index: usize, local: &RcLocal, facts: &MotionFacts) {
        if let Some(index) = &mut self.index {
            // A candidate has one write, its removed declaration. Inlining an
            // RValue never introduces a runtime local write; closure bodies
            // are separate execution scopes in both the old and indexed proof.
            index.writes.remove(local);
            index.set(declaration, 0);
            index.set(use_index, MotionIndex::statement_barriers(&block[use_index], facts));
        }
    }
}

struct MotionIndex {
    writes: FxHashMap<RcLocal, BTreeSet<usize>>,
    barriers: Vec<u8>,
    size: usize,
}

impl MotionIndex {
    fn new(block: &Block, facts: &MotionFacts) -> Self {
        let size = block.len().next_power_of_two();
        let mut index = Self { writes: FxHashMap::default(), barriers: vec![0; size * 2], size };
        for (position, statement) in block.iter().enumerate() {
            index.record_writes(statement, position);
            index.barriers[size + position] = Self::statement_barriers(statement, facts);
        }
        for node in (1..size).rev() { index.barriers[node] = index.barriers[node * 2] | index.barriers[node * 2 + 1]; }
        index
    }

    fn record_writes(&mut self, statement: &Statement, position: usize) {
        for local in statement.values_written() { self.writes.entry(local.clone()).or_default().insert(position); }
        let mut child = |block: &Block| { for statement in &block.0 { self.record_writes(statement, position); } };
        match statement {
            Statement::If(node) => { child(&node.then_block.lock()); child(&node.else_block.lock()); }
            Statement::While(node) => child(&node.block.lock()),
            Statement::Repeat(node) => child(&node.block.lock()),
            Statement::NumericFor(node) => child(&node.block.lock()),
            Statement::GenericFor(node) => child(&node.block.lock()),
            _ => {}
        }
    }

    fn statement_barriers(statement: &Statement, facts: &MotionFacts) -> u8 {
        #[cfg(test)]
        MOTION_INDEX_STATEMENTS.with(|count| count.set(count.get() + 1));
        u8::from(statement_may_mutate_global_or_environment(statement)) * MUTATES_ENVIRONMENT
            | u8::from(crate::statement_is_observable(statement)) * OBSERVABLE_STATEMENT
            | u8::from(statement_evaluation_order_barrier(statement, facts)) * EVALUATION_BARRIER
    }

    fn set(&mut self, position: usize, flags: u8) {
        let mut node = self.size + position;
        if self.barriers[node] == flags { return; }
        self.barriers[node] = flags;
        while node > 1 {
            node /= 2;
            self.barriers[node] = self.barriers[node * 2] | self.barriers[node * 2 + 1];
        }
    }

    fn allows(&self, requirements: &MotionRequirements, start: usize, end: usize) -> bool {
        if requirements.reads.iter().any(|local| self.writes.get(local)
            .is_some_and(|sites| sites.range(start..end).next().is_some())) { return false; }
        if requirements.barriers == 0 { return true; }
        let mut left = self.size + start;
        let mut right = self.size + end;
        while left < right {
            if left & 1 != 0 {
                if self.barriers[left] & requirements.barriers != 0 { return false; }
                left += 1;
            }
            if right & 1 != 0 {
                right -= 1;
                if self.barriers[right] & requirements.barriers != 0 { return false; }
            }
            left /= 2; right /= 2;
        }
        true
    }
}

#[cfg(test)]
fn can_move_between_reference(replacement: &RValue, statements: &[Statement], facts: &MotionFacts) -> bool {
    if statements.is_empty() { return true; }
    let read_locals = replacement
        .values_read()
        .into_iter()
        .cloned()
        .collect::<FxHashSet<_>>();
    let reads_global = contains_global(replacement);
    let reads_captured_local = reads_motion_sensitive_capture(replacement, facts);
    // A replacement can be observable without being marked as side-effecting:
    // for example, `{[nil] = 1}` raises while evaluating the constructor. Such
    // expressions must not cross another evaluation barrier or their error is
    // reordered (and may be swallowed by a later control-flow path).
    let has_effects = !facts.total_numeric(replacement) && crate::is_observable(replacement);
    if read_locals.is_empty() && !reads_global && !reads_captured_local && !has_effects { return true; }
    for statement in statements {
        #[cfg(test)]
        MOTION_STATEMENTS_SCANNED.with(|count| count.set(count.get() + 1));
        if statement_writes_any_local(statement, &read_locals) {
            return false;
        }
        if reads_global && statement_may_mutate_global_or_environment(statement) {
            return false;
        }
        if reads_captured_local && crate::statement_is_observable(statement) {
            return false;
        }
        if has_effects && statement_evaluation_order_barrier(statement, facts) {
            return false;
        }
    }
    true
}

fn can_replace_after_prior_effects(
    replacement: &RValue,
    before_side_effects: bool,
    facts: &MotionFacts,
) -> bool {
    !before_side_effects
        || !((!facts.total_numeric(replacement) && crate::is_observable(replacement))
            || contains_global(replacement)
            || reads_motion_sensitive_capture(replacement, facts))
}

fn reads_motion_sensitive_capture(rvalue: &RValue, facts: &MotionFacts) -> bool {
    rvalue.any_local_read(&mut |local| {
        facts.captured.contains(local)
            && !(facts.rebuild_call_chains && facts.callback_stable.contains(local))
    })
}

fn contains_global(rvalue: &RValue) -> bool {
    if matches!(rvalue, RValue::Global(_)) {
        return true;
    }
    !rvalue.visit_rvalues(&mut |child| !contains_global(child))
}

fn rvalue_evaluation_order_barrier(rvalue: &RValue, facts: &MotionFacts) -> bool {
    (!facts.total_numeric(rvalue) && crate::is_observable(rvalue))
        || contains_global(rvalue)
        || rvalue.any_local_read(&mut |local| facts.callback_may_write(local))
}

/// `register`: whether a local is a register of the statement's function.
fn lvalue_evaluation_order_barrier(lvalue: &LValue, facts: &MotionFacts, register: &dyn Fn(&RcLocal) -> bool) -> bool {
    match lvalue {
        // SETGLOBAL, like a local store, evaluates nothing before the values.
        LValue::Local(_) | LValue::Global(_) => false,
        LValue::Index(index) => {
            index_component_order_barrier(&index.left, facts, register)
                || index_component_order_barrier(&index.right, facts, register)
        }
    }
}

fn index_component_order_barrier(value: &RValue, facts: &MotionFacts, register: &dyn Fn(&RcLocal) -> bool) -> bool {
    match value {
        // A register is read when the store runs, after the values; an
        // upvalue is fetched before them.
        RValue::Local(local) => {
            !register(local) && facts.callback_may_write(local)
        }
        RValue::Literal(_) => false,
        // The outer LValue index stores after the RHS, but an index inside
        // its base/key executes before it. Even local/literal children may
        // invoke __index, mutate captured state, yield or raise here.
        RValue::Index(_) => true,
        _ => true,
    }
}

fn statement_evaluation_order_barrier(statement: &Statement, facts: &MotionFacts) -> bool {
    let mut barrier = false;
    for_each_direct_rvalue(statement, &mut |rvalue| {
        barrier |= rvalue_evaluation_order_barrier(rvalue, facts);
    });
    barrier
        || statement_may_mutate_global_or_environment(statement)
        // A store into a cell a closure shares: a call moved past it would
        // read the new value (`local before = get(); count = 0; log(before)`).
        || matches!(statement, Statement::Assign(assign) if !assign.prefix
            && assign.left.iter().any(|left| matches!(left, LValue::Local(local) if facts.captured.contains(local))))
        || match statement {
            Statement::If(r#if) => {
                block_evaluation_order_barrier(&r#if.then_block.lock(), facts)
                    || block_evaluation_order_barrier(&r#if.else_block.lock(), facts)
            }
            Statement::While(r#while) => {
                block_evaluation_order_barrier(&r#while.block.lock(), facts)
            }
            Statement::Repeat(repeat) => {
                block_evaluation_order_barrier(&repeat.block.lock(), facts)
            }
            Statement::NumericFor(numeric_for) => {
                block_evaluation_order_barrier(&numeric_for.block.lock(), facts)
            }
            Statement::GenericFor(generic_for) => {
                block_evaluation_order_barrier(&generic_for.block.lock(), facts)
            }
            _ => false,
        }
}

fn block_evaluation_order_barrier(block: &Block, facts: &MotionFacts) -> bool {
    block
        .0
        .iter()
        .any(|statement| statement_evaluation_order_barrier(statement, facts))
}

pub(crate) fn statement_writes_any_local(
    statement: &Statement,
    locals: &FxHashSet<RcLocal>,
) -> bool {
    if locals.is_empty() { return false; }
    statement
        .values_written()
        .into_iter()
        .any(|written| locals.contains(written))
        || match statement {
            Statement::If(r#if) => {
                block_writes_any_local(&r#if.then_block.lock(), locals)
                    || block_writes_any_local(&r#if.else_block.lock(), locals)
            }
            Statement::While(r#while) => block_writes_any_local(&r#while.block.lock(), locals),
            Statement::Repeat(repeat) => block_writes_any_local(&repeat.block.lock(), locals),
            Statement::NumericFor(numeric_for) => {
                block_writes_any_local(&numeric_for.block.lock(), locals)
            }
            Statement::GenericFor(generic_for) => {
                block_writes_any_local(&generic_for.block.lock(), locals)
            }
            _ => false,
        }
}

fn block_writes_any_local(block: &Block, locals: &FxHashSet<RcLocal>) -> bool {
    block
        .0
        .iter()
        .any(|statement| statement_writes_any_local(statement, locals))
}

fn statement_may_mutate_global_or_environment(statement: &Statement) -> bool {
    if crate::statement_is_observable(statement) {
        return true;
    }
    match statement {
        Statement::Assign(assign) => assign.left.iter().any(lvalue_may_mutate_global_or_index),
        Statement::If(r#if) => {
            block_may_mutate_global_or_environment(&r#if.then_block.lock())
                || block_may_mutate_global_or_environment(&r#if.else_block.lock())
        }
        Statement::While(r#while) => block_may_mutate_global_or_environment(&r#while.block.lock()),
        Statement::Repeat(repeat) => block_may_mutate_global_or_environment(&repeat.block.lock()),
        Statement::NumericFor(numeric_for) => {
            block_may_mutate_global_or_environment(&numeric_for.block.lock())
        }
        Statement::GenericFor(generic_for) => {
            block_may_mutate_global_or_environment(&generic_for.block.lock())
        }
        _ => false,
    }
}

fn block_may_mutate_global_or_environment(block: &Block) -> bool {
    block
        .0
        .iter()
        .any(statement_may_mutate_global_or_environment)
}

fn lvalue_may_mutate_global_or_index(lvalue: &LValue) -> bool {
    matches!(lvalue, LValue::Global(_) | LValue::Index(_))
}

#[cfg(test)]
mod tests {
    use super::inline_single_use_temps;
    use crate::{
        Assign, Binary, BinaryOperation, Block, Call, Closure, Function, Global, If, Index, LValue,
        Literal, Local, RValue, RcLocal, Repeat, Return, Select, Table, Upvalue, While,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    #[test]
    fn subtree_usage_matches_recursive_rescans_after_nested_removals() {
        fn tree(seed: &mut u64, depth: usize, shared: &RcLocal) -> Block {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let choice = *seed;
            let own = local(&format!("v{}", choice >> 32));
            let mut block = Block(vec![declare(shared, number((choice % 9) as f64)),
                declare(&own, number((choice % 7) as f64))]);
            if depth != 0 {
                let first = tree(seed, depth - 1, shared);
                let second = tree(seed, depth - 1, shared);
                match choice % 4 {
                    0 => block.push(If::new(global("flag"), first, second).into()),
                    1 => {
                        block.push(While::new(global("flag"), first).into());
                        block.push(Repeat::new(global("done"), second).into());
                    }
                    2 => {
                        block.push(print(RValue::Closure(Closure { node_origin: Default::default(),
                            function: ByAddress(Arc::new(Mutex::new(Function { body: first, ..Default::default() }))),
                            upvalues: vec![] })));
                        block.push(If::new(global("flag"), second, Block::default()).into());
                    }
                    _ => {
                        block.push(crate::NumericFor::new(number(1.0), number(3.0), number(1.0), local("i"), first).into());
                        block.push(print(RValue::Closure(Closure { node_origin: Default::default(),
                            function: ByAddress(Arc::new(Mutex::new(Function { body: second, ..Default::default() }))),
                            upvalues: vec![Upvalue::Copy(own.clone())] })));
                    }
                }
            }
            if choice % 5 == 0 { block.push(assign(shared.clone().into(), global("replacement"))); }
            block.push(print(local_value(&own)));
            block.push(print(local_value(shared)));
            block
        }
        for seed in 0..64 {
            let shared = local("v0");
            for rebuild in [false, true] {
                // Build independent function bodies: even dc_block deliberately
                // preserves Function Arcs, which would let the reference run
                // pre-mutate closures belonging to the indexed test case.
                let mut expected = tree(&mut (seed + 1), 4, &shared);
                let mut actual = tree(&mut (seed + 1), 4, &shared);
                let expected_facts = super::collect_motion_facts(&expected, rebuild);
                let actual_facts = super::collect_motion_facts(&actual, rebuild);
                assert!(super::SubtreeUsage::new(&actual).is_some());
                let changed = super::inline_in_block_with_usage(&mut expected, &expected_facts, &mut None, &Default::default());
                assert_eq!(super::inline_in_block(&mut actual, &actual_facts), changed);
                assert_eq!(actual.to_string(), expected.to_string(), "seed {seed}, UI {rebuild}");
            }
        }
    }

    #[test]
    fn shared_bodies_and_indexed_lhs_closures_use_the_reference_census() {
        let temporary = local("v0");
        let function = Arc::new(Mutex::new(Function {
            body: Block(vec![declare(&temporary, number(1.0)), print(local_value(&temporary))]),
            ..Default::default()
        }));
        let closure = RValue::Closure(Closure { node_origin: Default::default(),
            function: ByAddress(function.clone()), upvalues: vec![] });
        let shared_function = Block(vec![print(closure.clone()), print(closure.clone())]);
        let mut shared_block = Block(vec![If::new(global("flag"), Block(vec![print(number(1.0))]), Block::default()).into()]);
        let crate::Statement::If(branch) = &mut shared_block[0] else { unreachable!() };
        branch.else_block = branch.then_block.clone();
        let indexed = Block(vec![Assign::new(vec![Index::new(closure, string("key")).into()], vec![number(1.0)]).into()]);
        for mut block in [shared_function, shared_block, indexed] {
            assert!(super::SubtreeUsage::new(&block).is_none());
            let facts = super::collect_motion_facts(&block, false);
            // The public traversal must still process these bodies; fallback
            // is a counting strategy, never permission to skip a subtree.
            super::inline_in_block(&mut block, &facts);
        }
        assert_eq!(function.lock().body.to_string(), "print(1)");
    }

    #[test]
    fn recursive_functions_match_scope_queries() {
        std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn(|| {
            for has_goto in [false, true] {
                let mut block = Block::default();
                if has_goto { block.push(crate::Goto::new("target".into()).into()); }
                for depth in 0..96 {
                    let helper = local(&format!("helper{depth}"));
                    let mut declaration = Assign::new(vec![helper.clone().into()], vec![]);
                    declaration.prefix = true;
                    let closure = RValue::Closure(Closure { node_origin: Default::default(),
                        function: ByAddress(Arc::new(Mutex::new(Function::default()))), upvalues: vec![Upvalue::Ref(helper.clone())] });
                    block = Block(vec![declaration.into(), assign(helper.clone().into(), closure),
                        If::new(global("flag"), block, Block::default()).into()]);
                }
                let usage = super::collect_usage(&block);
                let mut expected = Default::default();
                super::collect_stable_declared_locals_reference(&block, &usage, &mut expected);
                let actual = super::motion_facts(&block, &usage, false).stable_captured;
                assert_eq!(actual, expected);
            }
        }).unwrap().join().unwrap();
    }

    #[test]
    fn indexed_motion_matches_each_legacy_guard_and_runtime_scope() {
        let source = local("source"); let captured = local("captured");
        let mut statements = vec![
            declare(&source, number(1.0)),
            print(number(3.0)),
            crate::If::new(global("condition"), Block(vec![assign(source.clone().into(), number(2.0))]), Block::default()).into(),
            print(closure_capturing(&captured)),
            assign(LValue::Index(Index::new(global("table"), string("key"))), source.clone().into()),
            crate::Empty {}.into(),
        ];
        let mut block = Block(statements.clone());
        let facts = super::collect_motion_facts(&block, false);
        let replacements = vec![number(1.0), source.into(), captured.into(), global("global"),
            crate::Index::new(global("table"), string("key")).into(),
            crate::Table::new(vec![(Some(crate::Literal::Nil.into()), number(1.0))]).into()];
        let mut index = super::MotionIndex::new(&block, &facts);
        for revision in 0..2 {
            for start in 0..=block.len() {
                for end in start..=block.len() {
                    for replacement in &replacements {
                        let requirements = super::MotionRequirements::new(replacement, &facts);
                        assert_eq!(index.allows(&requirements, start, end),
                            super::can_move_between_reference(replacement, &block.0[start..end], &facts),
                            "range {start}..{end}, revision {revision}, replacement {replacement:?}");
                    }
                }
            }
            statements[1] = crate::Empty {}.into();
            block[1] = statements[1].clone();
            index.set(1, super::MotionIndex::statement_barriers(&block[1], &facts));
        }
    }

    #[test]
    fn motion_scan_operation_counts_for_separated_sources() {
        for count in [64, 128, 256] {
            let source = local("source");
            let locals: Vec<_> = (0..count).map(|index| local(&format!("v{index}"))).collect();
            let mut input = Block::default();
            for local in &locals { input.push(declare(local, source.clone().into())); }
            for local in &locals { input.push(print(local.clone().into())); }
            let facts = super::collect_motion_facts(&input, false);
            let mut expected = input.clone();
            super::MOTION_STATEMENTS_SCANNED.with(|scanned| scanned.set(0));
            while super::inline_once_full_rescan(&mut expected, &facts) {}
            let legacy_scans = super::MOTION_STATEMENTS_SCANNED.with(|scanned| scanned.get());
            super::MOTION_STATEMENTS_SCANNED.with(|scanned| scanned.set(0));
            super::MOTION_INDEX_STATEMENTS.with(|scanned| scanned.set(0));
            super::inline_current_block(&mut input, &facts);
            let scans = super::MOTION_STATEMENTS_SCANNED.with(|scanned| scanned.get());
            let summaries = super::MOTION_INDEX_STATEMENTS.with(|scanned| scanned.get());
            assert_eq!(input, expected);
            assert_eq!(input.len(), count);
            assert_eq!(legacy_scans, count * (count - 1));
            assert!(scans <= count * 4);
            assert!(summaries <= count * 3);
            println!("MOTION_COUNT n={count} legacy_scans={legacy_scans} scanned_statements={scans} indexed_summaries={summaries}");
        }
    }

    #[test]
    fn invalidation_unparks_each_failed_candidate_only_once() {
        let mut work = super::InlineWorklist::new(32);
        work.pending.extend(0..20);
        assert_eq!(work.max_use[1], 0, "pending entries do not participate in interval invalidation");
        work.pending.clear();
        work.set_use(2, Some(30)); work.set_use(4, Some(20));
        work.changed_at(10);
        assert_eq!(work.pending.iter().copied().collect::<Vec<_>>(), vec![2, 4]);
        assert_eq!(work.max_use[1], 0, "requeued candidates are no longer parked");
        work.pending.clear();
        work.changed_at(15);
        assert!(work.pending.is_empty());
    }

    #[test]
    fn separated_declarations_keep_source_order_inlining() {
        let mut input = Block::default();
        let locals: Vec<_> = (0..80).map(|index| local(&format!("v{index}"))).collect();
        for (index, local) in locals.iter().enumerate() { input.push(declare(local, number(index as f64))); }
        for local in &locals { input.push(print(local.clone().into())); }
        let mut actual = input.clone(); let mut expected = input;
        let usage = super::collect_usage(&actual);
        let captured = Default::default();
        let stable_captured = Default::default();
        let numbers = crate::numeric_facts::collect(&actual, &usage);
        let facts = super::MotionFacts { captured, stable_captured, callback_stable: Default::default(), numbers, rebuild_call_chains: false, uses: None, inlined: Default::default() };
        while super::inline_once_full_rescan(&mut expected, &facts) {}
        super::inline_current_block(&mut actual, &facts);
        assert_eq!(actual, expected);
        assert_eq!(actual.len(), locals.len());
    }

    #[test]
    fn indexed_inlining_matches_source_order_full_rescans() {
        // Vary aliases, repeated uses, captures, unsafe motion and conditional
        // positions. The reference retains the old recount/restart algorithm;
        // both paths deliberately share the unchanged legality checks.
        for seed in 0..160u64 {
            let mut random = seed + 1;
            let mut next = || {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                random as usize
            };
            let external = local("source");
            let mut locals = vec![external.clone()];
            let mut input = Block::default();
            for index in 0..24 {
                let destination = local(&format!("v{index}"));
                let source = locals[next() % locals.len()].clone();
                let value = match next() % 8 {
                    0 => number((next() % 7) as f64),
                    1 => source.clone().into(),
                    2 => Index::new(source.clone().into(), string("field")).into(),
                    3 => crate::Binary::new(source.clone().into(), number(1.0), crate::BinaryOperation::Add).into(),
                    4 => crate::Select::Call(Call::new(global("read"), vec![source.clone().into()])).into(),
                    5 => crate::Table(vec![(Some(string("value")), source.clone().into())], Default::default(), Default::default()).into(),
                    6 => crate::Binary::new(global("flag"), source.clone().into(), crate::BinaryOperation::And).into(),
                    _ => closure_capturing(&source),
                };
                input.push(declare(&destination, value));
                if next() % 3 == 0 { input.push(print(source.into())); }
                if next() % 5 == 0 { input.push(crate::Empty {}.into()); }
                if next() % 7 == 0 {
                    input.push(assign(external.clone().into(), global("replacement")));
                }
                locals.push(destination);
            }
            input.push(crate::Return::new(locals.iter().skip(1).enumerate()
                .filter(|(index, _)| index % 3 == seed as usize % 3)
                .map(|(_, local)| local.clone().into()).collect()).into());
            for rebuild in [false, true] {
                let mut expected = input.clone();
                let mut actual = input.clone();
                let facts = super::collect_motion_facts(&input, rebuild);
                while super::inline_once_full_rescan(&mut expected, &facts) {}
                super::inline_current_block(&mut actual, &facts);
                assert_eq!(actual, expected, "seed {seed}, UI mode {rebuild}");
            }
        }
    }

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global(name.as_bytes().to_vec()))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn number(value: f64) -> RValue {
        RValue::Literal(Literal::Number(value))
    }

    fn local_value(local: &RcLocal) -> RValue {
        RValue::Local(local.clone())
    }

    #[test]
    fn a_table_is_found_where_it_would_be_called() {
        let table = local("t");
        let read = || RValue::from(table.clone());
        let field = |base: RValue| RValue::from(Index::new(base, string("Init")));
        let call = |callee: RValue, arguments: Vec<RValue>| RValue::from(crate::Call::new(callee, arguments));
        let prefixes = |value: RValue| super::forwards_table_into_prefix(&Table::default().into(),
            &assign(local("x").into(), Table::new(vec![(None, value), (Some(string("k")), number(1.0))]).into()), &table);
        assert!(prefixes(call(global("f"), vec![call(field(read()), vec![])])));
        assert!(prefixes(call(read(), vec![number(1.0)])));
        assert!(prefixes(field(crate::MethodCall::new(read(), "m".into(), vec![]).into())));
        assert!(!prefixes(call(global("f"), vec![read()])) && !prefixes(read()) && !prefixes(field(read())) && !prefixes(number(2.0)));
        let store = assign(Index::new(read(), string("k")).into(), number(1.0));
        assert!(super::forwards_table_into_prefix(&Table::default().into(), &store, &table));
        let keyed = assign(Index::new(global("g"), call(field(read()), vec![])).into(), number(1.0));
        assert!(super::forwards_table_into_prefix(&Table::default().into(), &keyed, &table));
    }

    fn declare(local: &RcLocal, value: RValue) -> crate::Statement {
        let mut assign = Assign::new(vec![LValue::Local(local.clone())], vec![value]);
        assign.prefix = true;
        assign.into()
    }

    fn assign(left: LValue, value: RValue) -> crate::Statement {
        Assign::new(vec![left], vec![value]).into()
    }

    fn print(value: RValue) -> crate::Statement {
        Call::new(global("print"), vec![value]).into()
    }

    fn closure_capturing(local: &RcLocal) -> RValue {
        RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function::default()))),
            upvalues: vec![Upvalue::Ref(local.clone())],
        })
    }

    #[test]
    fn named_constructor_helper_crosses_capture_reads_but_not_observers_or_source_bindings() {
        for barrier in 0..10 {
            let state = local("state");
            let helper = local("fire");
            helper.0.lock().add_source_binding(crate::SourceBinding {
                origin: crate::BindingOrigin::Function { prototype: 1 }, name: "fire".into(),
            });
            if barrier == 4 { helper.0.lock().add_source_binding(crate::SourceBinding {
                origin: crate::BindingOrigin::DebugLocal { prototype: 0, register: 1, start_pc: 0, end_pc: 10 },
                name: "fire".into(),
            }); }
            let function = Arc::new(Mutex::new(Function {
                body: Block(vec![assign(state.clone().into(), number(1.0)), Return::new(vec![local_value(&state)]).into()]),
                ..Function::default()
            }));
            let mut upvalues = vec![Upvalue::Ref(state.clone())];
            if barrier == 7 { upvalues.push(Upvalue::Ref(helper.clone())); }
            let closure = RValue::Closure(Closure {
                node_origin: Default::default(), function: ByAddress(function.clone()), upvalues,
            });
            let first = if barrier == 1 { Call::new(global("observe"), vec![]).into() }
                else { closure_capturing(&state) };
            let mut fields = vec![(Some(string("subscribe")), first),
                (Some(string(if barrier == 5 { "other" } else { "fire" })), local_value(&helper))];
            if barrier == 1 { fields.push((Some(string("other")), closure_capturing(&state))); }
            if barrier == 6 { fields.push((Some(string("again")), local_value(&helper))); }
            let table = RValue::Table(Table::new(fields));
            let returned = if barrier == 9 {
                Binary::new(global("enabled"), table, BinaryOperation::And).into()
            } else { table };
            let tail = Return::new(vec![returned]).into();
            let mut block = Block(vec![declare(&state, number(0.0)), declare(&helper, closure)]);
            if barrier == 2 { block.0.push(Call::new(global("observe"), vec![]).into()); }
            if barrier == 3 { block.0.push(assign(state.clone().into(), number(2.0))); }
            if barrier == 8 {
                block.0.push(While::new(global("enabled"), Block(vec![tail])).into());
            } else { block.0.push(tail); }
            let before = block.to_string();
            if barrier == 0 {
                let facts = super::collect_motion_facts(&block, false);
                let candidate = &block.0[1].as_assign().unwrap().right[0];
                assert!(!super::can_replace_after_prior_effects(candidate, true, &facts));
                assert!(crate::evaluation_order::can_sink_with_summary(&block.0[2], &helper,
                    candidate, &|l| facts.callback_may_write(l), &|_| false,
                    facts.candidate_effects(candidate)));
            }
            let changed = super::rebuild_ui_expression_trees(&mut block);
            assert_eq!(changed, barrier == 0, "barrier {barrier}: {}", block);
            if barrier == 0 {
                assert!(!block.to_string().contains("local function fire"));
                assert!(block.to_string().contains("fire = function()"));
                let table = block.0.last().unwrap().as_return().unwrap().values[0].as_table().unwrap();
                let installed = table.0[1].1.as_closure().unwrap();
                assert!(Arc::ptr_eq(&installed.function.0, &function));
            } else { assert_eq!(block.to_string(), before, "barrier {barrier}"); }
        }
    }

    #[test]
    fn constructor_function_name_exception_is_late_and_requires_recorded_matching_name() {
        for source in 0..5 {
            let helper = local("fire");
            if source != 0 { helper.0.lock().add_source_binding(crate::SourceBinding {
                origin: if source == 2 { crate::BindingOrigin::DebugUpvalue { prototype: 1, slot: 0 } }
                    else { crate::BindingOrigin::Function { prototype: 1 } },
                name: if source == 3 { "other".into() } else { "fire".into() },
            }); }
            let mut fields = vec![(Some(string("fire")), local_value(&helper))];
            if source != 4 { fields.push((Some(string("subscribe")), closure_capturing(&local("state")))); }
            let statement = Return::new(vec![Table::new(fields).into()]).into();
            assert_eq!(crate::local::constructor_preserves_function_name(&statement, &helper), source == 1);
            assert!(!crate::assignment_preserves_function_name(&statement, &helper));
        }
    }

    #[test]
    fn ui_callee_chain_keeps_calls_and_single_value_context() {
        let factory = local("factory");
        let handle = local("frame");
        let mut block = Block(vec![
            declare(
                &handle,
                Call::new(local_value(&factory), vec![string("Frame")]).into(),
            ),
            Return::new(vec![
                Call::new(local_value(&handle), vec![number(1.0)]).into(),
            ])
            .into(),
        ]);
        assert!(!inline_single_use_temps(&mut block));
        assert!(super::rebuild_ui_expression_trees(&mut block));
        assert_eq!(block.to_string(), "return (factory(\"Frame\"))(1)");
    }

    #[test]
    fn field_aliases_inline_at_proven_slots_and_keep_snapshots() {
        let object = local("object"); let alias = local("_field"); let callback = local("callback");
        for barrier in 0..4 {
            let mut block = Block(vec![declare(&alias, Index::new(local_value(&object), string("field")).into())]);
            if barrier == 1 { block.0.push(Call::new(local_value(&callback), vec![]).into()); }
            let ret = if barrier == 2 { vec![global("environment"), local_value(&alias)] }
                else { vec![local_value(&alias)] };
            block.0.push(Return::new(ret).into());
            if barrier == 3 { alias.0.lock().add_source_binding(crate::SourceBinding {
                name: "field".into(), origin: crate::BindingOrigin::DebugLocal { prototype: 1, register: 0, start_pc: 0, end_pc: 5 }
            }); }
            let before = block.to_string();
            assert_eq!(super::rebuild_ui_expression_trees(&mut block), barrier == 0);
            if barrier == 0 { assert_eq!(block.to_string(), "return object.field"); }
            else { assert_eq!(before, block.to_string()); }
        }
    }

    #[test]
    fn scalar_call_alias_keeps_single_result_in_last_return_slot() {
        let factory = local("factory"); let value = local("result");
        let mut block = Block(vec![
            declare(&value, RValue::Select(Select::Call(Call::new(local_value(&factory), vec![])))),
            Return::new(vec![number(1.0), local_value(&value)]).into(),
        ]);
        assert!(super::rebuild_ui_expression_trees(&mut block));
        let crate::Statement::Return(ret) = &block.0[0] else { panic!(); };
        assert!(matches!(ret.values[1], RValue::Select(Select::Call(_))));
    }

    #[test]
    fn ordered_alias_cleanup_retains_named_module_imports() {
        let module = local("colors");
        let mut block = Block(vec![
            declare(&module, RValue::Select(Select::Call(Call::new(global("require"), vec![string("Colors")])))),
            Return::new(vec![Index::new(local_value(&module), string("Black")).into()]).into(),
        ]);
        let before = block.to_string();
        assert!(!super::rebuild_ui_expression_trees(&mut block));
        assert_eq!(before, block.to_string());
    }

    #[test]
    fn callee_cleanup_retains_import_and_service_headers() {
        for scalar in [false, true] {
            for service in [false, true] {
                for statement_call in [false, true] {
                    let handle = local("factory");
                    let initializer = if service {
                        let call = crate::MethodCall::new(global("game"), "GetService".into(), vec![string("Factory")]);
                        if scalar { RValue::Select(Select::MethodCall(call)) } else { call.into() }
                    } else {
                        let call = Call::new(global("require"), vec![string("Factory")]);
                        if scalar { RValue::Select(Select::Call(call)) } else { call.into() }
                    };
                    let call = Call::new(local_value(&handle), vec![number(1.0)]);
                    let use_ = if statement_call { call.into() }
                        else { Return::new(vec![call.into()]).into() };
                    let mut block = Block(vec![declare(&handle, initializer), use_]);
                    let before = block.to_string();
                    assert!(!super::rebuild_ui_expression_trees(&mut block));
                    assert_eq!(block.to_string(), before);
                }
            }
        }
    }

    #[test]
    fn named_import_field_store_folds_only_at_safe_evaluation_positions() {
        for barrier in 0..6 {
            let module = local("component");
            let object = local("components");
            let mut block = Block(vec![declare(&module,
                RValue::Select(Select::Call(Call::new(global("require"), vec![string("Component")]))))]);
            if barrier == 1 { block.0.push(Call::new(global("between"), vec![]).into()); }
            if barrier == 4 { module.0.lock().add_source_binding(crate::SourceBinding {
                name: "component".into(), origin: crate::BindingOrigin::DebugLocal {
                    prototype: 1, register: 0, start_pc: 0, end_pc: 5,
                },
            }); }
            let receiver = if barrier == 2 { Index::new(local_value(&object), string("Nested")).into() }
                else { local_value(&object) };
            let key = if barrier == 3 { global("key") } else { string("Component") };
            block.0.push(assign(Index::new(receiver, key).into(), local_value(&module)));
            if barrier == 5 { block.0.push(Return::new(vec![local_value(&module)]).into()); }
            let before = block.to_string();
            assert_eq!(super::rebuild_ui_expression_trees(&mut block), barrier == 0);
            if barrier == 0 { assert_eq!(block.to_string(), "components.Component = require(\"Component\")"); }
            else { assert_eq!(block.to_string(), before); }
        }
    }

    #[test]
    fn named_import_folds_into_a_constructor_field() {
        // `return { A = require(a), B = require(b) }`: once the table literal
        // is rebuilt, the first import's use is a constructor field, which
        // names it exactly as the field store `t.A = a` did.
        let first = local("a");
        let second = local("b");
        let import = |name: &str| RValue::Select(Select::Call(Call::new(global("require"), vec![string(name)])));
        let table = crate::Table::new(vec![
            (Some(string("A")), local_value(&first)),
            (Some(string("B")), local_value(&second)),
        ]);
        let mut block = Block(vec![
            declare(&first, import("A")),
            declare(&second, import("B")),
            Return::new(vec![table.into()]).into(),
        ]);

        assert!(super::rebuild_ui_expression_trees(&mut block));
        assert_eq!(block.to_string(), "return { A = require(\"A\"), B = require(\"B\") }");
    }

    #[test]
    fn import_field_store_reads_a_mutable_captured_receiver_where_it_stores() {
        // `components.Component = component`: a register receiver is read when
        // the store runs, after `require` (which may run the published closure
        // rebinding it) either way, so the import folds. Fetched as an upvalue,
        // the receiver is read before the value: folding would move `require`
        // ahead of that read.
        for as_upvalue in [false, true] {
            let module = local("component");
            let object = local("components");
            let store = vec![
                declare(&module, RValue::Select(Select::Call(Call::new(global("require"), vec![string("Component")])))),
                assign(Index::new(local_value(&object), string("Component")).into(), local_value(&module)),
            ];
            let mut block = Block(vec![
                declare(&object, global("initial")),
                Call::new(global("publish"), vec![closure_capturing(&object)]).into(),
                assign(object.clone().into(), global("replacement")),
            ]);
            let body = if as_upvalue {
                let function = Arc::new(Mutex::new(Function::default()));
                function.lock().body = Block(store);
                block.0.push(Call::new(global("run"), vec![RValue::Closure(Closure {
                    node_origin: Default::default(),
                    function: ByAddress(function.clone()),
                    upvalues: vec![Upvalue::Ref(object.clone())],
                })]).into());
                Some(function)
            } else {
                block.0.extend(store);
                None
            };
            let before = block.to_string();
            super::rebuild_ui_expression_trees(&mut block);
            match body {
                Some(function) => {
                    assert_eq!(block.to_string(), before);
                    assert_eq!(function.lock().body.to_string(),
                        "local component = require(\"Component\")
components.Component = component");
                }
                None => assert!(block.to_string().ends_with("components.Component = require(\"Component\")")),
            }
        }
    }

    #[test]
    fn ordered_operator_cleanup_keeps_effects_branches_and_binding_roles() {
        for barrier in 0..7 {
            let source = local("source");
            let temp = local(if barrier == 6 { "distance" } else { "v12" });
            let mut block = Block(vec![declare(&temp,
                Binary::new(local_value(&source), number(2.0), BinaryOperation::Mul).into())]);
            if barrier == 1 {
                block.0.push(Call::new(global("mutate"), vec![]).into());
            }
            if barrier == 4 {
                block.0.push(assign(source.clone().into(), number(3.0)));
            }
            if barrier == 5 {
                temp.0.lock().add_source_binding(crate::SourceBinding {
                    name: "distance".into(), origin: crate::BindingOrigin::DebugLocal {
                        prototype: 1, register: 0, start_pc: 0, end_pc: 5,
                    },
                });
            }
            let result = match barrier {
                2 => Binary::new(Call::new(global("first"), vec![]).into(),
                    local_value(&temp), BinaryOperation::Add).into(),
                3 => Binary::new(local_value(&source), local_value(&temp), BinaryOperation::And).into(),
                _ => Binary::new(local_value(&temp), number(4.0), BinaryOperation::Add).into(),
            };
            block.0.push(Return::new(vec![result]).into());
            let before = block.to_string();
            assert_eq!(super::rebuild_ui_expression_trees(&mut block), barrier == 0);
            if barrier == 0 { assert_eq!(block.to_string(), "return source * 2 + 4"); }
            else { assert_eq!(block.to_string(), before); }
        }
    }

    #[test]
    fn checked_numeric_counter_arithmetic_crosses_calls_but_not_counter_writes() {
        for mutate in [false, true] {
            let counter = local("i");
            let temp = local("v9");
            let mut body = Block(vec![
                declare(&temp, Binary::new(local_value(&counter), number(1.0), BinaryOperation::Add).into()),
                Call::new(global("between"), vec![]).into(),
            ]);
            if mutate { body.0.push(assign(counter.clone().into(), global("replacement"))); }
            body.0.push(Call::new(global("consume"), vec![local_value(&temp)]).into());
            let mut block = Block(vec![crate::NumericFor::new(number(1.0), number(3.0), number(1.0), counter, body).into()]);
            let before = block.to_string();
            assert_eq!(super::rebuild_ui_expression_trees(&mut block), !mutate);
            let output = block.to_string();
            if mutate { assert_eq!(output, before); }
            else { assert!(!output.contains("local v9"), "{output}"); assert!(output.contains("consume(i + 1)"), "{output}"); }
        }
    }

    #[test]
    fn completed_length_snapshot_proves_arithmetic_but_keeps_length_effects() {
        for operation in [BinaryOperation::Add, BinaryOperation::IDiv, BinaryOperation::Mod, BinaryOperation::Pow] {
            for overwritten in [false, true] {
                let count = local("count");
                let temp = local("v9");
                let length: RValue = crate::Unary::new(global("input"), crate::UnaryOperation::Length).into();
                let mut block = Block(vec![declare(&count, length.clone())]);
                if overwritten { block.0.push(assign(count.clone().into(), global("replacement"))); }
                block.0.push(declare(&temp, Binary::new(local_value(&count), number(2.0), operation).into()));
                block.0.push(Call::new(global("consume"), vec![local_value(&temp)]).into());
                let facts = super::collect_motion_facts(&block, true);
                assert!(super::collect_motion_facts(&block, false).numbers.is_empty());
                assert!(!crate::numeric_facts::total(&length, &facts.numbers));
                assert_eq!(facts.numbers.contains(&count), !overwritten);
                let before = block.to_string();
                assert_eq!(super::rebuild_ui_expression_trees(&mut block), !overwritten);
                if overwritten { assert_eq!(before, block.to_string()); }
                else { assert!(block.to_string().contains("local count = #input")); assert!(!block.to_string().contains("local v9")); }
            }
        }
    }

    #[test]
    fn recursive_callee_snapshot_requires_adjacent_unconditional_final_installation() {
        for barrier in 0..5 {
            let helper = local("helper");
            let temp = local("v9");
            let function = Arc::new(Mutex::new(Function {
                body: Block(vec![declare(&temp, local_value(&helper)),
                    Call::new(global("consume"), vec![local_value(&temp)]).into()]),
                ..Function::default()
            }));
            let closure = RValue::Closure(Closure {
                node_origin: Default::default(), function: ByAddress(function.clone()), upvalues: vec![Upvalue::Ref(helper.clone())],
            });
            let mut declaration = Assign::new(vec![helper.clone().into()], vec![]); declaration.prefix = true;
            let mut block = Block(vec![declaration.into()]);
            if barrier == 1 { block.0.push(Call::new(global("observe"), vec![]).into()); }
            let install = assign(helper.clone().into(), closure);
            if barrier == 2 { block.0.push(If::new(global("enabled"), Block(vec![install]), Block::default()).into()); }
            else { block.0.push(install); }
            if barrier == 3 { block.0.push(assign(helper.clone().into(), global("replacement"))); }
            if barrier == 4 {
                block.0.push(declare(&local("setter"), RValue::Closure(Closure {
                    node_origin: Default::default(), upvalues: vec![Upvalue::Ref(helper.clone())],
                    function: ByAddress(Arc::new(Mutex::new(Function {
                        body: Block(vec![assign(helper.clone().into(), global("replacement"))]), ..Function::default()
                    }))),
                })));
            }
            block.0.push(Return::new(vec![local_value(&helper)]).into());
            let facts = super::collect_motion_facts(&block, false);
            assert_eq!(facts.stable_captured.contains(&helper), barrier == 0);
            super::rebuild_ui_expression_trees(&mut block);
            // A call between the nil declaration and the installation cannot
            // reach the cell, which nothing captures yet (`settled_before_capture`).
            assert_eq!(function.lock().body.to_string().contains("local v9"), !matches!(barrier, 0 | 1));
        }
    }

    #[test]
    fn numeric_motion_requires_runtime_facts_not_type_hints_or_environment_constants() {
        for kind in 0..4 {
            let input = local("input");
            input.0.lock().1 = Some("number".into());
            let temp = local("v9");
            let value = if kind == 1 { number(std::f64::consts::PI) }
                else if kind == 2 { number(f64::INFINITY) }
                else { local_value(&input) };
            let mut block = Block(vec![]);
            if kind == 3 { block.0.push(declare(&input, number(2.0))); }
            block.0.push(declare(&temp, Binary::new(value, number(1.0), BinaryOperation::Add).into()));
            block.0.push(Call::new(global("consume"), vec![local_value(&temp)]).into());
            let before = block.to_string();
            assert_eq!(super::rebuild_ui_expression_trees(&mut block), kind == 3);
            if kind == 3 { assert!(block.to_string().contains("consume(input + 1)")); }
            else { assert_eq!(block.to_string(), before); }
        }
    }

    #[test]
    fn ui_callee_chain_preserves_nested_assignment_evaluation() {
        for shape in 0..3 {
            let factory = local("factory");
            let handle = local("v1");
            let target = local("target");
            let keys = local("keys");
            let base = if shape != 1 {
                Index::new(local_value(&target), string("Child")).into()
            } else {
                local_value(&target)
            };
            let key = if shape != 0 {
                Index::new(local_value(&keys), string("Key")).into()
            } else {
                string("Value")
            };
            let mut block = Block(vec![
                declare(&handle, Call::new(local_value(&factory), vec![]).into()),
                assign(Index::new(base, key).into(), Call::new(local_value(&handle), vec![]).into()),
            ]);
            let before = block.to_string();
            assert!(!super::rebuild_ui_expression_trees(&mut block));
            assert_eq!(block.to_string(), before);
        }
    }

    #[test]
    fn ui_callee_chain_can_cross_only_the_terminal_index_store() {
        let factory = local("factory");
        let handle = local("v1");
        let target = local("target");
        let mut block = Block(vec![
            declare(&handle, Call::new(local_value(&factory), vec![]).into()),
            assign(
                Index::new(local_value(&target), string("Value")).into(),
                Call::new(local_value(&handle), vec![]).into(),
            ),
        ]);
        assert!(super::rebuild_ui_expression_trees(&mut block));
        assert_eq!(block.0.len(), 1);
        assert_eq!(block.to_string(), "target.Value = (factory())()");
    }

    #[test]
    fn captured_snapshot_preserves_nested_assignment_reads() {
        let source = local("source");
        let handler = local("handler");
        let temp = local("v1");
        let target = local("target");
        let mut block = Block(vec![
            declare(&handler, closure_capturing(&source)),
            declare(&temp, local_value(&source)),
            assign(
                Index::new(Index::new(local_value(&target), string("Child")).into(), string("Value")).into(),
                local_value(&temp),
            ),
        ]);
        let before = block.to_string();
        assert!(!inline_single_use_temps(&mut block));
        assert_eq!(block.to_string(), before);
    }

    #[test]
    fn ui_callee_chain_does_not_cross_effects_or_become_conditional() {
        for kind in 0..4 {
            let handle = local("frame");
            let mut statements = vec![declare(&handle, Call::new(global("new"), vec![]).into())];
            let call: RValue = Call::new(local_value(&handle), vec![]).into();
            let use_value = match kind {
                0 => {
                    statements.push(Call::new(global("effect"), vec![]).into());
                    call
                }
                1 => Binary::new(global("enabled"), call, BinaryOperation::And).into(),
                2 => Call::new(global("consume"), vec![
                    Call::new(global("effect"), vec![]).into(),
                    call,
                ])
                .into(),
                _ => Call::new(global("consume"), vec![local_value(&handle)]).into(),
            };
            statements.push(Return::new(vec![use_value]).into());
            let mut block = Block(statements);
            let before = block.to_string();
            super::rebuild_ui_expression_trees(&mut block);
            assert_eq!(block.to_string(), before, "case {kind}");
        }
    }

    #[test]
    fn ui_key_snapshot_stays_before_mutating_callback() {
        let source = local("key");
        let snapshot = local("v2");
        let props = local("props");
        let callback = local("mutate");
        let mut block = Block(vec![
            declare(&callback, closure_capturing(&source)),
            declare(&snapshot, local_value(&source)),
            Call::new(local_value(&callback), vec![]).into(),
            assign(
                Index::new(local_value(&props), local_value(&snapshot)).into(),
                number(2.0),
            ),
        ]);
        super::rebuild_ui_expression_trees(&mut block);
        assert!(block.to_string().contains("local v2 = key"));
        assert!(block.to_string().contains("props[v2] = 2"));
    }

    #[test]
    fn ui_key_alias_rebuilds_fresh_props() {
        let key = local("children");
        let snapshot = local("v2");
        let props = local("props");
        let mut block = Block(vec![
            declare(&props, Table::default().into()),
            declare(&snapshot, local_value(&key)),
            assign(
                Index::new(local_value(&props), local_value(&snapshot)).into(),
                number(2.0),
            ),
            Return::new(vec![local_value(&props)]).into(),
        ]);
        super::rebuild_ui_expression_trees(&mut block);
        assert_eq!(block.to_string(), "return { [children] = 2 }");
    }

    #[test]
    fn inlines_generated_local_and_literal_temps() {
        let create = local("createElement");
        let temp_fn = local("v");
        let temp_name = local("v2");
        let mut block = Block(vec![
            declare(&temp_fn, local_value(&create)),
            declare(&temp_name, string("Frame")),
            Return::new(vec![Call::new(
                local_value(&temp_fn),
                vec![local_value(&temp_name)],
            )
            .into()])
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.to_string(), "return createElement(\"Frame\")");
    }

    #[test]
    fn inlines_pure_table_temps() {
        let temp = local("v3");
        let mut block = Block(vec![
            declare(
                &temp,
                RValue::Table(Table::new(vec![
                    (Some(string("Name")), string("ProgressBar")),
                    (Some(string("LayoutOrder")), number(1.0)),
                ])),
            ),
            print(local_value(&temp)),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(
            block.to_string(),
            "print({ Name = \"ProgressBar\", LayoutOrder = 1 })"
        );
    }

    #[test]
    fn inlines_named_single_use_table_at_declarative_return() {
        let children = local("children");
        let mut block = Block(vec![
            declare(
                &children,
                RValue::Table(Table::new(vec![(Some(string("Name")), string("Child"))])),
            ),
            Return::new(vec![local_value(&children)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.to_string(), "return { Name = \"Child\" }");
    }

    #[test]
    fn only_a_short_nameless_value_leaves_the_line_the_source_gave_it() {
        let call = |argument: RValue| -> RValue { Select::Call(Call::new(global("hash"), vec![argument])).into() };
        let run = |name: &str, value: RValue, reader: &dyn Fn(RValue) -> RValue| {
            let temp = local(name);
            temp.0.lock().4.declared = true;
            let mut block = Block(vec![declare(&temp, value), Return::new(vec![reader(local_value(&temp))]).into()]);
            super::rebuild_ui_expression_trees(&mut block);
            block.0.len()
        };
        let plain = |read: RValue| -> RValue { Binary::new(read, number(1.0), BinaryOperation::Add).into() };
        assert_eq!(run("v2", call(number(3.0)), &plain), 1);
        assert_eq!(run("count", call(number(3.0)), &plain), 2, "a name says what it is");
        let long = (0..6).fold(call(number(3.0)), |sum, _| Binary::new(sum, number(2.0), BinaryOperation::Mul).into());
        assert_eq!(run("v2", long, &plain), 2);
        let text = |read: RValue| -> RValue {
            Select::MethodCall(crate::MethodCall::new(string("at %*"), "format".into(), vec![read])).into()
        };
        assert_eq!(run("v2", call(number(3.0)), &text), 2, "a call within a text");
    }

    #[test]
    fn named_table_is_not_inlined_into_plain_alias() {
        let config = local("config");
        let destination = local("destination");
        let mut block = Block(vec![
            declare(&config, RValue::Table(Table::default())),
            declare(&destination, local_value(&config)),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
    }

    #[test]
    fn inlines_effectful_table_when_use_preserves_evaluation_order() {
        let create = local("createElement");
        let temp = local("v4");
        let mut block = Block(vec![
            declare(
                &temp,
                RValue::Table(Table::new(vec![(
                    Some(string("Child")),
                    Call::new(global("makeChild"), vec![]).into(),
                )])),
            ),
            Return::new(vec![Call::new(
                local_value(&create),
                vec![string("Frame"), local_value(&temp)],
            )
            .into()])
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 1);
        assert_eq!(
            block.to_string(),
            "return createElement(\"Frame\", { Child = makeChild() })"
        );
    }

    #[test]
    fn effectful_table_is_not_made_conditional_by_short_circuit_inline() {
        let temp = local("v4");
        let mut block = Block(vec![
            declare(
                &temp,
                RValue::Table(Table::new(vec![(
                    Some(string("Child")),
                    Call::new(global("makeChild"), vec![]).into(),
                )])),
            ),
            Return::new(vec![Binary::new(
                global("enabled"),
                local_value(&temp),
                BinaryOperation::And,
            )
            .into()])
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
        assert!(block.to_string().contains("local v4 = {"));
        assert!(block.to_string().contains("return enabled and v4"));
    }

    #[test]
    fn stable_captured_callee_does_not_block_ui_table_inline() {
        let create = local("createElement");
        let temp = local("v4");
        let function = Arc::new(Mutex::new(Function {
            body: Block(vec![
                declare(
                    &temp,
                    RValue::Table(Table::new(vec![(
                        Some(string("Child")),
                        Call::new(global("makeChild"), vec![]).into(),
                    )])),
                ),
                Return::new(vec![Call::new(
                    local_value(&create),
                    vec![string("Frame"), local_value(&temp)],
                )
                .into()])
                .into(),
            ]),
            ..Function::default()
        }));
        let mut block = Block(vec![
            declare(&create, global("factory")),
            print(RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(function.clone()),
                upvalues: vec![Upvalue::Ref(create)],
            })),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(
            function.lock().body.to_string(),
            "return createElement(\"Frame\", { Child = makeChild() })"
        );
    }

    #[test]
    fn stable_captured_callee_allows_adjacent_props_children_field_call() {
        let create = local("createElement");
        let target = local("children");
        let props = local("v7");
        let children = local("children2");
        let function = Arc::new(Mutex::new(Function {
            body: Block(vec![
                declare(&target, RValue::Table(Table::default())),
                declare(
                    &props,
                    RValue::Table(Table::new(vec![(Some(string("Name")), string("Title"))])),
                ),
                declare(
                    &children,
                    RValue::Table(Table::new(vec![(
                        Some(string("Constraint")),
                        Call::new(global("makeConstraint"), vec![]).into(),
                    )])),
                ),
                assign(
                    LValue::Index(Index::new(local_value(&target), string("Title"))),
                    RValue::Select(Select::Call(Call::new(
                        local_value(&create),
                        vec![
                            string("TextLabel"),
                            local_value(&props),
                            local_value(&children),
                        ],
                    ))),
                ),
            ]),
            ..Function::default()
        }));
        let mut block = Block(vec![
            declare(&create, global("factory")),
            print(RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(function.clone()),
                upvalues: vec![Upvalue::Ref(create)],
            })),
        ]);

        inline_single_use_temps(&mut block);

        let output = function.lock().body.to_string();
        assert!(!output.contains("local v7"), "{output}");
        assert!(!output.contains("local children2"), "{output}");
        assert!(
            output.contains("children.Title = createElement("),
            "{output}"
        );
    }

    #[test]
    fn effectful_table_does_not_cross_intervening_effect() {
        let temp = local("v4");
        let mut block = Block(vec![
            declare(
                &temp,
                RValue::Table(Table::new(vec![(
                    Some(string("Child")),
                    Call::new(global("makeChild"), vec![]).into(),
                )])),
            ),
            Call::new(global("between"), vec![]).into(),
            Return::new(vec![local_value(&temp)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 3);
    }

    #[test]
    fn raising_table_key_does_not_cross_intervening_effect() {
        let key = local("key");
        let temp = local("v4");
        let mut block = Block(vec![
            declare(
                &temp,
                RValue::Table(Table::new(vec![(Some(local_value(&key)), number(1.0))])),
            ),
            Call::new(global("between"), vec![]).into(),
            print(local_value(&temp)),
        ]);

        inline_single_use_temps(&mut block);

        // The constructor raises for a nil/NaN key before `between` runs; moving
        // it below the call would change both the observable output and error.
        assert_eq!(block.0.len(), 3);
    }

    #[test]
    fn effectful_table_does_not_move_after_prior_call_argument() {
        let temp = local("v4");
        let mut block = Block(vec![
            declare(
                &temp,
                RValue::Table(Table::new(vec![(
                    Some(string("Child")),
                    Call::new(global("makeChild"), vec![]).into(),
                )])),
            ),
            Return::new(vec![Call::new(
                global("consume"),
                vec![
                    Call::new(global("before"), vec![]).into(),
                    local_value(&temp),
                ],
            )
            .into()])
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
    }

    #[test]
    fn does_not_inline_call_rhs() {
        let temp = local("v4");
        let mut block = Block(vec![
            declare(&temp, Call::new(global("makeValue"), vec![]).into()),
            Return::new(vec![local_value(&temp)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
        assert!(matches!(&block.0[0], crate::Statement::Assign(_)));
    }

    #[test]
    fn does_not_create_call_receiver_property_assignment() {
        let temp = local("v4");
        let parent = local("parent");
        let mut block = Block(vec![
            declare(&temp, Call::new(global("makeInstance"), vec![]).into()),
            assign(
                LValue::Index(Index::new(local_value(&temp), string("Parent"))),
                local_value(&parent),
            ),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
        assert_eq!(
            block.to_string(),
            "local v4 = makeInstance()\nv4.Parent = parent"
        );
    }

    #[test]
    fn does_not_inline_mutated_table_temp() {
        let temp = local("v5");
        let mut block = Block(vec![
            declare(&temp, RValue::Table(Table::new(vec![]))),
            assign(
                LValue::Index(Index::new(local_value(&temp), string("Name"))),
                string("Value"),
            ),
            Return::new(vec![local_value(&temp)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 3);
    }

    #[test]
    fn does_not_inline_meaningfully_named_local() {
        let named = local("result");
        let mut block = Block(vec![
            declare(&named, string("Frame")),
            Return::new(vec![local_value(&named)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
    }

    #[test]
    fn does_not_move_local_read_past_write_to_dependency() {
        let source = local("source");
        let temp = local("v6");
        let mut block = Block(vec![
            declare(&temp, local_value(&source)),
            assign(LValue::Local(source.clone()), string("changed")),
            Return::new(vec![local_value(&temp)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 3);
    }

    #[test]
    fn sees_writes_inside_nested_blocks() {
        let source = local("source");
        let temp = local("v7");
        let mut block = Block(vec![
            declare(&temp, local_value(&source)),
            If::new(
                RValue::Literal(Literal::Boolean(true)),
                Block(vec![assign(
                    LValue::Local(source.clone()),
                    string("changed"),
                )]),
                Block(vec![]),
            )
            .into(),
            Return::new(vec![local_value(&temp)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 3);
    }

    #[test]
    fn does_not_inline_into_while_condition() {
        let source = local("source");
        let temp = local("v8");
        let mut block = Block(vec![
            declare(&temp, local_value(&source)),
            While::new(
                local_value(&temp),
                Block(vec![assign(
                    LValue::Local(source.clone()),
                    RValue::Literal(Literal::Boolean(false)),
                )]),
            )
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
    }

    #[test]
    fn does_not_inline_into_repeat_condition() {
        let source = local("source");
        let temp = local("v9");
        let mut block = Block(vec![
            declare(&temp, local_value(&source)),
            Repeat::new(
                local_value(&temp),
                Block(vec![assign(
                    LValue::Local(source.clone()),
                    RValue::Literal(Literal::Boolean(false)),
                )]),
            )
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
    }

    #[test]
    fn does_not_move_captured_dependency_past_intervening_call() {
        let source = local("source");
        let handler = local("handler");
        let temp = local("v10");
        let mut block = Block(vec![
            declare(&handler, closure_capturing(&source)),
            declare(&temp, local_value(&source)),
            Call::new(global("mutate"), vec![]).into(),
            Return::new(vec![local_value(&temp)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 4);
    }

    #[test]
    fn does_not_move_captured_dependency_past_prior_return_value_call() {
        let source = local("source");
        let handler = local("handler");
        let temp = local("v11");
        let mut block = Block(vec![
            declare(&handler, closure_capturing(&source)),
            declare(&temp, local_value(&source)),
            Return::new(vec![
                Call::new(global("mutate"), vec![]).into(),
                local_value(&temp),
            ])
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 3);
    }

    #[test]
    fn does_not_inline_binary_rhs() {
        let source = local("source");
        let temp = local("v12");
        let mut block = Block(vec![
            declare(
                &temp,
                Binary::new(local_value(&source), number(1.0), BinaryOperation::Add).into(),
            ),
            Return::new(vec![local_value(&temp)]).into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.0.len(), 2);
    }

    #[test]
    fn inlines_chain_until_fixed_point() {
        let source = local("source");
        let first = local("v13");
        let second = local("v14");
        let mut block = Block(vec![
            declare(&first, local_value(&source)),
            declare(&second, local_value(&first)),
            Return::new(vec![Binary::new(
                local_value(&second),
                number(1.0),
                BinaryOperation::Add,
            )
            .into()])
            .into(),
        ]);

        inline_single_use_temps(&mut block);

        assert_eq!(block.to_string(), "return source + 1");
    }
}
