//! `--emit-binding-provenance`: every place a variable is written, what it is
//! in the bytecode, and what the recorded names became.

use super::*;
use crate::engine::{names::Reason, program::is_name, print::{self, Role}};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn id(local: Local) -> String {
    format!("b{}", local.0)
}

impl Seen {
    pub(super) fn trace(&self, chunk: &Chunk, places: &[FunctionPlace], analysis: &mut ScriptUpvalueAnalysis) {
        let strings = &chunk.string_table[..];
        let tree = &self.tree;
        let printed: BTreeSet<Local> = self
            .events
            .iter()
            .filter_map(|event| match event.what {
                What::Variable { local, .. } => Some(local),
                _ => None,
            })
            .collect();
        let mut stores: BTreeMap<Local, Vec<u32>> = BTreeMap::new();
        for &(local, pc) in &self.origins.stores {
            stores.entry(local).or_default().push(pc.0);
        }
        for pcs in stores.values_mut() {
            pcs.sort_unstable();
            pcs.dedup();
        }
        let ranges: BTreeMap<Local, Range> = self.origins.ranges.iter().copied().collect();

        let holds = self.holds();
        let mut introduced = Vec::new();
        let mut bindings = Vec::new();
        for &local in &printed {
            let variable = tree.locals[local.index()];
            let mut row = json!({
                "binding_id": id(local), "name": self.name(strings, local),
                "function_id": places[self.home(local)].id,
                "register": Some(variable.register).filter(|&register| register != u8::MAX),
                "definition_pcs": stores.get(&local).map_or(&[][..], Vec::as_slice),
            });
            if let Some(range) = ranges.get(&local).filter(|range| range.name != 0) {
                row["source"] = json!({
                    "name": String::from_utf8_lossy(strings[range.name as usize - 1]),
                    "start_pc": range.start.0, "end_pc": range.end.0,
                });
            }
            // No other variable is made without a value of the bytecode.
            if variable.register == u8::MAX {
                let role = match variable {
                    Variable { loops: true, .. } => "counter_of_a_loop_written_out",
                    Variable { invented: true, .. } => "exit_flag",
                    Variable { captured: true, .. } => "capture_from_code_that_is_gone",
                    _ if holds.contains_key(&local) => "function_nothing_creates",
                    _ => "result_nothing_reads",
                };
                row["introduced"] = json!(role);
                introduced.push(json!({"binding_id": id(local), "role": role}));
            }
            bindings.push(row);
        }

        let (mut tokens, mut comments) = (Vec::new(), Vec::new());
        // A call may be printed at several places.
        let mut calls: BTreeMap<Id, usize> = BTreeMap::new();
        let (mut events, mut occurrences) = (Vec::new(), Vec::new());
        for event in &self.events {
            match event.what {
                What::Variable { local, role } => tokens.push(json!({
                    "binding_id": id(local),
                    "role": match role {
                        Role::Declaration => "declaration",
                        Role::FunctionDeclaration => "function_declaration",
                        Role::Parameter => "parameter",
                        Role::Iteration => "iteration_binding",
                        Role::Read => "read",
                        Role::Target => "assignment_target",
                    },
                    "span": span(event),
                })),
                What::Comment(_) | What::Note => {
                    let shown = self.text[event.start.byte..event.end.byte].trim_start_matches("-- ");
                    let text = if let What::Comment(count) = event.what { print::comment(count) } else { shown.into() };
                    let mut row = json!({"text": text, "span": span(event)});
                    if shown != text {
                        row["displayed_text"] = json!(shown);
                    }
                    comments.push(row);
                }
                What::Call(call) => {
                    let Some((helper, _)) = self.called(call) else { continue };
                    // None: it is called through the table that has it.
                    let callee = match tree.expr(call) {
                        Expr::Call { callee, .. } => match tree.expr(callee) {
                            Expr::Local(local) => Some(local),
                            _ => None,
                        },
                        _ => None,
                    };
                    let next = calls.len();
                    let event_id = *calls.entry(call).or_insert(next);
                    if event_id == next {
                        events.push(json!({
                            "event_id": event_id,
                            "callee_prototype": tree.functions[helper.index()].proto,
                        }));
                    }
                    occurrences.push(json!({
                        "event_id": event_id, "span": span(event), "current_callee_binding": callee.map(id),
                    }));
                }
                What::Function { .. } => {}
            }
        }
        let functions: Vec<_> = tree
            .functions
            .iter()
            .zip(places)
            .map(|(function, place)| json!({
                "function_id": place.id, "prototype": function.proto,
                "instruction_count": chunk.functions[function.proto as usize].instructions.len(),
            }))
            .collect();
        let report = json!({
            "schema_version": 2,
            "contract": "Identifier spans are exact and name final bindings. definition_pcs are the instructions of function_id that store into a binding there; its closures may store into it too. source is the recorded variable. No statement about purity, lifetime or equality of values is made.",
            "positions": "Half-open UTF-8 byte offsets; lines and columns in Unicode scalars count from one, a tab is one column.",
            "summary": {
                "final_bindings": bindings.len(), "introduced": introduced.len(),
                "identifier_spans": tokens.len(), "annotation_spans": comments.len(),
            },
            "functions": functions,
            "final_bindings": bindings,
            "output_map": {"bindings": tokens, "annotations": comments, "opaque_regions": []},
            "call_reconstruction": {"events": events, "occurrences": occurrences},
        });
        analysis.binding_provenance = Some(report);
        analysis.introduced_locals = Some(Value::Array(introduced));
        analysis.name_inference = Some(self.reasons(strings, &printed));
        analysis.source_recovery = Some(self.recorded(chunk, &printed, &ranges, &holds));
    }

