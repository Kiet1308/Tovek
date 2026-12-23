//! Conservative register-pressure reduction for generated source-like ASTs.
//!
//! SSA destruction deliberately gives every value a distinct `RcLocal`.  A
//! large type-dispatch function can therefore contain more source locals than
//! Luau's 255-register limit even though the original bytecode reuses those
//! registers on mutually-exclusive branches.  This pass coalesces only
//! unnamed, non-captured locals whose conservative lexical live ranges do not
//! overlap.  Loop bindings and locals crossing a loop boundary remain
//! untouched.

mod pressure_scopes;
mod interference;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{Block, LocalRw, RValue, RcLocal, Statement, Traverse};

#[derive(Clone)]
struct Occurrence {
    position: usize,
    branches: Vec<(usize, bool)>,
    loop_scope: Vec<usize>,
    read: bool,
    written: bool,
    /// Written by a table constructor (`t = {...}`).
    builds_table: bool,
    /// Read only as the table a store writes into (`t.k = v`).
    stores_into: bool,
}

#[derive(Clone)]
struct LocalInfo {
    local: RcLocal,
    occurrences: Vec<Occurrence>,
    first: usize,
    last: usize,
    loop_scope: Vec<usize>,
    branch_scope: Vec<(usize, bool)>,
    blocked: bool,
    loop_crossed: bool,
}

/// A representative and every local already assigned to that storage slot.
///
/// Checking only the representative's range is unsound: two later locals can
/// each be disjoint from the first value while overlapping one another.  The
/// latter pair would then be incorrectly assigned the same source variable.
struct CoalesceGroup {
    representative: LocalInfo,
    members: Vec<LocalInfo>,
}

impl LocalInfo {
    fn new(local: RcLocal, occurrence: Occurrence, loop_scope: &[usize], blocked: bool) -> Self {
        Self {
            local,
            first: occurrence.position,
            last: occurrence.position,
            branch_scope: occurrence.branches.clone(),
            occurrences: vec![occurrence],
            loop_scope: loop_scope.to_vec(),
            blocked,
            loop_crossed: false,
        }
    }

    fn add(&mut self, occurrence: Occurrence, loop_scope: &[usize], blocked: bool) {
        self.first = self.first.min(occurrence.position);
        self.last = self.last.max(occurrence.position);
        let common = self
            .branch_scope
            .iter()
            .zip(&occurrence.branches)
            .take_while(|(left, right)| left == right)
            .count();
        self.branch_scope.truncate(common);
        if self.loop_scope != loop_scope {
            self.loop_crossed = true;
            let common = self
                .loop_scope
                .iter()
                .zip(loop_scope)
                .take_while(|(left, right)| left == right)
                .count();
            self.loop_scope.truncate(common);
        }
        self.blocked |= blocked;
        self.occurrences.push(occurrence);
    }
}

/// Coalesce generated locals above Luau's 200-local source limit. Captured
/// cells keep their identities for the full closure lifetime; unrelated local
/// values may still reuse storage after their last lexical occurrence.
pub fn coalesce_generated_locals(block: &mut Block, protected: &FxHashSet<RcLocal>) {
    coalesce_generated_locals_in_function(block, protected, &[], &[], Sharing::Eager);
}

/// The full occurrence collector is needed only above the source binding
/// limit. Count exactly its local identities first, without retaining local
/// owners, path vectors, capture sets or per-statement read/write sets.
struct PressureCensus {
    seen: FxHashSet<u64>,
    owned: usize,
    available: usize,
    statements: u64,
    operands: u64,
}

impl PressureCensus {
    fn local(&mut self, local: &RcLocal) -> bool {
        self.operands += 1;
        self.owned += usize::from(self.seen.insert(local.stable_id()));
        self.owned <= self.available
    }

    fn block(&mut self, block: &Block) -> bool {
        for statement in block.iter() {
            self.statements += 1;
            if !statement.visit_local_reads(&mut |local| self.local(local))
                || !statement.visit_local_writes(&mut |local| self.local(local))
            {
                return false;
            }
            // Match collect_block's frame boundary exactly: structured
            // blocks belong to this frame, closure bodies do not. Closure
            // capture operands (including indexed LHSs) were read above.
            let complete = match statement {
                Statement::If(branch) => {
                    // The two arms may deliberately share one Arc. Release
                    // its guard before acquiring the next arm's lock.
                    let then_complete = {
                        let block = branch.then_block.lock();
                        self.block(&block)
                    };
                    then_complete && {
                        let block = branch.else_block.lock();
                        self.block(&block)
                    }
                }
                Statement::While(node) => self.block(&node.block.lock()),
                Statement::Repeat(node) => self.block(&node.block.lock()),
                Statement::NumericFor(node) => self.block(&node.block.lock()),
                Statement::GenericFor(node) => self.block(&node.block.lock()),
                _ => true,
            };
            if !complete { return false; }
        }
        true
    }
}

fn pressure_within_limit(block: &Block, parameters: &[RcLocal], upvalues: &[RcLocal], limit: usize) -> bool {
    let Some(available) = limit.checked_sub(parameters.len()) else { return false; };
    let mut census = PressureCensus {
        // Preseeding excludes both incoming upvalues and parameter identities
        // from owned bindings; parameters.len still counts unused/duplicate
        // parameter slots exactly as the established pressure rule does.
        seen: parameters.iter().chain(upvalues).map(RcLocal::stable_id).collect(),
        owned: 0,
        available,
        statements: 0,
        operands: 0,
    };
    let within_limit = census.block(block);
    crate::telemetry::count("coalesce_pressure_census_statements", census.statements);
    crate::telemetry::count("coalesce_pressure_census_operands", census.operands);
    within_limit
}

#[cfg(test)]
thread_local! {
    static REFERENCE_PRESSURE_COLLECTOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Locals a Luau function may declare at once.
pub const LOCAL_LIMIT: usize = 200;

/// How freely locals share storage in a function over [`LOCAL_LIMIT`]. A
/// decompile starts `Apart` and retries with the next level while the
/// finished output still declares too many ([`declared_locals_exceed_limit`])
/// or needs too many registers
/// ([`crate::register_pressure::registers_exceed_limit`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sharing {
    /// None in a function holding inlined copies: each local a copy declares
    /// is a local of the call the de-inliner rebuilds, gone with it.
    #[default]
    Apart,
    /// Temporaries later passes fold into their use stay apart.
    Deferred,
    /// Every unnamed temporary, and source locals of one name (`do local a
    /// = ... end` repeated past the limit becomes one reassigned `a`).
    Eager,
    /// Source locals of any names too; a slot holding several names takes
    /// none of them (naming infers one), which no source spelled.
    AnyName,
}

impl Sharing {
    /// The next, freer level, if any.
    pub fn next(self) -> Option<Self> {
        match self {
            Sharing::Apart => Some(Sharing::Deferred),
            Sharing::Deferred => Some(Sharing::Eager),
            Sharing::Eager => Some(Sharing::AnyName),
            Sharing::AnyName => None,
        }
    }
}

/// Explicit frame ownership keeps unused parameters in the root pressure count
/// and excludes incoming upvalues, which do not consume local binding slots.
/// `sharing`: which locals may share storage ([`Sharing`]); short of
/// `Eager`, temporaries later passes fold into their use
/// ([`folds_into_its_use`]) stay apart, and the caller checks the finished
/// function ([`declared_locals_exceed_limit`]).
pub fn coalesce_generated_locals_in_function(
    block: &mut Block,
    protected: &FxHashSet<RcLocal>,
    parameters: &[RcLocal],
    upvalues: &[RcLocal],
    sharing: Sharing,
) {
    coalesce_generated_locals_in_function_ex(block, protected, parameters, upvalues, sharing, false);
}

fn coalesce_generated_locals_in_function_ex(
    block: &mut Block,
    protected: &FxHashSet<RcLocal>,
    parameters: &[RcLocal],
    upvalues: &[RcLocal],
    sharing: Sharing,
    allow_branch_ancestor: bool,
) {
    let _phase = crate::telemetry::Span::new("GENERATED_LOCAL_COALESCE");
    // A retry (`Eager` on) also comes when the finished output needed more
    // registers than Luau has ([`crate::register_pressure`]): the locals
    // then leave room for the widest statement's temporaries as well.
    let limit = match sharing {
        Sharing::Apart | Sharing::Deferred => LOCAL_LIMIT,
        _ => LOCAL_LIMIT.min(
            crate::register_pressure::REGISTER_LIMIT
                .saturating_sub(crate::register_pressure::widest_statement(&block.0, upvalues)),
        ),
    };
    #[cfg(not(test))]
    let precheck = true;
    #[cfg(test)]
    let precheck = !REFERENCE_PRESSURE_COLLECTOR.with(std::cell::Cell::get);
    if precheck {
        if pressure_within_limit(block, parameters, upvalues, limit) {
            crate::telemetry::count("coalesce_pressure_census_accepted", 1);
            return;
        }
        crate::telemetry::count("coalesce_pressure_census_refused", 1);
    }
    let parameter_set: FxHashSet<_> = parameters.iter().cloned().collect();
    let external_set: FxHashSet<_> = upvalues.iter().cloned().collect();
    let mut position = 0;
    let mut branch_id = 0;
    let mut loop_id = 0;
    let mut captured = FxHashSet::default();
    let mut infos: FxHashMap<RcLocal, LocalInfo> = FxHashMap::default();
    let mut loop_spans: FxHashMap<usize, (usize, usize, Vec<(usize, bool)>)> = FxHashMap::default();
    // What a constructor still waits for is an operand of it: in a slot it
    // shares with other values it stays a statement, and the table in pieces.
    let mut operands = FxHashSet::default();
    constructor_operands(block, &mut operands);
    operands.extend(protected.iter().cloned());
    let protected = &operands;
    collect_block(
        block,
        &mut position,
        &mut branch_id,
        &mut loop_id,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut captured,
        &mut infos,
        protected,
        &mut loop_spans,
    );
    let owned_bindings = infos.keys().filter(|local|
        !parameter_set.contains(*local) && !external_set.contains(*local)).count();
    if owned_bindings.saturating_add(parameters.len()) <= limit { return; }
    for (local, info) in &mut infos {
        info.blocked |= captured.contains(local) || parameter_set.contains(local) || external_set.contains(local);
        if !allow_branch_ancestor {
            info.blocked |= info.loop_crossed;
        } else if !info.blocked && info.loop_crossed {
            // Project occurrences inside nested loops to conservative
            // read+write brackets spanning the entire outermost crossed loop
            // at its enclosing `branch_scope`, so storage stays reserved across
            // the whole inner loop while remaining reusable before/after it.
            let base_depth = info.loop_scope.len();
            let mut projected = Vec::with_capacity(info.occurrences.len());
            let mut seen_loops = FxHashSet::default();
            for occ in &info.occurrences {
                if occ.loop_scope.len() > base_depth {
                    let outer_lid = occ.loop_scope[base_depth];
                    if seen_loops.insert(outer_lid)
                        && let Some(&(lstart, lend, ref lbranches)) = loop_spans.get(&outer_lid)
                    {
                        info.first = info.first.min(lstart);
                        info.last = info.last.max(lend);
                        for pos in [lstart, lend] {
                            projected.push(Occurrence {
                                position: pos,
                                branches: lbranches.clone(),
                                loop_scope: info.loop_scope.clone(),
                                read: true,
                                written: true,
                                builds_table: false,
                                stores_into: false,
                            });
                        }
                    }
                } else {
                    projected.push(occ.clone());
                }
            }
            projected.sort_by_key(|o| o.position);
            info.occurrences = projected;
            // Require a definite write dominating the crossed loop so we never
            // carry a stale value from a prior slot occupant into an inner loop.
            if is_loop_carried(info) {
                info.blocked = true;
            }
        }
    }

    // Count declarations along a lexical scope chain, not across the entire
    // function. Hundreds of locals in separate dispatch arms never occupy
    // registers at the same time. Coalescing those functions needlessly makes
    // unrelated computations share identities and hides inline helper shapes.
    let mut scope_sizes: FxHashMap<(Vec<usize>, Vec<(usize, bool)>), usize> = FxHashMap::default();
    for info in infos.values().filter(|info|
        !parameter_set.contains(&info.local) && !external_set.contains(&info.local)) {
        *scope_sizes
            .entry((info.loop_scope.clone(), info.branch_scope.clone()))
            .or_default() += 1;
    }
    *scope_sizes.entry((Vec::new(), Vec::new())).or_default() += parameters.len();
    if !scope_pressure_exceeds(&scope_sizes, limit) { return; }

    // Do not split branch-private identities here.  That transformation needs
    // block/region liveness and definite-assignment facts; a local may be live
    // into or out of a nested loop even when a shallow sibling walk cannot see
    // the use.  Keeping the conservative interval coalescer is preferable to
    // manufacturing fresh, uninitialised cells.  Large functions that still
    // exceed the register limit are left for the certified fallback.

    let mut values = infos.into_values().collect::<Vec<_>>();
    values.sort_by_key(|info| (info.first, info.last, info.local.stable_id()));
    let (replacements, mixed) = coalesce_values(values, sharing, allow_branch_ancestor);
    if !replacements.is_empty() {
        crate::replace_locals::replace_locals(block, &replacements);
        let shared = replacements.values().cloned().collect::<FxHashSet<_>>();
        undeclare_shared(block, &shared);
    }
    for local in mixed {
        local.0.lock().0 = None;
    }
}

/// A value declared before the variables are (`local v = a == b`, kept for
/// what the comparison may do) that now shares a variable is a store into it.
/// Left a declaration in a nested block, it would be another variable of that
/// name there, and take the stores meant for the shared one.
fn undeclare_shared(block: &mut Block, shared: &FxHashSet<RcLocal>) {
    block.0.retain_mut(|statement| {
        if let Statement::Assign(assign) = statement
            && assign.prefix
            && assign.left.iter().any(|left| left.as_local().is_some_and(|local| shared.contains(local)))
        {
            assign.prefix = false;
            return !assign.right.is_empty();
        }
        for_each_nested_block(statement, &mut |nested| undeclare_shared(nested, shared));
        true
    });
}

type ScopeKey = (Vec<usize>, Vec<(usize, bool)>);

fn scope_pressure_exceeds(sizes: &FxHashMap<ScopeKey, usize>, limit: usize) -> bool {
    let mut by_loops: FxHashMap<&[usize], FxHashMap<&[(usize, bool)], usize>> = FxHashMap::default();
    for ((loops, branches), &count) in sizes {
        by_loops.entry(loops).or_default().insert(branches, count);
    }
    sizes.keys().any(|(loops, branches)| {
        let mut pressure = 0;
        for loop_depth in 0..=loops.len() {
            if let Some(scopes) = by_loops.get(&loops[..loop_depth]) {
                for branch_depth in 0..=branches.len() {
                    pressure += scopes.get(&branches[..branch_depth]).copied().unwrap_or(0);
                    if pressure > limit { return true; }
                }
            }
        }
        false
    })
}

/// Minimum eligible position over source-ordered groups. A group containing a
/// member first used directly in its declaration scope certainly interferes
/// until that member's last use: its first occurrence shares the scope prefix
/// with every later candidate. Other branch-sensitive groups still undergo the
/// unchanged all-member proof; the index only skips certified conflicts.
#[derive(Default)]
struct GroupAvailability {
    size: usize,
    len: usize,
    minimum: Vec<usize>,
}

impl GroupAvailability {
    fn push(&mut self, ready: usize) {
        if self.len == self.size {
            let size = (self.size * 2).max(1);
            let mut minimum = vec![usize::MAX; size * 2];
            for index in 0..self.len { minimum[size + index] = self.minimum[self.size + index]; }
            for node in (1..size).rev() { minimum[node] = minimum[node * 2].min(minimum[node * 2 + 1]); }
            self.minimum = minimum;
            self.size = size;
        }
        let index = self.len;
        self.len += 1;
        self.set(index, ready);
    }

    fn set(&mut self, index: usize, ready: usize) {
        let mut node = self.size + index;
        self.minimum[node] = ready;
        while node > 1 {
            node /= 2;
            self.minimum[node] = self.minimum[node * 2].min(self.minimum[node * 2 + 1]);
        }
    }

