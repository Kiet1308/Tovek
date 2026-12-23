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
            let (Some(super::CallTarget { id, .. }), [arg]) = (callee, &args[..]) else {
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

/// A two-argument predicate may use the same conventional names as a
/// sort callback. Every explicit result must be a Boolean. At least one
/// must actually compare these two parameters, not fields or captures.
#[derive(Default)]
pub(super) struct Predicate {
    parameters: Option<[u64; 2]>,
    compared: bool,
}

impl Predicate {
    pub(super) fn of(function: &crate::Function) -> Self {
        let [left, right] = &function.parameters[..] else {
            return Self::default();
        };
        Self {
            parameters: (!function.is_variadic && left != right)
                .then(|| [left.stable_id(), right.stable_id()]),
            compared: false,
        }
    }

    pub(super) fn result(&mut self, values: &[RValue]) {
        let Some([a, b]) = self.parameters else {
            return;
        };
        let [value] = values else {
            self.parameters = None;
            return;
        };
        if !crate::is_boolean(value) {
            self.parameters = None;
            return;
        }
        let RValue::Binary(op) = value else { return };
        if op.operation.is_comparator()
            && let (Some(x), Some(y)) = (local_id(&op.left), local_id(&op.right))
        {
            self.compared |= (x == a && y == b) || (x == b && y == a);
        }
    }

    pub(super) fn observed(self) -> Option<[u64; 2]> {
        self.parameters.filter(|_| self.compared)
    }
}

impl Graph {
    pub(super) fn apply_predicate(&mut self, pair: [u64; 2]) {
        if !pair.iter().all(|&id| {
            self.immutable(id)
                && !self.nodes[&id].source_protected
                && super::generated(&self.nodes[&id].before)
                && self.best(id).is_none()
        }) {
            return;
        }
        for ((id, other), name) in [((pair[0], pair[1]), "a"), ((pair[1], pair[0]), "b")] {
            self.candidate(
                id,
                Candidate {
                    name: name.into(),
                    priority: 45,
                    reason: "comparison_operands",
                    from_binding: Some(other),
                    witness: report_witness(self.options.emit_report, || {
                        format!("predicate compares b{id} and b{other} as its return value")
                    }),
                },
            );
        }
    }
}
