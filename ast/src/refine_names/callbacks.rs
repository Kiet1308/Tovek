//! Cross-check a callback signature against independent uses of both
//! parameters. The spelling of a local is never evidence of its import.
use super::{Candidate, Graph, local_id, report_witness, string};
use crate::{Call, RValue};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Default)]
pub(super) struct Callbacks {
    constructors: FxHashMap<u64, u64>,
    cleanups: FxHashMap<u64, u64>,
    pairs: Vec<(u64, u64, u64)>,
}

impl Callbacks {
    pub(super) fn import(&mut self, binding: u64, call: &Call) {
        if !matches!(&*call.value, RValue::Global(g) if g.0 == b"require") {
            return;
        }
        let [RValue::Index(leaf)] = &call.arguments[..] else {
            return;
        };
        let RValue::Index(module) = &*leaf.left else {
            return;
        };
        let Some(root) = local_id(&module.left) else {
            return;
        };
        match (string(&module.right), string(&leaf.right)) {
            (Some("State"), Some("Computed")) => {
                self.constructors.insert(binding, root);
            }
            (Some("Memory"), Some("doCleanup")) => {
                self.cleanups.insert(binding, root);
            }
            _ => {}
        }
    }

    pub(super) fn observe(&mut self, call: &Call) {
        if self.constructors.is_empty() {
            return;
        }
        let [_, RValue::Closure(callback)] = &call.arguments[..] else {
            return;
        };
        let Some(id) = local_id(&call.value) else {
            return;
        };
        if !self.constructors.contains_key(&id) {
            return;
        }
        let function = callback.function.lock();
        if !function.is_variadic
            && let [first, second] = &function.parameters[..]
        {
            self.pairs.push((id, first.stable_id(), second.stable_id()));
        }
    }
}

impl Graph {
    pub(super) fn apply_callbacks(&mut self) {
        if self.callbacks.pairs.is_empty() || self.callbacks.cleanups.is_empty() {
            return;
        }
        let mut invoked = FxHashSet::default();
        let mut cleaned = FxHashSet::default();
        for (callee, args) in &self.calls {
            let (Some(id), [arg]) = (callee, &args[..]) else {
                continue;
            };
            invoked.insert(*id);
            if let Some(root) = self.callbacks.cleanups.get(id)
                && self.single_definition(*id)
                && let Some(scope) = arg
            {
                cleaned.insert((*root, *scope));
            }
        }
        for (builder, first, second) in std::mem::take(&mut self.callbacks.pairs) {
            let root = self.callbacks.constructors[&builder];
            if first == second
                || !invoked.contains(&first)
                || !cleaned.contains(&(root, second))
                || !self.single_definition(builder)
                || ![root, first, second]
                    .into_iter()
                    .all(|id| self.immutable(id))
            {
                continue;
            }
            for (id, name) in [(first, "use"), (second, "scope")] {
                if self.nodes[&id].kind != "parameter" || self.nodes[&id].source_protected {
                    continue;
                }
                self.candidate(id, Candidate {
                    name: name.into(),
                    priority: 87,
                    reason: "scoped_callback",
                    from_binding: Some(builder),
                    witness: report_witness(self.options.emit_report, || format!(
                        "b{builder} takes a callback calling b{first} and cleaning b{second} through imports from b{root}")),
                });
            }
        }
    }
}