    fn first_ready(&self, start: usize, position: usize) -> Option<usize> {
        if self.len == 0 { return None; }
        self.search(1, 0, self.size, start, position)
    }

    fn search(&self, node: usize, left: usize, right: usize, start: usize, position: usize) -> Option<usize> {
        if right <= start || self.minimum[node] > position { return None; }
        if right - left == 1 { return Some(left); }
        let middle = (left + right) / 2;
        self.search(node * 2, left, middle, start, position)
            .or_else(|| self.search(node * 2 + 1, middle, right, start, position))
    }
}

#[derive(Default)]
struct ScopeGroups {
    groups: Vec<CoalesceGroup>,
    available: GroupAvailability,
}

/// Whether some function in `block` declares more locals at once than Luau
/// accepts: a scope's declarations stay live to its end, a nested scope adds
/// its own, and a closure starts from its parameters.
pub fn declared_locals_exceed_limit(block: &Block) -> bool {
    fn scope(statements: &[Statement], mut active: usize) -> bool {
        // The variables of a loop count where its body is empty too.
        if active > LOCAL_LIMIT { return true; }
        for statement in statements {
            let mut exceeded = false;
            statement.traverse_rvalues_ref(&mut |value| {
                if !exceeded && let RValue::Closure(closure) = value {
                    let function = closure.function.0.lock();
                    exceeded = scope(&function.body.0, function.parameters.len());
                }
            });
            exceeded = exceeded || match statement {
                Statement::Assign(assign) if assign.prefix => {
                    active += assign.left.len();
                    false
                }
                Statement::If(node) => scope(&node.then_block.lock().0, active) || scope(&node.else_block.lock().0, active),
                Statement::While(node) => scope(&node.block.lock().0, active),
                Statement::Repeat(node) => scope(&node.block.lock().0, active),
                Statement::NumericFor(node) => scope(&node.block.lock().0, active + 1),
                Statement::GenericFor(node) => scope(&node.block.lock().0, active + node.res_locals.len()),
                _ => false,
            };
            if exceeded || active > LOCAL_LIMIT {
                return true;
            }
        }
        false
    }
    let mut exceeded = own_locals_exceed_limit(&block.0, 0);
    crate::functions::each_function(block, |function|
        exceeded = exceeded || own_locals_exceed_limit(&function.body.0, function.parameters.len()));
    // Not for a function no longer in the tree.
    exceeded && scope(&block.0, 0)
}

/// Turns the declarations of a function's locals back into stores, for
/// [`crate::local_declarations::LocalDeclarer`] to declare them anew. A bare
/// `local v` goes where every path stores into `v` first. Elsewhere it stays,
/// as `v = nil`: some path reads that nil, a loop below hands `v` from one
/// turn to the next, or closures share this one variable.
pub fn strip_own_declarations(body: &mut Block, clear_synthetic_names: bool) {
    let mut captured = FxHashSet::default();
    crate::functions::captured(body, &mut captured);
    strip_declarations(body, clear_synthetic_names, &|local, below|
        captured.contains(local) || reads_first(below, local) == Some(true));
}

/// `keeps_nil`: whether a bare declaration of the local, above the
/// statements, is a store of nil.
fn strip_declarations(block: &mut Block, clear_synthetic_names: bool, keeps_nil: &dyn Fn(&RcLocal, &[Statement]) -> bool) {
    let mut index = 0;
    while let Some((statement, below)) = block.0.get_mut(index..).and_then(<[Statement]>::split_first_mut) {
        index += 1;
        for_each_nested_block(statement, &mut |nested| strip_declarations(nested, clear_synthetic_names, keeps_nil));
        let Statement::Assign(assign) = statement else { continue };
        if !assign.prefix { continue; }
        assign.prefix = false;
        if clear_synthetic_names {
            for local in assign.left.iter().filter_map(|left| left.as_local()).filter(|local| !local.preserve_binding()) {
                let mut inner = local.0.lock();
                if inner.source_name().is_none() {
                    inner.0 = None;
                }
            }
        }
        if assign.right.is_empty() {
            assign.left.retain(|left| left.as_local().is_some_and(|local| keeps_nil(local, below)));
            assign.right = vec![crate::Literal::Nil.into(); assign.left.len()];
            if assign.left.is_empty() {
                index -= 1;
                block.0.remove(index);
            }
        }
    }
}

/// Whether some path through `statements` reads `local` before it stores
/// into it; `None` where no path does and some store nothing.
fn reads_first(statements: &[Statement], local: &RcLocal) -> Option<bool> {
    for statement in statements {
        if statement.any_local_read(&mut |read| read == local) { return Some(true); }
        let inner = |block: &triomphe::Arc<parking_lot::Mutex<Block>>| reads_first(&block.lock().0, local);
        match statement {
            Statement::Assign(assign) if assign.left.iter().any(|left| left.as_local() == Some(local)) => return Some(false),
            Statement::Return(_) => return Some(false),
            Statement::If(node) => match (inner(&node.then_block), inner(&node.else_block)) {
                (Some(true), _) | (_, Some(true)) => return Some(true),
                (Some(false), Some(false)) => return Some(false),
                _ => {}
            },
            // A loop may run no turn, or leave one before it stores.
            _ => {
                let mut reads = false;
                crate::functions::child_blocks(statement, &mut |body| reads |= reads_first(&body.0, local) == Some(true));
                if reads { return Some(true); }
            }
        }
    }
    None
}

/// Re-coalesces any function still exceeding Luau's local limit after late AST
/// passes (such as `final_guards`) have collapsed duplicated branches whose
/// shared SSA locals originally forced `LocalDeclarer` to hoist hundreds of
/// declarations into an outer scope and blocked earlier loop-scoped coalescing.
pub fn recoalesce_over_limit_functions(block: &mut Block, sharing: Sharing) {
    fn collect_own_locals(statements: &[Statement], out: &mut FxHashSet<RcLocal>) {
        for statement in statements {
            if let Statement::Assign(assign) = statement && assign.prefix {
                for left in &assign.left {
                    if let Some(local) = left.as_local() {
                        out.insert(local.clone());
                    }
                }
            }
            match statement {
                Statement::If(node) => {
                    collect_own_locals(&node.then_block.lock().0, out);
                    collect_own_locals(&node.else_block.lock().0, out);
                }
                Statement::While(node) => collect_own_locals(&node.block.lock().0, out),
                Statement::Repeat(node) => collect_own_locals(&node.block.lock().0, out),
                Statement::NumericFor(node) => {
                    out.insert(node.counter.clone());
                    collect_own_locals(&node.block.lock().0, out);
                }
                Statement::GenericFor(node) => {
                    out.extend(node.res_locals.iter().cloned());
                    collect_own_locals(&node.block.lock().0, out);
                }
                _ => {}
            }
        }
    }

    fn collect_own_locals_ordered(
        statements: &[Statement],
        seen: &mut FxHashSet<RcLocal>,
        out: &mut Vec<RcLocal>,
    ) {
        fn push(local: &RcLocal, seen: &mut FxHashSet<RcLocal>, out: &mut Vec<RcLocal>) {
            if seen.insert(local.clone()) {
                out.push(local.clone());
            }
        }
        for statement in statements {
            if let Statement::Assign(assign) = statement && assign.prefix {
                for left in &assign.left {
                    if let Some(local) = left.as_local() {
                        push(local, seen, out);
                    }
                }
            }
            match statement {
                Statement::If(node) => {
                    collect_own_locals_ordered(&node.then_block.lock().0, seen, out);
                    collect_own_locals_ordered(&node.else_block.lock().0, seen, out);
                }
                Statement::While(node) => collect_own_locals_ordered(&node.block.lock().0, seen, out),
                Statement::Repeat(node) => collect_own_locals_ordered(&node.block.lock().0, seen, out),
                Statement::NumericFor(node) => {
                    push(&node.counter, seen, out);
                    collect_own_locals_ordered(&node.block.lock().0, seen, out);
                }
                Statement::GenericFor(node) => {
                    for local in &node.res_locals {
                        push(local, seen, out);
                    }
                    collect_own_locals_ordered(&node.block.lock().0, seen, out);
                }
                _ => {}
            }
        }
    }

    fn collect_used_names(statements: &[Statement], used: &mut FxHashSet<String>) {
        let record_local = |local: &RcLocal, used: &mut FxHashSet<String>| {
            if let Some(name) = local.0.lock().0.as_ref() {
                used.insert(name.clone());
            }
        };
        for statement in statements {
            if let Statement::Assign(assign) = statement {
                for left in &assign.left {
                    if let Some(local) = left.as_local() {
                        record_local(local, used);
                    }
                }
            }
            statement.traverse_rvalues_ref(&mut |value| match value {
                RValue::Local(local) => record_local(local, used),
                RValue::Global(global) => {
                    used.insert(global.to_string());
                }
                RValue::Closure(closure) => {
                    let function = closure.function.0.lock();
                    for param in &function.parameters {
                        record_local(param, used);
                    }
                    collect_used_names(&function.body.0, used);
                }
                _ => {}
            });
            match statement {
                Statement::If(node) => {
                    collect_used_names(&node.then_block.lock().0, used);
                    collect_used_names(&node.else_block.lock().0, used);
                }
                Statement::While(node) => collect_used_names(&node.block.lock().0, used),
                Statement::Repeat(node) => collect_used_names(&node.block.lock().0, used),
                Statement::NumericFor(node) => {
                    record_local(&node.counter, used);
                    collect_used_names(&node.block.lock().0, used);
                }
                Statement::GenericFor(node) => {
                    for local in &node.res_locals {
                        record_local(local, used);
                    }
                    collect_used_names(&node.block.lock().0, used);
                }
                _ => {}
            }
        }
    }

    fn name_unnamed_own_locals(
        body: &Block,
        parameters: &[RcLocal],
        enclosing: &FxHashSet<RcLocal>,
    ) {
        let mut used = FxHashSet::default();
        for local in enclosing.iter().chain(parameters.iter()) {
            if let Some(name) = local.0.lock().0.as_ref() {
                used.insert(name.clone());
            }
        }
        collect_used_names(&body.0, &mut used);
        let mut seen = FxHashSet::default();
        let mut ordered = Vec::new();
        collect_own_locals_ordered(&body.0, &mut seen, &mut ordered);
        let mut next_index = 1usize;
        for local in ordered {
            let mut inner = local.0.lock();
            if inner.0.is_none() {
                loop {
                    let candidate = format!("v{next_index}");
                    next_index += 1;
                    if used.insert(candidate.clone()) {
                        inner.set_counted_name(candidate, "v");
                        break;
                    }
                }
            }
        }
    }

    fn visit_function(
        body: &mut Block,
        parameters: &[RcLocal],
        enclosing: &FxHashSet<RcLocal>,
        sharing: Sharing,
    ) {
        if own_locals_exceed_limit(&body.0, parameters.len()) {
            let upvalues: Vec<RcLocal> = enclosing.iter().cloned().collect();
            strip_own_declarations(body, true);
            coalesce_generated_locals_in_function_ex(
                body,
                &FxHashSet::default(),
                parameters,
                &upvalues,
                sharing,
                true,
            );
            let taken = std::mem::take(body);
            let wrapped = triomphe::Arc::new(parking_lot::Mutex::new(taken));
            crate::local_declarations::LocalDeclarer::default().declare_locals(
                triomphe::Arc::clone(&wrapped),
                upvalues.iter().chain(parameters),
            );
            *body = triomphe::Arc::try_unwrap(wrapped).unwrap().into_inner();
            // Refill synthetic names cleared before coalescing so huge functions
            // that exceed `refine_final_names` budgets never fall back to `UNNAMED_<hash>`.
            name_unnamed_own_locals(body, parameters, enclosing);
        }
        if own_locals_exceed_limit(&body.0, parameters.len())
            && color_over_limit_function_cfg(body, parameters, enclosing, sharing)
        {
            let upvalues: Vec<RcLocal> = enclosing.iter().cloned().collect();
            let taken = std::mem::take(body);
            let wrapped = triomphe::Arc::new(parking_lot::Mutex::new(taken));
            crate::local_declarations::LocalDeclarer::default().declare_locals(
                triomphe::Arc::clone(&wrapped),
                upvalues.iter().chain(parameters),
            );
            *body = triomphe::Arc::try_unwrap(wrapped).unwrap().into_inner();
            name_unnamed_own_locals(body, parameters, enclosing);
        }
        let mut child_enclosing = enclosing.clone();
        child_enclosing.extend(parameters.iter().cloned());
        collect_own_locals(&body.0, &mut child_enclosing);
        for_each_closure(body, &mut |function| {
            let params = function.parameters.clone();
            visit_function(&mut function.body, &params, &child_enclosing, sharing);
        });
    }

    visit_function(block, &[], &FxHashSet::default(), sharing);
}

#[derive(Default)]
struct CfgNode {
    reads: Vec<u16>,
    defs: Vec<u16>,
    succs: Vec<usize>,
    empty_decl_id: Option<usize>,
}

#[derive(Clone)]
struct DispatchInfo {
    sel: RcLocal,
    bounds: Option<(i64, i64)>,
    arms: FxHashMap<i64, usize>,
    else_entry: Option<usize>,
    after_while: usize,
    cond_node: usize,
}

impl DispatchInfo {
    fn resolve(&self, value: i64) -> usize {
        if let Some((lo, hi)) = self.bounds
            && (value < lo || value > hi)
        {
            return self.after_while;
        }
        if let Some(&target) = self.arms.get(&value) {
            return target;
        }
        self.else_entry.unwrap_or(self.cond_node)
    }
}

fn as_exact_int(value: &RValue) -> Option<i64> {
    match value {
        RValue::Literal(crate::Literal::Number(n))
            if n.is_finite() && n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n < (i64::MAX as f64) =>
        {
            Some(*n as i64)
        }
        RValue::Unary(u) if u.operation == crate::UnaryOperation::Negate => {
            as_exact_int(&u.value).and_then(i64::checked_neg)
        }
        _ => None,
    }
}

fn match_local_eq_int(cond: &RValue) -> Option<(RcLocal, i64)> {
    let RValue::Binary(bin) = cond else { return None };
    if bin.operation != crate::BinaryOperation::Equal {
        return None;
    }
    if let (RValue::Local(local), Some(k)) = (bin.left.as_ref(), as_exact_int(&bin.right)) {
        return Some((local.clone(), k));
    }
    if let (Some(k), RValue::Local(local)) = (as_exact_int(&bin.left), bin.right.as_ref()) {
        return Some((local.clone(), k));
    }
    None
}

