use crate::{function::Function, ssa::construct::RegisterGroups};
use ast::{LocalRw, Reduce, SideEffects, Traverse};
use ast::FxIndexMap as IndexMap;
use petgraph::{stable_graph::NodeIndex, visit::EdgeRef};
use rustc_hash::FxHashSet;

#[cfg(test)]
mod reference;
mod schedule;

/// How many times a local is read, and one place that reads it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Reads {
    count: u32,
    node: u32,
    /// A statement of `node`, or `ARGUMENT` + a position among the arguments
    /// of its outgoing edges.
    at: u32,
}

impl Reads {
    pub fn add(&mut self, node: NodeIndex, at: usize) {
        *self = Self { count: self.count + 1, node: node.index() as u32, at: at as u32 };
    }
}

const ARGUMENT: u32 = 1 << 31;

/// The reads of each local, in dense slots (see [`ast::dense`]).
/// A local that is never read counts zero.
#[derive(Debug, Clone, Default)]
pub struct Usages {
    index: ast::dense::LocalIndex,
    reads: ast::dense::LocalVec<Reads>,
    /// A read left the function and is still counted.
    inexact: bool,
    /// The blocks merged since the reads were counted.
    merged: Vec<(u32, u32, u32)>,
}

impl Usages {
    /// The reads in statements of every version of `function`, the first
    /// minted first.
    pub(crate) fn of(function: &Function, reads: Vec<Reads>) -> Self {
        Self { index: function.local_index(), reads: ast::dense::LocalVec::of_minted(reads), ..Self::default() }
    }

    /// How many reads of `local` there are.
    pub(crate) fn reads(&self, local: &ast::RcLocal) -> u32 {
        self.get(local).count
    }

    /// The statements of `from` now follow the first `offset` of `to`.
    pub fn merge(&mut self, from: NodeIndex, to: NodeIndex, offset: usize) {
        self.merged.push((from.index() as u32, to.index() as u32, offset as u32));
    }

    /// Place what was counted before blocks merged, and count the arguments.
    fn complete(&mut self, function: &Function) {
        if !self.merged.is_empty() {
            let nodes = self.merged.iter().map(|merge| merge.0.max(merge.1)).max().unwrap() as usize + 1;
            let mut place = (0..nodes as u32).map(|node| (node, 0)).collect::<Vec<_>>();
            for (from, to, offset) in std::mem::take(&mut self.merged).into_iter().rev() {
                place[from as usize] = (place[to as usize].0, place[to as usize].1 + offset);
            }
            for reads in self.reads.minted_mut() {
                if let Some(&(node, offset)) = place.get(reads.node as usize) {
                    reads.node = node;
                    reads.at += offset;
                }
            }
        }
        for node in function.graph().node_indices() {
            self.locate_arguments(function, node, 1);
        }
    }

    fn census(function: &Function) -> Self {
        let mut usages = Self { index: function.local_index(), ..Self::default() };
        // Most versions are read: one allocation instead of growing to the last
        // (a hand-built function has no id segment of its own).
        let minted = ast::current_local_id().saturating_sub(function.minted_ids);
        if (1..1 << 20).contains(&minted) {
            usages.reads.get_mut(ast::dense::Slot::Minted(minted as u32 - 1));
        }
        for node in function.graph().node_indices() {
            usages.locate(function, node, 1);
        }
        usages
    }


    /// Record where `node` reads each local, adding `count` per read.
    fn locate(&mut self, function: &Function, node: NodeIndex, count: u32) {
        let Self { index, reads, .. } = self;
        let mut record = |local: &ast::RcLocal, at: usize| {
            let reads = reads.get_mut(index.slot(local));
            *reads = Reads { count: reads.count + count, node: node.index() as u32, at: at as u32 };
            true
        };
        for (at, statement) in function.block(node).unwrap().iter().enumerate() {
            statement.visit_local_reads(&mut |local| record(local, at));
        }
        self.locate_arguments(function, node, count);
    }

    fn locate_arguments(&mut self, function: &Function, node: NodeIndex, count: u32) {
        let Self { index, reads, .. } = self;
        for (at, (_, argument)) in function.edges(node).flat_map(|edge| &edge.weight().arguments).enumerate() {
            argument.visit_local_reads(&mut |local| {
                let reads = reads.get_mut(index.slot(local));
                *reads = Reads { count: reads.count + count, node: node.index() as u32, at: ARGUMENT | at as u32 };
                true
            });
        }
    }

    /// Record again where `node` reads the locals it defines, after statements
    /// moved. A read that is gone still counts, but has no place.
    fn relocate(&mut self, function: &Function, node: NodeIndex) {
        for statement in function.block(node).unwrap().iter() {
            statement.visit_local_writes(&mut |local| {
                let reads = self.reads.get_mut(self.index.slot(local));
                if reads.node == node.index() as u32 { reads.node = u32::MAX; }
                true
            });
        }
        self.locate(function, node, 0);
    }

    #[inline]
    fn get(&self, local: &ast::RcLocal) -> Reads {
        self.index.find(local).map_or(Reads::default(), |slot| *self.reads.get(slot))
    }

    /// Remove one read; false when the count was already zero.
    #[inline]
    fn decrement(&mut self, local: &ast::RcLocal) -> bool {
        let count = &mut self.reads.get_mut(self.index.slot(local)).count;
        let previous = *count;
        *count = previous.saturating_sub(1);
        *count != previous
    }

    #[cfg(test)]
    fn counts(&self) -> Vec<usize> {
        self.reads.values().map(|reads| reads.count as usize).collect()
    }

    /// How often each local is read, and where one read once is.
    #[cfg(debug_assertions)]
    fn places(&self) -> Vec<(u32, Option<(u32, u32)>)> {
        let mut places = self.reads.values()
            .map(|reads| (reads.count, (reads.count == 1).then_some((reads.node, reads.at)))).collect::<Vec<_>>();
        while places.last().is_some_and(|place| place.0 == 0) { places.pop(); }
        places
    }
}

/// A definition that can move into the only read of its local.
struct Move {
    consumer: u32,
    producer: u32,
    local: u64,
}

/// The producer of a [`Move`] that has been made or is refused for good, or
/// is refused while a function keeps its name.
const DONE: u32 = u32::MAX;
const NAMED: u32 = DONE - 1;

/// What stepping over a statement rules out for moves past it.
const CROSSING_KNOWN: u8 = 1;
const CROSSING_EFFECT: u8 = 2;
const CROSSING_CELL_READ: u8 = 4;

/// Relational reversal changes both operand positions and the operator, leaving
/// the VM's ordered comparison intact. Equality has no reversed operator: its
/// __eq call must retain the original argument order. A primitive literal on
/// either side rules out an equality metamethod; type hints do not.
fn can_reverse_comparison(operation: ast::BinaryOperation, candidate: &ast::RValue) -> bool {
    match operation {
        ast::BinaryOperation::LessThan
        | ast::BinaryOperation::LessThanOrEqual
        | ast::BinaryOperation::GreaterThan
        | ast::BinaryOperation::GreaterThanOrEqual => true,
        ast::BinaryOperation::Equal | ast::BinaryOperation::NotEqual => matches!(
            candidate,
            ast::RValue::Literal(ast::Literal::Nil | ast::Literal::Boolean(_)
                | ast::Literal::Number(_) | ast::Literal::String(_))
        ),
        _ => false,
    }
}

/// Whether moving an inline candidate *past* this already-visited rvalue could
/// reorder an observable event. This includes runtime errors (for example a
/// dynamic table key evaluating to nil), not only explicit side effects.
fn rvalue_blocks_reorder(rvalue: &ast::RValue) -> bool {
    match rvalue {
        // These constructs either execute conditionally or can invoke a
        // metamethod/raise, so moving an effect across them can change order.
        ast::RValue::Call(_)
        | ast::RValue::MethodCall(_)
        | ast::RValue::Select(ast::Select::Call(_) | ast::Select::MethodCall(_))
        | ast::RValue::Index(_)
        | ast::RValue::Binary(_)
        | ast::RValue::IfExpression(_) => true,
        ast::RValue::Unary(unary) => {
            matches!(
                unary.operation,
                ast::UnaryOperation::Length | ast::UnaryOperation::Negate
            ) || ast::is_observable(rvalue)
        }
        // A table with a computed key is a barrier even though its constructor
        // itself normally has no SideEffects implementation; `is_observable`
        // catches the possible nil/NaN key error. Literal-keyed tables remain
        // reorderable, preserving the useful inlining optimization.
        ast::RValue::Table(_) => ast::is_observable(rvalue),
        // A missing global can invoke the environment's __index, which may
        // mutate state or throw. In particular, fetching a callee must not
        // move ahead of an earlier effect in one of its arguments.
        ast::RValue::Global(_) => true,
        _ => ast::is_observable(rvalue),
    }
}

/// Whether evaluating `rvalue` later could write a captured cell. A builtin
/// or a fixed library member (`error`, `debug.traceback`) the chunk cannot
/// have replaced is fetched without running Lua code, so it cannot; a script
/// table's field (`t.x`) may run `__index`, and any call, operator or other
/// index might.
fn may_write_capture_when_moved(rvalue: &ast::RValue, globals: &ast::ChunkGlobals) -> bool {
    !globals.fixed_library_import(rvalue) && ast::effects::may_write_capture(rvalue)
}

/// A global or a constant-key field chain on one (`table.insert`): what
/// GETIMPORT fetches.
fn is_import_path(rvalue: &ast::RValue) -> bool {
    match rvalue {
        ast::RValue::Global(_) => true,
        ast::RValue::Index(index) => {
            matches!(index.right.as_ref(), ast::RValue::Literal(ast::Literal::String(_)))
                && is_import_path(&index.left)
        }
        _ => false,
    }
}

/// Every node of an import-path callee of a `Call` lifted from a FASTCALL or
/// FASTPCALL fallback. The bytecode fetches such a callee after evaluating the
/// arguments, so no part of it is an ordering barrier for them.
fn mark_late_callee(call: &ast::Call, out: &mut Vec<*const ast::RValue>) {
    if !call.callee_after_arguments || !is_import_path(&call.value) {
        return;
    }
    let mut node = call.value.as_ref();
    loop {
        out.push(node as *const _);
        let ast::RValue::Index(index) = node else { break };
        out.push(index.right.as_ref() as *const _);
        node = index.left.as_ref();
    }
}

/// Whether `rvalue` itself may skip evaluating the operand holding `read`.
/// A side-effecting definition cannot be moved into such a position: `local x
/// = effect(); return flag and x` must not become `return flag and effect()`,
/// which skips the call when `flag` is false.
fn evaluates_conditionally(rvalue: &ast::RValue, read: &ast::RcLocal) -> bool {
    match rvalue {
        ast::RValue::Binary(binary)
            if matches!(binary.operation, ast::BinaryOperation::And | ast::BinaryOperation::Or) =>
        {
            rvalue_reads_local(&binary.right, read)
        }
        ast::RValue::IfExpression(if_expression) => {
            rvalue_reads_local(&if_expression.then_value, read)
                || rvalue_reads_local(&if_expression.else_value, read)
        }
        _ => false,
    }
}

/// A `game:GetService("X")` service handle or a `require(...)` module handle.
/// The SSA inliner refuses to fold these into their single use site so they
/// survive as named header locals — `local Players = game:GetService("Players")`,
/// `local AfkConfig = require(...)` — which is how the source is written and what
/// `name_locals` can give a meaningful name (GetService -> PascalCase service,
/// require -> module base name). Refusing to inline is always semantics-preserving:
/// the value is still computed once, read once, in the same position.
/// Never forward a single-result call into the iterator of generalized
/// iteration (`local t = f(); for k, v in t do`). The two nils after it are
/// VM protocol, not source, and are dropped when structuring; `for k, v in
/// f() do` would then spread every result of `f` into the iterator triple.
fn forwards_call_into_generalized_iteration(
    new_rvalue: &ast::RValue,
    use_stat: &ast::Statement,
    local: &ast::RcLocal,
) -> bool {
    let ast::Statement::GenericForInit(ast::GenericForInit(init, Some(origin))) = use_stat else {
        return false;
    };
    matches!(new_rvalue, ast::RValue::Select(_))
        && origin.prep_kind == ast::ForPrepKind::Generic
        && !origin.explicit_nil_args
        && matches!(init.right.first(), Some(ast::RValue::Local(first)) if first == local)
}

/// Never forward a register cell a closure writes, as a bare local, to where
/// Luau hands the register straight to an instruction that runs after a value
/// which may write the cell ([`ast::evaluation_order::late_operand_conflict`],
/// [`ast::evaluation_order::late_store_conflict`]):
/// the copy keeps the value from before that write. `local before = x; return
/// change() < before` must not become `return x > change()`, nor `local key =
/// x; t[key] = change()` become `t[x] = change()`. An incoming upvalue is
/// fetched where it stands (GETUPVAL), and any other expression is evaluated
/// into a temporary there.
fn forwards_cell_into_late_read(
    new_rvalue: &ast::RValue,
    use_stat: &ast::Statement,
    local: &ast::RcLocal,
    shared_register: impl Fn(&ast::RcLocal) -> bool,
) -> bool {
    matches!(new_rvalue, ast::RValue::Local(cell) if shared_register(cell))
        && (ast::evaluation_order::late_operand_conflict(use_stat, local, &ast::effects::may_write_capture)
            || ast::evaluation_order::late_store_conflict(use_stat, local, &ast::effects::may_write_capture))
}

/// The operand of `rvalue` that Luau reads from its register only when the
/// operation itself runs. The compiler hands a register local straight to an
/// arithmetic or comparison instruction and to GETTABLE, so in `v + f()`,
/// `v < f()` and `v[f()]` the call runs first and `v` is read afterwards
/// (`CALL`, then `ADD Rv Rv Rcall`). An effect moved into the other operand
/// therefore still precedes the read, exactly as in the bytecode. Incoming
/// upvalues are fetched eagerly (GETUPVAL), and `..` copies its operands into
/// consecutive registers first, so neither qualifies.
fn late_register_read<'r>(rvalue: &'r ast::RValue, incoming_upvalue_ids: &FxHashSet<u64>) -> Option<&'r ast::RValue> {
    let operand = match rvalue {
        ast::RValue::Binary(binary) if matches!(
            binary.operation,
            ast::BinaryOperation::Add
                | ast::BinaryOperation::Sub
                | ast::BinaryOperation::Mul
                | ast::BinaryOperation::Div
                | ast::BinaryOperation::IDiv
                | ast::BinaryOperation::Mod
                | ast::BinaryOperation::Pow
                | ast::BinaryOperation::Equal
                | ast::BinaryOperation::NotEqual
                | ast::BinaryOperation::LessThan
                | ast::BinaryOperation::LessThanOrEqual
                | ast::BinaryOperation::GreaterThan
                | ast::BinaryOperation::GreaterThanOrEqual
        ) => binary.left.as_ref(),
        ast::RValue::Index(index) => index.left.as_ref(),
        _ => return None,
    };
    matches!(operand, ast::RValue::Local(local) if !incoming_upvalue_ids.contains(&local.stable_id()))
        .then_some(operand)
}

