//! What each variable holds. A binding with one store always holds it. One
//! with several is followed along every edge: a join must find each of its
//! inputs in the variable, and a read finds the version the VM reads or none.

use super::super::{
    ir::*,
    plan::{Action, DecisionKind, RegionPlan, Site},
};
use super::control::Scopes;

const UNKNOWN: u32 = u32::MAX;
const PENDING: u32 = u32::MAX - 1;
/// Variables times blocks.
const MAX_STATES: usize = 4 * 1024 * 1024;

pub(super) struct Variables {
    now: Vec<u32>,
    /// Bindings with several values, and what each holds on entry to each
    /// block.
    several: Vec<BindingId>,
    entry: Vec<u32>,
    /// (variable, operation) of every store into those, in order.
    stores: Vec<(BindingId, OpId)>,
    /// (body head block, step block) of every `Action::For` in `plan.steps`.
    for_loops: Vec<(BlockId, BlockId)>,
}

fn fault(reason: &'static str) -> Issue {
    Pc(0).issue(Refusal::Unsafe(reason))
}

impl Variables {
    pub fn check(
        ir: &FunctionIr<'_>,
        plan: &RegionPlan,
        scopes: &Scopes,
        sources: &[ValueId],
    ) -> Result<Self, Issue> {
        let count = plan.binding_count;
        if plan.sites.len() != count {
            return Err(fault("binding_range"));
        }
        let mut now = vec![PENDING; count];
        let mut several = vec![false; count];
        let mut store = |binding: BindingId, value: ValueId, joined: bool| {
            let slot = now
                .get_mut(binding.index())
                .ok_or_else(|| fault("binding_range"))?;
            several[binding.index()] |= joined || *slot != PENDING;
            *slot = value.0;
            Ok(())
        };
        for (slot, value) in ir.values.iter().enumerate() {
            let id = ValueId(slot as u32);
            let binding = plan.bindings[slot];
            match value.definition {
                Definition::Parameter => {
                    if binding != Some(BindingId(slot as u32))
                        || plan.sites.get(slot) != Some(&Site::Parameter)
                    {
                        return Err(fault("parameter_order"));
                    }
                    store(BindingId(slot as u32), id, false)?;
                }
                Definition::Result(op) => {
                    let stored = matches!(
                        plan.steps[op.index()].action,
                        Action::Bind | Action::For { .. }
                    );
                    if stored != binding.is_some() {
                        return Err(ir.op(op).pc.issue(Refusal::Unsafe("missing_binding")));
                    }
                    if let Some(binding) = binding {
                        store(binding, id, false)?;
                    }
                }
                Definition::Join { .. } => {
                    let whole = plan.decision(id).is_some();
                    match binding {
                        Some(binding) => store(binding, id, !whole)?,
                        None if whole => {}
                        None => return Err(fault("unowned_join")),
                    }
                }
                Definition::Alias(_) => {
                    if binding.is_some() {
                        return Err(fault("missing_binding"));
                    }
                }
            }
        }
        if now.contains(&PENDING) {
            return Err(fault("unassigned_binding"));
        }
        // Each binding is declared once, by a statement of its own kind.
        for (index, &site) in plan.sites.iter().enumerate() {
            let binding = BindingId(index as u32);
            let action = |id: OpId| plan.steps.get(id.index()).map(|step| step.action);
            let declares = match site {
                Site::Parameter => ir
                    .values
                    .get(index)
                    .is_some_and(|value| value.definition == Definition::Parameter),
                Site::At(id) => match action(id) {
                    Some(Action::Declare(declared)) => {
                        several[index] = true;
                        declared == binding
                    }
                    Some(Action::Bind | Action::For { .. }) => ir
                        .op(id)
                        .writes
                        .indices()
                        .any(|slot| plan.bindings[slot] == Some(binding)),
                    Some(Action::Choose(decision)) => plan
                        .decisions
                        .get(decision as usize)
                        .is_some_and(|decision| {
                            plan.bindings[decision.output.index()] == Some(binding)
                        }),
                    Some(Action::Guard { .. } | Action::Transfer { .. }) => plan
                        .kept(id)
                        .is_some_and(|kept| plan.bindings[kept.output.index()] == Some(binding)),
                    _ => false,
                },
                Site::Before(id) => {
                    several[index] = true;
                    matches!(
                        action(id),
                        Some(Action::Guard { .. } | Action::For { .. })
                    )
                }
                Site::Loop(id) => {
                    several[index] = true;
                    (id as usize) < plan.loops.len()
                }
            };
            if !declares {
                return Err(fault("binding_site"));
            }
        }
        let mut stores = Vec::new();
        let mut for_loops = Vec::new();
        for (i, op) in ir.ops.iter().enumerate() {
            let id = OpId(i as u32);
            let reach = |binding: BindingId| {
                if scopes.declares(ir, plan, plan.sites[binding.index()], id) {
                    Ok(())
                } else {
                    Err(op.pc.issue(Refusal::Unsafe("binding_scope")))
                }
            };
            match plan.steps[i].action {
                action @ (Action::Bind | Action::For { .. }) => {
                    if let Action::For { step, .. } = action {
                        for_loops.push((BlockId(op.block.0 + 1), step));
                    }
                    for slot in op.writes.indices() {
                        let binding = plan.bindings[slot].unwrap();
                        if action == Action::Bind {
                            reach(binding)?;
                        }
                        if several[binding.index()] {
                            stores.push((binding, id));
                        }
                    }
                }
                Action::Declare(binding)
                    if plan.sites.get(binding.index()) != Some(&Site::At(id)) =>
                {
                    return Err(op.pc.issue(Refusal::Unsafe("binding_site")));
                }
                Action::Choose(index) => {
                    let decision = &plan.decisions[index as usize];
                    if let Some(binding) = plan.bindings[decision.output.index()] {
                        reach(binding)?;
                        if several[binding.index()] {
                            let last = &ir.blocks[decision.last.index()];
                            stores.push((binding, OpId(last.ops.end - 1)));
                        }
                    }
                }
                _ => {
                    if let Some(kept) = plan.kept(id)
                        && let Some(binding) = plan.bindings[kept.output.index()]
                    {
                        reach(binding)?;
                        stores.push((binding, id));
                    }
                }
            }
        }
        stores.sort_unstable();
        let several: Vec<_> = several
            .iter()
            .enumerate()
            .filter(|&(_, &several)| several)
            .map(|(index, _)| BindingId(index as u32))
            .collect();
        for &binding in &several {
            now[binding.index()] = UNKNOWN;
        }
        let blocks = ir.blocks.len();
        if several.len() * blocks > MAX_STATES {
            return Err(Pc(0).issue(Refusal::Budget("variable_states")));
        }
        let mut variables = Self {
            now,
            entry: vec![PENDING; several.len() * blocks],
            several,
            stores,
            for_loops,
        };
        variables.follow(ir, plan, sources)?;
        Ok(variables)
    }