    /// The function each variable is given where one is.
    fn holds(&self) -> BTreeMap<Local, FnId> {
        let mut holds = BTreeMap::new();
        for stmt in &self.tree.stmts {
            let mut hold = |local: Local, value: Id| {
                if let Expr::Function(function) = self.tree.expr(value) {
                    holds.insert(local, function);
                }
            };
            match *stmt {
                Stmt::Declare { names, values } => {
                    let names = &self.tree.bindings[names.range()];
                    names.iter().zip(self.tree.list(values)).for_each(|(&name, &value)| hold(name, value));
                }
                Stmt::Assign { targets, values } => {
                    for (&target, &value) in self.tree.list(targets).iter().zip(self.tree.list(values)) {
                        if let Expr::Local(local) = self.tree.expr(target) {
                            hold(local, value);
                        }
                    }
                }
                _ => {}
            }
        }
        holds
    }

    /// The function a variable is declared in.
    fn home(&self, local: Local) -> usize {
        let at = self.origins.functions.partition_point(|&(first, _)| first <= local) - 1;
        if local < self.origins.functions[at].1 { at } else { 0 }
    }

    /// Why each variable is called what it is.
    fn reasons(&self, strings: &[&[u8]], printed: &BTreeSet<Local>) -> Value {
        let rows = printed.iter().map(|&local| {
            let (reason, rank) = self.names.reason(local);
            json!({
                "binding_id": id(local), "name": self.name(strings, local), "priority": rank,
                "reason": match reason {
                    Reason::Nothing => "generated",
                    Reason::Recorded => "recorded_variable",
                    Reason::Function => "recorded_function",
                    Reason::Library => "public_library",
                    Reason::Module => "returned_by_the_script",
                    Reason::Value => "its_value",
                    Reason::Use => "its_uses",
                    Reason::Giver => "what_gives_it",
                    Reason::Call => "other_side_of_a_call",
                    Reason::Habit => "usual_name_for_such_uses",
                    Reason::Elsewhere => "another_script",
                },
            })
        });
        json!({"schema_version": 2, "bindings": rows.collect::<Vec<_>>()})
    }