fn is_service_or_require_handle(rvalue: &ast::RValue) -> bool {
    ast::inline_temps::is_service_or_require_handle(rvalue)
}

/// Putting `value` in the place of the only read of `read`.
struct Substitution<'a> {
    read: &'a ast::RcLocal,
    value: Option<ast::RValue>,
    has_side_effects: bool,
    may_write_capture: bool,
    upvalue_to_group: &'a IndexMap<ast::RcLocal, ast::RcLocal>,
    readonly_capture_ids: &'a FxHashSet<u64>,
    incoming_upvalue_ids: Option<&'a FxHashSet<u64>>,
    in_lvalue: bool,
    /// Values the VM fetches only when their operation runs, after the
    /// value's position has been evaluated (see `late_register_read`,
    /// `mark_late_callee`).
    late: Vec<*const ast::RValue>,
}

impl Substitution<'_> {
    /// Whether the value is in place; otherwise nothing changed.
    fn in_statement(&mut self, statement: &mut ast::Statement) -> bool {
        // A FASTPCALL callee is an import fetched after the arguments
        // (`Call::callee_after_arguments`), so an argument definition does not
        // move across it.
        if let ast::Statement::Call(call) = &*statement { mark_late_callee(call, &mut self.late); }
        let mut placed = None;
        statement.visit_lvalues_mut(&mut |lvalue| {
            // A store into a register local's field (`t.k = v`,
            // `t[k] = v`) reads `t` and `k` when SETTABLE runs,
            // after every value the statement assigns.
            if self.may_write_capture
                && let Some(incoming) = self.incoming_upvalue_ids
                && let ast::LValue::Index(index) = &*lvalue
            {
                for operand in [index.left.as_ref(), index.right.as_ref()] {
                    if matches!(operand, ast::RValue::Local(local) if !incoming.contains(&local.stable_id())) {
                        self.late.push(operand as *const ast::RValue);
                    }
                }
            }
            self.in_lvalue = true;
            lvalue.visit_rvalues_mut(&mut |rvalue| { placed = self.in_rvalue(rvalue); placed.is_none() });
            self.in_lvalue = false;
            placed.is_none()
        });
        if placed.is_none() {
            statement.visit_rvalues_mut(&mut |rvalue| { placed = self.in_rvalue(rvalue); placed.is_none() });
        }
        placed == Some(true)
    }

    /// In evaluation order: `Some(false)` at the first value the new one may
    /// not be evaluated after.
    fn in_rvalue(&mut self, rvalue: &mut ast::RValue) -> Option<bool> {
        if let ast::RValue::Local(local) = &*rvalue
            && local == self.read
        {
            ast::node_origins::inlined(self.value.as_mut().unwrap());
            *rvalue = self.value.take().unwrap();
            // success!
            return Some(true);
        }
        if self.has_side_effects && !self.in_lvalue {
            if evaluates_conditionally(rvalue, self.read) { return Some(false); }
            if let ast::RValue::Call(call) | ast::RValue::Select(ast::Select::Call(call)) = &*rvalue {
                mark_late_callee(call, &mut self.late);
            }
        }
        if let ast::RValue::Binary(ast::Binary { left, right, operation, .. }) = rvalue
            && can_reverse_comparison(*operation, self.value.as_ref().unwrap())
            && let ast::RValue::Local(local) = right.as_ref()
            && local == self.read
            && left.has_side_effects()
        {
            ast::node_origins::inlined(self.value.as_mut().unwrap());
            *right = std::mem::replace(left, Box::new(self.value.take().unwrap()));
            *operation = match *operation {
                // Equality reaches this path only with a
                // primitive literal, excluding __eq.
                ast::BinaryOperation::Equal => ast::BinaryOperation::Equal,
                ast::BinaryOperation::NotEqual => ast::BinaryOperation::NotEqual,
                ast::BinaryOperation::LessThanOrEqual => ast::BinaryOperation::GreaterThanOrEqual,
                ast::BinaryOperation::GreaterThanOrEqual => ast::BinaryOperation::LessThanOrEqual,
                ast::BinaryOperation::LessThan => ast::BinaryOperation::GreaterThan,
                ast::BinaryOperation::GreaterThan => ast::BinaryOperation::LessThan,
                _ => unreachable!(),
            };
            return Some(true);
        }
        if self.may_write_capture
            && let Some(incoming) = self.incoming_upvalue_ids
            && let Some(operand) = late_register_read(rvalue, incoming)
        {
            self.late.push(operand as *const ast::RValue);
        }
        let mut placed = None;
        rvalue.visit_rvalues_mut(&mut |child| { placed = self.in_rvalue(child); placed.is_none() });
        if placed.is_none()
            && self.has_side_effects
            && (rvalue_blocks_reorder(rvalue)
                || self.may_write_capture
                    && ast::effects::intrinsic(rvalue, &|local| self.upvalue_to_group.contains_key(local)
                        && !self.readonly_capture_ids.contains(&local.stable_id()))
                        .contains(ast::effects::Effects::CAPTURE_READ))
            && !self.late.contains(&(rvalue as *const ast::RValue))
        {
            // failure :(
            return Some(false);
        }
        placed
    }
}

struct Inliner<'a> {
    function: &'a mut Function,
    local_to_group: &'a RegisterGroups,
    upvalue_to_group: &'a IndexMap<ast::RcLocal, ast::RcLocal>,
    local_usages: &'a mut Usages,
    readonly_capture_ids: &'a FxHashSet<u64>,
    incoming_upvalue_ids: Option<&'a FxHashSet<u64>>,
    globals: std::sync::Arc<ast::ChunkGlobals>,
    trace_origins: bool,
    origin_events: Vec<crate::provenance::InlineEvent>,
    omitted_inline_events: usize,
}

impl<'a> Inliner<'a> {
    fn new(
        function: &'a mut Function,
        local_to_group: &'a RegisterGroups,
        upvalue_to_group: &'a IndexMap<ast::RcLocal, ast::RcLocal>,
        local_usages: &'a mut Usages,
        readonly_capture_ids: &'a FxHashSet<u64>,
        incoming_upvalue_ids: Option<&'a FxHashSet<u64>>,
    ) -> Self {
        Self {
            globals: function.globals.clone(),
            trace_origins: function.provenance.is_some(),
            function,
            local_to_group,
            upvalue_to_group,
            local_usages,
            readonly_capture_ids,
            incoming_upvalue_ids,
            origin_events: Vec::new(),
            omitted_inline_events: 0,
        }
    }

    // TODO: REFACTOR: move to ssa module?
    /// Returns whether another sweep might find more to move: it would look at
    /// a block again that this one changed, with a move left to make.
    fn inline_rvalues(mut self, schedule: &mut schedule::Schedule) -> bool {
        #[cfg(test)]
        if tests::REFERENCE_SCAN.with(std::cell::Cell::get) {
            self.inline_rvalues_by_scanning(schedule);
            return true;
        }
        let mut open = false;
        let mut moves = Vec::new();
        let mut crossing = Vec::new();
        for node_index in 0..schedule.nodes.len() {
            let node = schedule.nodes[node_index];
            let statements = self.function.block(node).unwrap().len();
            if !schedule.visit(node, statements) { continue; }
            if schedule.statistics.sweeps > 1 { self.local_usages.relocate(self.function, node); }
            let idle_pack = self.collect_moves(node, &mut moves);
            if moves.is_empty() { continue; }
            crossing.clear();
            crossing.resize(statements, 0);
            let mut changed = false;
            for moves in moves.chunk_by_mut(|a, b| a.consumer == b.consumer) {
                changed |= if moves[0].consumer < ARGUMENT {
                    self.inline_into_statement(node, moves, &mut crossing)
                } else {
                    self.inline_into_argument(node, moves)
                };
            }
            if changed {
                schedule.changed(node);
                open |= idle_pack || moves.iter().any(|candidate| candidate.producer != DONE);
            }
        }
        if let Some(trace) = &mut self.function.provenance {
            trace.dropped_records += self.omitted_inline_events;
            for event in self.origin_events { trace.inline_event(event); }
        }
        open
    }

    /// The definitions in `node` whose only read is in a later statement of
    /// the block or on an edge out of it: by consumer, nearest producer first.
    /// Returns whether a result pack is read by a statement that cannot take
    /// it; one that can may take that statement's value.
    fn collect_moves(&self, node: NodeIndex, moves: &mut Vec<Move>) -> bool {
        moves.clear();
        let mut idle_pack = false;
        let block = self.function.block(node).unwrap();
        for (producer, statement) in block.iter().enumerate() {
            let ast::Statement::Assign(assign) = statement else { continue };
            if assign.right.len() != 1 { continue; }
            let Some(ast::LValue::Local(local)) = assign.left.first() else { continue };
            let reads = self.local_usages.get(local);
            if reads.count != 1 || reads.node != node.index() as u32 || reads.at as usize <= producer
                || self.upvalue_to_group.contains_key(local)
            {
                continue;
            }
            // Only generic iteration takes a whole result pack.
            if assign.left.len() > 1 {
                if reads.at >= ARGUMENT { continue; }
                if block[reads.at as usize].as_generic_for_init().is_none() {
                    idle_pack = true;
                    continue;
                }
            }
            if moves.is_empty() { moves.reserve(block.len() - producer); }
            moves.push(Move { consumer: reads.at, producer: producer as u32, local: local.stable_id() });
        }
        moves.sort_unstable_by_key(|candidate| (candidate.consumer, std::cmp::Reverse(candidate.producer)));
        idle_pack
    }