    fn of(&self, binding: BindingId) -> &[(BindingId, OpId)] {
        let first = self
            .stores
            .partition_point(|&(stored, _)| stored < binding);
        let count = self.stores[first..]
            .iter()
            .take_while(|&&(stored, _)| stored == binding)
            .count();
        &self.stores[first..first + count]
    }

    fn follow(
        &mut self,
        ir: &FunctionIr<'_>,
        plan: &RegionPlan,
        sources: &[ValueId],
    ) -> Result<(), Issue> {
        if self.several.is_empty() {
            return Ok(());
        }
        let blocks = ir.blocks.len();
        let mut joins: Vec<(BindingId, BlockId, ValueId)> = ir
            .values
            .iter()
            .enumerate()
            .filter_map(|(slot, value)| {
                let Definition::Join { block, .. } = value.definition else {
                    return None;
                };
                Some((plan.bindings[slot]?, block, ValueId(slot as u32)))
            })
            .collect();
        joins.sort_unstable();
        if joins
            .windows(2)
            .any(|pair| (pair[0].0, pair[0].1) == (pair[1].0, pair[1].1))
        {
            return Err(fault("overlapping_binding"));
        }
        let mut kept_all: Vec<(BindingId, BlockId, BlockId)> = plan
            .decisions
            .iter()
            .filter(|decision| decision.kind == DecisionKind::Kept)
            .filter_map(|decision| {
                Some((
                    plan.bindings[decision.output.index()]?,
                    ir.op(decision.head).block,
                    decision.last,
                ))
            })
            .collect();
        kept_all.sort_unstable();
        let mut events: Vec<(OpId, u32)> = Vec::new();
        let mut exit = vec![PENDING; blocks];
        let mut last = vec![PENDING; blocks];
        let mut entries = std::mem::take(&mut self.entry);
        for (row, &binding) in self.several.iter().enumerate() {
            events.clear();
            let site = plan.sites[binding.index()];
            for &(_, id) in self.of(binding) {
                // A decision stores on the edges into its join instead.
                let value = ir
                    .op(id)
                    .writes
                    .indices()
                    .filter(|&slot| plan.bindings[slot] == Some(binding))
                    .last();
                if let Some(value) = value {
                    events.push((id, value as u32));
                }
            }
            let mut above = None;
            match site {
                Site::Parameter => {}
                Site::At(id) => match plan.steps[id.index()].action {
                    Action::Declare(_) => events.push((id, UNKNOWN)),
                    // Each trip of a generic loop makes its variables again.
                    Action::For { step, .. } if matches!(ir.op(id).form, Form::For(pair) if !pair.numeric) => {
                        let made = ir.op(id).writes.indices().find(|&slot| plan.bindings[slot] == Some(binding));
                        events.extend(made.map(|slot| (OpId(ir.blocks[step.index()].ops.start), slot as u32)));
                    }
                    _ => {}
                },
                Site::Before(id) => events.push((id, UNKNOWN)),
                Site::Loop(index) => above = Some(plan.loops[index as usize].head),
            }
            events.sort_unstable();
            last.fill(PENDING);
            for &(id, value) in &events {
                last[ir.op(id).block.index()] = value;
            }
            let held = &joins[joins.partition_point(|&(joined, ..)| joined < binding)
                ..joins.partition_point(|&(joined, ..)| joined <= binding)];
            let entry = &mut entries[row * blocks..(row + 1) * blocks];
            exit.fill(PENDING);
            // The outcome of a guard that does not keep its value overwrote
            // whatever the variable held.
            let kept = &kept_all[kept_all.partition_point(|&(b, ..)| b < binding)
                ..kept_all.partition_point(|&(b, ..)| b <= binding)];
            let outside = |source: BlockId, block: usize| {
                above.is_some_and(|head| head.index() == block) && source.index() < block
                    || kept.iter().any(|&(_, first, last)| {
                        first <= source && source <= last && block > last.index()
                    })
            };
            // A variable that differs between the ways in holds nothing
            // certain. Each pass only takes values away.
            for pass in 0.. {
                let mut changed = false;
                for block in 0..blocks {
                    let joined = held.binary_search_by_key(&block, |&(_, at, _)| at.index());
                    let state = if let Ok(at) = joined {
                        held[at].2.0
                    } else if block == 0 {
                        if site == Site::Parameter {
                            binding.0
                        } else {
                            UNKNOWN
                        }
                    } else {
                        let mut state = PENDING;
                        for edge in &ir.blocks[block].incoming {
                            let source = ir.edges[edge.index()].source;
                            let value = if outside(source, block) {
                                UNKNOWN
                            } else {
                                exit[source.index()]
                            };
                            state = match (state, value) {
                                (state, PENDING) => state,
                                (PENDING, value) => value,
                                (a, b) if a == b => a,
                                _ => UNKNOWN,
                            };
                        }
                        state
                    };
                    let leaves = if last[block] == PENDING {
                        state
                    } else {
                        last[block]
                    };
                    changed |= entry[block] != state || exit[block] != leaves;
                    entry[block] = state;
                    exit[block] = leaves;
                }
                if !changed {
                    break;
                }
                if pass > blocks + 2 {
                    return Err(fault("variable_order"));
                }
            }
            for &(_, block, output) in held {
                let Definition::Join { inputs, .. } = ir.value(output).definition else {
                    unreachable!()
                };
                for input in &ir.incoming[inputs.indices()] {
                    let source = ir.edges[input.edge.index()].source;
                    if plan.decides(ir, output, source) {
                        continue;
                    }
                    if outside(source, block.index()) || exit[source.index()] != sources[input.value.index()].0
                    {
                        let pc = ir.ops[ir.blocks[block.index()].ops.start as usize].pc;
                        return Err(pc.issue(Refusal::Unsafe("join_transport")));
                    }
                }
            }
        }
        self.entry = entries;
        Ok(())
    }

