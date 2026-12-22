//! Resolve a live-in without using the native call stack for CFG depth.
//!
//! Walk past sealed single-predecessor blocks in one go. A join publishes
//! its own version before its operands are visited, including on cycles.
//! The unfinished predecessor ranges form a depth-first work list, preserving
//! version numbering and the graph's edge order, including parallel edges.

use super::{Constructor, NONE};
use std::ops::Range;

pub(super) struct Pending {
    parameter: u32,
    edges: Range<usize>,
    slot: usize,
}

impl Constructor<'_> {
    #[inline]
    pub(super) fn find(&mut self, block: usize, register: usize) -> u32 {
        if let Some(version) = self.definitions.get(block, register) {
            return version;
        }
        let version = self.discover(block, register);
        self.finish_arguments(register);
        version
    }

    /// The row was reserved on the first read. Fill it in creation
    /// order, even when the register was overwritten after that read.
    pub(super) fn seal_arguments(&mut self, block: usize) {
        let count = self.parameters[block].len();
        for index in 0..count {
            let (parameter, slot) = self.parameters[block][index];
            let register = self.versions[parameter as usize].register;
            self.schedule(block, parameter, slot);
            self.finish_arguments(register);
        }
        debug_assert_eq!(count, self.parameters[block].len());
    }

    fn reserve_arguments(&mut self, block: usize, parameter: u32) -> usize {
        let slot = self.arguments.len();
        self.arguments
            .resize(slot + self.incoming_of[block].len(), NONE);
        self.parameters[block].push((parameter, slot));
        slot
    }

    fn schedule(&mut self, block: usize, parameter: u32, slot: usize) {
        let edges = self.incoming_of[block].clone();
        if !edges.is_empty() {
            self.pending.push(Pending {
                parameter,
                edges,
                slot,
            });
        }
    }

    /// The starting cell is known to be empty. Only reads of this
    /// register occur while the work list is nonempty. Cache its version
    /// throughout the inherited path before walking any newly found join.
    fn discover(&mut self, start: usize, register: usize) -> u32 {
        let mut block = start;
        let version = loop {
            if !self.sealed[block] {
                let version = self.phi(block, register);
                if block == 0 {
                    self.entry_reads.push(version);
                } else if self.upvalues[register].is_none() {
                    self.reserve_arguments(block, version);
                }
                self.definitions.set(block, register, version);
                break version;
            }
            let incoming = &self.incoming_of[block];
            if incoming.len() != 1 {
                let version = self.phi(block, register);
                self.definitions.set(block, register, version);
                let slot = self.reserve_arguments(block, version);
                self.schedule(block, version, slot);
                break version;
            }
            block = self.incoming[incoming.start].1;
            if let Some(version) = self.definitions.get(block, register) {
                break version;
            }
        };
        // Every reachable predecessor cycle has a join or the unsealed
        // entry. Path compression needs no vector of intermediate blocks.
        let mut at = start;
        while at != block {
            self.definitions.set(at, register, version);
            if !self.function.started_source_bindings.is_empty()
                && let Some(local) = &self.registers[register]
                && let Some(binding) = self.function.started_source_bindings.get(&(self.dfs[at], local.clone()))
            {
                self.started.insert(version, binding.clone());
            }
            at = self.incoming[self.incoming_of[at].start].1;
        }
        version
    }

    fn finish_arguments(&mut self, register: usize) {
        while let Some(top) = self.pending.last_mut() {
            let parameter = top.parameter;
            let edge = top.edges.next().unwrap();
            let slot = top.slot;
            top.slot += 1;
            let last = top.edges.is_empty();
            if last {
                self.pending.pop();
            }
            let source = self.incoming[edge].1;
            let argument = match self.definitions.get(source, register) {
                Some(known) => known,
                None => self.discover(source, register),
            };
            self.versions[argument as usize].joined = true;
            self.arguments[slot] = argument;
            if self.function.provenance.is_some() {
                let parameter = self.local(parameter).stable_id();
                let argument = self.local(argument).stable_id();
                if let Some(trace) = &mut self.function.provenance
                    && let Some(record) = trace.definitions.get_mut(&parameter)
                {
                    record.dependencies.push(argument);
                    if last {
                        record.dependencies.sort_unstable();
                        record.dependencies.dedup();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block::BlockEdge, function::Function};
    use ast::RcLocal;

    #[test]
    fn a_deep_late_read_visits_every_predecessor_once_without_recursing() {
        const DEPTH: usize = 32_768;
        for parallel in [false, true] {
            let local = RcLocal::default();
            let mut graph = Function::new(0);
            graph.lifted_ids = local.stable_id()..local.stable_id() + 1;
            let mut last = graph.new_block();
            graph.set_entry(last);
            for _ in 1..DEPTH {
                let next = graph.new_block();
                graph.graph_mut().add_edge(last, next, BlockEdge::default());
                if parallel {
                    graph.graph_mut().add_edge(last, next, BlockEdge::default());
                }
                last = next;
            }
            let mut state = Constructor::new(&mut graph, &[]);
            let slot = state.register(&local);
            state.sealed[1..].fill(true);
            let version = state.find(DEPTH - 1, slot);
            assert_eq!(version, 0);
            assert!(state.pending.is_empty());
            assert_eq!(state.entry_reads.len(), 1);
            let count = if parallel { DEPTH } else { 1 };
            assert_eq!(state.versions.len(), count);
            for i in 0..DEPTH {
                let expected = if parallel { (DEPTH - i - 1) as u32 } else { 0 };
                assert_eq!(state.definitions.get(i, slot), Some(expected));
                assert_eq!(state.find(i, slot), expected);
            }
            assert_eq!(state.arguments.len(), 2 * (count - 1));
            for (i, args) in state.arguments.chunks_exact(2).enumerate() {
                assert_eq!(args, [i as u32 + 1; 2]);
            }
            assert_eq!(state.versions.len(), count);
        }
    }
}