    /// Substitute from the nearest producer back to the furthest. Producers
    /// are emptied, never moved, and consumers change only here, so what a
    /// statement before the consumer rules out (`crossing`) stays known.
    fn inline_into_statement(&mut self, node: NodeIndex, moves: &mut [Move], crossing: &mut [u8]) -> bool {
        let Self { function, local_to_group, upvalue_to_group, readonly_capture_ids, incoming_upvalue_ids, globals, .. } = self;
        let index = moves[0].consumer as usize;
        let joined = function.block(node).unwrap()[index].as_assign().and_then(|assign| assign.left[0].as_local())
            .is_some_and(|target| function.unconditional_edge(node).is_some_and(|edge|
                edge.weight().arguments.iter().any(|(_, value)| value.as_local() == Some(target))));
        let keeps_predicates = !function.inlined_elsewhere;
        let defined_on = globals.defined_on.get(function.id).copied();
        let block = function.block_mut(node).unwrap();
        let alone = joined && index + 1 == block.len() && block[..index].iter().filter(|statement| statement.as_empty().is_none()).count() == 1;
        for candidate in moves.iter_mut() {
            if let [ast::LValue::Local(local)] = &block[candidate.producer as usize].as_assign().unwrap().left[..]
                && local.preserve_binding()
                && !ast::assignment_preserves_function_name(&block[index], local)
            {
                let names = &local.0.lock().2;
                let function = !names.is_empty()
                    && names.iter().all(|name| matches!(name.origin, ast::BindingOrigin::Function { .. }));
                candidate.producer = if function { NAMED } else { DONE };
            }
            // A statement evaluates its operands on its own lines: one from a
            // line above was a variable's.
            if keeps_predicates
                && candidate.producer < NAMED
                && let producer = block[candidate.producer as usize].as_assign().unwrap()
                && let [ast::LValue::Local(local)] = &producer.left[..]
                && evaluated_above(producer, &block[index], local, block.get(index + 1))
                && !globals.is_copied(producer.node_origin.1)
                // A copy of a function above comes with its lines.
                && block[..candidate.producer as usize].iter().rev()
                    .find_map(|before| ast::node_origins::statement(before)?.1.first())
                    .max(defined_on)
                    .is_none_or(|before| producer.node_origin.1.first().is_some_and(|line| before <= line))
            {
                local.0.lock().4.declared = true;
                candidate.producer = DONE;
            }
            // Luau jumps on a comparison: one tested as a value was a variable's.
            if keeps_predicates
                && candidate.producer < NAMED
                && let ast::Assign { left, right, .. } = block[candidate.producer as usize].as_assign().unwrap()
                && let [ast::LValue::Local(local)] = &left[..]
                && is_predicate(&right[0])
                && !globals.is_copied(ast::source_lines::value(&right[0]))
                && match &block[index] {
                    ast::Statement::If(branch) => tests(&branch.condition, local),
                    ast::Statement::Assign(assign) => local.0.lock().4.operand && assign.right.len() == 1 && selects_on(&assign.right[0], local),
                    _ => false,
                }
            {
                // `f(a and b)` hands it on to a copy of the function.
                let argument = ast::node_origins::statement(&block[index]).is_some_and(|origin| globals.is_copied(origin.1))
                    && matches!(&right[0], ast::RValue::Binary(binary) if !binary.operation.is_comparator());
                if !argument { local.0.lock().4.assigned = true; }
                candidate.producer = DONE;
            }
        }
        let cell = |local: &ast::RcLocal| upvalue_to_group.contains_key(local);
        let mutable_cell = |local: &ast::RcLocal| cell(local) && !readonly_capture_ids.contains(&local.stable_id());
        let mut changed = false;
        // Every statement from here to the consumer is empty.
        let mut clear = index;
        'again: loop {
            // Whether a move was refused for what the consumer looks like now.
            let mut refused = false;
            let mut crossed = clear;
            let mut allow_side_effects = true;
            // A candidate that may write a captured cell must not move
            // below a stepped-over read of such a cell: `local r = f()`
            // before `x = x + g(r)` would read `x` before `f` runs.
            let mut crossed_capture_read = false;
            for candidate in 0..moves.len() {
                if moves[candidate].producer >= NAMED { continue; }
                let producer = moves[candidate].producer as usize;
                while clear > producer + 1 && block[clear - 1].as_empty().is_some() { clear -= 1; }
                if clear > producer + 1 && crosses_group_write(&block[producer..clear], local_to_group) {
                    continue;
                }
                let assign = block[producer].as_assign().unwrap();
                let new_rvalue = &assign.right[0];
                let new_rvalue_has_side_effects = ast::is_observable(new_rvalue)
                    || !upvalue_to_group.is_empty() && new_rvalue.any_local_read(&mut |local| cell(local));
                if new_rvalue_has_side_effects {
                    crossed = crossed.min(clear);
                    while crossed > producer + 1 && allow_side_effects {
                        crossed -= 1;
                        if crossing[crossed] == 0 {
                            crossing[crossed] = CROSSING_KNOWN | what_crossing_rules_out(&block[crossed], cell, mutable_cell);
                        }
                        allow_side_effects = crossing[crossed] & CROSSING_EFFECT == 0;
                        crossed_capture_read |= crossing[crossed] & CROSSING_CELL_READ != 0;
                    }
                    if !allow_side_effects
                        || crossed_capture_read && may_write_capture_when_moved(new_rvalue, &self.globals)
                    {
                        continue;
                    }
                }
                // Kept a local of the source, but for an operand of `a or require(b).c`.
                if is_service_or_require_handle(new_rvalue) && !alone {
                    moves[candidate].producer = DONE;
                    continue;
                }
                if new_rvalue.nests_deeper_than(ast::MAX_INLINED_DEPTH)
                    || matches!(new_rvalue, ast::RValue::Closure(c) if c.function.lock().retain_for_reconstruction)
                {
                    continue;
                }
                if let [ast::LValue::Local(read)] = &assign.left[..]
                    && !ast::inline_temps::forwards_table_into_prefix(new_rvalue, &block[index], read)
                    && !forwards_call_into_generalized_iteration(new_rvalue, &block[index], read)
                    && !forwards_cell_into_late_read(new_rvalue, &block[index], read, |cell| {
                        mutable_cell(cell)
                            && incoming_upvalue_ids.is_none_or(|ids| !ids.contains(&cell.stable_id()))
                    })
                {
                    // A function moving into the store of its own
                    // name (`M.F = F`, `function M.F`) that line info
                    // shows Luau inlined: the move is proven on a copy
                    // and both statements stay, as the statement
                    // de-inliner may still rebuild calls of `F`;
                    // `ast::fold_function_names` makes it where none
                    // was. `MEDAL_SSA_NAME_FOLD` (diagnostic) folds
                    // here as before.
                    let named_store = matches!(new_rvalue, ast::RValue::Closure(closure)
                            if closure.function.lock().inlined_by_compiler)
                        && read.preserve_binding()
                        && !ast::env_flag!("MEDAL_SSA_NAME_FOLD");
                    let (before, consumer) = block.split_at_mut(index);
                    let consumer = &mut consumer[0];
                    let ast::Assign { left, right, .. } = before[producer].as_assign_mut().unwrap();
                    let read = left[0].as_local().unwrap();
                    let local = read.stable_id();
                    let new_rvalue = right.pop().unwrap();
                    let mut substitution = Substitution {
                        read,
                        has_side_effects: new_rvalue_has_side_effects,
                        may_write_capture: new_rvalue_has_side_effects && ast::effects::may_write_capture(&new_rvalue),
                        value: Some(new_rvalue),
                        upvalue_to_group,
                        readonly_capture_ids,
                        incoming_upvalue_ids: *incoming_upvalue_ids,
                        in_lvalue: false,
                        late: Vec::new(),
                    };
                    if named_store {
                        let moved = substitution.value.clone();
                        let new_rvalue = std::mem::replace(&mut substitution.value, moved);
                        if substitution.in_statement(&mut consumer.clone())
                            && let Some(ast::RValue::Closure(closure)) = &new_rvalue
                        {
                            closure.function.lock().named_store_fold = true;
                        }
                        substitution.value = new_rvalue;
                    } else if substitution.in_statement(consumer) {
                        // TODO: PERF: this is probably inefficient
                        self.local_usages.inexact |= reduce_statement_roots(consumer);
                        if self.trace_origins {
                            let consumer_bindings = consumer.values_written().into_iter().map(ast::RcLocal::stable_id).collect();
                            record_event(&mut self.origin_events, &mut self.omitted_inline_events, crate::provenance::InlineEvent {
                                phase: "ssa_inline", producer: local, consumer_bindings, site_kind: "statement",
                            });
                        }
                        // we dont need to update local usages because tracking usages for a local
                        // with no declarations serves no purpose
                        before[producer] = ast::Empty {}.into();
                        crossing[producer] = CROSSING_KNOWN;
                        finish_moves(moves, local);
                        changed = true;
                        if refused { continue 'again; }
                        continue;
                    }
                    right.extend(substitution.value);
                } else if let Some(generic_for_init) = block[index].as_generic_for_init()
                    // The pack fills the init's trailing slots (`next,
                    // t:GetChildren()` packs state and control); the
                    // leading values stay where they are.
                    && generic_for_init.0.right.len() >= assign.left.len()
                    && let start_index = generic_for_init.0.right.len() - assign.left.len()
                    && generic_for_init.0.right[start_index..].iter().zip(&assign.left)
                        .all(|(r, l)| r.as_local().is_some_and(|r| Some(r) == l.as_local()))
                    && assign.left.iter().all(|l| l.as_local().is_some_and(|l| {
                        let reads = self.local_usages.get(l);
                        reads.count == 1 && (reads.node, reads.at) == (node.index() as u32, index as u32)
                            && !cell(l) && !l.preserve_binding()
                    }))
                    // The leading values are now evaluated before the
                    // pack: none may run code or read a cell it may write.
                    && !(new_rvalue_has_side_effects && generic_for_init.0.right[..start_index].iter().any(|expr| {
                        ast::is_observable(expr) || expr.any_local_read(&mut |local| mutable_cell(local))
                    }))
                {
                    let mut pack = std::mem::replace(&mut block[producer], ast::Empty {}.into()).into_assign().unwrap();
                    crossing[producer] = CROSSING_KNOWN;
                    let init = &mut block[index].as_generic_for_init_mut().unwrap().0.right;
                    init.truncate(start_index);
                    init.push(pack.right.pop().unwrap());
                    for local in &pack.left {
                        let local = local.as_local().unwrap().stable_id();
                        if self.trace_origins {
                            record_event(&mut self.origin_events, &mut self.omitted_inline_events, crate::provenance::InlineEvent {
                                phase: "ssa_inline", producer: local, consumer_bindings: Vec::new(), site_kind: "generic_for_pack",
                            });
                        }
                        finish_moves(moves, local);
                    }
                    changed = true;
                    if refused { continue 'again; }
                    continue;
                }
                refused = true;
            }
            return changed;
        }
    }

    /// Nothing with side effects and nothing that depends on other params
    /// moves into block arguments, because params are assigned in parallel.
    fn inline_into_argument(&mut self, node: NodeIndex, moves: &mut [Move]) -> bool {
        let Self { function, local_to_group, upvalue_to_group, readonly_capture_ids, .. } = self;
        let mut position = (moves[0].consumer - ARGUMENT) as usize;
        let edge = function.edges(node).find(|edge| {
            let here = position < edge.weight().arguments.len();
            if !here { position -= edge.weight().arguments.len(); }
            here
        }).unwrap().id();
        let branches = function.edges(node).nth(1).is_some();
        let mut changed = false;
        let mut clear = function.block(node).unwrap().len();
        for candidate in 0..moves.len() {
            if moves[candidate].producer == DONE { continue; }
            let producer = moves[candidate].producer as usize;
            let block = function.block_mut(node).unwrap();
            while clear > producer + 1 && block[clear - 1].as_empty().is_some() { clear -= 1; }
            let crossed = &block[producer + 1..clear];
            // A candidate must not move below a write of a cell it may read.
            if !upvalue_to_group.is_empty()
                && crossed.iter().any(|statement| statement.any_local_write(&mut |local| upvalue_to_group.contains_key(local)))
            {
                break;
            }
            if !crossed.is_empty() && crosses_group_write(&block[producer..clear], local_to_group) {
                continue;
            }
            let assign = block[producer].as_assign_mut().unwrap();
            let read = assign.left[0].as_local().unwrap().clone();
            if ast::is_observable(&assign.right[0])
                || assign.right[0].any_local_read(&mut |local| upvalue_to_group.contains_key(local))
                || read.preserve_binding()
            {
                continue;
            }
            let mut substitution = Substitution {
                read: &read,
                value: assign.right.pop(),
                has_side_effects: false,
                may_write_capture: false,
                upvalue_to_group,
                readonly_capture_ids,
                incoming_upvalue_ids: None,
                in_lvalue: false,
                late: Vec::new(),
            };
            let argument = &mut function.graph_mut().edge_weight_mut(edge).unwrap().arguments[position];
            let parameter = argument.0.stable_id();
            let inlined = substitution.in_rvalue(&mut argument.1) == Some(true);
            if inlined && branches && matches!(argument.1, ast::RValue::Literal(_))
                && local_to_group.get(&argument.0).is_some_and(|group| local_to_group.get(&read) == Some(group))
            {
                argument.0.0.lock().4.initial = true;
            }
            let new_rvalue = substitution.value;
            let block = function.block_mut(node).unwrap();
            if inlined {
                block[producer] = ast::Empty {}.into();
                if self.trace_origins {
                    record_event(&mut self.origin_events, &mut self.omitted_inline_events, crate::provenance::InlineEvent {
                        phase: "ssa_inline", producer: read.stable_id(), consumer_bindings: vec![parameter], site_kind: "phi_argument",
                    });
                }
                finish_moves(moves, read.stable_id());
                changed = true;
            } else {
                block[producer].as_assign_mut().unwrap().right.push(new_rvalue.unwrap());
            }
        }
        changed
    }
}

fn is_predicate(value: &ast::RValue) -> bool {
    match value {
        ast::RValue::Unary(unary) => unary.operation == ast::UnaryOperation::Not,
        ast::RValue::Binary(binary) => binary.operation.is_comparator()
            || matches!(binary.operation, ast::BinaryOperation::And | ast::BinaryOperation::Or),
        _ => false,
    }
}

/// Whether `value` is one or another for the truth of `local`.
fn selects_on(value: &ast::RValue, local: &ast::RcLocal) -> bool {
    match value {
        ast::RValue::Binary(binary) if matches!(binary.operation, ast::BinaryOperation::And | ast::BinaryOperation::Or) =>
            tests(&binary.left, local),
        ast::RValue::IfExpression(select) => tests(&select.condition, local),
        _ => false,
    }
}

/// Whether `condition` takes the truth of `local`.
fn tests(condition: &ast::RValue, local: &ast::RcLocal) -> bool {
    match condition {
        ast::RValue::Local(read) => read == local,
        ast::RValue::Unary(unary) => unary.operation == ast::UnaryOperation::Not && tests(&unary.value, local),
        ast::RValue::Binary(binary) => matches!(binary.operation, ast::BinaryOperation::And | ast::BinaryOperation::Or)
            && (tests(&binary.left, local) || tests(&binary.right, local)),
        _ => false,
    }
}

/// Whether `producer` ends above the line what reads its `local` in
/// `consumer` starts on. `next`: the statement after `consumer`.
fn evaluated_above(producer: &ast::Assign, consumer: &ast::Statement, local: &ast::RcLocal, next: Option<&ast::Statement>) -> bool {
    use ast::{RValue, Select, Statement};
    let value = &producer.right[0];
    if matches!(value, RValue::Literal(_) | RValue::Local(_) | RValue::VarArg(_) | RValue::Select(Select::VarArg(_))) { return false; }
    let below = |end: u32| ast::node_origins::statement(consumer).and_then(|origin| origin.1.last()).is_some_and(|last| end < last);
    if !producer.node_origin.1.last().is_some_and(below) { return false; }
    let mut lines = ast::source_lines::value(value);
    lines.merge(producer.node_origin.1);
    let Some(mut end) = lines.last() else { return false };
    // The result of a call that ends below a function it takes, called there.
    if matches!(value, RValue::Call(call) | RValue::Select(Select::Call(call)) if matches!(call.arguments.last(), Some(RValue::Closure(_))))
        && matches!(reading(consumer, local), Some(RValue::Call(call) | RValue::Select(Select::Call(call))) if call.value.as_local() == Some(local))
    {
        end += 1;
    }
    if !below(end) { return false; }
    let table = matches!(value, RValue::Table(_));
    match reading(consumer, local) {
        // An operator goes on over lines; a comparison seldom does.
        Some(RValue::Binary(binary)) if !table => match consumer {
            Statement::If(_) => binary.operation.is_comparator(),
            // Not above the line what takes its result starts on.
            Statement::Assign(assign) if !matches!(binary.operation, ast::BinaryOperation::And | ast::BinaryOperation::Or) =>
                assign.left[0].as_local().zip(next)
                .is_some_and(|(result, next)| read_on(next, result, reading(next, result)).is_some_and(|start| end < start)),
            _ => false,
        },
        reader => {
            // No instruction carries the end of a table.
            if table && !matches!((reader, consumer), (Some(RValue::Call(_) | RValue::MethodCall(_) | RValue::Select(_) | RValue::Table(_)), _)
                | (None, Statement::Call(_) | Statement::MethodCall(_)))
                && !matches!((reader, consumer), (None, Statement::Assign(assign)) if assign.left[0].as_index().is_some())
            {
                return false;
            }
            read_on(consumer, local, reader).is_some_and(|start| end < start)
        }
    }
}

/// The line the read of `local` in `statement`, by the expression `reader` or
/// else by the statement itself, starts on.
fn read_on(statement: &ast::Statement, local: &ast::RcLocal, reader: Option<&ast::RValue>) -> Option<u32> {
    use ast::{RValue, Select, Statement};
    // A method call may follow the call it is of.
    let chained = |call: &ast::MethodCall| call.value.as_local() == Some(local) && ast::source_lines::is_chained(call);
    let origin = match reader {
        Some(RValue::Binary(_) | RValue::IfExpression(_)) => return None,
        Some(RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))) if chained(call) => return None,
        Some(reader) => ast::node_origins::value(reader)?,
        None => match statement {
            Statement::MethodCall(call) if chained(call) => return None,
            Statement::Return(ret) if ret.values.len() > 1 => return None,
            Statement::Call(_) | Statement::MethodCall(_) | Statement::Return(_) | Statement::If(_) | Statement::Assign(_) =>
                ast::node_origins::statement(statement)?,
            _ => return None,
        },
    };
    origin.1.first()
}

/// The expression in `statement` that reads `local` itself.
fn reading<'a>(statement: &'a ast::Statement, local: &ast::RcLocal) -> Option<&'a ast::RValue> {
    let mut reader = None;
    let mut visit = |value: &'a ast::RValue| {
        if value.as_local() != Some(local) { reader = read_in(value, local); }
        reader.is_none()
    };
    if statement.visit_rvalues(&mut visit) {
        statement.visit_lvalues(&mut |left| left.visit_rvalues(&mut visit));
    }
    reader
}

/// The expression in `value` that reads `local` itself.
fn read_in<'a>(value: &'a ast::RValue, local: &ast::RcLocal) -> Option<&'a ast::RValue> {
    let mut found = None;
    value.visit_rvalues(&mut |child| {
        found = if child.as_local() == Some(local) { Some(value) } else { read_in(child, local) };
        found.is_none()
    });
    found
}

