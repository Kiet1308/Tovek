// The step-by-step construction that renames statements and edges in place,
// retained as an independent oracle for the numbered one.
use super::*;
use crate::ssa::upvalues::UpvaluesOpen;
use itertools::Itertools;

struct SsaConstructor<'a> {
    function: &'a mut Function,
    dfs: IndexSet<NodeIndex>,
    incomplete_params: FxHashMap<NodeIndex, FxHashMap<RcLocal, RcLocal>>,
    sealed_blocks: FxHashSet<NodeIndex>,
    current_definition: FxHashMap<RcLocal, FxHashMap<NodeIndex, RcLocal>>,
    old_locals: FxHashMap<RcLocal, RcLocal>,
    local_map: FxHashMap<RcLocal, RcLocal>,
    new_upvalues_in: IndexMap<RcLocal, FxHashSet<RcLocal>>,
    upvalues_passed: FxHashMap<RcLocal, FxHashMap<(NodeIndex, usize), FxHashSet<RcLocal>>>,
    original_parameters: Vec<RcLocal>,
}

/// The former register groups are the register of every version here.
pub(super) type Constructed = (
    FxHashMap<RcLocal, RcLocal>, Vec<(RcLocal, FxHashSet<RcLocal>)>, Vec<FxHashSet<RcLocal>>,
);