    /// Nothing is known of a variable but what every way into a block leaves.
    pub fn enter(&mut self, block: BlockId, blocks: usize) {
        for (row, binding) in self.several.iter().enumerate() {
            self.now[binding.index()] = self.entry[row * blocks + block.index()];
        }
    }

    pub fn holds(&self, binding: BindingId, value: ValueId) -> bool {
        self.now[binding.index()] == value.0
    }

    pub fn store(&mut self, binding: BindingId, value: Option<ValueId>) {
        if self.several.binary_search(&binding).is_ok() {
            self.now[binding.index()] = value.map_or(UNKNOWN, |value| value.0);
        }
    }

    /// Whether a closure that copies the variable at `id` may as well share
    /// it, as it does compiled again: no store follows while it can run. The
    /// closure itself is one, unless it is what it copies (`own`): `local
    /// old = f f = function() return old() end` calls the one before.
    pub fn settled(
        &self,
        ir: &FunctionIr<'_>,
        plan: &RegionPlan,
        binding: BindingId,
        id: OpId,
        own: bool,
    ) -> bool {
        if self.several.binary_search(&binding).is_err() {
            return true;
        }
        let block = ir.op(id).block;
        let site = plan.sites[binding.index()];
        self.of(binding).iter().all(|&(_, store)| {
            let at = ir.op(store).block;
            // One more trip stores again into a variable from outside.
            let repeats = |head: BlockId, latch: BlockId| {
                let inside = |block: BlockId| head <= block && block <= latch;
                let declared = match site {
                    Site::Parameter => false,
                    Site::At(op) | Site::Before(op) => inside(ir.op(op).block),
                    Site::Loop(index) => {
                        let inner = plan.loops[index as usize];
                        inside(inner.head) && inner.latch < latch
                    }
                };
                inside(block) && inside(at) && !declared
            };
            (store < id || own && store == id)
                && !plan
                    .loops
                    .iter()
                    .any(|around| repeats(around.head, around.latch))
                && !self
                    .for_loops
                    .iter()
                    .any(|&(head, step)| repeats(head, step))
        })
    }
}