fn record_event(
    events: &mut Vec<crate::provenance::InlineEvent>,
    omitted: &mut usize,
    event: crate::provenance::InlineEvent,
) {
    if events.len() < crate::provenance::RECORD_LIMIT { events.push(event); } else { *omitted += 1; }
}

/// The read of `local` is gone: no other definition of it can move there.
fn finish_moves(moves: &mut [Move], local: u64) {
    for candidate in moves.iter_mut().filter(|candidate| candidate.local == local) {
        candidate.producer = DONE;
    }
}

/// What stepping over `statement` rules out. We cant move a side effect across
/// an upvalue write because it, for ex. a non-local function call, might
/// access the upvalue.
fn what_crossing_rules_out(
    statement: &ast::Statement,
    cell: impl Fn(&ast::RcLocal) -> bool,
    mutable_cell: impl Fn(&ast::RcLocal) -> bool,
) -> u8 {
    if ast::statement_is_observable(statement) || statement.any_local_write(&mut |local| cell(local)) {
        CROSSING_EFFECT
    } else if statement.any_local_read(&mut |local| mutable_cell(local)) {
        CROSSING_CELL_READ
    } else {
        0
    }
}

/// Whether the first of `statements` reads a register one of the others writes
/// (its group): moved below them, it would read what they wrote.
///
/// -- we dont want to inline `tostring(a)` into `print(b)`
/// local print = print
/// local a = 1
/// while true do
///     local b = tostring(a)
///     a = 1
///     print(b)
/// end
fn crosses_group_write(statements: &[ast::Statement], local_to_group: &RegisterGroups) -> bool {
    let (producer, crossed) = statements.split_first().unwrap();
    let group = |local: &ast::RcLocal| local_to_group.get(local);
    if !producer.any_local_read(&mut |read| group(read).is_some_and(|read| {
        crossed.iter().any(|statement| statement.any_local_write(&mut |written| group(written) == Some(read)))
    })) {
        return false;
    }
    let mut written = FxHashSet::<usize>::default();
    for statement in crossed.iter().rev() {
        // The writes of a statement that itself reads a register written below
        // it do not count.
        if !statement.any_local_read(&mut |local| group(local).is_some_and(|group| written.contains(group))) {
            statement.visit_local_writes(&mut |local| {
                written.extend(group(local));
                true
            });
        }
    }
    producer.any_local_read(&mut |local| group(local).is_some_and(|group| written.contains(group)))
}

/// Whether `reduce` may return anything but `value` itself.
fn may_reduce(value: &ast::RValue) -> bool {
    match value {
        ast::RValue::Unary(_) | ast::RValue::IfExpression(_) => true,
        ast::RValue::Binary(binary) => match binary.operation {
            ast::BinaryOperation::And | ast::BinaryOperation::Or => true,
            ast::BinaryOperation::Concat if matches!(*binary.left, ast::RValue::Literal(_)) => true,
            _ => may_reduce(&binary.left) || may_reduce(&binary.right),
        },
        _ => false,
    }
}

/// Reduce exactly the same direct expression roots after each substitution.
/// Replacing one root cannot change the surrounding statement's root slots;
/// neither sibling reductions nor successive reductions may be skipped.
/// Returns whether a local is read less often than before.
fn reduce_statement_roots(statement: &mut ast::Statement) -> bool {
    let reads = |value: &ast::RValue| {
        let mut reads = 0usize;
        value.visit_local_reads(&mut |_| { reads += 1; true });
        reads
    };
    let mut dropped = false;
    #[cfg(test)]
    if tests::REFERENCE_SCHEDULE.with(std::cell::Cell::get) {
        for value in statement.rvalues_mut() {
            *value = std::mem::replace(value, ast::Literal::Nil.into()).reduce();
        }
        return true;
    }
    statement.visit_rvalues_mut(&mut |value| {
        if may_reduce(value) {
            let before = reads(value);
            *value = std::mem::replace(value, ast::Literal::Nil.into()).reduce();
            dropped |= reads(value) != before;
        }
        true
    });
    dropped
}

fn rvalue_reads_local(rvalue: &ast::RValue, local: &ast::RcLocal) -> bool {
    rvalue.any_local_read(&mut |read| read == local)
}

fn decrement_local_usage(
    local_usages: &mut Usages,
    local: &ast::RcLocal,
    usage_changed: &mut impl FnMut(&ast::RcLocal),
) {
    if local_usages.decrement(local) { usage_changed(local); }
}

fn decrement_rvalue_usages(
    local_usages: &mut Usages,
    rvalue: &ast::RValue,
    usage_changed: &mut impl FnMut(&ast::RcLocal),
) {
    rvalue.visit_local_reads(&mut |local| {
        decrement_local_usage(local_usages, local, usage_changed);
        true
    });
}

/// Index of the `local t = {...}` declaration that a SETLIST at `set_list_index`
/// can be folded into once the declaration is moved directly before it.
///
/// The move is only legal when no statement in between reads or writes `t`
/// (closure captures count as reads), and when every entry already in the
/// constructor is total-pure and reads no local written in between (moving the
/// constructor later must not change what those entries evaluate to). A call
/// in between writes no local syntactically but may write a captured cell
/// (`cell`): an entry reading one stays before any statement that can run
/// code (`{a = x, obj:Get()}` reads `x` before the call).
fn movable_table_declaration(
    block: &ast::Block,
    set_list_index: usize,
    object_local: &ast::RcLocal,
    cell: impl Fn(&ast::RcLocal) -> Option<u64>,
) -> Option<usize> {
    let mut written_between: Vec<u64> = Vec::new();
    let mut runs_code_between = false;
    for j in (0..set_list_index).rev() {
        let statement = &block[j];
        if let Some(assign) = statement.as_assign()
            && table_constructor_local(assign).as_ref() == Some(object_local)
        {
            let table = assign.right[0].as_table().unwrap();
            let entries_movable = table.0.iter().all(|(key, value)| {
                key.as_ref().is_none_or(ast::is_total_table_key)
                    && key.iter().chain(std::iter::once(value)).all(|rvalue| {
                    ast::is_total_pure(rvalue)
                        && !rvalue.any_local_read(&mut |local| {
                            let group = cell(local);
                            written_between.contains(&group.unwrap_or_else(|| local.stable_id()))
                                || (runs_code_between && group.is_some())
                        })
                })
            });
            return entries_movable.then_some(j);
        }
        if statement.any_local_read(&mut |local| local == object_local)
            || statement.any_local_write(&mut |local| local == object_local)
        {
            return None;
        }
        runs_code_between |= ast::statement_is_observable(statement);
        // Distinct SSA versions of a captured cell coalesce to the same storage.
        statement.visit_local_writes(&mut |local| {
            written_between.push(cell(local).unwrap_or_else(|| local.stable_id())); true
        });
    }
    None
}

fn table_constructor_local(assign: &ast::Assign) -> Option<ast::RcLocal> {
    if assign.left.len() == 1
        && assign.right.len() == 1
        && assign.right[0].as_table().is_some()
        && let ast::LValue::Local(object_local) = &assign.left[0]
    {
        Some(object_local.clone())
    } else {
        None
    }
}

fn field_assignment_parts<'a>(
    assign: &'a ast::Assign,
    object_local: &ast::RcLocal,
) -> Option<(&'a ast::RValue, &'a ast::RValue)> {
    if assign.left.len() == 1
        && assign.right.len() == 1
        && let ast::LValue::Index(ast::Index {
            left: box ast::RValue::Local(local),
            right,
            ..
        }) = &assign.left[0]
        && local == object_local
    {
        Some((right, &assign.right[0]))
    } else {
        None
    }
}

fn can_fold_table_field_assignment(
    key: &ast::RValue,
    value: &ast::RValue,
    object_local: &ast::RcLocal,
) -> bool {
    !key.has_side_effects()
        && !rvalue_reads_local(key, object_local)
        && !rvalue_reads_local(value, object_local)
}

/// Where a contiguous field store lands in the constructor being folded.
enum FieldSlot {
    Replace(usize),
    MoveToEnd(usize),
    Append,
}

fn fold_table_constructor_field_assignments(
    block: &mut ast::Block,
    local_usages: &mut Usages,
    upvalue_to_group: &IndexMap<ast::RcLocal, ast::RcLocal>,
    sized_by_stores: bool,
    caller_line: Option<u32>,
    usage_changed: &mut impl FnMut(&ast::RcLocal),
) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < block.len() {
        let Some(object_local) = block[i].as_assign().and_then(table_constructor_local) else {
            i += 1;
            continue;
        };
        // A callback may observe the table through this cell before a later
        // field value is evaluated. Folding would postpone the cell assignment.
        if upvalue_to_group.contains_key(&object_local) {
            i += 1;
            continue;
        }
        let table = block[i].as_assign().unwrap().right[0].as_table().unwrap();
        if (sized_by_stores || matches!(table.2, ast::TableShape::NewTable { hash: 0, .. }))
            && ast::stores_record(table, &object_local, &block[i + 1..])
        {
            i += 1;
            continue;
        }

        let table_index = i;
        // Preserve the returned shape of an earlier helper. Stores in the
        // caller can overwrite even literal defaults before the table's
        // first use. Keep them separate until the helper matcher has run.
        // A line difference only defers folding, never proves a call.
        let copied_before = caller_line.filter(|&entry|
            matches!(table.2, ast::TableShape::Template { .. })
                && table.1.1.last().is_some_and(|line| line < entry));
        let initial_len = block[table_index].as_assign().unwrap().right[0]
            .as_table()
            .unwrap()
            .0
            .len();
        let mut listed = None;
        i += 1;
        while i < block.len() {
            if copied_before.is_some_and(|entry| block[i].as_assign()
                .and_then(|store| store.node_origin.1.first()).is_some_and(|line| line >= entry))
            {
                break;
            }
            let Some((key, value)) = block[i]
                .as_assign()
                .and_then(|assign| field_assignment_parts(assign, &object_local))
            else {
                break;
            };

            let table = block[table_index].as_assign().unwrap().right[0]
                .as_table()
                .unwrap();
            if table.0.last().is_some_and(|(key, value)| {
                key.is_none()
                    && matches!(
                        value,
                        ast::RValue::Call(_) | ast::RValue::MethodCall(_) | ast::RValue::VarArg(_)
                    )
            }) || !can_fold_table_field_assignment(key, value, &object_local)
            {
                break;
            }
            // Replacing a nil/zero template field moves this evaluation across the
            // rest of the constructor. Cross only total fields without
            // mutable-cell snapshots; otherwise append in the original order. A
            // key the constructor already lists stays a statement: the later
            // store is a mutation, and `{ k = a, k = b }` is never how a table
            // is written.
            // The last listed entry for the key's slot is the one the store
            // overwrites (`{[0] = 0, [-0] = 10}` keeps 10 in slot 0).
            let initial = &table.0[..initial_len.min(table.0.len())];
            // Long constructors look the key up before comparing it with each.
            let unlisted = initial.len() > 16
                && listed.get_or_insert_with(|| ast::ListedKeys::new(table)).excludes(key);
            let slot = match (!unlisted).then(|| initial
                .iter()
                .rposition(|(k, _)| k.as_ref().is_some_and(|k| ast::same_table_key(k, key))))
                .flatten()
            {
                // A `nil` slot does not keep a `[0]` key under `[-0]`.
                Some(p) if !ast::keeps_listed_key(table.0[p].0.as_ref(), &table.0[p].1, key) => break,
                Some(p)
                    if ast::is_inert_entry_value(&table.0[p].1)
                        && ast::table_replaces_entry(table, p, value)
                        && table.0[p..].iter().all(|(key, value)| {
                            key.as_ref().is_some_and(ast::is_total_table_key)
                                && ast::is_total_pure(value)
                                && !value.any_local_read(&mut |read| upvalue_to_group.contains_key(read))
                        }) => FieldSlot::Replace(p),
                // A DUPTABLE copy keeps its template keys in place and its
                // hash part's size (`ast::table_takes_another_key`): the
                // order `pairs` visits keys in depends on both.
                Some(p) if ast::is_template_placeholder(&table.0[p].1)
                    && ast::is_total_table_key(key)
                    && ast::table_moves_entry_to_end(table, p) =>
                {
                    FieldSlot::MoveToEnd(p)
                }
                Some(_) => break,
                _ if listed.get_or_insert_with(|| ast::ListedKeys::new(table)).lists(table, key) => break,
                _ if !ast::table_takes_another_listed_key(table, listed.as_ref().unwrap(), key) => break,
                _ => FieldSlot::Append,
            };

            decrement_local_usage(local_usages, &object_local, usage_changed);
            let field_assign = std::mem::replace(&mut block[i], ast::Empty {}.into())
                .into_assign()
                .unwrap();
            let line = field_assign.node_origin.1.first();
            let new_key = Box::into_inner(
                field_assign
                    .left
                    .into_iter()
                    .next()
                    .unwrap()
                    .into_index()
                    .unwrap()
                    .right,
            );
            let new_value = field_assign.right.into_iter().next().unwrap();
            let table = block[table_index].as_assign_mut().unwrap().right[0]
                .as_table_mut()
                .unwrap();
            table.note_line(ast::Table::key_tag(&new_key), line);
            match slot {
                FieldSlot::Replace(p) => {
                    decrement_rvalue_usages(local_usages, &table.0[p].1, usage_changed);
                    table.0[p].1 = new_value;
                }
                // The slot keeps the key it was created with: `[0] = 0` stays
                // `[0]` under a store through `[-0]`, as `pairs` shows.
                FieldSlot::MoveToEnd(p) => {
                    let (listed_key, _) = table.0.remove(p);
                    table.0.push((listed_key, new_value));
                }
                FieldSlot::Append => {
                    if let Some(listed) = &mut listed {
                        listed.add(table, &new_key);
                    }
                    table.0.push((Some(new_key), new_value));
                }
            }
            changed = true;
            i += 1;
        }
    }

    changed
}

pub fn inline(
    function: &mut Function,
    local_to_group: &RegisterGroups,
    upvalue_to_group: &IndexMap<ast::RcLocal, ast::RcLocal>,
) {
    inline_with_readonly_captures(function, local_to_group, upvalue_to_group, &FxHashSet::default(), None);
    function.settled = None;
}

