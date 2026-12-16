//! One diagnostic history per static function occurrence. A helper may need
//! one body for structural matching and another for printing. Linking the
//! first body can already have attached its upvalue writes to an outer
//! binding. Translate those identities only on an exact storage match.

use cfg::provenance::{Definition, FunctionTrace};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Selection {
    pub bodies: Vec<Option<Box<FunctionTrace>>>,
    pub redirected: BTreeMap<u64, u64>,
}

impl Selection {
    pub fn install(&mut self, primary: usize) {
        if let (Some(before), Some(after)) = (&self.bodies[primary], &self.bodies[primary + 1]) {
            redirect_inputs(before, after, &mut self.redirected);
        }
        self.bodies.swap(primary, primary + 1);
    }
}

fn redirect_inputs(before: &FunctionTrace, after: &FunctionTrace, ids: &mut BTreeMap<u64, u64>) {
    if before.function_id != after.function_id
        || before.prototype != after.prototype
        || before.instruction_count != after.instruction_count
        || before.dropped_records != 0
        || after.dropped_records != 0
    {
        return;
    }
    // Only incoming cells are linked to outer locals. Keep slots scoped
    // to this one occurrence. A register or parameter with the same number
    // is a distinct location.
    let incoming = |trace: &FunctionTrace| {
        trace
            .registers
            .values()
            .filter(|reg| reg.kind == "incoming_upvalue")
            .map(|reg| (reg.slot, reg.id))
            .collect::<BTreeMap<_, _>>()
    };
    let target = incoming(after);
    for (slot, old) in incoming(before) {
        if let Some(&new) = target.get(&slot) {
            ids.insert(old, new);
        }
    }
    let key = |def: &Definition, register| {
        (
            register,
            def.block,
            def.statement,
            def.write_index,
            def.kind,
        )
    };
    let mut writes = BTreeMap::new();
    for def in after.definitions.values() {
        if !after
            .registers
            .get(&def.register)
            .is_some_and(|reg| reg.kind == "incoming_upvalue")
        {
            continue;
        }
        writes
            .entry(key(def, def.register))
            .and_modify(|id| *id = None)
            .or_insert(Some(def.id));
    }
    for def in before.definitions.values() {
        let Some(&register) = ids.get(&def.register) else {
            continue;
        };
        let Some(&Some(id)) = writes.get(&key(def, register)) else {
            continue;
        };
        if let Some(stmt) = def.statement {
            let site = (def.block, stmt);
            let (Some(a), Some(b)) = (before.lifted.get(&site), after.lifted.get(&site)) else {
                continue;
            };
            if a.pcs != b.pcs || a.kind != b.kind {
                continue;
            }
        }
        ids.insert(def.id, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cfg::provenance::{LiftedStatement, Register};

    fn trace(first: u64) -> FunctionTrace {
        let mut t = FunctionTrace::new(7, "root:p9/p9@pc12:p7".into());
        t.instruction_count = 6;
        for (offset, kind) in [(0, "incoming_upvalue"), (1, "parameter")] {
            let id = first + offset;
            t.registers.insert(
                id,
                Register {
                    id,
                    slot: 0,
                    kind,
                    source_bindings: vec![],
                },
            );
        }
        t.statement(LiftedStatement {
            block: 0,
            index: 0,
            pcs: vec![2, 3],
            lines: vec![],
            kind: "assign",
            read_registers: vec![first + 1],
            written_registers: vec![first],
        });
        let id = first + 2;
        t.definitions.insert(
            id,
            Definition {
                id,
                register: first,
                kind: "unclassified_ssa_definition",
                block: 0,
                statement: Some(0),
                write_index: Some(0),
                dependencies: vec![first + 1],
                source_bindings: vec![],
            },
        );
        t
    }

    #[test]
    fn only_identical_incoming_slots_and_writes_can_be_redirected() {
        let before = trace(10);
        let mut after = trace(20);
        let redirects = |other: &FunctionTrace| {
            let mut ids = BTreeMap::new();
            redirect_inputs(&before, other, &mut ids);
            ids
        };
        assert_eq!(redirects(&after), BTreeMap::from([(10, 20), (12, 22)]));
        after.lifted.get_mut(&(0, 0)).unwrap().pcs[0] = 1;
        assert_eq!(redirects(&after), BTreeMap::from([(10, 20)]));
        after.registers.get_mut(&20).unwrap().slot = 1;
        assert!(redirects(&after).is_empty());
        after = trace(20);
        after.function_id.push('x');
        assert!(redirects(&after).is_empty());
        after = trace(20);
        after.dropped_records = 1;
        assert!(redirects(&after).is_empty());
    }
}