    /// Every name the bytecode records, and what of the text has it.
    fn recorded(
        &self,
        chunk: &Chunk,
        printed: &BTreeSet<Local>,
        ranges: &BTreeMap<Local, Range>,
        holds: &BTreeMap<Local, FnId>,
    ) -> Value {
        let tree = &self.tree;
        let strings = &chunk.string_table[..];
        let mut origins: BTreeMap<Local, Vec<(Value, bool)>> = BTreeMap::new();
        // By prototype: the functions printed of it, and where.
        let mut written: Vec<Vec<&Event>> = vec![Vec::new(); chunk.functions.len()];
        let mut of: Vec<BTreeSet<FnId>> = vec![BTreeSet::new(); chunk.functions.len()];
        of[tree.functions[0].proto as usize].insert(FnId(0));
        for event in &self.events {
            let What::Function { function, .. } = event.what else { continue };
            let proto = tree.functions[function.index()].proto as usize;
            written[proto].push(event);
            of[proto].insert(function);
        }
        // By prototype and register, what its printed variables were recorded as.
        let mut locals: BTreeMap<(u32, u8, u32, u32), Vec<Local>> = BTreeMap::new();
        for (&local, range) in ranges.iter().filter(|(local, _)| printed.contains(local)) {
            let proto = tree.functions[self.home(local)].proto;
            locals.entry((proto, range.reg.0, range.start.0, range.end.0)).or_default().push(local);
        }
        let mut holders: BTreeMap<FnId, Vec<Local>> = BTreeMap::new();
        for (&local, &function) in holds.iter().filter(|(local, _)| printed.contains(local)) {
            holders.entry(function).or_default().push(local);
        }

        let (mut records, mut mapped) = (Vec::new(), 0);
        let mut record = |proto: usize, name: usize, origin: Value, found: &[Local], places: &[&Event]| {
            let Some(text) = name.checked_sub(1).and_then(|at| strings.get(at)) else { return };
            let spelled = std::str::from_utf8(text).ok().filter(|name| is_name(name.as_bytes()));
            let mut emitted = Vec::new();
            if let Some(name) = spelled {
                for &local in found {
                    let printed = self.name(strings, local);
                    origins.entry(local).or_default().push((origin.clone(), printed == name));
                    emitted.push(json!({"binding_id": id(local), "exact_spelling": printed == name, "emitted_name": printed}));
                }
                for event in places {
                    let What::Function { name: place, .. } = &event.what else { continue };
                    let shown = &self.text[place.clone()];
                    if shown.rsplit(['.', ':']).next() == Some(name) {
                        emitted.push(json!({"emitted_name": shown, "exact_spelling": true, "span": span(event)}));
                    }
                }
            }
            let status = if spelled.is_none() {
                "invalid_source_name"
            } else if of[proto].is_empty() {
                "prototype_not_emitted"
            } else if emitted.is_empty() {
                "no_proven_binding_mapping"
            } else {
                mapped += 1;
                "mapped"
            };
            records.push(json!({
                "origin": origin, "recorded_name": String::from_utf8_lossy(text), "status": status,
                "emitted_bindings": emitted,
            }));
        };
        for (proto, function) in chunk.functions.iter().enumerate() {
            if function.function_name != 0 {
                let held: Vec<Local> = of[proto].iter().filter_map(|function| holders.get(function)).flatten().copied().collect();
                // The place says it where no variable does.
                let places = if held.is_empty() { &written[proto][..] } else { &[] };
                record(proto, function.function_name, json!({"kind": "function_name", "prototype": proto}), &held, places);
            }
            for local in &function.debug_locals {
                let key = (proto as u32, local.register, local.start_pc as u32, local.end_pc as u32);
                let origin = json!({
                    "kind": "debug_local", "prototype": proto, "register": local.register,
                    "start_pc": local.start_pc, "end_pc": local.end_pc,
                });
                record(proto, local.name_index, origin, locals.get(&key).map_or(&[], Vec::as_slice), &[]);
            }
            for (slot, &name) in function.debug_upvalue_name_indices.iter().enumerate() {
                let mut found: Vec<Local> = of[proto]
                    .iter()
                    .filter_map(|function| tree.bindings[tree.functions[function.index()].captures.range()].get(slot))
                    .copied()
                    .filter(|local| printed.contains(local))
                    .collect();
                found.sort_unstable();
                found.dedup();
                record(proto, name, json!({"kind": "debug_upvalue", "prototype": proto, "slot": slot}), &found, &[]);
            }
        }
        let bindings = printed.iter().map(|&local| {
            let origins = origins.get(&local).map_or(&[][..], Vec::as_slice);
            json!({
                "binding_id": id(local), "name": self.name(strings, local),
                "name_provenance": match origins {
                    [] => "inferred_or_generated",
                    _ if origins.iter().any(|(_, exact)| *exact) => "recorded",
                    _ => "ambiguous",
                },
                "origins": origins.iter().map(|(origin, _)| origin).collect::<Vec<_>>(),
            })
        });
        let bindings: Vec<_> = bindings.collect();
        json!({
            "schema_version": 1, "recorded_names": records.len(), "mapped_names": mapped,
            "unmapped_names": records.len() - mapped, "records": records, "bindings": bindings,
        })
    }
}