/// `readonly_capture_ids` must come from immutable input-cell evidence mapped
/// through this SSA construction's incoming groups. Names/types are not proof;
/// absent evidence uses `inline` and protects every captured destination read.
/// Returns whether doing it again would change nothing.
///
/// `incoming_upvalue_ids` lists every SSA version of this function's incoming
/// upvalues; every other local lives in a register. With it, the inliner uses
/// Luau's late register reads (see `late_register_read`); `None` keeps every
/// captured read an ordering barrier.
pub fn inline_with_readonly_captures(
    function: &mut Function,
    local_to_group: &RegisterGroups,
    upvalue_to_group: &IndexMap<ast::RcLocal, ast::RcLocal>,
    readonly_capture_ids: &FxHashSet<u64>,
    incoming_upvalue_ids: Option<&FxHashSet<u64>>,
) -> bool {
    let census_timer = ast::prof::Timer::new(&ast::prof::I_CENSUS);
    let mut local_usages = match function.usages.take() {
        Some(mut usages) => {
            usages.complete(function);
            #[cfg(debug_assertions)]
            assert_eq!(usages.places(), Usages::census(function).places());
            usages
        }
        None => Usages::census(function),
    };
    drop(census_timer);
    #[cfg(not(test))]
    let dirty_scheduling = !cfg!(feature = "reference-inline-sweeps");
    #[cfg(test)]
    let dirty_scheduling = !tests::REFERENCE_SCHEDULE.with(std::cell::Cell::get);
    let mut schedule = schedule::Schedule::new(function, dirty_scheduling);
    let keep_imports = function.keep_imports;
    let mut open = false;
    let mut changed = true;
    while changed {
        changed = false;
        schedule.begin_sweep();
        let inline_timer = ast::prof::Timer::new(&ast::prof::I_INLINE);
        open = Inliner::new(
            function,
            local_to_group,
            upvalue_to_group,
            &mut local_usages,
            readonly_capture_ids,
            incoming_upvalue_ids,
        )
        .inline_rvalues(&mut schedule);
        drop(inline_timer);
        let dead_timer = ast::prof::Timer::new(&ast::prof::I_DEAD);
        let mut orphans = Vec::new();

        // remove unused locals
        for node_index in 0..schedule.nodes.len() {
            let node = schedule.nodes[node_index];
            let block = function.block_mut(node).unwrap();
            // we check block.ast.len() elsewhere and do `i - ` here and elsewhere so we need to get rid of empty statements
            // TODO: fix ^
            let old_len = block.len();
            block.retain(|s| s.as_empty().is_none());
            if block.len() != old_len { schedule.changed(node); }
            let mut emptied = false;
            for stat_index in 0..block.len() {
                if let ast::Statement::Assign(assign) = &block[stat_index]
                    && assign.left.len() == 1
                    && assign.right.len() == 1
                    && let ast::LValue::Local(local) = &assign.left[0]
                {
                    let rvalue = &assign.right[0];
                    // TODO: REFACTOR: is_some_and
                    if local_usages.get(local).count == 0
                        && !upvalue_to_group.contains_key(local)
                        // A standalone call is already a statement here.
                        // Preserve only an import that requested one result.
                        && !(keep_imports && matches!(rvalue, ast::RValue::Select(_))
                            && is_service_or_require_handle(rvalue))
                        // The declaration of a variable assigned below.
                        && !(matches!(rvalue, ast::RValue::Literal(ast::Literal::Nil)) && local.0.lock().4.assigned)
                    {
                        if rvalue.has_side_effects() {
                            // TODO: PERF: dont clone
                            let new_stat = match rvalue {
                                ast::RValue::Call(call)
                                | ast::RValue::Select(ast::Select::Call(call)) => {
                                    Some(call.clone().into())
                                }
                                ast::RValue::MethodCall(method_call)
                                | ast::RValue::Select(ast::Select::MethodCall(method_call)) => {
                                    Some(method_call.clone().into())
                                }
                                _ => None,
                            };
                            if let Some(new_stat) = new_stat {
                                block[stat_index] = new_stat;
                                changed = true;
                                schedule.changed(node);
                            }
                        } else {
                            // Preserve a closure bound to a *named* local function even
                            // when its only call sites were inlined away by the Luau -O2
                            // compiler (leaving the binding unused). We recover it as a
                            // marked `local function` definition + reconstructed calls
                            // instead of deleting it. One whose code Luau put nowhere is
                            // a function the source never uses: Roblox's compiler gives
                            // its register to the next local at once.
                            let keep_closure = matches!(rvalue, ast::RValue::Closure(c) if {
                                let function = c.function.lock();
                                function.name.is_some() || !function.inlined_by_compiler
                            });
                            // An unused binding whose RHS can RAISE must NOT be deleted:
                            // evaluating e.g. `a < b` (type error), `t.x` (index nil) or
                            // `#x` is observable, even though `has_side_effects` reports it
                            // pure (it is modelled pure only so single-use temps can inline
                            // back). Deleting it would silently swallow that runtime error
                            // (bug C11). This is safe — a single-use def that was inlined is
                            // already emptied by the inliner above (it moves the expression
                            // to the use site, where the raise still occurs), so a def that
                            // still reaches here with zero uses is genuinely never evaluated
                            // elsewhere; keeping it does not double-evaluate.
                            let keep_can_raise = !ast::is_total_pure(rvalue);
                            // A dead NON-EMPTY table constructor is kept for fidelity:
                            // a config/enum table (`local ASSETS = { Image = "rbxassetid://…" }`)
                            // or a table of closures the source never used still
                            // carries strings, numbers and function bodies the reader
                            // wants (ROADMAP C5; oracle class `dropped-const-table`).
                            // Only the empty `{}` stays disposable.
                            let keep_const_table =
                                matches!(rvalue, ast::RValue::Table(t) if !t.0.is_empty());
                            if !keep_closure && !keep_can_raise && !keep_const_table {
                                // An anonymous function literal Luau inlined everywhere
                                // (a callback a copy called in place, `activate(key,
                                // function() ... end)`): kept aside for the de-inliner,
                                // where it counts as no use (`ast::deinline` orphans).
                                if let ast::RValue::Closure(closure) = rvalue
                                    && closure.function.lock().inlined_by_compiler
                                {
                                    orphans.push((local.clone(), closure.clone()));
                                }
                                local_usages.inexact |= rvalue.any_local_read(&mut |_| true);
                                block[stat_index] = ast::Empty {}.into();
                                emptied = true;
                                changed = true;
                                schedule.changed(node);
                            }
                        }
                    }
                }
            }
            if emptied { block.retain(|s| s.as_empty().is_none()); }
        }

        function.orphans.extend(orphans);
        drop(dead_timer);
        let _tables_timer = ast::prof::Timer::new(&ast::prof::I_TABLES);
        let sized_by_stores = function.globals.sized_by_stores;
        let caller_line = function.globals.defined_on.get(function.id).copied();
        for node_index in 0..schedule.nodes.len() {
            let node = schedule.nodes[node_index];
            let block = function.block_mut(node).unwrap();

            // `t = {} t.a = 1` -> `t = { a = 1 }`
            let folded = fold_table_constructor_field_assignments(
                block,
                &mut local_usages,
                upvalue_to_group,
                sized_by_stores,
                caller_line,
                &mut |local| schedule.usage_changed(local),
            );
            if folded {
                changed = true;
                schedule.changed(node);
            }

            // if the first statement is a set_list, we cant inline it anyway
            for i in 1..block.len() {
                if let ast::Statement::SetList(set_list) = &block[i] {
                    let object_local = set_list.object_local.clone();
                    let expected_entries = set_list.index.checked_sub(1);
                    let has_multret_value = set_list.values.last().is_some_and(|value|
                        matches!(value, ast::RValue::VarArg(_) | ast::RValue::Call(_) | ast::RValue::MethodCall(_)));
                    if upvalue_to_group.contains_key(&object_local) {
                        continue;
                    }
                    // `local t = {}` may sit several statements above the SETLIST
                    // when the array items needed temporaries (nested table
                    // constructors, closures, calls). Allocating the empty table
                    // later is unobservable, so move the declaration next to the
                    // SETLIST when nothing in between references `t` and the
                    // constructor's own entries stay pure and unaffected.
                    if block[i - 1]
                        .as_assign()
                        .is_none_or(|assign| assign.left != [object_local.clone().into()])
                        && let Some(decl_index) = movable_table_declaration(block, i, &object_local, |local| {
                            upvalue_to_group.get(local)
                                .filter(|_| !readonly_capture_ids.contains(&local.stable_id()))
                                .map(ast::RcLocal::stable_id)
                        })
                    {
                        block[decl_index..i].rotate_left(1);
                        changed = true;
                        schedule.changed(node);
                    }
                    if let Some(assign) = block[i - 1].as_assign()
                        && assign.left == [object_local.into()]
                        && assign.right.len() == 1
                        && assign.right[0].as_table().is_some_and(|table| {
                            expected_entries
                                == Some(table.0.iter().filter(|(key, _)| key.is_none()).count())
                                && !table.0.last().is_some_and(|(key, value)| key.is_none()
                                    && matches!(value, ast::RValue::VarArg(_) | ast::RValue::Call(_) | ast::RValue::MethodCall(_)))
                                && !has_multret_value
                        })
                    {
                        let set_list = std::mem::replace(&mut block[i], ast::Empty {}.into())
                            .into_set_list()
                            .unwrap();
                        let decremented = local_usages.decrement(&set_list.object_local);
                        debug_assert!(decremented, "a SETLIST reads its table");
                        schedule.usage_changed(&set_list.object_local);
                        let assign = block.get_mut(i - 1).unwrap().as_assign_mut().unwrap();
                        let table = assign.right[0].as_table_mut().unwrap();
                        table.note_list_lines(table.0.iter().filter(|(key, _)| key.is_none()).count(), &set_list);
                        for value in set_list.values {
                            table.0.push((None, value));
                        }
                        if let Some(tail) = set_list.tail {
                            table.0.push((None, tail));
                        }
                        changed = true;
                        schedule.changed(node);
                    }
                    // todo: only inline in changed blocks
                    //cfg::dot::render_to(function, &mut std::io::stdout());
                    //break 'outer;
                }
            }
        }
        #[cfg(test)]
        tests::record_sweep(function, &local_usages);
    }
    schedule.record();
    #[cfg(test)]
    tests::SCHEDULE_STATISTICS.with(|statistics| statistics.set(schedule.statistics));
    // The last sweep folded nothing, so no statement is empty.
    let settled = !open && !local_usages.inexact;
    function.settled = settled.then_some(local_usages);
    settled
}

#[cfg(test)]
mod tests {
    thread_local! {
        // Run the unchanged full-prefix search as a differential oracle. The
        // flag is thread-local so other unit tests cannot see the override.
        pub(super) static REFERENCE_SCAN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static REFERENCE_SCHEDULE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static SCHEDULE_STATISTICS: std::cell::Cell<super::schedule::Statistics> = Default::default();
        static SWEEPS: std::cell::RefCell<Option<Vec<Sweep>>> = const { std::cell::RefCell::new(None) };
    }

    #[derive(Debug, PartialEq)]
    struct Sweep {
        blocks: Vec<(usize, Block)>,
        edges: Vec<(usize, usize, crate::block::BranchType, Vec<(RcLocal, RValue)>)>,
        usages: Vec<usize>,
        origins: Vec<Option<(Vec<ast::node_origins::Input>, bool, bool, Option<&'static str>, bool)>>,
        inline_events: Vec<(u64, Vec<u64>, &'static str)>,
    }

    pub(super) fn record_sweep(function: &Function, usages: &super::Usages) {
        use ast::Traverse;
        SWEEPS.with(|sweeps| {
            let mut sweeps = sweeps.borrow_mut();
            let Some(sweeps) = sweeps.as_mut() else { return; };
            let mut origins = Vec::new();
            let mut origin = |value: Option<&ast::node_origins::Origin>| {
                origins.push(value.and_then(|origin| origin.0.as_ref()).map(|data| (
                    data.inputs.iter().map(|input| (**input).clone()).collect(),
                    data.inlined, data.cloned, data.synthesized, data.incomplete,
                )));
            };
            let mut edges = Vec::new();
            for (node, block) in function.blocks() {
                for statement in block.iter() {
                    origin(ast::node_origins::statement(statement));
                    statement.traverse_rvalues_ref(&mut |value| origin(ast::node_origins::value(value)));
                }
                for edge in function.edges(node) {
                    for (_, value) in &edge.weight().arguments {
                        origin(ast::node_origins::value(value));
                        value.traverse_rvalues_ref(&mut |value| origin(ast::node_origins::value(value)));
                    }
                    edges.push((node.index(), edge.target().index(), edge.weight().branch_type.clone(), edge.weight().arguments.clone()));
                }
            }
            sweeps.push(Sweep {
                blocks: function.blocks().map(|(node, block)| (node.index(), block.clone())).collect(),
                edges,
                usages: usages.counts(),
                origins,
                inline_events: function.provenance.as_ref().map(|trace| trace.inlines.iter()
                    .map(|event| (event.producer, event.consumer_bindings.clone(), event.site_kind)).collect()).unwrap_or_default(),
            });
        });
    }

    fn run_scheduled(
        function: &mut Function,
        groups: &RegisterGroups,
        captures: &IndexMap<RcLocal, RcLocal>,
        reference: bool,
    ) -> (Vec<Sweep>, super::schedule::Statistics) {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                REFERENCE_SCHEDULE.with(|flag| flag.set(false));
                SWEEPS.with(|sweeps| { sweeps.borrow_mut().take(); });
            }
        }
        let _reset = Reset;
        REFERENCE_SCHEDULE.with(|flag| flag.set(reference));
        SWEEPS.with(|sweeps| *sweeps.borrow_mut() = Some(Vec::new()));
        let ids = ast::current_local_id();
        inline(function, groups, captures);
        assert_eq!(ast::current_local_id(), ids, "inlining must not mint identities");
        (SWEEPS.with(|sweeps| sweeps.borrow_mut().take().unwrap()), SCHEDULE_STATISTICS.with(std::cell::Cell::get))
    }

    struct ReferenceScan;
    impl ReferenceScan {
        fn enter() -> Self {
            REFERENCE_SCAN.with(|flag| assert!(!flag.replace(true)));
            Self
        }
    }
    impl Drop for ReferenceScan {
        fn drop(&mut self) { REFERENCE_SCAN.with(|flag| flag.set(false)); }
    }
    use super::{
        evaluates_conditionally, fold_table_constructor_field_assignments, inline,
        rvalue_blocks_reorder,
    };
    use crate::{function::Function, ssa::construct::RegisterGroups};
    use ast::{
        Assign, Binary, Block, Global, Index, LValue, Literal, Local, RValue, RcLocal, Return,
        Statement, Table, LocalRw,
    };
    use ast::FxIndexMap as IndexMap;
    use petgraph::visit::EdgeRef;
    use rustc_hash::FxHashMap;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn local_value(local: &RcLocal) -> RValue {
        RValue::Local(local.clone())
    }