fn match_while_range_bounds(cond: &RValue) -> Option<(RcLocal, Option<(i64, i64)>)> {
    if let RValue::Binary(b) = cond {
        if b.operation == crate::BinaryOperation::And {
            let extract = |expr: &RValue| -> Option<(RcLocal, bool, i64)> {
                let RValue::Binary(b) = expr else { return None };
                match (b.left.as_ref(), b.operation, b.right.as_ref()) {
                    (RValue::Local(l), crate::BinaryOperation::GreaterThanOrEqual, r) => Some((l.clone(), true, as_exact_int(r)?)),
                    (RValue::Local(l), crate::BinaryOperation::GreaterThan, r) => Some((l.clone(), true, as_exact_int(r)?.checked_add(1)?)),
                    (RValue::Local(l), crate::BinaryOperation::LessThanOrEqual, r) => Some((l.clone(), false, as_exact_int(r)?)),
                    (RValue::Local(l), crate::BinaryOperation::LessThan, r) => Some((l.clone(), false, as_exact_int(r)?.checked_sub(1)?)),
                    (l, crate::BinaryOperation::LessThanOrEqual, RValue::Local(r)) => Some((r.clone(), true, as_exact_int(l)?)),
                    (l, crate::BinaryOperation::LessThan, RValue::Local(r)) => Some((r.clone(), true, as_exact_int(l)?.checked_add(1)?)),
                    (l, crate::BinaryOperation::GreaterThanOrEqual, RValue::Local(r)) => Some((r.clone(), false, as_exact_int(l)?)),
                    (l, crate::BinaryOperation::GreaterThan, RValue::Local(r)) => Some((r.clone(), false, as_exact_int(l)?.checked_sub(1)?)),
                    _ => None,
                }
            };
            let (l1, is_lo1, v1) = extract(&b.left)?;
            let (l2, is_lo2, v2) = extract(&b.right)?;
            if l1 != l2 || is_lo1 == is_lo2 {
                return None;
            }
            let (lo, hi) = if is_lo1 { (v1, v2) } else { (v2, v1) };
            return Some((l1, Some((lo, hi))));
        }
        return match (b.left.as_ref(), b.operation, b.right.as_ref()) {
            (RValue::Local(l), crate::BinaryOperation::GreaterThanOrEqual, r) => Some((l.clone(), Some((as_exact_int(r)?, i64::MAX)))),
            (RValue::Local(l), crate::BinaryOperation::GreaterThan, r) => Some((l.clone(), Some((as_exact_int(r)?.checked_add(1)?, i64::MAX)))),
            (RValue::Local(l), crate::BinaryOperation::LessThanOrEqual, r) => Some((l.clone(), Some((i64::MIN, as_exact_int(r)?)))),
            (RValue::Local(l), crate::BinaryOperation::LessThan, r) => Some((l.clone(), Some((i64::MIN, as_exact_int(r)?.checked_sub(1)?)))),
            (RValue::Local(l), crate::BinaryOperation::NotEqual, r) => {
                let _ = as_exact_int(r)?;
                Some((l.clone(), None))
            }
            (l, crate::BinaryOperation::NotEqual, RValue::Local(r)) => {
                let _ = as_exact_int(l)?;
                Some((r.clone(), None))
            }
            _ => None,
        };
    }
    if let RValue::Local(l) = cond {
        return Some((l.clone(), None));
    }
    None
}

fn flatten_selector_if_chain(
    block: &Block,
    expected_sel: Option<&RcLocal>,
) -> Option<(RcLocal, Vec<(i64, triomphe::Arc<parking_lot::Mutex<Block>>)>, Option<triomphe::Arc<parking_lot::Mutex<Block>>>)> {
    let mut single_if = None;
    for stmt in &block.0 {
        match stmt {
            Statement::Empty(_) | Statement::Comment(_) => {}
            Statement::Assign(a) if a.prefix && a.right.is_empty() => {}
            Statement::If(node) if single_if.is_none() => single_if = Some(node.clone()),
            _ => return None,
        }
    }
    let mut current = single_if?;
    let mut sel: Option<RcLocal> = expected_sel.cloned();
    let mut seen = FxHashSet::default();
    let mut arms = Vec::new();
    let else_block;
    loop {
        let (cond_sel, key) = match_local_eq_int(&current.condition)?;
        if let Some(ref existing) = sel {
            if *existing != cond_sel {
                return None;
            }
        } else {
            sel = Some(cond_sel);
        }
        if !seen.insert(key) {
            return None;
        }
        arms.push((key, triomphe::Arc::clone(&current.then_block)));
        let next_if = {
            let guard = current.else_block.lock();
            let mut found = None;
            let mut count = 0usize;
            for stmt in &guard.0 {
                match stmt {
                    Statement::Empty(_) | Statement::Comment(_) => {}
                    Statement::If(node) => {
                        found = Some(node.clone());
                        count += 1;
                    }
                    _ => count += 1,
                }
            }
            if count == 0 {
                else_block = None;
                break;
            }
            if count == 1 && found.is_some() {
                found
            } else {
                else_block = Some(triomphe::Arc::clone(&current.else_block));
                break;
            }
        };
        current = next_if?;
    }
    if arms.len() < 2 {
        return None;
    }
    Some((sel?, arms, else_block))
}

fn match_const_sel_assign(stmt: &Statement, sel: &RcLocal) -> Option<i64> {
    let Statement::Assign(assign) = stmt else { return None };
    if assign.compound || assign.left.len() != 1 || assign.right.len() != 1 {
        return None;
    }
    if assign.left[0].as_local() != Some(sel) {
        return None;
    }
    as_exact_int(&assign.right[0])
}