impl SsaConstructor<'_> {
    fn apply_pending_local_map(&mut self) {
        let map = std::mem::take(&mut self.local_map);
        for group in self.new_upvalues_in.values_mut().chain(
            self.upvalues_passed.values_mut().flat_map(|groups| groups.values_mut())) {
            *group = group.iter().map(|local| {
                let mut current = local;
                while let Some(next) = map.get(current) { current = next; }
                current.clone()
            }).collect();
        }
        apply_local_map(self.function, map);
    }

    fn fresh_phi(&mut self, node: NodeIndex, register: &RcLocal) -> RcLocal {
        let local = RcLocal::default();
        if Some(node) == *self.function.entry() || self.new_upvalues_in.contains_key(register) {
            local.inherit_source_bindings(register);
        }
        if let Some(binding) = self.function.entry_source_bindings.get(&(node, register.clone())) {
            local.0.lock().add_source_binding(binding.clone());
        }
        if let Some(trace) = &mut self.function.provenance {
            trace.definition(&local, register, node, None, Vec::new());
        }
        self.fresh(local, register)
    }

    fn fresh_local(&mut self, node: NodeIndex, stat_index: usize, local_index: usize, register: &RcLocal) -> RcLocal {
        let local = match self.function.local_type_hints.remove(&(node, stat_index, local_index)) {
            Some(hint) => RcLocal::new(ast::Local::with_type_hint(hint)),
            None => RcLocal::default(),
        };
        if let Some(bindings) = self.function.local_source_bindings.remove(&(node, stat_index, local_index)) {
            for binding in bindings { local.0.lock().add_source_binding(binding); }
        }
        if let Some(trace) = &mut self.function.provenance {
            trace.definition(&local, register, node, Some((stat_index, local_index)), Vec::new());
        }
        let local = self.fresh(local, register);
        self.write_local(node, register, &local);
        local
    }

    fn fresh(&mut self, local: RcLocal, register: &RcLocal) -> RcLocal {
        self.old_locals.insert(local.clone(), register.clone());
        if let Some(upvalues) = self.new_upvalues_in.get_mut(register) { upvalues.insert(local.clone()); }
        local
    }

    fn write_local(&mut self, node: NodeIndex, register: &RcLocal, version: &RcLocal) {
        self.current_definition.entry(register.clone()).or_default().insert(node, version.clone());
    }

    fn add_param_args(&mut self, node: NodeIndex, local: &RcLocal, param_local: RcLocal) -> RcLocal {
        for (source, edge) in self.function.graph().edges_directed(node, Direction::Incoming)
            .map(|e| (e.source(), e.id())).collect::<Vec<_>>()
        {
            let argument_local = self.find_local(source, local);
            if let Some(trace) = &mut self.function.provenance
                && let Some(record) = trace.definitions.get_mut(&param_local.stable_id())
            {
                record.dependencies.push(argument_local.stable_id());
                record.dependencies.sort_unstable();
                record.dependencies.dedup();
            }
            self.function.graph_mut().edge_weight_mut(edge).unwrap().arguments
                .push((param_local.clone(), argument_local.into()));
        }
        param_local
    }

    fn find_local(&mut self, node: NodeIndex, local: &RcLocal) -> RcLocal {
        if let Some(version) = self.current_definition.get(local).and_then(|versions| versions.get(&node)) {
            return version.clone();
        }
        let res = if !self.sealed_blocks.contains(&node) {
            let param_local = self.fresh_phi(node, local);
            self.incomplete_params.entry(node).or_default().insert(local.clone(), param_local.clone());
            param_local
        } else if let Ok(pred) = self.function.predecessor_blocks(node).exactly_one() {
            self.find_local(pred, local)
        } else {
            let param_local = self.fresh_phi(node, local);
            self.write_local(node, local, &param_local);
            self.add_param_args(node, local, param_local)
        };
        self.write_local(node, local, &res);
        res
    }

    fn propagate_copies(&mut self) {
        for node in self.function.graph().node_indices().collect::<Vec<_>>() {
            for index in 0..self.function.block(node).unwrap().len() {
                let block = self.function.block_mut(node).unwrap();
                if let Some(assign) = block[index].as_assign()
                    && assign.left.len() == 1
                    && assign.right.len() == 1
                    && let Some(from) = assign.left[0].as_local()
                    && let from_old = &self.old_locals[from]
                    && !self.new_upvalues_in.contains_key(from_old)
                    && !self.upvalues_passed.contains_key(from_old)
                    && let Some(mut to) = assign.right[0].as_local()
                {
                    while let Some(to_to) = self.local_map.get(to) { to = to_to; }
                    let to_old = &self.old_locals[to];
                    if !self.new_upvalues_in.contains_key(to_old)
                        && !self.upvalues_passed.contains_key(to_old)
                        && from.source_bindings_compatible(to)
                    {
                        self.local_map.insert(from.clone(), to.clone());
                        block[index] = ast::Empty {}.into();
                    }
                }
            }
            self.function.block_mut(node).unwrap().retain(|s| s.as_empty().is_none());
        }
    }

    fn mark_version(&mut self, upvalues_open: &UpvaluesOpen<'_>, node: NodeIndex, stat_index: usize, value: RcLocal) {
        let old_local = &self.old_locals[&value];
        let Some(&site) = upvalues_open.open.get(&node)
            .and_then(|locals| locals.get(old_local))
            .and_then(|ranges| ranges.get(stat_index))
        else {
            return;
        };
        if let Some(new_upvalues_in) = self.new_upvalues_in.get_mut(old_local) {
            assert!(new_upvalues_in.contains(&value));
        } else {
            self.upvalues_passed.entry(old_local.clone()).or_default()
                .entry(site).or_default().insert(value);
        }
    }

    fn mark_upvalues(&mut self) {
        crate::ssa::close_provenance::record(self.function, &self.old_locals);
        let old_locals = self.old_locals.clone();
        let upvalues_open = UpvaluesOpen::new(self.function, &old_locals);
        for node in self.dfs.iter().copied().collect::<Vec<_>>() {
            let mut params: Vec<RcLocal> = self.function.edges_to_block(node)
                .flat_map(|(_, edge)| edge.arguments.iter().map(|(param, _)| param.clone()))
                .collect();
            params.sort();
            params.dedup();
            for param in params { self.mark_version(&upvalues_open, node, 0, param); }
            for stat_index in 0..self.function.block(node).unwrap().len() {
                let statement = &self.function.block(node).unwrap()[stat_index];
                for value in statement.values().into_iter().cloned().collect::<Vec<_>>() {
                    self.mark_version(&upvalues_open, node, stat_index, value);
                }
            }
            self.function.block_mut(node).unwrap()
                .retain(|statement| !matches!(statement, ast::Statement::Close(_)));
        }
        for (old_local, site, version) in &upvalues_open.carried {
            if self.new_upvalues_in.contains_key(old_local) { continue; }
            let version = match version {
                Some(version) => version.clone(),
                None => {
                    let Some(position) = self.original_parameters.iter().position(|param| param == old_local) else { continue };
                    self.function.parameters[position].clone()
                }
            };
            self.upvalues_passed.entry(old_local.clone()).or_default()
                .entry(*site).or_default().insert(version);
        }
    }

    fn read(&mut self, node: NodeIndex, stat_index: usize) {
        let read = self.function.block(node).unwrap()[stat_index].values_read().into_iter().cloned().collect::<Vec<_>>();
        for (local_index, local) in read.into_iter().enumerate() {
            let version = self.find_local(node, &local);
            *self.function.block_mut(node).unwrap()[stat_index].values_read_mut()[local_index] = version;
        }
    }

    fn construct(mut self) -> Constructed {
        let entry = self.function.entry().unwrap();
        let mut unsealed = self.dfs.iter().copied().skip(1).collect::<Vec<_>>();
        let mut moved_versions = std::mem::take(&mut self.function.moved_versions);
        for i in 0..self.dfs.len() {
            let node = self.dfs[i];
            let moved = moved_versions.get_mut(node.index()).map(std::mem::take).unwrap_or_default();
            for stat_index in 0..=self.function.block(node).unwrap().len() {
                for (_, read) in moved.iter().filter(|moved| moved.0 == stat_index) {
                    match read {
                        Some(local) => { self.find_local(node, local); }
                        None => { RcLocal::default(); }
                    }
                }
                let Some(statement) = self.function.block(node).unwrap().get(stat_index) else { break };
                let closure = statement.as_assign().is_some_and(|assign| assign.left.len() == 1 && assign.right.len() == 1
                    && assign.left[0].as_local().is_some() && assign.right[0].as_closure().is_some());
                let written = statement.values_written().into_iter().cloned().collect::<Vec<_>>();
                if !closure { self.read(node, stat_index); }
                for (local_index, local) in written.iter().enumerate() {
                    let version = self.fresh_local(node, stat_index, local_index, local);
                    *self.function.block_mut(node).unwrap()[stat_index].values_written_mut()[local_index] = version;
                }
                // we do read after bc of recursive closures
                if closure { self.read(node, stat_index); }
            }
            let filled = self.dfs.iter().take(i + 1).copied().collect::<FxHashSet<_>>();
            let (ready, waiting): (Vec<_>, Vec<_>) = unsealed.into_iter().partition(|block| filled.contains(block)
                && self.function.predecessor_blocks(*block).all(|predecessor| filled.contains(&predecessor)));
            unsealed = waiting;
            for node in ready {
                let mut incomplete = self.incomplete_params.remove(&node).unwrap_or_default().into_iter().collect::<Vec<_>>();
                incomplete.sort_unstable_by_key(|(_, param_local)| param_local.stable_id());
                for (local, param_local) in incomplete {
                    if !self.new_upvalues_in.contains_key(&local) { self.add_param_args(node, &local, param_local); }
                }
                self.sealed_blocks.insert(node);
            }
        }
        let mut entry_nils = Vec::new();
        if let Some(mut incomplete_params) = self.incomplete_params.remove(&entry) {
            for param in &mut self.function.parameters {
                let new = incomplete_params.remove(param).unwrap_or_default();
                new.inherit_source_bindings(param);
                *param = new;
            }
            entry_nils = incomplete_params
                .into_iter()
                .filter(|(local, _)| !self.new_upvalues_in.contains_key(local))
                .map(|(_, param_local)| param_local)
                .collect();
            entry_nils.sort_unstable_by_key(RcLocal::stable_id);
        }
        assert!(self.incomplete_params.is_empty());
        if self.function.provenance.is_some() { record_provenance(self.function); }
        self.apply_pending_local_map();
        self.mark_upvalues();
        super::join_versions_before_capture(self.function, &self.old_locals, &mut self.upvalues_passed);
        self.propagate_copies();
        self.apply_pending_local_map();
        remove_unnecessary_params(self.function, &mut self.local_map, None, None);
        self.apply_pending_local_map();
        if !entry_nils.is_empty()
            && self.function.graph().edge_weights().any(|edge| !edge.arguments.is_empty())
        {
            let mut prefix = entry_nils
                .into_iter()
                .filter(|local| !self.local_map.contains_key(local))
                .map(|local| {
                    ast::Assign::new(vec![local.into()], vec![ast::Literal::Nil.into()]).into()
                })
                .collect::<Vec<_>>();
            if !prefix.is_empty() {
                let block = self.function.block_mut(entry).unwrap();
                prefix.extend(std::mem::take(&mut block.0));
                block.0 = prefix;
            }
        }
        super::join_cells_of_one_version(&mut self.upvalues_passed);
        (
            self.old_locals,
            self.new_upvalues_in.into_iter().collect(),
            self.upvalues_passed.into_values().flat_map(|m| m.into_values()).collect(),
        )
    }
}

pub(super) fn construct(function: &mut Function, upvalues_in: &[RcLocal]) -> Constructed {
    if let Some(trace) = &mut function.provenance { trace.phase = "ssa_construction"; }
    for parameter in &function.parameters { parameter.0.lock().4.parameter = true; }
    let mut new_upvalues_in = IndexMap::default();
    for upvalue in upvalues_in { new_upvalues_in.insert(upvalue.clone(), FxHashSet::default()); }
    let dfs = Dfs::new(function.graph(), function.entry().unwrap()).iter(function.graph()).collect::<IndexSet<_>>();
    for node in function.blocks().map(|(n, _)| n).collect::<Vec<_>>() {
        if !dfs.contains(&node) { function.remove_block(node); }
    }
    let original_parameters = function.parameters.clone();
    SsaConstructor {
        function,
        dfs,
        incomplete_params: FxHashMap::default(),
        sealed_blocks: FxHashSet::default(),
        current_definition: FxHashMap::default(),
        old_locals: FxHashMap::default(),
        local_map: FxHashMap::default(),
        new_upvalues_in,
        upvalues_passed: FxHashMap::default(),
        original_parameters,
    }
    .construct()
}