    fn string(value: &str) -> RValue {
        Literal::String(value.as_bytes().to_vec()).into()
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    fn number(value: f64) -> RValue {
        Literal::Number(value).into()
    }

    fn boolean(value: bool) -> RValue {
        Literal::Boolean(value).into()
    }

    fn table_decl(local: &RcLocal) -> Statement {
        let mut assign = Assign::new(
            vec![LValue::Local(local.clone())],
            vec![RValue::Table(Table::default())],
        );
        assign.prefix = true;
        assign.into()
    }

    fn field_assign(object: &RcLocal, key: RValue, value: RValue) -> Statement {
        Assign::new(
            vec![Index::new(local_value(object), key).into()],
            vec![value],
        )
        .into()
    }

    fn return_local(local: &RcLocal) -> Statement {
        Return::new(vec![local_value(local)]).into()
    }

    fn remove_empty(block: &mut Block) {
        block.retain(|statement| statement.as_empty().is_none());
    }

    fn first_table(block: &Block) -> &Table {
        block[0].as_assign().unwrap().right[0].as_table().unwrap()
    }

    /// At `-O0` no store sizes a table: one with a hash part was a constructor.
    #[test]
    fn a_sized_table_folds_where_stores_size_none() {
        for (sized_by_stores, hash, folds) in [(true, 1, false), (false, 1, true), (false, 0, false), (true, 0, false)] {
            let object = RcLocal::default();
            let mut block = Block(vec![
                Assign::new(vec![object.clone().into()],
                    vec![Table(Vec::new(), Default::default(), ast::TableShape::NewTable { hash, array: 0 }).into()]).into(),
                Assign::new(vec![ast::Index::new(object.clone().into(), ast::Literal::String(b"a".to_vec()).into()).into()],
                    vec![ast::Literal::Number(1.0).into()]).into(),
            ]);
            assert_eq!(fold_table_constructor_field_assignments(&mut block, &mut super::Usages::default(),
                &IndexMap::default(), sized_by_stores, None, &mut |_| {}), folds, "{sized_by_stores} {hash}");
        }
    }

    #[test]
    fn returns_an_earlier_template_before_applying_the_callers_stores() {
        for (owner, created, updated, folds) in [
            (Some(20), 3, 21, false), (Some(20), 3, 20, false), (Some(20), 3, 5, true),
            (Some(20), 20, 21, true), (None, 3, 21, true), (Some(20), 3, 0, true)
        ] {
            let object = RcLocal::default();
            let mut table = Table(vec![(Some(string("enabled")), boolean(false))],
                Default::default(), ast::TableShape::Template { keys: 1, waiting: 0 });
            table.1.1 = ast::source_lines::SourceLines::at(created);
            let mut update = field_assign(&object, string("enabled"), boolean(true));
            update.as_assign_mut().unwrap().node_origin.1 = ast::source_lines::SourceLines::at(updated);
            let mut block = Block(vec![
                Assign::new(vec![object.clone().into()], vec![table.into()]).into(), update,
            ]);
            assert_eq!(fold_table_constructor_field_assignments(&mut block,
                &mut super::Usages::default(), &IndexMap::default(), true, owner, &mut |_| {}), folds);
            assert_eq!(first_table(&block).0[0].1, boolean(folds));
            assert_eq!(block[1].as_empty().is_some(), folds);
        }
    }

    fn fold_fields(block: &mut Block) -> bool {
        fold_table_constructor_field_assignments(block, &mut super::Usages::default(), &IndexMap::default(), true, None, &mut |_| {})
    }

    fn inline_block(block: Block) -> Block {
        let mut function = Function::new(0);
        let entry = function.new_block();
        *function.block_mut(entry).unwrap() = block;
        function.set_entry(entry);

        inline(&mut function, &RegisterGroups::default(), &IndexMap::default());

        function.block(entry).unwrap().clone()
    }

    #[test]
    fn dirty_schedule_skips_stable_blocks_without_extending_the_fixed_point() {
        let mut function = Function::new(0);
        let nodes: Vec<_> = (0..129).map(|_| function.new_block()).collect();
        function.set_entry(nodes[0]);
        for &node in &nodes[..128] {
            for _ in 0..16 {
                function.block_mut(node).unwrap().push(ast::Call::new(global("effect"), Vec::new()).into());
            }
        }
        function.block_mut(nodes[128]).unwrap().push(Assign::new(
            vec![RcLocal::default().into()], vec![number(1.0)],
        ).into());
        let mut reference = function.clone();
        let (actual, statistics) = run_scheduled(&mut function, &RegisterGroups::default(), &IndexMap::default(), false);
        let (expected, legacy) = run_scheduled(&mut reference, &RegisterGroups::default(), &IndexMap::default(), true);
        assert_eq!(actual, expected);
        assert_eq!(statistics.sweeps, 2, "only the dead assignment requests another sweep");
        assert_eq!(statistics.sweeps, legacy.sweeps);
        assert_eq!(statistics.blocks_skipped, 128);
        assert_eq!(statistics.usage_invalidations, 0);
        assert_eq!(legacy.statement_visits - statistics.statement_visits, 128 * 16);
    }

    #[test]
    fn global_usage_revision_keeps_table_changes_in_the_legacy_phase_order() {
        let mut function = Function::new(0);
        let first = function.new_block();
        let last = function.new_block();
        function.set_entry(first);
        function.block_mut(first).unwrap().push(ast::Call::new(global("effect"), Vec::new()).into());
        let table = RcLocal::default();
        function.block_mut(last).unwrap().extend([
            table_decl(&table), field_assign(&table, string("value"), number(1.0)), return_local(&table),
        ]);
        let mut reference = function.clone();
        let (actual, statistics) = run_scheduled(&mut function, &RegisterGroups::default(), &IndexMap::default(), false);
        let (expected, legacy) = run_scheduled(&mut reference, &RegisterGroups::default(), &IndexMap::default(), true);
        assert_eq!(actual, expected);
        assert_eq!(statistics.sweeps, 2, "the last inline move must not start a third sweep");
        assert_eq!(statistics.sweeps, legacy.sweeps);
        assert!(statistics.usage_invalidations > 0);
        assert_eq!(statistics.blocks_skipped, 0, "a global usage change conservatively revisits all blocks");
    }

    #[test]
    fn usage_changes_reactivate_other_blocks_and_outgoing_argument_candidates() {
        for edge_use in [false, true] {
            for changed_first in [false, true] {
                let mut function = Function::new(0);
                let nodes: Vec<_> = (0..4).map(|_| function.new_block()).collect();
                function.set_entry(nodes[0]);
                let (candidate, changing) = if changed_first { (nodes[2], nodes[0]) } else { (nodes[0], nodes[2]) };
                let table = RcLocal::default();
                function.block_mut(candidate).unwrap().push(table_decl(&table));
                if edge_use {
                    function.set_edges(candidate, vec![(nodes[3], crate::block::BlockEdge {
                        arguments: vec![(RcLocal::default(), table.clone().into())], ..Default::default()
                    })]);
                } else {
                    function.block_mut(candidate).unwrap().push(return_local(&table));
                }
                // Public hand-built CFGs can redefine the same identity. The
                // second declaration's field fold changes the first block's
                // global eligibility from two reads to exactly one.
                function.block_mut(changing).unwrap().extend([
                    table_decl(&table), field_assign(&table, string("field"), number(1.0)),
                ]);
                function.block_mut(nodes[1]).unwrap().push(ast::Call::new(global("untouched"), Vec::new()).into());
                let mut reference = function.clone();
                let (actual, _) = run_scheduled(&mut function, &RegisterGroups::default(), &IndexMap::default(), false);
                let (expected, _) = run_scheduled(&mut reference, &RegisterGroups::default(), &IndexMap::default(), true);
                assert_eq!(actual, expected, "edge_use={edge_use}, changed_first={changed_first}");
                assert!(function.block(candidate).unwrap().iter().all(|statement| statement.as_assign().is_none()));
            }
        }
    }

    #[test]
    fn scheduled_sweeps_match_reference_with_captures_origins_tables_and_parallel_edges() {
        use ast::Traverse;
        for seed in 0..192usize {
            let mut random = seed + 1;
            let mut next = || {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                random >> 8
            };
            let mut function = Function::new(0);
            let nodes: Vec<_> = (0..8).map(|_| function.new_block()).collect();
            function.set_entry(nodes[0]);
            function.remove_block(nodes[5]); // StableGraph holes must not become scheduled blocks.
            let mut locals: Vec<_> = (0..5).map(|_| RcLocal::default()).collect();
            function.parameters = locals.clone();
            for &node in &nodes {
                if node == nodes[5] { continue; }
                for _ in 0..(2 + next() % 14) {
                    let source = locals[next() % locals.len()].clone();
                    let target = if next() % 7 == 0 { source.clone() } else { RcLocal::default() };
                    let value = match next() % 7 {
                        0 => number((next() % 8) as f64),
                        1 => source.clone().into(),
                        2 => ast::Call::new(global("effect"), vec![source.clone().into()]).into(),
                        3 => Index::new(source.clone().into(), string("field")).into(),
                        4 => Binary::new(source.clone().into(), number(1.0), ast::BinaryOperation::Add).into(),
                        5 => RValue::Table(Table::default()),
                        _ => ast::Closure {
                            node_origin: Default::default(), function: Default::default(),
                            upvalues: vec![ast::Upvalue::Copy(source.clone()), ast::Upvalue::Ref(source.clone())],
                        }.into(),
                    };
                    function.block_mut(node).unwrap().push(Assign::new(vec![target.clone().into()], vec![value]).into());
                    locals.push(target);
                    if next() % 4 == 0 {
                        let table = RcLocal::default();
                        function.block_mut(node).unwrap().extend([
                            table_decl(&table), field_assign(&table, string("item"), source.clone().into()),
                            return_local(&table),
                        ]);
                        locals.push(table);
                    }
                    if next() % 5 == 0 {
                        let table = RcLocal::default();
                        function.block_mut(node).unwrap().extend([
                            table_decl(&table), ast::SetList::new(table.clone(), 1, vec![source.into()], None).into(),
                            return_local(&table),
                        ]);
                        locals.push(table);
                    }
                }
                let argument = locals[next() % locals.len()].clone();
                for _ in 0..next() % 3 {
                    function.graph_mut().add_edge(node, nodes[7], crate::block::BlockEdge {
                        arguments: vec![(RcLocal::default(), argument.clone().into())], ..Default::default()
                    });
                }
            }
            for (node, block) in function.blocks().map(|(node, block)| (node, block.len())).collect::<Vec<_>>() {
                for index in 0..block {
                    let statement = &mut function.block_mut(node).unwrap()[index];
                    let input = ast::node_origins::Input {
                        function: "schedule-test".into(), block: node.index(), statement: index, value: None,
                    };
                    if let Some(origin) = ast::node_origins::statement_mut(statement) {
                        *origin = ast::node_origins::Origin::input(input.clone());
                    }
                    statement.traverse_rvalues(&mut |value| {
                        if let Some(origin) = ast::node_origins::value_mut(value) {
                            *origin = ast::node_origins::Origin::input(input.clone());
                        }
                    });
                }
            }
            function.provenance = Some(Box::new(crate::provenance::FunctionTrace::new(0, "schedule-test".into())));
            let groups = locals.iter().enumerate().map(|(index, local)| (local.clone(), index % 5)).collect();
            let captures = locals.iter().enumerate().filter(|(index, _)| index % 13 == seed % 13)
                .map(|(_, local)| (local.clone(), local.clone())).collect();
            let mut actual = function.clone();
            let mut reference = function.clone(); // Both variants receive equal clone-origin flags.
            let (actual_sweeps, statistics) = run_scheduled(&mut actual, &groups, &captures, false);
            let (reference_sweeps, legacy) = run_scheduled(&mut reference, &groups, &captures, true);
            assert_eq!(actual_sweeps, reference_sweeps, "seed={seed}");
            assert_eq!(statistics.sweeps, legacy.sweeps, "seed={seed}");
        }
    }

    #[test]
    fn indexed_search_matches_full_prefix_with_effects_groups_and_edge_arguments() {
        for seed in 0..96usize {
            let mut random = seed + 1;
            let mut next = || {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                random
            };
            let mut function = Function::new(0);
            let entry = function.new_block();
            let exit = function.new_block();
            function.set_entry(entry);
            let mut locals: Vec<_> = (0..4).map(|_| RcLocal::default()).collect();
            function.parameters = locals.clone();
            for _ in 0..40 {
                let read = locals[next() % locals.len()].clone();
                let rhs = match next() % 6 {
                    0 => number((next() % 8) as f64),
                    1 => read.clone().into(),
                    2 => ast::Call::new(global("effect"), vec![read.clone().into()]).into(),
                    3 => Index::new(read.clone().into(), string("field")).into(),
                    4 => Binary::new(read.clone().into(), number(1.0), ast::BinaryOperation::Add).into(),
                    _ => RValue::Table(Table::default()),
                };
                // Repeated definitions are intentional: public hand-built
                // CFGs need the same conservative behavior as the old scan.
                let target = if next() % 7 == 0 { read } else { RcLocal::default() };
                function.block_mut(entry).unwrap().push(Assign::new(vec![target.clone().into()], vec![rhs]).into());
                locals.push(target);
                if next() % 3 == 0 {
                    let arg = locals[next() % locals.len()].clone();
                    function.block_mut(entry).unwrap().push(ast::Call::new(global("barrier"), vec![arg.into()]).into());
                }
            }
            let params = [RcLocal::default(), RcLocal::default()];
            let arguments = params.iter().map(|param| (param.clone(), locals[next() % locals.len()].clone().into())).collect();
            function.set_edges(entry, vec![(exit, crate::block::BlockEdge { arguments, ..Default::default() })]);
            function.block_mut(exit).unwrap().push(Return::new(params.into_iter().map(RValue::from).collect()).into());
            let groups = locals.iter().enumerate().map(|(index, local)| (local.clone(), index % 5)).collect();
            let captures = locals.iter().enumerate().filter(|(index, _)| index % 11 == seed % 11)
                .map(|(_, local)| (local.clone(), local.clone())).collect();
            let mut reference = function.clone();
            inline(&mut function, &groups, &captures);
            {
                let _reference = ReferenceScan::enter();
                inline(&mut reference, &groups, &captures);
            }
            for (node, block) in function.blocks() {
                assert_eq!(block, reference.block(node).unwrap(), "seed={seed}, node={node:?}");
                let actual: Vec<_> = function.edges(node).map(|edge| edge.weight().arguments.clone()).collect();
                let expected: Vec<_> = reference.edges(node).map(|edge| edge.weight().arguments.clone()).collect();
                assert_eq!(actual, expected, "edge arguments, seed={seed}");
            }
        }
    }

    #[test]
    fn moves_match_the_full_scan_and_a_settled_function_stays() {
        let mut settled_functions = 0;
        for seed in 0..2_000usize {
            ast::reset_local_ids();
            let random = std::cell::Cell::new(seed + 1);
            let next = || {
                random.set(random.get().wrapping_mul(1664525).wrapping_add(1013904223));
                random.get() >> 8
            };
            let mut function = Function::new(0);
            let entry = function.new_block();
            let exit = function.new_block();
            function.set_entry(entry);
            let mut locals: Vec<_> = (0..3).map(|_| RcLocal::default()).collect();
            function.parameters = locals.clone();
            let mut unread = Vec::new();
            for _ in 0..4 + next() % 14 {
                // Mostly the values of the last definitions, as a stack machine reads them.
                let mut read = || match next() % 5 {
                    0 => locals[next() % locals.len()].clone(),
                    _ => unread.pop().unwrap_or_else(|| locals[0].clone()),
                };
                let right: RValue = match next() % 13 {
                    0 => number(0.0),
                    1 => global("g"),
                    2 => read().into(),
                    3 => ast::Call::new(read().into(), vec![read().into()]).into(),
                    4 => ast::Select::Call(ast::Call::new(global("f"), vec![read().into(), read().into()])).into(),
                    5 => Index::new(read().into(), read().into()).into(),
                    6 => Binary::new(read().into(), read().into(), ast::BinaryOperation::LessThan).into(),
                    7 => Binary::new(read().into(), boolean(true), ast::BinaryOperation::Equal).into(),
                    8 => Binary::new(read().into(), read().into(), ast::BinaryOperation::And).into(),
                    9 => ast::Unary::new(read().into(), ast::UnaryOperation::Not).into(),
                    10 => RValue::Table(Table::new(vec![(None, read().into()), (None, read().into())])),
                    11 => ast::Closure {
                        node_origin: Default::default(), function: Default::default(),
                        upvalues: vec![ast::Upvalue::Copy(read())],
                    }.into(),
                    _ => ast::IfExpression::new(read().into(), read().into(), read().into()).into(),
                };
                let statement = match right {
                    RValue::Call(call) if next() % 3 == 0 => Statement::Call(call),
                    right if next() % 6 == 0 => Assign::new(
                        vec![Index::new(read().into(), read().into()).into()], vec![right]).into(),
                    right if next() % 9 == 0 => ast::GenericForInit(
                        Assign::new((0..3).map(|_| RcLocal::default().into()).collect(),
                            vec![right, read().into(), read().into()]), None).into(),
                    right => {
                        let packed = matches!(right, RValue::Call(_)) && next() % 2 == 0;
                        let targets: Vec<_> = (0..if packed { 3 } else { 1 }).map(|_| RcLocal::default()).collect();
                        if next() % 8 == 0 {
                            targets[0].0.lock().add_source_binding(ast::SourceBinding {
                                origin: ast::BindingOrigin::Function { prototype: 0 }, name: "g".into(),
                            });
                        }
                        locals.extend(targets.iter().cloned());
                        unread.extend(targets.iter().rev().cloned());
                        Assign::new(targets.into_iter().map(LValue::Local).collect(), vec![right]).into()
                    }
                };
                function.block_mut(entry).unwrap().push(statement);
            }
            let params = [RcLocal::default(), RcLocal::default()];
            let arguments = params.iter().map(|param| (param.clone(),
                unread.pop().unwrap_or_else(|| locals[next() % locals.len()].clone()).into())).collect();
            function.set_edges(entry, vec![(exit, crate::block::BlockEdge { arguments, ..Default::default() })]);
            function.block_mut(exit).unwrap().push(Return::new(params.into_iter().map(RValue::from).collect()).into());
            let groups = locals.iter().enumerate().map(|(index, local)| (local.clone(), index % 7)).collect();
            let captures: IndexMap<_, _> = locals.iter().enumerate().filter(|(index, _)| index % 11 == seed % 17)
                .map(|(_, local)| (local.clone(), local.clone())).collect();
            let readonly = captures.keys().take(seed % 2).map(RcLocal::stable_id).collect();
            let incoming = captures.keys().skip(seed % 3).map(RcLocal::stable_id).collect();
            let run = |function: &mut Function| super::inline_with_readonly_captures(
                function, &groups, &captures, &readonly, Some(&incoming));
            let outcome = |function: &Function| function.blocks().map(|(node, block)| (block.clone(),
                function.edges(node).map(|edge| edge.weight().arguments.clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
            let mut reference = function.clone();
            let settled = run(&mut function);
            {
                let _reference = ReferenceScan::enter();
                run(&mut reference);
            }
            let actual = outcome(&function);
            assert_eq!(actual, outcome(&reference), "seed={seed}");
            if settled {
                settled_functions += 1;
                run(&mut function);
                assert_eq!(outcome(&function), actual, "seed={seed}");
            }
        }
        assert!((200..1_800).contains(&settled_functions), "{settled_functions} of 2000");
    }

    #[test]
    fn a_refused_move_is_made_once_another_changes_its_consumer() {
        let [flag, value, a, b, c, copy]: [RcLocal; 6] = std::array::from_fn(|_| RcLocal::default());
        let call = || ast::Call::new(global("f"), Vec::new());
        // `flag and value` evaluates `value` conditionally until `flag` is known.
        let block = inline_block(Block(vec![
            Assign::new(vec![flag.clone().into()], vec![boolean(true)]).into(),
            Assign::new(vec![value.clone().into()], vec![call().into()]).into(),
            Return::new(vec![Binary::new(flag.into(), value.into(), ast::BinaryOperation::And).into()]).into(),
        ]));
        assert_eq!(block, Block(vec![Return::new(vec![call().into()]).into()]));

        // The pack fits the loop only after `copy` has moved there.
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);
        function.block_mut(entry).unwrap().extend([
            Assign::new(vec![a.clone().into(), b.clone().into(), c.clone().into()], vec![call().into()]).into(),
            Assign::new(vec![copy.clone().into()], vec![a.into()]).into(),
            ast::GenericForInit::new(copy, b, c).into(),
        ]);
        let mut run = || super::inline_with_readonly_captures(
            &mut function, &RegisterGroups::default(), &IndexMap::default(), &Default::default(), None);
        assert!(!run());
        assert!(run());
        assert_eq!(function.block(entry).unwrap()[0].as_generic_for_init().unwrap().0.right, [call().into()]);
    }

    #[test]
    fn long_effect_barrier_blocks_keep_their_order() {
        let mut block = Block::default();
        for _ in 0..6_000 {
            let value = RcLocal::default();
            block.push(Assign::new(vec![value.clone().into()], vec![ast::Call::new(global("f"), vec![]).into()]).into());
            block.push(ast::Call::new(global("g"), vec![]).into());
            block.push(ast::Call::new(global("h"), vec![value.clone().into()]).into());
        }
        let output = inline_block(block);
        assert_eq!(output.len(), 18_000, "all effectful statements retain their order");
    }

    #[test]
    fn method_lookup_runs_after_arguments_in_pinned_luau() {
        for shape in 0..3 {
            let argument = local("argument");
            let object = local("object");
            let method = ast::MethodCall::new(local_value(&object), "consume".into(), vec![local_value(&argument)]);
            let use_statement = match shape {
                0 => ast::Statement::MethodCall(method),
                1 => Return::new(vec![RValue::MethodCall(method)]).into(),
                _ => Return::new(vec![RValue::Select(ast::Select::MethodCall(method))]).into(),
            };
            let block = Block(vec![
                Assign::new(vec![LValue::Local(argument.clone())],
                    vec![ast::Call::new(global("fetch"), vec![]).into()]).into(),
                use_statement,
            ]);
            let mut result = inline_block(block);
            remove_empty(&mut result);
            // Compiler.cpp emits argument code before NAMECALL. Unlike a dot
            // call, colon syntax does not fetch the method before arguments.
            assert_eq!(result.len(), 1, "shape {shape} unnecessarily keeps the argument temporary");
        }
    }

    #[test]
    fn method_lookup_allows_literal_argument_and_effectful_receiver() {
        for receiver in [false, true] {
            let temporary = local("temporary");
            let object = local("object");
            let value = if receiver { ast::Call::new(global("fetch"), vec![]).into() } else { number(7.0) };
            let method = ast::MethodCall::new(
                if receiver { local_value(&temporary) } else { local_value(&object) },
                "consume".into(), if receiver { vec![] } else { vec![local_value(&temporary)] });
            let mut result = inline_block(Block(vec![
                Assign::new(vec![LValue::Local(temporary)], vec![value]).into(),
                Return::new(vec![RValue::MethodCall(method)]).into(),
            ]));
            remove_empty(&mut result);
            assert_eq!(result.len(), 1, "safe receiver/literal case should still inline");
        }
    }

    #[test]
    fn captured_callee_read_does_not_move_before_argument_callback() {
        for captured in [false, true] {
            let argument = local("argument");
            let callee = local("callee");
            let mut function = Function::new(0);
            let entry = function.new_block();
            *function.block_mut(entry).unwrap() = Block(vec![
                Assign::new(vec![LValue::Local(argument.clone())],
                    vec![ast::Call::new(global("fetch"), vec![]).into()]).into(),
                Return::new(vec![ast::Call::new(local_value(&callee), vec![local_value(&argument)]).into()]).into(),
            ]);
            function.set_entry(entry);
            let captures = if captured { IndexMap::from_iter([(callee.clone(), callee)]) } else { IndexMap::default() };
            inline(&mut function, &RegisterGroups::default(), &captures);
            let result = function.block_mut(entry).unwrap();
            remove_empty(result);
            assert_eq!(result.len(), if captured { 2 } else { 1 });
        }
    }

    #[test]
    fn register_operand_is_read_after_the_call_in_its_other_operand() {
        // `local t = fetch(); return value + t` becomes `return value + fetch()`:
        // Luau reads the register `value` when ADD runs, after the call, so a
        // captured `value` is no barrier. An incoming upvalue is fetched before
        // the call (GETUPVAL) and `..` copies its operands first, so those stay.
        for (shape, incoming, inlined) in [
            ("add", false, true),
            ("less_than", false, true),
            ("index", false, true),
            ("add", true, false),
            ("concat", false, false),
        ] {
            let value = local("value");
            let result = local("result");
            let operand = |operation| Binary::new(local_value(&value), local_value(&result), operation).into();
            let returned: RValue = match shape {
                "add" => operand(ast::BinaryOperation::Add),
                "less_than" => operand(ast::BinaryOperation::LessThan),
                "concat" => operand(ast::BinaryOperation::Concat),
                _ => Index::new(local_value(&value), local_value(&result)).into(),
            };
            let mut function = Function::new(0);
            let entry = function.new_block();
            *function.block_mut(entry).unwrap() = Block(vec![
                Assign::new(vec![LValue::Local(result.clone())],
                    vec![ast::Call::new(global("fetch"), vec![]).into()]).into(),
                Return::new(vec![returned]).into(),
            ]);
            function.set_entry(entry);
            let captures = IndexMap::from_iter([(value.clone(), value.clone())]);
            let incoming_ids = if incoming {
                rustc_hash::FxHashSet::from_iter([value.stable_id()])
            } else {
                rustc_hash::FxHashSet::default()
            };
            super::inline_with_readonly_captures(&mut function, &RegisterGroups::default(), &captures,
                &Default::default(), Some(&incoming_ids));
            let block = function.block_mut(entry).unwrap();
            remove_empty(block);
            assert_eq!(block.len(), if inlined { 1 } else { 2 }, "{shape} incoming={incoming}");
        }
    }

    #[test]
    fn cell_snapshot_stays_where_luau_reads_the_register_late() {
        // `local before = cell` with `change()` able to write `cell`: as the
        // operand of a comparison (reversed or not), the base or key of a
        // store, a method receiver or a constructor key, the register `cell`
        // would be read after the call. An incoming upvalue is fetched where
        // it stands, and with nothing that may write the cell nothing moves.
        for (shape, incoming, inlined) in [
            ("compare", false, false),
            ("store_key", false, false),
            ("store_base", false, false),
            ("receiver", false, false),
            ("constructor_key", false, false),
            ("store_key", true, true),
            ("store_literal", false, true),
        ] {
            let cell = local("cell");
            let before = local("before");
            let target = local("target");
            let change = || -> RValue { ast::Call::new(global("change"), vec![]).into() };
            let store = |base: RValue, key: RValue, value: RValue| -> Statement {
                Assign::new(vec![Index::new(base, key).into()], vec![value]).into()
            };
            let use_statement = match shape {
                "compare" => Return::new(vec![
                    Binary::new(change(), local_value(&before), ast::BinaryOperation::LessThan).into(),
                ]).into(),
                "store_key" => store(local_value(&target), local_value(&before), change()),
                "store_literal" => store(local_value(&target), local_value(&before), number(1.0)),
                "store_base" => store(local_value(&before), string("x"), change()),
                "receiver" => Return::new(vec![
                    ast::MethodCall::new(local_value(&before), "m".into(), vec![change()]).into(),
                ]).into(),
                _ => Return::new(vec![Table::new(vec![(Some(local_value(&before)), change())]).into()]).into(),
            };
            let mut function = Function::new(0);
            let entry = function.new_block();
            *function.block_mut(entry).unwrap() = Block(vec![
                Assign::new(vec![LValue::Local(before.clone())], vec![local_value(&cell)]).into(),
                use_statement,
            ]);
            function.set_entry(entry);
            let captures = IndexMap::from_iter([(cell.clone(), cell.clone())]);
            let incoming_ids = if incoming {
                rustc_hash::FxHashSet::from_iter([cell.stable_id()])
            } else {
                rustc_hash::FxHashSet::default()
            };
            super::inline_with_readonly_captures(&mut function, &RegisterGroups::default(), &captures,
                &Default::default(), Some(&incoming_ids));
            let block = function.block_mut(entry).unwrap();
            remove_empty(block);
            assert_eq!(block.len(), if inlined { 1 } else { 2 }, "{shape} incoming={incoming}: {block}");
        }
    }

    #[test]
    fn captured_callee_and_argument_reads_can_commute() {
        let argument = local("argument");
        let callee = local("callee");
        let captured_value = local("captured_value");
        let mut function = Function::new(0);
        let entry = function.new_block();
        *function.block_mut(entry).unwrap() = Block(vec![
            Assign::new(vec![LValue::Local(argument.clone())], vec![local_value(&captured_value)]).into(),
            Return::new(vec![ast::Call::new(local_value(&callee), vec![local_value(&argument)]).into()]).into(),
        ]);
        function.set_entry(entry);
        let captures = IndexMap::from_iter([(callee.clone(), callee), (captured_value.clone(), captured_value)]);
        inline(&mut function, &RegisterGroups::default(), &captures);
        let result = function.block_mut(entry).unwrap();
        remove_empty(result);
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn field_fold_preserves_effectful_suffix_order_and_captured_table_cell() {
        let config = local("config");
        let mut block = Block(vec![
            table_decl(&config),
            field_assign(
                &config,
                string("first"),
                ast::Call::new(global("first"), vec![]).into(),
            ),
        ]);
        block[0].as_assign_mut().unwrap().right[0] = Table::new(vec![
            (Some(string("first")), Literal::Nil.into()),
            (
                Some(string("second")),
                ast::Call::new(global("second"), vec![]).into(),
            ),
        ])
        .into();
        assert!(fold_fields(&mut block));
        let output = block.to_string();
        assert!(
            output.find("second()").unwrap() < output.find("first()").unwrap(),
            "{output}"
        );

        let mut captured = Block(vec![
            table_decl(&config),
            field_assign(
                &config,
                string("value"),
                ast::Call::new(global("observe"), vec![]).into(),
            ),
        ]);
        let before = captured.to_string();
        let protected = IndexMap::from_iter([(config.clone(), config.clone())]);
        assert!(!fold_table_constructor_field_assignments(
            &mut captured,
            &mut super::Usages::default(),
            &protected,
            true,
            None,
            &mut |_| {},
        ));
        assert_eq!(captured.to_string(), before);
    }

    #[test]
    fn folds_consecutive_field_assignments_into_constructor() {
        let config = local("config");
        let mut block = Block(vec![
            table_decl(&config),
            field_assign(&config, string("Enabled"), boolean(true)),
            field_assign(&config, string("Range"), number(20.0)),
            return_local(&config),
        ]);

        assert!(fold_fields(&mut block));
        remove_empty(&mut block);

        assert_eq!(
            block.to_string(),
            "local config = { Enabled = true, Range = 20 }\nreturn config"
        );
    }

    #[test]
    fn preserves_order_and_dynamic_local_keys() {
        let config = local("config");
        let key = local("key");
        let mut block = Block(vec![
            table_decl(&config),
            field_assign(&config, string("Enabled"), boolean(true)),
            field_assign(&config, local_value(&key), number(20.0)),
            return_local(&config),
        ]);

        assert!(fold_fields(&mut block));
        remove_empty(&mut block);

        let table = first_table(&block);
        assert_eq!(
            table.0,
            vec![
                (Some(string("Enabled")), boolean(true)),
                (Some(local_value(&key)), number(20.0)),
            ]
        );
    }

    #[test]
    fn stops_at_non_consecutive_statement() {
        let config = local("config");
        let other = local("other");
        let mut block = Block(vec![
            table_decl(&config),
            field_assign(&config, string("Enabled"), boolean(true)),
            Assign::new(vec![LValue::Local(other.clone())], vec![number(1.0)]).into(),
            field_assign(&config, string("Range"), number(20.0)),
            return_local(&config),
        ]);

        assert!(fold_fields(&mut block));
        remove_empty(&mut block);

        assert_eq!(
            first_table(&block).0,
            vec![(Some(string("Enabled")), boolean(true))]
        );
        assert!(matches!(&block[2], Statement::Assign(assign)
            if matches!(&assign.left[0], LValue::Index(index)
                if index.left.as_ref() == &local_value(&config)
                    && index.right.as_ref() == &string("Range"))));
    }

    #[test]
    fn does_not_fold_key_that_reads_constructed_table() {
        let config = local("config");
        let self_key = Index::new(local_value(&config), string("Name")).into();
        let mut block = Block(vec![
            table_decl(&config),
            field_assign(&config, self_key, number(1.0)),
            return_local(&config),
        ]);

        assert!(!fold_fields(&mut block));
        assert!(first_table(&block).0.is_empty());
        assert!(matches!(&block[1], Statement::Assign(_)));
    }

    #[test]
    fn does_not_fold_value_that_reads_constructed_table() {
        let config = local("config");
        let mut block = Block(vec![
            table_decl(&config),
            field_assign(&config, string("Self"), local_value(&config)),
            return_local(&config),
        ]);

        assert!(!fold_fields(&mut block));
        assert!(first_table(&block).0.is_empty());
        assert!(matches!(&block[1], Statement::Assign(_)));
    }

    #[test]
    fn does_not_fold_side_effectful_key() {
        let config = local("config");
        let mut block = Block(vec![
            table_decl(&config),
            field_assign(&config, global("dynamicKey"), number(1.0)),
            return_local(&config),
        ]);

        assert!(!fold_fields(&mut block));
        assert!(first_table(&block).0.is_empty());
        assert!(matches!(&block[1], Statement::Assign(_)));
    }

    #[test]
    fn full_inline_updates_usage_after_removed_field_assignment() {
        let config = local("config");
        let block = inline_block(Block(vec![
            Assign::new(
                vec![LValue::Local(config.clone())],
                vec![RValue::Table(Table::default())],
            )
            .into(),
            field_assign(&config, string("Enabled"), boolean(true)),
            return_local(&config),
        ]));

        assert_eq!(block.to_string(), "return { Enabled = true }");
    }

    #[test]
    fn dynamic_table_constructor_blocks_effect_reordering() {
        let key = local("key");
        let table = RValue::Table(Table::new(vec![(
            Some(local_value(&key)),
            number(1.0),
        )]));
        assert!(
            rvalue_blocks_reorder(&table),
            "a nil/NaN-capable table key must stay before side effects"
        );
        assert!(rvalue_blocks_reorder(&RValue::Binary(Binary::new(
            local_value(&key),
            number(1.0),
            ast::BinaryOperation::Add,
        ))));
    }

    #[test]
    fn global_callee_lookup_stays_after_an_earlier_call() {
        let value = local("value");
        let mut block = inline_block(Block(vec![
            Assign::new(
                vec![LValue::Local(value.clone())],
                vec![ast::Call::new(global("fetch"), vec![]).into()],
            )
            .into(),
            ast::Call::new(global("sink"), vec![local_value(&value)]).into(),
        ]));
        remove_empty(&mut block);
        assert_eq!(block.len(), 2, "{block}");
        assert!(matches!(&block[0], Statement::Assign(_)), "{block}");
        assert!(matches!(&block[1], Statement::Call(call)
            if call.arguments == vec![local_value(&value)]), "{block}");
    }

    #[test]
    fn equality_inlining_preserves_metamethod_operand_order_despite_type_hints() {
        for operation in [ast::BinaryOperation::Equal, ast::BinaryOperation::NotEqual] {
            let right = local("right_value");
            right.0.lock().1 = Some("number".into());
            let lhs: RValue = ast::Call::new(global("left"), vec![]).into();
            let mut block = inline_block(Block(vec![
                Assign::new(vec![right.clone().into()], vec![ast::Call::new(global("right"), vec![]).into()]).into(),
                Return::new(vec![Binary::new(lhs.clone(), local_value(&right), operation).into()]).into(),
            ]));
            remove_empty(&mut block);
            assert_eq!(block.len(), 2, "{block}");
            let comparison = block[1].as_return().unwrap().values[0].as_binary().unwrap();
            assert_eq!(*comparison.left, lhs);
            assert_eq!(*comparison.right, local_value(&right));
            assert_eq!(comparison.operation, operation);
        }
    }

    #[test]
    fn comparison_reversal_retains_relational_and_primitive_equality_cases() {
        for (operation, candidate, reversed) in [
            (ast::BinaryOperation::LessThan, ast::Call::new(global("right"), vec![]).into(), ast::BinaryOperation::GreaterThan),
            (ast::BinaryOperation::Equal, number(7.0), ast::BinaryOperation::Equal),
        ] {
            let right = local("right_value");
            let lhs: RValue = ast::Call::new(global("left"), vec![]).into();
            let mut block = inline_block(Block(vec![
                Assign::new(vec![right.clone().into()], vec![candidate.clone()]).into(),
                Return::new(vec![Binary::new(lhs.clone(), local_value(&right), operation).into()]).into(),
            ]));
            remove_empty(&mut block);
            assert_eq!(block.len(), 1, "{block}");
            let comparison = block[0].as_return().unwrap().values[0].as_binary().unwrap();
            assert_eq!(*comparison.left, candidate);
            assert_eq!(*comparison.right, lhs);
            assert_eq!(comparison.operation, reversed);
        }
    }

    #[test]
    fn global_barrier_still_allows_total_values_and_local_callees() {
        for (callee, candidate) in [
            (global("sink"), number(7.0)),
            (
                local_value(&local("sink")),
                ast::Call::new(global("fetch"), vec![]).into(),
            ),
        ] {
            let value = local("value");
            let mut block = inline_block(Block(vec![
                Assign::new(vec![LValue::Local(value.clone())], vec![candidate]).into(),
                ast::Call::new(callee, vec![local_value(&value)]).into(),
            ]));
            remove_empty(&mut block);
            assert_eq!(block.len(), 1, "{block}");
            assert!(matches!(&block[0], Statement::Call(_)), "{block}");
        }
    }

    #[test]
    fn reconstruction_candidate_survives_until_child_bodies_exist() {
        for retain in [false, true] {
            let helper = local("adjust");
            let closure = ast::Closure { node_origin: Default::default(), function: Default::default(), upvalues: vec![] };
            closure.function.lock().retain_for_reconstruction = retain;
            let mut block = inline_block(Block(vec![
                Assign::new(vec![helper.clone().into()], vec![closure.into()]).into(),
                Return::new(vec![local_value(&helper)]).into(),
            ]));
            remove_empty(&mut block);
            assert_eq!(block.len(), if retain { 2 } else { 1 }, "{block}");
        }
    }

    #[test]
    fn side_effecting_value_is_not_moved_into_short_circuit_rhs() {
        let flag = local("flag");
        let value = local("value");
        let expression = RValue::Binary(Binary::new(
            local_value(&flag),
            local_value(&value),
            ast::BinaryOperation::And,
        ));
        assert!(evaluates_conditionally(&expression, &value));
        assert!(!evaluates_conditionally(&expression, &flag));
    }
}

#[cfg(test)]
mod set_list_fold_through_tests {
    use super::movable_table_declaration;
    use ast::{Assign, Block, Call, Global, LValue, Literal, Local, RValue, RcLocal, SetList, Statement, Table};

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn table_decl(local: &RcLocal, entries: Vec<(Option<RValue>, RValue)>) -> Statement {
        let mut assign = Assign::new(
            vec![LValue::Local(local.clone())],
            vec![RValue::Table(Table::new(entries))],
        );
        assign.prefix = true;
        assign.into()
    }

    fn call_assign(target: &RcLocal, callee: &str, arguments: Vec<RValue>) -> Statement {
        let mut assign = Assign::new(
            vec![LValue::Local(target.clone())],
            vec![Call::new(RValue::Global(Global::from(callee)), arguments).into()],
        );
        assign.prefix = true;
        assign.into()
    }

    fn set_list(object: &RcLocal, values: Vec<RValue>, tail: Option<RValue>) -> Statement {
        SetList::new(object.clone(), 1, values, tail).into()
    }

    #[test]
    fn declaration_moves_past_unrelated_temporaries() {
        let t = local("t");
        let x = local("x");
        let y = local("y");
        let block = Block(vec![
            table_decl(&t, Vec::new()),
            call_assign(&x, "f", Vec::new()),
            call_assign(&y, "g", vec![RValue::Local(x.clone())]),
            set_list(&t, vec![RValue::Local(x.clone()), RValue::Local(y.clone())], None),
        ]);
        assert_eq!(movable_table_declaration(&block, 3, &t, |_| None), Some(0));
    }

    #[test]
    fn declaration_stays_when_the_table_is_referenced_in_between() {
        let t = local("t");
        let x = local("x");
        let block = Block(vec![
            table_decl(&t, Vec::new()),
            call_assign(&x, "f", vec![RValue::Local(t.clone())]),
            set_list(&t, vec![RValue::Local(x.clone())], None),
        ]);
        assert_eq!(movable_table_declaration(&block, 2, &t, |_| None), None);
    }

    #[test]
    fn declaration_stays_when_an_entry_reads_a_local_written_in_between() {
        let t = local("t");
        let x = local("x");
        let block = Block(vec![
            table_decl(
                &t,
                vec![(
                    Some(Literal::String(b"n".to_vec()).into()),
                    RValue::Local(x.clone()),
                )],
            ),
            call_assign(&x, "f", Vec::new()),
            set_list(&t, vec![RValue::Local(x.clone())], None),
        ]);
        assert_eq!(movable_table_declaration(&block, 2, &t, |_| None), None);
    }

    #[test]
    fn pure_entries_move_with_the_declaration() {
        let t = local("t");
        let x = local("x");
        let block = Block(vec![
            table_decl(
                &t,
                vec![(
                    Some(Literal::String(b"n".to_vec()).into()),
                    Literal::Number(1.0).into(),
                )],
            ),
            call_assign(&x, "f", Vec::new()),
            set_list(&t, vec![RValue::Local(x.clone())], Some(Call::new(RValue::Global(Global::from("g")), Vec::new()).into())),
        ]);
        assert_eq!(movable_table_declaration(&block, 2, &t, |_| None), Some(0));
    }

    #[test]
    fn declaration_keeps_dynamic_key_errors_before_calls() {
        let t = local("t");
        let key = local("key");
        let x = local("x");
        let block = Block(vec![
            table_decl(&t, vec![(Some(key.into()), Literal::Number(9.0).into())]),
            call_assign(&x, "observe", Vec::new()),
            set_list(&t, vec![x.into()], None),
        ]);
        assert_eq!(movable_table_declaration(&block, 2, &t, |_| None), None);
    }

    #[test]
    fn declaration_compares_capture_groups_across_ssa_versions() {
        let t = local("t");
        let before = local("before");
        let after = local("after");
        let block = Block(vec![
            table_decl(&t, vec![(Some(Literal::String(b"Value".to_vec()).into()), before.clone().into())]),
            Assign::new(vec![after.clone().into()], vec![Literal::Number(99.0).into()]).into(),
            set_list(&t, vec![Literal::Number(1.0).into()], None),
        ]);
        for same_cell in [false, true] {
            let group = |local: &RcLocal| if local == &before { Some(before.stable_id()) }
                else if local == &after { Some(if same_cell { before.stable_id() } else { after.stable_id() }) }
                else { None };
            assert_eq!(movable_table_declaration(&block, 2, &t, group), (!same_cell).then_some(0));
        }
    }

    #[test]
    fn unfolded_multret_tail_is_not_truncated() {
        let t = local("t");
        let x = local("x");
        let statement = set_list(
            &t,
            vec![RValue::Local(x.clone())],
            Some(Call::new(RValue::Global(Global::from("g")), Vec::new()).into()),
        );
        let text = statement.to_string();
        assert!(text.starts_with("do local _values = table.pack(x, g()); for _k = 1, _values.n do t[_k] = _values[_k] end end"), "{text}");
        let tail_only = set_list(&t, Vec::new(), Some(RValue::VarArg(ast::VarArg {})));
        assert_eq!(
            tail_only.to_string(),
            "do local _values = table.pack(...); for _k = 1, _values.n do t[_k] = _values[_k] end end"
        );
    }
}
