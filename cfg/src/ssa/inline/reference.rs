//! The search `inline_rvalues` stands for, kept as a test oracle: each read
//! scans back over all statements before it, with the facts of each computed
//! afresh, and starts over after every move. It records no provenance.
use super::*;

struct Facts {
    read_groups: Vec<usize>,
    write_groups: Vec<usize>,
    writes_upvalue: bool,
    /// Reads a captured cell that a call could write (not a read-only capture).
    reads_capture: bool,
    observable: bool,
}

impl Inliner<'_> {
    fn facts(&self, statement: &ast::Statement) -> Facts {
        let group = |local: &&ast::RcLocal| self.local_to_group.get(*local).copied();
        let (reads, writes) = (statement.values_read(), statement.values_written());
        Facts {
            read_groups: reads.iter().filter_map(group).collect(),
            write_groups: writes.iter().filter_map(group).collect(),
            writes_upvalue: writes.iter().any(|local| self.upvalue_to_group.contains_key(*local)),
            reads_capture: reads.iter().any(|local| self.mutable_cell(local)),
            observable: ast::statement_is_observable(statement),
        }
    }

    fn mutable_cell(&self, local: &ast::RcLocal) -> bool {
        self.upvalue_to_group.contains_key(local) && !self.readonly_capture_ids.contains(&local.stable_id())
    }

    fn has_side_effects(&self, value: &ast::RValue) -> bool {
        ast::is_observable(value) || value.values_read().into_iter().any(|local| self.upvalue_to_group.contains_key(local))
    }

    /// The reads that may be substituted.
    fn eligible_reads(&self, value: &impl LocalRw) -> Vec<ast::RcLocal> {
        value.values_read().into_iter()
            .filter(|local| self.local_usages.get(local).count == 1 && !self.upvalue_to_group.contains_key(*local))
            .cloned().collect()
    }

    fn substitution<'s>(
        &'s self, read: &'s ast::RcLocal, value: ast::RValue, incoming_upvalue_ids: Option<&'s FxHashSet<u64>>,
    ) -> Substitution<'s> {
        let has_side_effects = self.has_side_effects(&value);
        Substitution {
            read, has_side_effects, incoming_upvalue_ids,
            may_write_capture: has_side_effects && ast::effects::may_write_capture(&value),
            value: Some(value),
            upvalue_to_group: self.upvalue_to_group,
            readonly_capture_ids: self.readonly_capture_ids,
            in_lvalue: false,
            late: Vec::new(),
        }
    }

    pub(super) fn inline_rvalues_by_scanning(self, schedule: &mut schedule::Schedule) {
        for node_index in 0..schedule.nodes.len() {
            let node = schedule.nodes[node_index];
            if !schedule.visit(node, self.function.block(node).unwrap().len()) { continue; }
            let mut block = std::mem::take(self.function.block_mut(node).unwrap());
            let mut reads: Vec<_> = block.iter().map(|statement| {
                let mut reads = self.eligible_reads(statement);
                reads.retain(|local| !local.preserve_binding()
                    || ast::assignment_preserves_function_name(statement, local));
                reads
            }).collect();
            for index in 0..block.len() {
                while self.scan_statement(&mut block, index, &mut reads[index]) { schedule.changed(node); }
            }
            let edges: Vec<_> = self.function.edges(node).map(|edge| edge.id()).collect();
            for edge in edges {
                let mut arguments = std::mem::take(&mut self.function.graph_mut().edge_weight_mut(edge).unwrap().arguments);
                for (_, argument) in &mut arguments {
                    let reads = self.eligible_reads(argument);
                    while self.scan_argument(&mut block, argument, &reads) { schedule.changed(node); }
                }
                self.function.graph_mut().edge_weight_mut(edge).unwrap().arguments = arguments;
            }
            *self.function.block_mut(node).unwrap() = block;
        }
    }

    fn scan_statement(&self, block: &mut ast::Block, index: usize, reads: &mut Vec<ast::RcLocal>) -> bool {
        let mut groups_written = FxHashSet::default();
        let mut allow_side_effects = true;
        let mut crossed_capture_read = false;
        for producer in (0..index).rev() {
            let facts = self.facts(&block[producer]);
            allow_side_effects &= !facts.writes_upvalue;
            if !facts.read_groups.iter().any(|group| groups_written.contains(group)) {
                if self.make_move(block, producer, index, reads, allow_side_effects, crossed_capture_read) {
                    return true;
                }
                groups_written.extend(facts.write_groups);
            }
            allow_side_effects &= !facts.observable;
            crossed_capture_read |= facts.reads_capture;
        }
        false
    }

    fn make_move(
        &self, block: &mut ast::Block, producer: usize, index: usize, reads: &mut Vec<ast::RcLocal>,
        allow_side_effects: bool, crossed_capture_read: bool,
    ) -> bool {
        let Some(assign) = block[producer].as_assign().filter(|assign| assign.right.len() == 1).cloned() else {
            return false;
        };
        let value = &assign.right[0];
        let effects = self.has_side_effects(value);
        if effects && (!allow_side_effects || crossed_capture_read && may_write_capture_when_moved(value, &self.globals))
            || is_service_or_require_handle(value)
            || value.nests_deeper_than(ast::MAX_INLINED_DEPTH)
            || matches!(value, ast::RValue::Closure(c) if c.function.lock().retain_for_reconstruction)
        {
            return false;
        }
        let named_store = |local: &ast::RcLocal| local.preserve_binding()
            && matches!(value, ast::RValue::Closure(c) if c.function.lock().inlined_by_compiler);
        let moved = if let [ast::LValue::Local(local)] = &assign.left[..]
            && reads.contains(local)
            && !ast::inline_temps::forwards_table_into_prefix(value, &block[index], local)
            && !forwards_call_into_generalized_iteration(value, &block[index], local)
            && !forwards_cell_into_late_read(value, &block[index], local, |cell| self.mutable_cell(cell)
                && self.incoming_upvalue_ids.is_none_or(|ids| !ids.contains(&cell.stable_id())))
        {
            let mut substitution = self.substitution(local, value.clone(), self.incoming_upvalue_ids);
            !named_store(local) && substitution.in_statement(&mut block[index])
        } else if let Some(init) = block[index].as_generic_for_init_mut()
            && !assign.left.is_empty()
            && let Some(start) = init.0.right.len().checked_sub(assign.left.len())
            && init.0.right[start..].iter().zip(&assign.left).all(|(r, l)| r.as_local().is_some_and(|r| Some(r) == l.as_local()))
            && assign.left.iter().all(|l| l.as_local().is_some_and(|l| reads.contains(l)))
            && !(effects && init.0.right[..start].iter().any(|value| ast::is_observable(value)
                || value.any_local_read(&mut |local| self.mutable_cell(local))))
        {
            init.0.right.truncate(start);
            init.0.right.push(value.clone());
            block[producer] = ast::Empty {}.into();
            reads.retain(|read| !assign.left.iter().any(|l| l.as_local() == Some(read)));
            return true;
        } else {
            false
        };
        if moved {
            reduce_statement_roots(&mut block[index]);
            block[producer] = ast::Empty {}.into();
            reads.retain(|read| assign.left[0].as_local() != Some(read));
        }
        moved
    }

    fn scan_argument(&self, block: &mut ast::Block, argument: &mut ast::RValue, reads: &[ast::RcLocal]) -> bool {
        let mut groups_written = FxHashSet::default();
        for producer in (0..block.len()).rev() {
            let facts = self.facts(&block[producer]);
            if facts.writes_upvalue { return false; }
            if facts.read_groups.iter().any(|group| groups_written.contains(group)) { continue; }
            if let Some(assign) = block[producer].as_assign()
                && let ([ast::LValue::Local(local)], [value]) = (&assign.left[..], &assign.right[..])
                && !self.has_side_effects(value)
                && !local.preserve_binding()
                && reads.contains(local)
                && self.substitution(local, value.clone(), None).in_rvalue(argument) == Some(true)
            {
                block[producer] = ast::Empty {}.into();
                return true;
            }
            groups_written.extend(facts.write_groups);
        }
        false
    }
}