/// Exact backward AST-CFG liveness and greedy graph coloring fallback, run only
/// when a structured function still declares more than [`LOCAL_LIMIT`] locals
/// after lexical interval coalescing. Keeps captured, parameter, enclosing,
/// preserved, and loop-control bindings separate, routes constant selector
/// edges inside structured state-machine `while` loops directly to their target
/// arm, and materializes `v = nil` for any coalesced empty `local v` that is
/// live-out so uninitialized `nil` semantics stay exact even across loops.
fn color_over_limit_function_cfg(
    body: &mut Block,
    parameters: &[RcLocal],
    enclosing: &FxHashSet<RcLocal>,
    sharing: Sharing,
) -> bool {
    const MAX_VARS: usize = 4096;
    const MAX_NODES: usize = 131_072;

    let mut blocked: FxHashSet<RcLocal> = enclosing.clone();
    blocked.extend(parameters.iter().cloned());
    let mut captured = FxHashSet::default();
    let mut all_locals = Vec::new();
    let mut seen_locals = FxHashSet::default();

    fn scan_block(
        block: &Block,
        blocked: &mut FxHashSet<RcLocal>,
        captured: &mut FxHashSet<RcLocal>,
        seen: &mut FxHashSet<RcLocal>,
        all: &mut Vec<RcLocal>,
    ) -> bool {
        fn record(local: &RcLocal, seen: &mut FxHashSet<RcLocal>, all: &mut Vec<RcLocal>) {
            if seen.insert(local.clone()) {
                all.push(local.clone());
            }
        }
        for stmt in &block.0 {
            if matches!(
                stmt,
                Statement::Goto(_)
                    | Statement::Label(_)
                    | Statement::NumForInit(_)
                    | Statement::NumForNext(_)
                    | Statement::GenericForInit(_)
                    | Statement::GenericForNext(_)
            ) {
                return false;
            }
            collect_statement_captures(stmt, captured);
            match stmt {
                Statement::If(node) => {
                    node.condition.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    if !scan_block(&node.then_block.lock(), blocked, captured, seen, all)
                        || !scan_block(&node.else_block.lock(), blocked, captured, seen, all)
                    {
                        return false;
                    }
                }
                Statement::While(node) => {
                    node.condition.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    if !scan_block(&node.block.lock(), blocked, captured, seen, all) {
                        return false;
                    }
                }
                Statement::Repeat(node) => {
                    node.condition.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    if !scan_block(&node.block.lock(), blocked, captured, seen, all) {
                        return false;
                    }
                }
                Statement::NumericFor(node) => {
                    node.initial.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    node.limit.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    node.step.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    blocked.insert(node.counter.clone());
                    if !scan_block(&node.block.lock(), blocked, captured, seen, all) {
                        return false;
                    }
                }
                Statement::GenericFor(node) => {
                    for rv in &node.right {
                        rv.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    }
                    blocked.extend(node.res_locals.iter().cloned());
                    if !scan_block(&node.block.lock(), blocked, captured, seen, all) {
                        return false;
                    }
                }
                _ => {
                    stmt.visit_local_reads(&mut |l| { record(l, seen, all); true });
                    stmt.visit_local_writes(&mut |l| { record(l, seen, all); true });
                }
            }
        }
        true
    }

    if !scan_block(body, &mut blocked, &mut captured, &mut seen_locals, &mut all_locals) {
        return false;
    }
    blocked.extend(captured.iter().cloned());

    let mut vars = Vec::new();
    let mut var_index: FxHashMap<RcLocal, usize> = FxHashMap::default();
    let mut palette_keys: Vec<Option<String>> = Vec::new();
    for local in all_locals {
        if blocked.contains(&local) || local.preserve_binding() {
            continue;
        }
        let palette = {
            let inner = local.0.lock();
            if inner.4.conditional_result || inner.4.parameter {
                continue;
            }
            if let Some(name) = inner.source_name() {
                if sharing < Sharing::Eager
                    || !inner.2.iter().all(|b| matches!(b.origin, crate::BindingOrigin::DebugLocal { .. }))
                {
                    continue;
                }
                if sharing == Sharing::AnyName { None } else { Some(name.to_owned()) }
            } else {
                None
            }
        };
        let idx = vars.len();
        if idx >= MAX_VARS {
            return false;
        }
        var_index.insert(local.clone(), idx);
        vars.push(local);
        palette_keys.push(palette);
    }
    let nvars = vars.len();
    if nvars <= 1 {
        return false;
    }
    let words = nvars.div_ceil(64);

    struct Builder<'a> {
        facts_left: usize,
        var_index: &'a FxHashMap<RcLocal, usize>,
        captured: &'a FxHashSet<RcLocal>,
        nodes: Vec<CfgNode>,
        dispatch_by_cond: FxHashMap<usize, DispatchInfo>,
        next_empty_decl: usize,
        overflow: bool,
    }

    impl<'a> Builder<'a> {
        fn new_node(&mut self, succs: Vec<usize>) -> usize {
            if self.nodes.len() >= MAX_NODES {
                self.overflow = true;
                return 0;
            }
            let id = self.nodes.len();
            self.nodes.push(CfgNode {
                reads: Vec::new(),
                defs: Vec::new(),
                succs,
                empty_decl_id: None,
            });
            id
        }

        fn set_read(&mut self, nid: usize, local: &RcLocal) {
            if let Some(&vi) = self.var_index.get(local) {
                if self.facts_left == 0 {
                    self.overflow = true;
                    return;
                }
                self.facts_left -= 1;
                self.nodes[nid].reads.push(vi as u16);
            }
        }

        fn set_def(&mut self, nid: usize, local: &RcLocal) {
            if let Some(&vi) = self.var_index.get(local) {
                if self.facts_left == 0 {
                    self.overflow = true;
                    return;
                }
                self.facts_left -= 1;
                self.nodes[nid].defs.push(vi as u16);
            }
        }

        fn build_rvalue_reads(&mut self, nid: usize, rv: &RValue) {
            rv.visit_local_reads(&mut |l| {
                self.set_read(nid, l);
                true
            });
        }

        fn build_block(
            &mut self,
            block: &Block,
            mut next: usize,
            break_t: Option<usize>,
            cont_t: Option<usize>,
        ) -> usize {
            for stmt in block.0.iter().rev() {
                if self.overflow {
                    return 0;
                }
                next = self.build_stmt(stmt, next, break_t, cont_t);
            }
            next
        }

        fn build_stmt(
            &mut self,
            stmt: &Statement,
            next: usize,
            break_t: Option<usize>,
            cont_t: Option<usize>,
        ) -> usize {
            match stmt {
                Statement::Empty(_) | Statement::Comment(_) => next,
                Statement::Break(_) => break_t.unwrap_or(next),
                Statement::Continue(_) => cont_t.unwrap_or(next),
                Statement::Return(_) => {
                    let nid = self.new_node(Vec::new());
                    stmt.visit_local_reads(&mut |l| { self.set_read(nid, l); true });
                    nid
                }
                Statement::If(node) => {
                    let then_entry = self.build_block(&node.then_block.lock(), next, break_t, cont_t);
                    let else_entry = self.build_block(&node.else_block.lock(), next, break_t, cont_t);
                    let nid = self.new_node(vec![then_entry, else_entry]);
                    self.build_rvalue_reads(nid, &node.condition);
                    nid
                }
                Statement::While(node) => {
                    let bounds_match = match_while_range_bounds(&node.condition).or_else(|| {
                        matches!(node.condition, RValue::Literal(crate::Literal::Boolean(true)))
                            .then_some(())
                            .and_then(|()| None)
                    });
                    let expected = bounds_match.as_ref().map(|(s, _)| s);
                    let chain = if bounds_match.is_some()
                        || matches!(node.condition, RValue::Literal(crate::Literal::Boolean(true)))
                    {
                        flatten_selector_if_chain(&node.block.lock(), expected)
                            .filter(|(sel, _, _)| !self.captured.contains(sel))
                    } else {
                        None
                    };
                    if let Some((sel, arms, else_blk)) = chain {
                        let cond_node = self.new_node(Vec::new());
                        self.build_rvalue_reads(cond_node, &node.condition);
                        self.set_read(cond_node, &sel);
                        let mut arm_map = FxHashMap::default();
                        let mut arm_entries = Vec::with_capacity(arms.len());
                        for (key, _) in &arms {
                            let ae = self.new_node(Vec::new());
                            arm_map.insert(*key, ae);
                            arm_entries.push(ae);
                        }
                        let else_entry = else_blk.as_ref().map(|_| self.new_node(Vec::new()));
                        let info = DispatchInfo {
                            sel,
                            bounds: bounds_match.and_then(|(_, b)| b),
                            arms: arm_map,
                            else_entry,
                            after_while: next,
                            cond_node,
                        };
                        self.dispatch_by_cond.insert(cond_node, info);
                        let mut cond_succs = arm_entries.clone();
                        if let Some(ee) = else_entry {
                            cond_succs.push(ee);
                        }
                        cond_succs.push(next);
                        self.nodes[cond_node].succs = cond_succs;
                        for ((_, blk), ae) in arms.into_iter().zip(arm_entries) {
                            let entry = self.build_block(&blk.lock(), cond_node, Some(next), Some(cond_node));
                            self.nodes[ae].succs.push(entry);
                        }
                        if let (Some(blk), Some(ee)) = (else_blk, else_entry) {
                            let entry = self.build_block(&blk.lock(), cond_node, Some(next), Some(cond_node));
                            self.nodes[ee].succs.push(entry);
                        }
                        cond_node
                    } else {
                        let cond_node = self.new_node(Vec::new());
                        self.build_rvalue_reads(cond_node, &node.condition);
                        let body_entry = self.build_block(&node.block.lock(), cond_node, Some(next), Some(cond_node));
                        self.nodes[cond_node].succs = vec![body_entry, next];
                        cond_node
                    }
                }
                Statement::Repeat(node) => {
                    let is_one_shot = matches!(node.condition, RValue::Literal(crate::Literal::Boolean(true)));
                    let cond_node = self.new_node(vec![next]);
                    self.build_rvalue_reads(cond_node, &node.condition);
                    let body_entry = self.build_block(&node.block.lock(), cond_node, Some(next), Some(cond_node));
                    if !is_one_shot {
                        self.nodes[cond_node].succs.push(body_entry);
                    }
                    body_entry
                }
                Statement::NumericFor(node) => {
                    let hdr = self.new_node(Vec::new());
                    let body_entry = self.build_block(&node.block.lock(), hdr, Some(next), Some(hdr));
                    self.nodes[hdr].succs = vec![body_entry, next];
                    let init = self.new_node(vec![hdr]);
                    self.build_rvalue_reads(init, &node.initial);
                    self.build_rvalue_reads(init, &node.limit);
                    self.build_rvalue_reads(init, &node.step);
                    init
                }
                Statement::GenericFor(node) => {
                    let hdr = self.new_node(Vec::new());
                    let body_entry = self.build_block(&node.block.lock(), hdr, Some(next), Some(hdr));
                    self.nodes[hdr].succs = vec![body_entry, next];
                    let init = self.new_node(vec![hdr]);
                    for rv in &node.right {
                        self.build_rvalue_reads(init, rv);
                    }
                    init
                }
                Statement::Assign(assign) => {
                    let target = self
                        .dispatch_by_cond
                        .get(&next)
                        .and_then(|info| match_const_sel_assign(stmt, &info.sel).map(|k| info.resolve(k)))
                        .unwrap_or(next);
                    let nid = self.new_node(vec![target]);
                    stmt.visit_local_reads(&mut |l| { self.set_read(nid, l); true });
                    for left in &assign.left {
                        if let Some(local) = left.as_local() {
                            self.set_def(nid, local);
                        }
                    }
                    if assign.prefix && assign.right.is_empty() {
                        let did = self.next_empty_decl;
                        self.next_empty_decl += 1;
                        self.nodes[nid].empty_decl_id = Some(did);
                    }
                    nid
                }
                _ => {
                    let nid = self.new_node(vec![next]);
                    stmt.visit_local_reads(&mut |l| { self.set_read(nid, l); true });
                    nid
                }
            }
        }
    }

    let mut builder = Builder {
        // At most eight MiB of packed read/write indices before Vec slack.
        facts_left: 4 * 1024 * 1024,
        var_index: &var_index,
        captured: &captured,
        nodes: Vec::new(),
        dispatch_by_cond: FxHashMap::default(),
        next_empty_decl: 0,
        overflow: false,
    };
    let exit_node = builder.new_node(Vec::new());
    builder.build_block(body, exit_node, None, None);
    if builder.overflow || builder.nodes.is_empty() {
        return false;
    }

    let Some(interference::Interference { adjacency: adj, live_resets: empty_decl_live }) =
        interference::build(&builder.nodes, nvars) else {
        crate::telemetry::count("coalescing_graph_budget", 1);
        return false;
    };
    drop(builder);

    let mut order: Vec<usize> = (0..nvars).collect();
    let degrees: Vec<u32> = (0..nvars)
        .map(|u| adj[u * words..(u + 1) * words].iter().map(|w| w.count_ones()).sum())
        .collect();
    order.sort_by(|&a, &b| degrees[b].cmp(&degrees[a]).then_with(|| vars[a].stable_id().cmp(&vars[b].stable_id())));

    let mut color_of = vec![usize::MAX; nvars];
    let mut color_palette: Vec<Option<String>> = Vec::new();
    let mut color_rep: Vec<RcLocal> = Vec::new();
    let mut used_colors = Vec::new();
    for u in order {
        used_colors.clear();
        let uoff = u * words;
        for w in 0..words {
            let mut m = adj[uoff + w];
            while m != 0 {
                let b = m.trailing_zeros() as usize;
                m &= m - 1;
                let c = color_of[w * 64 + b];
                if c != usize::MAX {
                    used_colors.push(c);
                }
            }
        }
        let wanted = &palette_keys[u];
        let chosen = (0..color_rep.len()).find(|c| &color_palette[*c] == wanted && !used_colors.contains(c));
        color_of[u] = chosen.unwrap_or_else(|| {
            color_palette.push(wanted.clone());
            color_rep.push(vars[u].clone());
            color_rep.len() - 1
        });
    }
    if color_rep.len() >= nvars {
        return false;
    }

    // An empty `local v` some path reads is a store of nil: it may share its
    // slot now, or be all that stands above a loop its value goes round.
    let mut cursor = 0usize;
    fn materialize_live_empty_decls(
        block: &mut Block,
        cursor: &mut usize,
        empty_decl_live: &FxHashMap<usize, Vec<u16>>,
        var_index: &FxHashMap<RcLocal, usize>,
    ) {
        for stmt in block.0.iter_mut().rev() {
            match stmt {
                Statement::Empty(_) | Statement::Comment(_) | Statement::Break(_) | Statement::Continue(_) | Statement::Return(_) => {}
                Statement::If(node) => {
                    materialize_live_empty_decls(&mut node.then_block.lock(), cursor, empty_decl_live, var_index);
                    materialize_live_empty_decls(&mut node.else_block.lock(), cursor, empty_decl_live, var_index);
                }
                Statement::While(node) => {
                    materialize_live_empty_decls(&mut node.block.lock(), cursor, empty_decl_live, var_index);
                }
                Statement::Repeat(node) => {
                    materialize_live_empty_decls(&mut node.block.lock(), cursor, empty_decl_live, var_index);
                }
                Statement::NumericFor(node) => {
                    materialize_live_empty_decls(&mut node.block.lock(), cursor, empty_decl_live, var_index);
                }
                Statement::GenericFor(node) => {
                    materialize_live_empty_decls(&mut node.block.lock(), cursor, empty_decl_live, var_index);
                }
                Statement::Assign(assign) if assign.prefix && assign.right.is_empty() => {
                    let did = *cursor;
                    *cursor += 1;
                    if let Some(live) = empty_decl_live.get(&did) {
                        let mut keep_left = Vec::new();
                        for left in &assign.left {
                            if let Some(local) = left.as_local()
                                && let Some(&vi) = var_index.get(local)
                                && live.contains(&(vi as u16))
                            {
                                keep_left.push(left.clone());
                            }
                        }
                        if !keep_left.is_empty() {
                            let n = keep_left.len();
                            assign.prefix = false;
                            assign.left = keep_left;
                            assign.right = vec![crate::Literal::Nil.into(); n];
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if !empty_decl_live.is_empty() {
        materialize_live_empty_decls(body, &mut cursor, &empty_decl_live, &var_index);
    }

    let mut replacements = FxHashMap::default();
    let mut mixed = Vec::new();
    for (u, local) in vars.iter().enumerate() {
        let rep = &color_rep[color_of[u]];
        if local != rep {
            replacements.insert(local.clone(), rep.clone());
            if sharing == Sharing::AnyName && !mixed.contains(rep) {
                mixed.push(rep.clone());
            }
        }
    }
    if replacements.is_empty() {
        return false;
    }
    strip_declarations(body, true, &|local, _| captured.contains(local));
    crate::replace_locals::replace_locals(body, &replacements);
    for local in mixed {
        local.0.lock().0 = None;
    }
    true
}

/// Scopes the declarations of every function over Luau's local limit with
/// `do ... end`, the way the source did before the output flattened its `do`
/// blocks (`do local u = i; local function c() ... end; t[i] = c end`): each
/// run of statements from a declaration to the last statement using what the
/// run declares, unless the run already ends its block.
// shortcut: runs are found by rescanning from each declaration, quadratic in
// a block of long-lived declarations; only functions over the limit pay it.
pub fn scope_declarations_over_limit(block: &mut Block) {
    scope_function(block, 0);
}

fn scope_function(body: &mut Block, parameters: usize) {
    // The function's own block first; nested blocks only if that is not enough.
    if own_locals_exceed_limit(&body.0, parameters) {
        // Every run no longer than the least length that is enough: short
        // `do` blocks around short-lived locals read as the source's own,
        // one around most of a function does not.
        for longest in [4, 8, 16, 32, 64, usize::MAX] {
            let mut scoped = body.clone();
            scope_runs(&mut scoped, None, longest);
            if longest == usize::MAX || !own_locals_exceed_limit(&scoped.0, parameters) {
                *body = scoped;
                break;
            }
        }
        if own_locals_exceed_limit(&body.0, parameters) {
            scope_nested_runs(body);
            if own_locals_exceed_limit(&body.0, parameters) {
                pressure_scopes::recover(body, parameters);
            }
        }
    }
    for_each_closure(body, &mut |function| {
        let parameters = function.parameters.len();
        scope_function(&mut function.body, parameters);
    });
}

/// [`declared_locals_exceed_limit`] for one function, its closures apart.
fn own_locals_exceed_limit(statements: &[Statement], mut active: usize) -> bool {
    active > LOCAL_LIMIT || statements.iter().any(|statement| {
        let nested = match statement {
            Statement::Assign(assign) if assign.prefix => {
                active += assign.left.len();
                false
            }
            Statement::If(node) => own_locals_exceed_limit(&node.then_block.lock().0, active)
                || own_locals_exceed_limit(&node.else_block.lock().0, active),
            Statement::While(node) => own_locals_exceed_limit(&node.block.lock().0, active),
            Statement::Repeat(node) => own_locals_exceed_limit(&node.block.lock().0, active),
            Statement::NumericFor(node) => own_locals_exceed_limit(&node.block.lock().0, active + 1),
            Statement::GenericFor(node) => own_locals_exceed_limit(&node.block.lock().0, active + node.res_locals.len()),
            _ => false,
        };
        nested || active > LOCAL_LIMIT
    })
}

/// Every closure of the function `body` belongs to, nested blocks included.
fn for_each_closure(body: &mut Block, visit: &mut impl FnMut(&mut crate::Function)) {
    for statement in &mut body.0 {
        statement.traverse_rvalues(&mut |value| {
            if let RValue::Closure(closure) = value {
                visit(&mut closure.function.lock());
            }
        });
        for_each_nested_block(statement, &mut |block| for_each_closure(block, visit));
    }
}

fn for_each_nested_block(statement: &mut Statement, visit: &mut impl FnMut(&mut Block)) {
    match statement {
        Statement::If(node) => {
            visit(&mut node.then_block.lock());
            visit(&mut node.else_block.lock());
        }
        Statement::While(node) => visit(&mut node.block.lock()),
        Statement::Repeat(node) => visit(&mut node.block.lock()),
        Statement::NumericFor(node) => visit(&mut node.block.lock()),
        Statement::GenericFor(node) => visit(&mut node.block.lock()),
        _ => {}
    }
}

/// Every local `statement` reads or writes, its nested blocks and closures
/// included. A closure names in its body what it captures: a call that a
/// de-inliner put there may be in no list of its captures yet.
fn for_each_reference(statement: &Statement, visit: &mut dyn FnMut(&RcLocal)) {
    statement.visit_local_reads(&mut |local| { visit(local); true });
    statement.visit_local_writes(&mut |local| { visit(local); true });
    statement.traverse_rvalues_ref(&mut |value| {
        if let RValue::Closure(closure) = value {
            closure.function.lock().body.0.iter().for_each(|statement| for_each_reference(statement, visit));
        }
    });
    let mut block = |block: &Block| block.0.iter().for_each(|statement| for_each_reference(statement, visit));
    match statement {
        Statement::If(node) => {
            block(&node.then_block.lock());
            block(&node.else_block.lock());
        }
        Statement::While(node) => block(&node.block.lock()),
        Statement::Repeat(node) => block(&node.block.lock()),
        Statement::NumericFor(node) => block(&node.block.lock()),
        Statement::GenericFor(node) => block(&node.block.lock()),
        _ => {}
    }
}

/// [`scope_runs`] in every block nested in `block`, closures apart.
fn scope_nested_runs(block: &mut Block) {
    for statement in &mut block.0 {
        if let Statement::Repeat(node) = statement {
            let mut body = node.block.lock();
            scope_runs(&mut body, Some(&node.condition), usize::MAX);
            scope_nested_runs(&mut body);
        } else {
            for_each_nested_block(statement, &mut |block| {
                scope_runs(block, None, usize::MAX);
                scope_nested_runs(block);
            });
        }
    }
}

/// Wraps the runs of `block` no longer than `longest` statements in scopes.
/// `trailing` reads after the block's last statement (a `repeat` condition).
fn scope_runs(block: &mut Block, trailing: Option<&RValue>, longest: usize) {
    let count = block.0.len();
    let mut last_use = FxHashMap::<RcLocal, usize>::default();
    for (index, statement) in block.0.iter().enumerate() {
        for_each_reference(statement, &mut |local| { last_use.insert(local.clone(), index); });
    }
    if let Some(condition) = trailing {
        condition.visit_local_reads(&mut |local| { last_use.insert(local.clone(), count); true });
    }
    let declared_until = |statement: &Statement| match statement {
        Statement::Assign(assign) if assign.prefix => assign.left.iter()
            .filter_map(|left| left.as_local())
            .filter_map(|local| last_use.get(local).copied())
            .max(),
        _ => None,
    };
    let mut runs = Vec::new();
    let mut index = 0;
    while index < count {
        let Some(mut end) = declared_until(&block.0[index]) else {
            index += 1;
            continue;
        };
        let start = index;
        let mut next = start;
        while next < end && end + 1 < count {
            next += 1;
            end = end.max(declared_until(&block.0[next]).unwrap_or(next));
        }
        if end + 1 < count && end - start < longest && !block.0[start..=end].iter().any(jumps) {
            runs.push(start..end + 1);
            index = end + 1;
        } else {
            // A run reaching the block's end (`local M = {}` returned last)
            // can still hold runs of its own.
            index += 1;
        }
    }
    if !runs.is_empty() {
        let mut runs = runs.into_iter().peekable();
        let mut scoped = Vec::with_capacity(count);
        let mut body = Vec::new();
        for (index, statement) in std::mem::take(&mut block.0).into_iter().enumerate() {
            let Some(run) = runs.peek().filter(|run| run.contains(&index)) else {
                scoped.push(statement);
                continue;
            };
            body.push(statement);
            if index + 1 == run.end {
                runs.next();
                let scope = crate::If::new(crate::Literal::Boolean(true).into(), Block(std::mem::take(&mut body)), Block::default());
                scoped.push(scope.into());
            }
        }
        block.0 = scoped;
    }
}

/// Whether control can leave `statement` for a label: a scope would hide it.
fn jumps(statement: &Statement) -> bool {
    matches!(statement, Statement::Goto(_) | Statement::Label(_))
        || match statement {
            Statement::If(node) => node.then_block.lock().0.iter().any(jumps) || node.else_block.lock().0.iter().any(jumps),
            Statement::While(node) => node.block.lock().0.iter().any(jumps),
            Statement::Repeat(node) => node.block.lock().0.iter().any(jumps),
            Statement::NumericFor(node) => node.block.lock().0.iter().any(jumps),
            Statement::GenericFor(node) => node.block.lock().0.iter().any(jumps),
            _ => false,
        }
}

/// A temporary later passes fold into its one use, which a storage slot
/// shared with other temporaries would forbid, leaving one local reassigned
/// throughout (`Players = game:GetService("ReplicatedStorage")`): a value
/// the very next statement reads (`t = game:GetService("X"); services.X =
/// t`), or a table built by stores into it and then read once (`t = {...};
/// t.X = x; ...; Services = t`).
fn folds_into_its_use(info: &LocalInfo) -> bool {
    match info.occurrences.as_slice() {
        [definition, use_] if use_.position == definition.position + 1 => {
            definition.written && !definition.read && use_.read && !use_.written
                && use_.branches == definition.branches
        }
        [definition, stores @ .., use_] => {
            definition.builds_table && !definition.read
                && stores.iter().all(|store| store.stores_into && store.branches == definition.branches)
                && use_.read && !use_.written && use_.branches == definition.branches
        }
        _ => false,
    }
}

/// The locals written between a table and the stores of the items it has
/// room for, or the fields its template names: `{ a, if c then b else d }`.
/// And the table: stored into a variable of other values it is no
/// constructor any more that an open list could join.
fn constructor_operands(block: &Block, kept: &mut FxHashSet<RcLocal>) {
    fn written(statement: &Statement, kept: &mut FxHashSet<RcLocal>) {
        statement.visit_local_writes(&mut |local| { kept.insert(local.clone()); true });
        crate::functions::child_blocks(statement, &mut |child| child.0.iter().for_each(|inner| written(inner, kept)));
    }
    let regions = crate::rebuild_table_literals::ConstructorRegions::of(&block.0);
    for (index, statement) in block.0.iter().enumerate() {
        if regions.joins(index, index + 1) || regions.joins(index + 1, index + 1) && crate::rebuild_table_literals::waits_for_fields(statement) {
            written(statement, kept);
        }
        crate::functions::child_blocks(statement, &mut |child| constructor_operands(child, kept));
    }
}

/// The replacements, and the slots that took locals of other names.
fn coalesce_values(
    values: Vec<LocalInfo>,
    sharing: Sharing,
    allow_branch_ancestor: bool,
) -> (FxHashMap<RcLocal, RcLocal>, Vec<RcLocal>) {
    let mut scopes: FxHashMap<(ScopeKey, Option<String>), ScopeGroups> = FxHashMap::default();
    let mut replacements = FxHashMap::default();
    let mut mixed = Vec::new();
    for info in values {
        if info.blocked || (sharing < Sharing::Eager && folds_into_its_use(&info)) { continue; }
        let Some(spelling) = storage_spelling(&info.local, sharing) else { continue; };
        let spelling = if sharing == Sharing::AnyName { None } else { spelling };
        let ready = if info.occurrences.iter().any(|occurrence|
            occurrence.position == info.first && occurrence.branches == info.branch_scope)
        { info.last + usize::from(sharing < Sharing::Eager) } else { 0 };
        let info_loop_carried = !info.loop_scope.is_empty() && is_loop_carried(&info);
        let min_depth = if allow_branch_ancestor && !info_loop_carried {
            0
        } else {
            info.branch_scope.len()
        };
        let mut chosen_key: Option<(ScopeKey, Option<String>)> = None;
        let mut selected = None;
        for depth in (min_depth..=info.branch_scope.len()).rev() {
            let is_ancestor = depth < info.branch_scope.len();
            let key = ((info.loop_scope.clone(), info.branch_scope[..depth].to_vec()), spelling.clone());
            let Some(scope) = scopes.get_mut(&key) else { continue; };
            let mut start = 0;
            while let Some(index) = scope.available.first_ready(start, info.first) {
                let group = &mut scope.groups[index];
                if !is_ancestor {
                    group.members.retain(|member| member.last >= info.first);
                }
                if can_join_group(group, &info, sharing, is_ancestor) {
                    chosen_key = Some(key);
                    selected = Some(index);
                    break;
                }
                start = index + 1;
            }
            if selected.is_some() {
                break;
            }
        }
        if let (Some(key), Some(index)) = (chosen_key, selected) {
            let is_ancestor = key.0 .1.len() < info.branch_scope.len();
            let scope = scopes.get_mut(&key).unwrap();
            let group = &mut scope.groups[index];
            if sharing == Sharing::AnyName
                && storage_spelling(&info.local, sharing) != storage_spelling(&group.representative.local, sharing)
                && !mixed.contains(&group.representative.local)
            {
                mixed.push(group.representative.local.clone());
            }
            replacements.insert(info.local.clone(), group.representative.local.clone());
            group.members.push(info);
            let upd_ready = if is_ancestor { 0 } else { ready };
            let cur_ready = scope.available.minimum[scope.available.size + index];
            scope.available.set(index, if is_ancestor { cur_ready.min(upd_ready) } else { upd_ready.max(cur_ready) });
        } else {
            let scope = scopes.entry(((info.loop_scope.clone(), info.branch_scope.clone()), spelling)).or_default();
            scope.groups.push(CoalesceGroup { representative: info.clone(), members: vec![info] });
            scope.available.push(ready);
        }
    }
    (replacements, mixed)
}

fn can_join_group(group: &CoalesceGroup, info: &LocalInfo, sharing: Sharing, is_ancestor: bool) -> bool {
    !group.representative.blocked
        && group.representative.loop_scope == info.loop_scope
        && if is_ancestor {
            is_branch_prefix(&group.representative.branch_scope, &info.branch_scope)
                && (info.loop_scope.is_empty()
                    || (!is_loop_carried(info)
                        && group.members.iter().all(|member| !is_loop_carried(member))))
        } else {
            group.representative.branch_scope == info.branch_scope
        }
        && group
            .members
            .iter()
            .all(|member| !ranges_interfere(member, info) || sharing >= Sharing::Eager && hands_over(member, info))
}

/// Whether `last` is read for the last time by the statement that only writes
/// `next` (`y2 = y + x`): Luau reads the values of an assignment before it
/// stores any.
fn hands_over(last: &LocalInfo, next: &LocalInfo) -> bool {
    let only = |local: &LocalInfo, writes: bool| local.occurrences.iter().filter(|occurrence| occurrence.position == next.first)
        .all(|occurrence| occurrence.written == writes && occurrence.read != writes);
    last.last == next.first && only(last, false) && only(next, true)
}

/// Capture records are reads at closure construction, but their cells can
/// remain live after the last shallow read. Protect Copy and Ref captures and
/// include closures in indexed assignment targets; never descend into a child
/// function's body as though that body executed in this lexical scope.
fn collect_statement_captures(statement: &Statement, captured: &mut FxHashSet<RcLocal>) {
    statement.traverse_rvalues_ref(&mut |value| {
        if let RValue::Closure(closure) = value {
            captured.extend(closure.upvalues.iter().map(|upvalue| match upvalue {
                crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local) => local.clone(),
            }));
        }
    });
}

fn is_unnamed(local: &RcLocal) -> bool {
    !local.preserve_binding() && local.0.0.lock().0.is_none()
}

/// The spelling a local brings to a shared storage slot: `Some(None)` for an
/// unnamed temporary, `Some(Some(name))` from `Eager` on for a source local
/// whose debug intervals all name it the same, `None` when it keeps its own.
fn storage_spelling(local: &RcLocal, sharing: Sharing) -> Option<Option<String>> {
    if is_unnamed(local) {
        return Some(None);
    }
    if sharing < Sharing::Eager {
        return None;
    }
    let inner = local.0.lock();
    if inner.4.conditional_result || inner.4.parameter
        || !inner.2.iter().all(|binding| matches!(binding.origin, crate::BindingOrigin::DebugLocal { .. }))
    {
        return None;
    }
    let name = inner.source_name()?;
    inner.0.as_deref().is_none_or(|own| own == name).then(|| Some(name.to_owned()))
}

fn paths_are_exclusive(left: &[(usize, bool)], right: &[(usize, bool)]) -> bool {
    left.iter().any(|(id, branch)| {
        right
            .iter()
            .any(|(other_id, other_branch)| id == other_id && branch != other_branch)
    })
}

fn is_branch_prefix(prefix: &[(usize, bool)], path: &[(usize, bool)]) -> bool {
    prefix.len() <= path.len() && path[..prefix.len()] == *prefix
}

fn has_dominating_kill(
    var: &LocalInfo,
    after_pos: usize,
    before_pos: usize,
    target_path: &[(usize, bool)],
) -> bool {
    var.occurrences.iter().any(|kill| {
        kill.position > after_pos
            && kill.position < before_pos
            && kill.written
            && !kill.read
            && is_branch_prefix(&kill.branches, target_path)
    })
}

fn is_loop_carried(var: &LocalInfo) -> bool {
    var.occurrences.iter().any(|occ| {
        occ.read
            && !var.occurrences.iter().any(|def| {
                def.position < occ.position
                    && def.written
                    && !def.read
                    && is_branch_prefix(&def.branches, &occ.branches)
            })
    })
}

fn live_at_occurrence(var: &LocalInfo, pos: usize, branches: &[(usize, bool)]) -> bool {
    var.occurrences.iter().any(|occ| {
        if occ.position < pos || paths_are_exclusive(&occ.branches, branches) {
            return false;
        }
        if occ.position == pos {
            return true;
        }
        if !occ.read {
            return false;
        }
        let deeper = if branches.len() >= occ.branches.len() {
            branches
        } else {
            &occ.branches
        };
        !has_dominating_kill(var, pos, occ.position, deeper)
    })
}

fn ranges_interfere(left: &LocalInfo, right: &LocalInfo) -> bool {
    if left.last < right.first || right.last < left.first {
        return false;
    }
    if !left.loop_scope.is_empty() && (is_loop_carried(left) || is_loop_carried(right)) {
        // Loop-carried values can stay live across the back-edge; fall back to
        // the conservative lexical-range overlap check on compatible branches.
        return left.occurrences.iter().any(|left_occurrence| {
            right.occurrences.iter().any(|right_occurrence| {
                !paths_are_exclusive(&left_occurrence.branches, &right_occurrence.branches)
                    && !(left_occurrence.position < right_occurrence.position
                        && left.last < right_occurrence.position)
                    && !(right_occurrence.position < left_occurrence.position
                        && right.last < left_occurrence.position)
            })
        });
    }
    // Check whether either local can be live at any occurrence of the other
    // along a compatible (non-exclusive) branch path. Using per-path kills
    // avoids false interference when two disjoint temporaries are duplicated
    // into mutually-exclusive arms of an `if`/`else`.
    right
        .occurrences
        .iter()
        .any(|occ| live_at_occurrence(left, occ.position, &occ.branches))
        || left
            .occurrences
            .iter()
            .any(|occ| live_at_occurrence(right, occ.position, &occ.branches))
}

/// `local = {...}`.
fn builds_table(statement: &Statement, local: &RcLocal) -> bool {
    matches!(statement, Statement::Assign(assign)
        if matches!(assign.left.as_slice(), [crate::LValue::Local(written)] if written == local)
            && matches!(assign.right.as_slice(), [RValue::Table(_)]))
}

/// `local.k = v` / `local[k] = v` reading `local` nowhere else.
fn stores_into(statement: &Statement, local: &RcLocal) -> bool {
    let Statement::Assign(assign) = statement else { return false };
    let mut base = false;
    for left in &assign.left {
        match left {
            crate::LValue::Index(index) => {
                if index.right.any_local_read(&mut |read| read == local) {
                    return false;
                }
                match index.left.as_ref() {
                    RValue::Local(read) if read == local => base = true,
                    other if other.any_local_read(&mut |read| read == local) => return false,
                    _ => {}
                }
            }
            crate::LValue::Local(written) if written == local => return false,
            _ => {}
        }
    }
    base && !assign.right.iter().any(|value| value.any_local_read(&mut |read| read == local))
}

fn record_statement(
    statement: &Statement,
    position: usize,
    branches: &[(usize, bool)],
    loop_scope: &[usize],
    blocked: bool,
    infos: &mut FxHashMap<RcLocal, LocalInfo>,
    protected: &FxHashSet<RcLocal>,
) {
    let reads = statement
        .values_read()
        .into_iter()
        .cloned()
        .collect::<FxHashSet<_>>();
    let writes = statement
        .values_written()
        .into_iter()
        .cloned()
        .collect::<FxHashSet<_>>();
    for local in reads.union(&writes) {
        let occurrence = Occurrence {
            position,
            branches: branches.to_vec(),
            loop_scope: loop_scope.to_vec(),
            read: reads.contains(local),
            written: writes.contains(local),
            builds_table: builds_table(statement, local),
            stores_into: stores_into(statement, local),
        };
        let local_blocked = blocked
            || protected.contains(local)
            || (occurrence.read && occurrence.written && !loop_scope.is_empty());
        if let Some(info) = infos.get_mut(local) {
            info.add(occurrence, loop_scope, local_blocked);
        } else {
            infos.insert(
                local.clone(),
                LocalInfo::new(local.clone(), occurrence, loop_scope, local_blocked),
            );
        }
    }
}

fn collect_block(
    block: &mut Block,
    position: &mut usize,
    branch_id: &mut usize,
    loop_id: &mut usize,
    branches: &mut Vec<(usize, bool)>,
    loop_scope: &mut Vec<usize>,
    captured: &mut FxHashSet<RcLocal>,
    infos: &mut FxHashMap<RcLocal, LocalInfo>,
    protected: &FxHashSet<RcLocal>,
    loop_spans: &mut FxHashMap<usize, (usize, usize, Vec<(usize, bool)>)>,
) {
    for statement in block.iter_mut() {
        let current_position = *position;
        *position += 1;
        collect_statement_captures(statement, captured);
        record_statement(
            statement,
            current_position,
            branches,
            loop_scope,
            false,
            infos,
            protected,
        );
        match statement {
            Statement::If(if_statement) => {
                let id = *branch_id;
                *branch_id += 1;
                branches.push((id, true));
                collect_block(
                    &mut if_statement.then_block.lock(),
                    position,
                    branch_id,
                    loop_id,
                    branches,
                    loop_scope,
                    captured,
                    infos,
                    protected,
                    loop_spans,
                );
                branches.pop();
                branches.push((id, false));
                collect_block(
                    &mut if_statement.else_block.lock(),
                    position,
                    branch_id,
                    loop_id,
                    branches,
                    loop_scope,
                    captured,
                    infos,
                    protected,
                    loop_spans,
                );
                branches.pop();
            }
            Statement::While(while_statement) => {
                let id = *loop_id;
                *loop_id += 1;
                let lstart = current_position;
                loop_scope.push(id);
                collect_block(
                    &mut while_statement.block.lock(),
                    position,
                    branch_id,
                    loop_id,
                    branches,
                    loop_scope,
                    captured,
                    infos,
                    protected,
                    loop_spans,
                );
                loop_scope.pop();
                loop_spans.insert(id, (lstart, position.saturating_sub(1), branches.clone()));
            }
            Statement::Repeat(repeat_statement) => {
                // `repeat ... until true` executes at most once (a breakable
                // lexical block with no back-edge); pushing `branch_scope`
                // preserves its distinct scope and prevents interior writes
                // from acting as dominating kills across `break`, without
                // falsely marking cross-block values loop-blocked or
                // loop-carried.
                if matches!(repeat_statement.condition, RValue::Literal(crate::Literal::Boolean(true))) {
                    let id = *branch_id;
                    *branch_id += 1;
                    branches.push((id, true));
                    collect_block(
                        &mut repeat_statement.block.lock(),
                        position,
                        branch_id,
                        loop_id,
                        branches,
                        loop_scope,
                        captured,
                        infos,
                        protected,
                        loop_spans,
                    );
                    branches.pop();
                } else {
                    let id = *loop_id;
                    *loop_id += 1;
                    let lstart = current_position;
                    loop_scope.push(id);
                    collect_block(
                        &mut repeat_statement.block.lock(),
                        position,
                        branch_id,
                        loop_id,
                        branches,
                        loop_scope,
                        captured,
                        infos,
                        protected,
                        loop_spans,
                    );
                    loop_scope.pop();
                    loop_spans.insert(id, (lstart, position.saturating_sub(1), branches.clone()));
                }
            }
            Statement::NumericFor(for_loop) => {
                let id = *loop_id;
                *loop_id += 1;
                let lstart = current_position;
                mark_blocked(&for_loop.counter, infos);
                loop_scope.push(id);
                collect_block(
                    &mut for_loop.block.lock(),
                    position,
                    branch_id,
                    loop_id,
                    branches,
                    loop_scope,
                    captured,
                    infos,
                    protected,
                    loop_spans,
                );
                loop_scope.pop();
                loop_spans.insert(id, (lstart, position.saturating_sub(1), branches.clone()));
            }
            Statement::GenericFor(for_loop) => {
                let id = *loop_id;
                *loop_id += 1;
                let lstart = current_position;
                for result in &for_loop.res_locals {
                    mark_blocked(result, infos);
                }
                loop_scope.push(id);
                collect_block(
                    &mut for_loop.block.lock(),
                    position,
                    branch_id,
                    loop_id,
                    branches,
                    loop_scope,
                    captured,
                    infos,
                    protected,
                    loop_spans,
                );
                loop_scope.pop();
                loop_spans.insert(id, (lstart, position.saturating_sub(1), branches.clone()));
            }
            _ => {}
        }
    }
}

fn mark_blocked(local: &RcLocal, infos: &mut FxHashMap<RcLocal, LocalInfo>) {
    if let Some(info) = infos.get_mut(local) {
        info.blocked = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Assign, Call, Closure, Function, GenericFor, Global, If, Index, LValue, Literal,
        NumericFor, RValue, Upvalue, While,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn legacy_pressure(block: &mut Block, parameters: &[RcLocal], upvalues: &[RcLocal]) -> usize {
        let mut infos = FxHashMap::default();
        collect_block(block, &mut 0, &mut 0, &mut 0, &mut Vec::new(), &mut Vec::new(),
            &mut FxHashSet::default(), &mut infos, &FxHashSet::default(), &mut FxHashMap::default());
        let parameters_set: FxHashSet<_> = parameters.iter().cloned().collect();
        let external_set: FxHashSet<_> = upvalues.iter().cloned().collect();
        infos.keys().filter(|local| !parameters_set.contains(*local) && !external_set.contains(*local))
            .count().saturating_add(parameters.len())
    }

    #[test]
    fn pressure_census_matches_collector_without_owners_or_nested_function_reads() {
        for parameter_count in [0, 1, 180, 200, 201] {
            for local_count in [0, 1, 19, 20, 21, 199, 200, 201, 205] {
                let mut parameters: Vec<_> = (0..parameter_count).map(|_| RcLocal::default()).collect();
                // Retain the old count of declared slots even if a hand-built
                // parameter vector contains repeated identities.
                if parameters.len() > 1 { parameters[1] = parameters[0].clone(); }
                let upvalues: Vec<_> = (0..3).map(|_| RcLocal::default()).collect();
                let locals: Vec<_> = (0..local_count).map(|_| RcLocal::default()).collect();
                let mut body = Block(locals.iter().map(|local| Assign::new(
                    vec![local.clone().into(), local.clone().into()],
                    vec![upvalues[0].clone().into(), upvalues[0].clone().into()],
                ).into()).collect());
                let child = ByAddress(Arc::new(Mutex::new(Function {
                    body: Block((0..250).map(|_| Assign::new(vec![RcLocal::default().into()],
                        vec![Literal::Nil.into()]).into()).collect()), ..Function::default()
                })));
                body.push(Assign::new(vec![Index::new(Global::from("targets").into(), Closure {
                    node_origin: Default::default(), function: child.clone(),
                    upvalues: vec![Upvalue::Copy(upvalues[1].clone()), Upvalue::Ref(upvalues[2].clone())],
                }.into()).into()], vec![Literal::Nil.into()]).into());
                let shared = Arc::new(Mutex::new(body));
                let mut block = Block(vec![If {
                    node_origin: Default::default(), condition: Literal::Boolean(true).into(),
                    then_block: shared.clone(), else_block: shared.clone(),
                }.into()]);
                let snapshot = || parameters.iter().chain(&upvalues).chain(&locals)
                    .map(|local| (local.stable_id(), local.0.lock().clone(), Arc::count(&local.0.0)))
                    .collect::<Vec<_>>();
                let before = snapshot();
                let body_owners = Arc::strong_count(&shared);
                let closure_owners = Arc::strong_count(&child.0);
                let ids = crate::current_local_id();
                let actual = pressure_within_limit(&block, &parameters, &upvalues, 200);
                assert_eq!(snapshot(), before);
                assert_eq!(Arc::strong_count(&shared), body_owners);
                assert_eq!(Arc::strong_count(&child.0), closure_owners);
                assert_eq!(crate::current_local_id(), ids);
                assert_eq!(actual, legacy_pressure(&mut block, &parameters, &upvalues) <= 200,
                    "parameters={parameter_count}, locals={local_count}");
                assert_eq!(snapshot(), before);
            }
        }
    }

    #[test]
    fn pressure_gate_preserves_full_coalescing_metadata_captures_and_loop_binders() {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) { REFERENCE_PRESSURE_COLLECTOR.with(|flag| flag.set(self.0)); }
        }
        type OriginView = Option<(Vec<crate::node_origins::Input>, bool, bool, Option<&'static str>, bool)>;
        fn origins(block: &Block, out: &mut Vec<OriginView>) {
            let mut record = |origin: Option<&crate::node_origins::Origin>| {
                out.push(origin.and_then(|origin| origin.0.as_ref()).map(|data| (
                    data.inputs.iter().map(|input| (**input).clone()).collect(), data.inlined,
                    data.cloned, data.synthesized, data.incomplete,
                )));
            };
            for statement in block.iter() {
                record(crate::node_origins::statement(statement));
                statement.traverse_rvalues_ref(&mut |value| record(crate::node_origins::value(value)));
            }
            for statement in block.iter() {
                match statement {
                    Statement::If(branch) => {
                        origins(&branch.then_block.lock(), out);
                        origins(&branch.else_block.lock(), out);
                    }
                    Statement::While(node) => origins(&node.block.lock(), out),
                    Statement::Repeat(node) => origins(&node.block.lock(), out),
                    Statement::NumericFor(node) => origins(&node.block.lock(), out),
                    Statement::GenericFor(node) => origins(&node.block.lock(), out),
                    _ => {}
                }
            }
        }
        for count in [0, 3, 195, 196, 197, 198, 199, 200, 201, 240] {
            let locals: Vec<_> = (0..count).map(|_| RcLocal::default()).collect();
            let [parameter, upvalue, counter, result, captured] = std::array::from_fn(|_| RcLocal::default());
            captured.0.lock().add_source_binding(crate::SourceBinding {
                origin: crate::BindingOrigin::DebugLocal { prototype: 1, register: 0, start_pc: 0, end_pc: 1 },
                name: "captured".into(),
            });
            let child = ByAddress(Arc::new(Mutex::new(Function::default())));
            let mut statements = Vec::new();
            for (index, local) in locals.iter().enumerate() {
                let mut assign = Assign::new(vec![local.clone().into()], vec![Literal::Number(index as f64).into()]);
                assign.node_origin = crate::node_origins::Origin::input(crate::node_origins::Input {
                    function: "pressure-oracle".into(), block: 0, statement: index, value: None,
                });
                statements.push(assign.into());
            }
            statements.extend([
                Assign::new(vec![captured.clone().into()], vec![parameter.clone().into()]).into(),
                Call::new(Global::from("save").into(), vec![Closure {
                    node_origin: Default::default(), function: child.clone(),
                    upvalues: vec![Upvalue::Ref(captured.clone()), Upvalue::Copy(upvalue.clone())],
                }.into()]).into(),
                NumericFor::new(Literal::Number(1.0).into(), Literal::Number(2.0).into(),
                    Literal::Number(1.0).into(), counter.clone(), Block::default()).into(),
                GenericFor::new(vec![result.clone()], vec![upvalue.clone().into()], Block::default()).into(),
            ]);
            let block = Block(statements);
            let protected = FxHashSet::from_iter([captured.clone()]);
            let parameters = vec![parameter.clone()];
            let upvalues = vec![upvalue.clone()];
            let all = locals.iter().chain([&parameter, &upvalue, &counter, &result, &captured]).collect::<Vec<_>>();
            let metadata = all.iter().map(|local| local.0.lock().clone()).collect::<Vec<_>>();
            let ids = crate::current_local_id();
            let mut expected = crate::simplify_gotos::deep_clone_block(&block);
            {
                let _restore = Restore(REFERENCE_PRESSURE_COLLECTOR.with(|flag| flag.replace(true)));
                coalesce_generated_locals_in_function(&mut expected, &protected, &parameters, &upvalues, Sharing::Eager);
            }
            let expected_metadata = all.iter().map(|local| local.0.lock().clone()).collect::<Vec<_>>();
            for (local, saved) in all.iter().zip(&metadata) { *local.0.lock() = saved.clone(); }
            let mut actual = crate::simplify_gotos::deep_clone_block(&block);
            coalesce_generated_locals_in_function(&mut actual, &protected, &parameters, &upvalues, Sharing::Eager);
            assert_eq!(actual.to_string(), expected.to_string(), "count={count}");
            let mut actual_origins = Vec::new(); let mut expected_origins = Vec::new();
            origins(&actual, &mut actual_origins); origins(&expected, &mut expected_origins);
            assert_eq!(actual_origins, expected_origins);
            assert_eq!(all.iter().map(|local| local.0.lock().clone()).collect::<Vec<_>>(), expected_metadata);
            assert_eq!(crate::current_local_id(), ids);
            assert!(child.lock().body.is_empty(), "a capture census must not enter child functions");
            let mut source = block.clone();
            assert_eq!(pressure_within_limit(&source, &parameters, &upvalues, 200),
                legacy_pressure(&mut source, &parameters, &upvalues) <= 200);
        }
    }

    #[test]
    fn indexed_groups_match_all_members_first_fit() {
        for seed in 1..100u64 {
            let mut random = seed;
            let mut next = || { random ^= random << 13; random ^= random >> 7; random ^= random << 17; random as usize };
            let mut values = Vec::new();
            for _ in 0..150 {
                let first = next() % 100;
                let last = first + next() % 40;
                let path = |choice: usize| match choice {
                    0 => vec![],
                    1 => vec![(0, true)],
                    2 => vec![(0, false)],
                    3 => vec![(0, true), (1, true)],
                    4 => vec![(0, true), (1, false)],
                    _ => vec![(0, false), (2, true)],
                };
                let written = next() % 2 == 0;
                let mut info = LocalInfo::new(RcLocal::default(), Occurrence {
                    position: first, branches: path(next() % 6), loop_scope: Vec::new(), read: !written, written,
                    builds_table: false, stores_into: false,
                }, &[], false);
                info.add(Occurrence { position: last, branches: path(next() % 6), loop_scope: Vec::new(), read: true, written: false,
                    builds_table: false, stores_into: false }, &[], false);
                values.push(info);
            }
            values.sort_by_key(|info| (info.first, info.last, info.local.stable_id()));
            let mut expected = FxHashMap::default();
            let mut groups: Vec<CoalesceGroup> = Vec::new();
            for info in values.iter().cloned() {
                if let Some(group) = groups.iter_mut().find(|group| can_join_group(group, &info, Sharing::Eager, false)) {
                    expected.insert(info.local.clone(), group.representative.local.clone());
                    group.members.push(info);
                } else { groups.push(CoalesceGroup { representative: info.clone(), members: vec![info] }); }
            }
            assert_eq!(coalesce_values(values, Sharing::Eager, false).0, expected, "seed {seed}");
        }
    }

    #[test]
    fn indexed_scope_pressure_matches_full_prefix_scan() {
        let mut sizes = FxHashMap::default();
        for index in 0..200 {
            let loops = if index % 3 == 0 { vec![] } else { vec![index % 5] };
            let branches = if index % 4 == 0 { vec![] } else { vec![(index % 8, index % 2 == 0)] };
            *sizes.entry((loops, branches)).or_default() += 1;
            for limit in [0, 10, 30, 80, 240] {
                let expected = sizes.keys().any(|(loops, branches)| sizes.iter()
                    .filter(|((parent_loops, parent_branches), _)| loops.starts_with(parent_loops) && branches.starts_with(parent_branches))
                    .map(|(_, count)| count).sum::<usize>() > limit);
                assert_eq!(scope_pressure_exceeds(&sizes, limit), expected);
            }
        }
    }

    fn synthetic_info(first: usize, last: usize) -> LocalInfo {
        let local = RcLocal::default();
        let occurrence = Occurrence {
            position: first,
            branches: Vec::new(),
            loop_scope: Vec::new(),
            read: true,
            written: false,
            builds_table: false,
            stores_into: false,
        };
        let mut info = LocalInfo::new(local, occurrence, &[], false);
        if last > first {
            info.add(
                Occurrence {
                    position: last,
                    branches: Vec::new(),
                    loop_scope: Vec::new(),
                    read: true,
                    written: false,
                    builds_table: false,
                    stores_into: false,
                },
                &[],
                false,
            );
        }
        info
    }

    #[test]
    fn coalesce_group_rejects_overlap_between_nonrepresentatives() {
        // The first value is disjoint from both later values, but the later
        // values overlap one another.  A representative-only check would
        // incorrectly put all three in one source local.
        let representative = synthetic_info(0, 0);
        let first_later = synthetic_info(2, 10);
        let overlapping_later = synthetic_info(5, 6);
        let group = CoalesceGroup {
            representative: representative.clone(),
            members: vec![representative, first_later.clone()],
        };

        let representative_only = CoalesceGroup {
            representative: synthetic_info(0, 0),
            members: vec![synthetic_info(0, 0)],
        };
        assert!(can_join_group(&representative_only, &first_later, Sharing::Deferred, false));
        assert!(can_join_group(&representative_only, &overlapping_later, Sharing::Deferred, false));
        assert!(!can_join_group(&group, &overlapping_later, Sharing::Deferred, false));
    }

    #[test]
    fn a_value_hands_its_storage_to_the_one_computed_from_it() {
        let last = synthetic_info(0, 2);
        let mut next = synthetic_info(2, 4);
        let group = CoalesceGroup { representative: last.clone(), members: vec![last] };
        assert!(!can_join_group(&group, &next, Sharing::Eager, false));
        next.occurrences[0].read = false;
        next.occurrences[0].written = true;
        assert!(can_join_group(&group, &next, Sharing::Eager, false));
        assert!(!can_join_group(&group, &next, Sharing::Deferred, false));
    }

    #[test]
    fn reuses_storage_inside_arms_without_hoisting_their_declarations() {
        let arm = || {
            Block(
                (0..241)
                    .map(|n| {
                        Assign::new(vec![LValue::Local(RcLocal::default())], vec![
                            RValue::Literal(Literal::Number(n as f64)),
                        ])
                        .into()
                    })
                    .collect(),
            )
        };
        let mut block = Block(vec![
            If::new(Global::from("flag").into(), arm(), arm()).into(),
        ]);
        coalesce_generated_locals(&mut block, &FxHashSet::default());
        let branch = block[0].as_if().unwrap();
        let locals_in = |block: &Block| {
            block
                .iter()
                .flat_map(|statement| statement.values_written())
                .cloned()
                .collect::<FxHashSet<_>>()
        };
        let then_locals = locals_in(&branch.then_block.lock());
        let else_locals = locals_in(&branch.else_block.lock());
        assert_eq!(then_locals.len(), 1);
        assert_eq!(else_locals.len(), 1);
        assert!(then_locals.is_disjoint(&else_locals));
        let root = Arc::new(Mutex::new(block));
        crate::local_declarations::LocalDeclarer::default()
            .declare_locals(root.clone(), &FxHashSet::default());
        let root = root.lock();
        assert_eq!(root.len(), 1, "no declaration should escape its branch");
        let branch = root[0].as_if().unwrap();
        assert!(branch.then_block.lock()[0].as_assign().unwrap().prefix);
        assert!(branch.else_block.lock()[0].as_assign().unwrap().prefix);
    }

    #[test]
    fn coalescer_keeps_overlapping_values_distinct() {
        let representative = RcLocal::default();
        let first_later = RcLocal::default();
        let overlapping_later = RcLocal::default();
        let mut statements = vec![
            Assign::new(
                vec![LValue::Local(representative.clone())],
                vec![RValue::Literal(Literal::Number(0.0))],
            )
            .into(),
            Assign::new(
                vec![LValue::Local(first_later.clone())],
                vec![RValue::Literal(Literal::Number(1.0))],
            )
            .into(),
            Assign::new(
                vec![LValue::Local(overlapping_later.clone())],
                vec![RValue::Literal(Literal::Number(2.0))],
            )
            .into(),
            Call::new(
                RValue::Global(Global::from("sink")),
                vec![RValue::Local(first_later.clone())],
            )
            .into(),
            Call::new(
                RValue::Global(Global::from("sink")),
                vec![RValue::Local(overlapping_later.clone())],
            )
            .into(),
        ];
        // Trigger the pressure pass without changing the three-value shape.
        for _ in 0..240 {
            statements.push(
                Assign::new(
                    vec![LValue::Local(RcLocal::default())],
                    vec![RValue::Literal(Literal::Number(3.0))],
                )
                .into(),
            );
        }
        let mut block = Block(statements);
        coalesce_generated_locals(&mut block, &FxHashSet::default());

        let first_after = block
            .0
            .iter()
            .find_map(|statement| match statement {
                Statement::Assign(assign)
                    if assign.right.iter().any(
                        |value| matches!(value, RValue::Literal(Literal::Number(n)) if *n == 1.0),
                    ) =>
                {
                    assign.left[0].as_local().cloned()
                }
                _ => None,
            })
            .expect("first value assignment");
        let overlap_after = block
            .0
            .iter()
            .find_map(|statement| match statement {
                Statement::Assign(assign)
                    if assign.right.iter().any(
                        |value| matches!(value, RValue::Literal(Literal::Number(n)) if *n == 2.0),
                    ) =>
                {
                    assign.left[0].as_local().cloned()
                }
                _ => None,
            })
            .expect("overlapping value assignment");
        assert_ne!(first_after, overlap_after);
    }

    #[test]
    fn source_binding_pressure_counts_parameters_and_excludes_upvalues() {
        fn locals_block(count: usize) -> Block {
            Block((0..count).map(|index| Assign::new(vec![RcLocal::default().into()],
                vec![Literal::Number(index as f64).into()]).into()).collect())
        }
        let parameters: Vec<_> = (0..180).map(|_| RcLocal::default()).collect();
        let mut at_limit = locals_block(20);
        let unchanged = at_limit.clone();
        coalesce_generated_locals_in_function(&mut at_limit, &FxHashSet::default(), &parameters, &[], Sharing::Eager);
        assert_eq!(at_limit, unchanged, "200 bindings are legal even with unused parameters");
        let mut over_limit = locals_block(21);
        coalesce_generated_locals_in_function(&mut over_limit, &FxHashSet::default(), &parameters, &[], Sharing::Eager);
        let written: FxHashSet<_> = over_limit.iter().flat_map(|statement| statement.values_written()).collect();
        assert_eq!(written.len(), 1, "the 201st binding triggers conservative reuse");
        let upvalues: Vec<_> = (0..100).map(|_| RcLocal::default()).collect();
        let mut block = locals_block(150);
        block.push(Call::new(Global::from("use").into(), upvalues.iter().cloned().map(RValue::from).collect()).into());
        let unchanged = block.clone();
        coalesce_generated_locals_in_function(&mut block, &FxHashSet::default(), &[], &upvalues, Sharing::Eager);
        assert_eq!(block, unchanged, "incoming upvalues are not local binding slots");
    }

    #[test]
    fn copy_and_ref_capture_cells_outlive_last_shallow_occurrence() {
        let copy = RcLocal::default(); let reference = RcLocal::default();
        let child_local = RcLocal::default();
        let function = ByAddress(Arc::new(Mutex::new(Function { body: Block(vec![
            Assign::new(vec![child_local.clone().into()], vec![Literal::Number(7.0).into()]).into(),
            crate::Return::new(vec![copy.clone().into(), reference.clone().into()]).into(),
        ]), ..Function::default() })));
        let closure = Closure { node_origin: Default::default(), function: function.clone(),
            upvalues: vec![Upvalue::Copy(copy.clone()), Upvalue::Ref(reference.clone())] };
        let mut block = Block(vec![
            Assign::new(vec![copy.clone().into()], vec![Literal::Number(1.0).into()]).into(),
            Assign::new(vec![reference.clone().into()], vec![Literal::Number(2.0).into()]).into(),
            Call::new(Global::from("save").into(), vec![closure.into()]).into(),
        ]);
        for index in 0..205 {
            let temp = RcLocal::default();
            block.push(Assign::new(vec![temp.clone().into()], vec![Literal::Number(index as f64).into()]).into());
            block.push(Call::new(Global::from("callback").into(), vec![temp.into()]).into());
        }
        let child_before = function.lock().body.clone();
        coalesce_generated_locals(&mut block, &FxHashSet::default());
        let written: FxHashSet<_> = block.iter().flat_map(|statement| statement.values_written()).cloned().collect();
        assert!(written.contains(&copy) && written.contains(&reference));
        assert_eq!(written.len(), 3, "only the uncaptured sequential temporaries share a third cell");
        assert_eq!(function.lock().body, child_before, "child function locals are a separate execution frame");
        let captures = &block[2].as_call().unwrap().arguments[0].as_closure().unwrap().upvalues;
        assert_eq!(captures, &vec![Upvalue::Copy(copy), Upvalue::Ref(reference)]);
    }

    #[test]
    fn temporaries_folded_into_their_use_keep_their_identity_unless_eager() {
        // `t = n; callback(t)` and a table built by stores then read once: a
        // shared slot would leave one local reassigned throughout; the caller
        // falls back to eager sharing when the finished function overflows.
        let build = || {
            let table = RcLocal::default();
            let mut block = Block(vec![
                Assign::new(vec![table.clone().into()], vec![RValue::Table(crate::Table::new(Vec::new()))]).into(),
                Assign::new(vec![LValue::Index(Index::new(table.clone().into(), Literal::String(b"k".to_vec()).into()))],
                    vec![Literal::Number(1.0).into()]).into(),
                Assign::new(vec![LValue::Global(Global::from("Services"))], vec![table.clone().into()]).into(),
            ]);
            let mut temps = Vec::new();
            for index in 0..205 {
                let temp = RcLocal::default();
                block.push(Assign::new(vec![temp.clone().into()], vec![Literal::Number(index as f64).into()]).into());
                block.push(Call::new(Global::from("callback").into(), vec![temp.clone().into()]).into());
                temps.push(temp);
            }
            (block, table, temps)
        };
        let written = |block: &Block| block.iter().flat_map(|statement| statement.values_written()).cloned().collect::<FxHashSet<_>>();
        let (mut block, table, temps) = build();
        coalesce_generated_locals_in_function(&mut block, &FxHashSet::default(), &[], &[], Sharing::Deferred);
        let kept = written(&block);
        assert!(kept.contains(&table) && temps.iter().all(|temp| kept.contains(temp)));
        let (mut block, _, _) = build();
        coalesce_generated_locals_in_function(&mut block, &FxHashSet::default(), &[], &[], Sharing::Eager);
        assert_eq!(written(&block).len(), 1, "eager sharing gives the temporaries one slot with the table");
    }

    #[test]
    fn declared_local_pressure_counts_scopes_and_closures() {
        let declare = |count: usize| (0..count).map(|index| {
            Assign { prefix: true, ..Assign::new(vec![RcLocal::default().into()], vec![Literal::Number(index as f64).into()]) }.into()
        }).collect::<Vec<Statement>>();
        assert!(!declared_locals_exceed_limit(&Block(declare(LOCAL_LIMIT))));
        assert!(declared_locals_exceed_limit(&Block(declare(LOCAL_LIMIT + 1))));
        let nested = Block(declare(LOCAL_LIMIT - 1));
        let mut outer = Block(declare(2));
        outer.push(crate::While::new(Literal::Boolean(true).into(), nested).into());
        assert!(declared_locals_exceed_limit(&outer));
        let function = Function { body: Block(declare(LOCAL_LIMIT + 1)), ..Function::default() };
        let closure = Closure { node_origin: Default::default(), function: ByAddress(Arc::new(Mutex::new(function))), upvalues: Vec::new() };
        assert!(declared_locals_exceed_limit(&Block(vec![Call::new(Global::from("run").into(), vec![closure.into()]).into()])));
        // The variables of a loop are declared whatever its body holds.
        for (above, exceeds) in [(LOCAL_LIMIT - 2, false), (LOCAL_LIMIT - 1, true)] {
            let mut around = Block(declare(above));
            around.push(crate::GenericFor::new(vec![RcLocal::default(), RcLocal::default()],
                vec![Global::from("items").into()], Block::default()).into());
            assert_eq!(declared_locals_exceed_limit(&around), exceeds);
        }
    }

    #[test]
    fn what_a_constructor_waits_for_shares_no_slot() {
        let (table, item, key, other) = (RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default());
        // Luau gives the key of `[1] = x` a register too: it is no item.

        let declare = |local: &RcLocal, value: RValue| -> Statement {
            Assign { prefix: true, ..Assign::new(vec![local.clone().into()], vec![value]) }.into()
        };
        let waiting = crate::Table(Vec::new(), Default::default(), crate::TableShape::NewTable { hash: 0, array: 1 });
        let block = Block(vec![
            declare(&other, Global::from("above").into()),
            declare(&table, waiting.into()),
            declare(&item, Global::from("value").into()),
            crate::SetList::new(table.clone(), 1, vec![item.clone().into()], None).into(),
            declare(&key, Literal::Number(1.0).into()),
        ]);
        let mut operands = FxHashSet::default();
        constructor_operands(&block, &mut operands);
        // The table too: assigned to a variable of other values it is no
        // constructor an open list could join.
        assert_eq!(operands, FxHashSet::from_iter([table, item]));
    }

    #[test]
    fn closure_in_indexed_lhs_protects_capture_without_disabling_unrelated_reuse() {
        let captured = RcLocal::default();
        let value = RcLocal::default();
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function::default()))),
            upvalues: vec![Upvalue::Ref(captured.clone())],
        });
        let indexed_store = Assign::new(
            vec![LValue::Index(Index::new(
                RValue::Global(Global::from("targets")),
                closure,
            ))],
            vec![RValue::Literal(Literal::Number(1.0))],
        );
        let mut statements = vec![
            Assign::new(
                vec![LValue::Local(value.clone())],
                vec![RValue::Literal(Literal::Number(0.0))],
            )
            .into(),
            indexed_store.into(),
        ];
        let pressure_local = RcLocal::default();
        statements.push(
            Assign::new(
                vec![LValue::Local(pressure_local.clone())],
                vec![RValue::Literal(Literal::Number(2.0))],
            )
            .into(),
        );
        for _ in 0..240 {
            statements.push(
                Assign::new(
                    vec![LValue::Local(RcLocal::default())],
                    vec![RValue::Literal(Literal::Number(2.0))],
                )
                .into(),
            );
        }
        let mut block = Block(statements);
        coalesce_generated_locals(&mut block, &FxHashSet::default());

        let first = match &block.0[0] {
            Statement::Assign(assign) => assign.left[0].as_local().cloned(),
            _ => None,
        };
        assert_eq!(first, Some(value.clone()));
        let pressure = match &block.0[2] {
            Statement::Assign(assign) => assign.left[0].as_local().cloned(),
            _ => None,
        };
        assert_eq!(pressure, Some(value.clone()));
        let closure = block[1].as_assign().unwrap().left[0].as_index().unwrap().right.as_closure().unwrap();
        assert_eq!(closure.upvalues, vec![Upvalue::Ref(captured.clone())]);
        assert_ne!(value, captured);
    }

    #[test]
    fn keeps_local_live_across_nested_loop_branch() {
        let value = RcLocal::default();
        let counter = RcLocal::default();
        let branch = If::new(
            RValue::Global(Global::from("flag")),
            Block::from(vec![
                Assign::new(
                    vec![LValue::Local(value.clone())],
                    vec![RValue::Literal(Literal::Number(1.0))],
                )
                .into(),
            ]),
            Block::from(vec![
                Assign::new(
                    vec![LValue::Local(value.clone())],
                    vec![RValue::Literal(Literal::Number(2.0))],
                )
                .into(),
            ]),
        );
        let loop_statement = NumericFor::new(
            RValue::Literal(Literal::Number(1.0)),
            // A zero-trip loop must not be treated as a definite write before
            // the value is consumed after the enclosing branch.
            RValue::Literal(Literal::Number(0.0)),
            RValue::Literal(Literal::Number(1.0)),
            counter,
            Block::from(vec![branch.into()]),
        );
        let mut statements = vec![
            Assign::new(
                vec![LValue::Local(value.clone())],
                vec![RValue::Literal(Literal::Number(0.0))],
            )
            .into(),
            loop_statement.into(),
            Call::new(
                RValue::Global(Global::from("sink")),
                vec![RValue::Local(value.clone())],
            )
            .into(),
        ];
        for _ in 0..241 {
            statements.push(
                Assign::new(
                    vec![LValue::Local(RcLocal::default())],
                    vec![RValue::Literal(Literal::Number(3.0))],
                )
                .into(),
            );
        }
        let mut block = Block(statements);
        coalesce_generated_locals(&mut block, &FxHashSet::default());

        let Statement::NumericFor(numeric) = &block.0[1] else {
            panic!("expected numeric loop");
        };
        let Statement::If(if_statement) = &numeric.block.lock().0[0] else {
            panic!("expected branch");
        };
        for arm in [&if_statement.then_block, &if_statement.else_block] {
            let Statement::Assign(assign) = &arm.lock().0[0] else {
                panic!("expected arm assignment");
            };
            assert_eq!(assign.left[0].as_local(), Some(&value));
        }
    }

    #[test]
    fn keeps_local_live_across_zero_trip_generic_loop_branch() {
        let value = RcLocal::default();
        let make_arm = |number| {
            Block::from(vec![
                GenericFor::new(
                    Vec::new(),
                    vec![RValue::Global(Global::from("empty_iterator"))],
                    Block::from(vec![
                        Assign::new(
                            vec![LValue::Local(value.clone())],
                            vec![RValue::Literal(Literal::Number(number))],
                        )
                        .into(),
                    ]),
                )
                .into(),
                Call::new(
                    RValue::Global(Global::from("sink")),
                    vec![RValue::Local(value.clone())],
                )
                .into(),
            ])
        };
        let mut block = Block::from(vec![
            If::new(
                RValue::Global(Global::from("flag")),
                make_arm(1.0),
                make_arm(2.0),
            )
            .into(),
        ]);
        for _ in 0..241 {
            block.0.push(
                Assign::new(
                    vec![LValue::Local(RcLocal::default())],
                    vec![RValue::Literal(Literal::Number(4.0))],
                )
                .into(),
            );
        }

        coalesce_generated_locals(&mut block, &FxHashSet::default());

        let Statement::If(if_statement) = &block.0[0] else {
            panic!("expected branch");
        };
        for arm in [&if_statement.then_block, &if_statement.else_block] {
            let arm = arm.lock();
            let Statement::GenericFor(loop_node) = &arm.0[0] else {
                panic!("expected generic loop");
            };
            let body = loop_node.block.lock();
            let Statement::Assign(assign) = &body.0[0] else {
                panic!("expected loop write");
            };
            assert_eq!(assign.left[0].as_local(), Some(&value));
            let call = arm.0.last().expect("expected arm read");
            assert!(call.values_read().into_iter().any(|local| local == &value));
        }
    }

    #[test]
    fn keeps_local_live_across_zero_trip_while_branch() {
        let value = RcLocal::default();
        let make_arm = |number| {
            Block::from(vec![
                While::new(
                    RValue::Global(Global::from("never")),
                    Block::from(vec![
                        Assign::new(
                            vec![LValue::Local(value.clone())],
                            vec![RValue::Literal(Literal::Number(number))],
                        )
                        .into(),
                    ]),
                )
                .into(),
                Call::new(
                    RValue::Global(Global::from("sink")),
                    vec![RValue::Local(value.clone())],
                )
                .into(),
            ])
        };
        let mut block = Block::from(vec![
            If::new(
                RValue::Global(Global::from("flag")),
                make_arm(1.0),
                make_arm(2.0),
            )
            .into(),
        ]);
        for _ in 0..241 {
            block.0.push(
                Assign::new(
                    vec![LValue::Local(RcLocal::default())],
                    vec![RValue::Literal(Literal::Number(5.0))],
                )
                .into(),
            );
        }

        coalesce_generated_locals(&mut block, &FxHashSet::default());

        let Statement::If(if_statement) = &block.0[0] else {
            panic!("expected branch");
        };
        for arm in [&if_statement.then_block, &if_statement.else_block] {
            let arm = arm.lock();
            let Statement::While(loop_node) = &arm.0[0] else {
                panic!("expected while loop");
            };
            let body = loop_node.block.lock();
            let Statement::Assign(assign) = &body.0[0] else {
                panic!("expected loop write");
            };
            assert_eq!(assign.left[0].as_local(), Some(&value));
            let call = arm.0.last().expect("expected arm read");
            assert!(call.values_read().into_iter().any(|local| local == &value));
        }
    }

    #[test]
    fn coalesces_branch_duplicated_disjoint_temporaries_across_arms() {
        // Two arms of an `if`/`else` each define and consume 210 sequential
        // temporaries in order, reusing the same `RcLocal` identities across
        // both arms (as happens when a shared tail is duplicated into both
        // arms). Global `[first, last]` intervals span both arms and overlap
        // pairwise, yet on every compatible branch path the temporaries are
        // strictly disjoint and should coalesce well below `LOCAL_LIMIT`.
        let temps: Vec<RcLocal> = (0..210).map(|_| RcLocal::default()).collect();
        let make_arm = |base: f64| {
            let mut stmts = Vec::with_capacity(temps.len() * 2);
            for (idx, temp) in temps.iter().enumerate() {
                stmts.push(
                    Assign::new(
                        vec![LValue::Local(temp.clone())],
                        vec![RValue::Literal(Literal::Number(base + idx as f64))],
                    )
                    .into(),
                );
                stmts.push(
                    Call::new(
                        RValue::Global(Global::from("sink")),
                        vec![RValue::Local(temp.clone())],
                    )
                    .into(),
                );
            }
            Block::from(stmts)
        };
        let mut block = Block::from(vec![
            If::new(
                RValue::Global(Global::from("cond")),
                make_arm(1.0),
                make_arm(1000.0),
            )
            .into(),
        ]);

        coalesce_generated_locals(&mut block, &FxHashSet::default());

        let mut distinct = FxHashSet::default();
        let Statement::If(if_stmt) = &block.0[0] else {
            panic!("expected if");
        };
        for arm in [&if_stmt.then_block, &if_stmt.else_block] {
            for stmt in &arm.lock().0 {
                stmt.visit_local_writes(&mut |l| { distinct.insert(l.clone()); true });
            }
        }
        assert!(
            distinct.len() <= 2,
            "expected disjoint duplicated temporaries to coalesce to <=2 slots, got {}",
            distinct.len()
        );
    }

    #[test]
    fn preserves_initial_nil_across_sibling_arm_when_read_after_branch() {
        // `carried` is written only in the `then` arm and read after the `if`,
        // so in the `else` arm it must preserve its initial `nil` and MUST NOT
        // share storage with `else_tmp` written in the `else` arm.
        let carried = RcLocal::default();
        let else_tmp = RcLocal::default();
        let mut stmts = vec![
            If::new(
                RValue::Global(Global::from("cond")),
                Block::from(vec![
                    Assign::new(
                        vec![LValue::Local(carried.clone())],
                        vec![RValue::Literal(Literal::Number(1.0))],
                    )
                    .into(),
                ]),
                Block::from(vec![
                    Assign::new(
                        vec![LValue::Local(else_tmp.clone())],
                        vec![RValue::Literal(Literal::Number(2.0))],
                    )
                    .into(),
                    Call::new(
                        RValue::Global(Global::from("sink")),
                        vec![RValue::Local(else_tmp.clone())],
                    )
                    .into(),
                ]),
            )
            .into(),
            Call::new(
                RValue::Global(Global::from("sink")),
                vec![RValue::Local(carried.clone())],
            )
            .into(),
        ];
        for _ in 0..241 {
            stmts.push(
                Assign::new(
                    vec![LValue::Local(RcLocal::default())],
                    vec![RValue::Literal(Literal::Number(9.0))],
                )
                .into(),
            );
        }
        let mut block = Block::from(stmts);
        coalesce_generated_locals(&mut block, &FxHashSet::default());

        let Statement::If(if_stmt) = &block.0[0] else {
            panic!("expected if");
        };
        let then_local = match &if_stmt.then_block.lock().0[0] {
            Statement::Assign(a) => a.left[0].as_local().unwrap().clone(),
            _ => panic!("expected then assign"),
        };
        let else_local = match &if_stmt.else_block.lock().0[0] {
            Statement::Assign(a) => a.left[0].as_local().unwrap().clone(),
            _ => panic!("expected else assign"),
        };
        assert_ne!(
            then_local, else_local,
            "sibling-arm temporary must not clobber local read after branch"
        );
    }

    #[test]
    fn scope_runs_handles_repeat_local_read_by_until_condition() {
        // In `repeat local x = 1; local y = 2 until x`, `x`'s last_use is `count`
        // (the trailing `until` condition past `block.0.len()`). `scope_runs` must
        // not index `&block.0[count]` when scanning a run that reaches the condition.
        let x = RcLocal::default();
        let y = RcLocal::default();
        let mut a1 = Assign::new(
            vec![LValue::Local(x.clone())],
            vec![RValue::Literal(Literal::Number(1.0))],
        );
        a1.prefix = true;
        let mut a2 = Assign::new(
            vec![LValue::Local(y.clone())],
            vec![RValue::Literal(Literal::Number(2.0))],
        );
        a2.prefix = true;
        let mut body = Block::from(vec![a1.into(), a2.into()]);
        let cond = RValue::Local(x.clone());
        scope_runs(&mut body, Some(&cond), usize::MAX);
        assert_eq!(body.0.len(), 2);
    }

    /// `local t = a == b` in one arm of an `if`, kept for what the comparison
    /// may do, comes to share the variable both arms assign. Left a
    /// declaration, it was another variable of that name in its arm, and took
    /// the store meant for the one read after the `if`.
    #[test]
    fn a_declared_value_that_shares_a_variable_is_a_store_into_it() {
        let (shared, other) = (RcLocal::default(), RcLocal::default());
        let store = |local: &RcLocal, value: RValue, declared: bool| -> Statement {
            Assign { prefix: declared, ..Assign::new(vec![local.clone().into()], vec![value]) }.into()
        };
        let compared = || crate::Binary::new(Global::from("a").into(), Global::from("b").into(), crate::BinaryOperation::Equal).into();
        let mut bare = Assign::new(vec![shared.clone().into()], Vec::new());
        bare.prefix = true;
        let arm = Block(vec![
            bare.into(),
            store(&shared, compared(), true),
            store(&shared, Literal::Boolean(false).into(), false),
            store(&other, compared(), true),
        ]);
        let mut block = Block(vec![
            crate::If::new(Global::from("c").into(), Block(vec![store(&shared, Literal::Boolean(true).into(), false)]), arm).into(),
            Assign::new(vec![LValue::Global(Global::from("sink"))], vec![RValue::Local(shared.clone())]).into(),
        ]);
        undeclare_shared(&mut block, &[shared.clone()].into_iter().collect());
        let Statement::If(branch) = &block.0[0] else { unreachable!() };
        let stores = branch.else_block.lock().0.iter().map(|statement| {
            let assign = statement.as_assign().unwrap();
            (assign.left[0].as_local().cloned().unwrap(), assign.right.len(), assign.prefix)
        }).collect::<Vec<_>>();
        // The bare declaration is gone, the stores stay stores, and a value
        // with a variable of its own keeps its declaration.
        assert_eq!(stores, [(shared.clone(), 1, false), (shared, 1, false), (other, 1, true)]);
    }

    /// A bare `local v` says nil. Dropped and declared anew where its uses
    /// are, `v` was a new variable each turn of the loop below it, or read
    /// what the slot it came to share held before.
    #[test]
    fn redeclaring_keeps_the_nil_of_a_bare_declaration() {
        let call = |f: &str, args: Vec<RValue>| crate::Call::new(Global::from(f).into(), args);
        let declare = |local: &RcLocal, values| -> Statement {
            Assign { prefix: true, ..Assign::new(vec![local.clone().into()], values) }.into()
        };
        // Each value outlives the next one's store: no `do` block parts them.
        let crowd = || {
            let locals = (0..215).map(|_| RcLocal::default()).collect::<Vec<_>>();
            let mut body = vec![declare(&locals[0], vec![call("make", vec![]).into()])];
            for pair in locals.windows(2) {
                body.push(declare(&pair[1], vec![call("make", vec![]).into()]));
                body.push(call("use", vec![pair[0].clone().into(), pair[1].clone().into()]).into());
            }
            body
        };
        for kind in ["read later", "goes round", "shared by closures"] {
            let value = RcLocal::default();
            let read = || -> Statement { call("print", vec![value.clone().into(), value.clone().into()]).into() };
            let store = || -> Statement { Assign::new(vec![value.clone().into()], vec![call("make", vec![]).into()]).into() };
            let holds = || -> Statement {
                let function = by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function::default())));
                call("keep", vec![crate::Closure { node_origin: Default::default(), function, upvalues: vec![crate::Upvalue::Ref(value.clone())] }.into()]).into()
            };
            let turn = |body| -> Statement { crate::While::new(call("more", vec![]).into(), Block(body)).into() };
            let tail = match kind {
                "read later" => vec![If::new(call("more", vec![]).into(), Block(vec![store()]), Block::default()).into(), read()],
                "goes round" => vec![turn(vec![read(), store()])],
                _ => vec![turn(vec![store(), holds()])],
            };
            let mut block = Block(crowd());
            block.0.push(declare(&value, vec![]));
            let above = block.0.len();
            block.0.extend(tail);
            recoalesce_over_limit_functions(&mut block, Sharing::Deferred);
            assert!(!declared_locals_exceed_limit(&block), "{kind}");
            assert_eq!(block.0.len(), above + 1 + usize::from(kind == "read later"), "{kind}");
            // The statement above still gives nil to the variable used below.
            let Statement::Assign(nil) = &block.0[above - 1] else { panic!("{kind}: {block}") };
            assert!(nil.right.iter().all(|value| matches!(value, RValue::Literal(Literal::Nil))), "{kind}: {block}");
            let used = nil.left[0].as_local().unwrap();
            let Statement::While(node) = &block.0[above] else {
                assert!(block.0[above + 1].any_local_read(&mut |read| read == used), "{kind}: {block}");
                continue;
            };
            let body = node.block.lock();
            assert!(body.0.iter().all(|statement| statement.any_local_read(&mut |read| read == used)
                || matches!(statement, Statement::Assign(assign) if !assign.prefix && assign.left[0].as_local() == Some(used))), "{kind}: {}", *body);
        }
    }

    #[test]
    fn recoalesce_over_limit_assigns_names_to_all_own_locals() {
        let mut stmts = Vec::new();
        for i in 0..215 {
            let loc = RcLocal::default();
            loc.0.lock().0 = Some(format!("tmp{i}").into());
            let mut assign = Assign::new(
                vec![LValue::Local(loc)],
                vec![RValue::Literal(Literal::Number(i as f64))],
            );
            assign.prefix = true;
            stmts.push(assign.into());
        }
        let mut block = Block(stmts);
        recoalesce_over_limit_functions(&mut block, Sharing::Deferred);
        assert!(
            !declared_locals_exceed_limit(&block),
            "expected recoalescing to bring non-overlapping locals back under the local limit"
        );
        for stmt in &block.0 {
            if let Statement::Assign(assign) = stmt {
                for lv in &assign.left {
                    if let Some(loc) = lv.as_local() {
                        let name = loc.0.lock().0.clone();
                        assert!(name.is_some(), "recoalesced local must not remain unnamed");
                        assert!(
                            !name.as_deref().unwrap().starts_with("UNNAMED_"),
                            "recoalesced local must not use UNNAMED_ fallback"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cfg_coloring_reuses_hoisted_empty_decls_without_false_clique() {
        let mut stmts = Vec::new();
        let mut locals = Vec::new();
        for i in 0..215 {
            let loc = RcLocal::default();
            loc.0.lock().0 = Some(format!("h{i}").into());
            let mut decl = Assign::new(vec![LValue::Local(loc.clone())], vec![]);
            decl.prefix = true;
            stmts.push(decl.into());
            locals.push(loc);
        }
        let sink = Global::from("sink");
        for (i, loc) in locals.iter().enumerate() {
            stmts.push(
                Assign::new(
                    vec![LValue::Local(loc.clone())],
                    vec![RValue::Literal(Literal::Number(i as f64))],
                )
                .into(),
            );
            stmts.push(
                Assign::new(
                    vec![LValue::Global(sink.clone())],
                    vec![RValue::Local(loc.clone())],
                )
                .into(),
            );
        }
        let mut block = Block(stmts);
        let ok = color_over_limit_function_cfg(&mut block, &[], &FxHashSet::default(), Sharing::Deferred);
        assert!(ok, "disjoint hoisted empty declarations should color under the local limit");
        assert!(!declared_locals_exceed_limit(&block));
    }

    #[test]
    fn cfg_coloring_materializes_nil_for_live_out_empty_decl() {
        let a = RcLocal::default();
        let b = RcLocal::default();
        let cond = Global::from("cond");
        let sink = Global::from("sink");

        let mut decl_a = Assign::new(
            vec![LValue::Local(a.clone())],
            vec![RValue::Literal(Literal::Number(1.0))],
        );
        decl_a.prefix = true;
        let use_a = Assign::new(
            vec![LValue::Global(sink.clone())],
            vec![RValue::Local(a.clone())],
        );
        let mut decl_b = Assign::new(vec![LValue::Local(b.clone())], vec![]);
        decl_b.prefix = true;
        let maybe_set_b = If::new(
            RValue::Global(cond),
            Block(vec![
                Assign::new(
                    vec![LValue::Local(b.clone())],
                    vec![RValue::Literal(Literal::Number(2.0))],
                )
                .into(),
            ]),
            Block::default(),
        );
        let use_b = Assign::new(vec![LValue::Global(sink)], vec![RValue::Local(b.clone())]);
        let mut block = Block(vec![
            decl_a.into(),
            use_a.into(),
            decl_b.into(),
            maybe_set_b.into(),
            use_b.into(),
        ]);

        let ok = color_over_limit_function_cfg(&mut block, &[], &FxHashSet::default(), Sharing::Deferred);
        assert!(ok);
        let has_nil_reset = block.0.iter().any(|stmt| {
            matches!(
                stmt,
                Statement::Assign(assign)
                    if !assign.prefix
                        && assign.right.len() == 1
                        && matches!(assign.right[0], RValue::Literal(Literal::Nil))
            )
        });
        let distinct_slots = {
            let mut set = FxHashSet::default();
            for stmt in &block.0 {
                if let Statement::Assign(assign) = stmt
                    && let Some(loc) = assign.left.first().and_then(|lv| lv.as_local())
                {
                    set.insert(loc.clone());
                }
            }
            set.len()
        };
        assert!(
            distinct_slots >= 2 || has_nil_reset,
            "reusing slot across an empty live-out decl must insert an explicit nil reset"
        );
    }

    #[test]
    fn cfg_coloring_preserves_cross_arm_live_value_in_selector_while() {
        let sel = RcLocal::default();
        sel.0.lock().0 = Some("state".into());
        let x = RcLocal::default();
        let y = RcLocal::default();
        let z = RcLocal::default();
        let sink = Global::from("sink");

        let mut init_sel = Assign::new(
            vec![LValue::Local(sel.clone())],
            vec![RValue::Literal(Literal::Number(1.0))],
        );
        init_sel.prefix = true;
        let mk_empty = |l: &RcLocal| {
            let mut d = Assign::new(vec![LValue::Local(l.clone())], vec![]);
            d.prefix = true;
            Statement::from(d)
        };
        let eq_num = |n: f64| {
            RValue::Binary(crate::Binary::new(
                RValue::Local(sel.clone()),
                RValue::Literal(Literal::Number(n)),
                crate::BinaryOperation::Equal,
            ))
        };
        let set_sel = |n: f64| {
            Statement::from(Assign::new(
                vec![LValue::Local(sel.clone())],
                vec![RValue::Literal(Literal::Number(n))],
            ))
        };
        let arm3 = Block(vec![
            Assign::new(vec![LValue::Local(z.clone())], vec![RValue::Literal(Literal::Number(30.0))]).into(),
            Assign::new(vec![LValue::Global(sink.clone())], vec![RValue::Local(z.clone())]).into(),
            set_sel(0.0),
        ]);
        let arm2 = Block(vec![
            Assign::new(vec![LValue::Local(y.clone())], vec![RValue::Literal(Literal::Number(20.0))]).into(),
            Assign::new(vec![LValue::Global(sink.clone())], vec![RValue::Local(x.clone())]).into(),
            Assign::new(vec![LValue::Global(sink.clone())], vec![RValue::Local(y.clone())]).into(),
            set_sel(3.0),
        ]);
        let arm1 = Block(vec![
            Assign::new(vec![LValue::Local(x.clone())], vec![RValue::Literal(Literal::Number(10.0))]).into(),
            set_sel(2.0),
        ]);
        let dispatch = If::new(eq_num(1.0), arm1, Block(vec![If::new(eq_num(2.0), arm2, arm3).into()]));
        let cond = RValue::Binary(crate::Binary::new(
            RValue::Local(sel.clone()),
            RValue::Literal(Literal::Number(0.0)),
            crate::BinaryOperation::NotEqual,
        ));
        let loop_stmt = While::new(cond, Block(vec![dispatch.into()]));
        let mut block = Block(vec![init_sel.into(), mk_empty(&x), mk_empty(&y), mk_empty(&z), loop_stmt.into()]);

        assert!(color_over_limit_function_cfg(&mut block, &[], &FxHashSet::default(), Sharing::Deferred));
        let Statement::While(w) = block.0.last().unwrap() else {
            panic!("expected while statement");
        };
        let Statement::If(if1) = &w.block.lock().0[0] else {
            panic!("expected dispatch if");
        };
        let Statement::Assign(set_x) = &if1.then_block.lock().0[0] else {
            panic!("expected x assign in arm 1");
        };
        let Statement::If(if2) = &if1.else_block.lock().0[0] else {
            panic!("expected nested arm 2 if");
        };
        let arm2_stmts = &if2.then_block.lock().0;
        let Statement::Assign(set_y) = &arm2_stmts[0] else {
            panic!("expected y assign in arm 2");
        };
        let Statement::Assign(read_x) = &arm2_stmts[1] else {
            panic!("expected x read in arm 2");
        };
        let x_slot = set_x.left[0].as_local().unwrap();
        let y_slot = set_y.left[0].as_local().unwrap();
        assert_eq!(read_x.right[0].as_local(), Some(x_slot));
        assert_ne!(x_slot, y_slot, "x carried from state 1 to state 2 must not share slot with y assigned before x is read");
    }
}
