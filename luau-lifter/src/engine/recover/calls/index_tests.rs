//! Slow, independent nominations: try every eligible earlier prototype.
//! This deliberately uses no grouping by debug spelling, line or effects.
//! Evidence is checked only *after* solving the substitution.
use super::*;
use crate::engine::input::Input;

fn fixtures(bytes: &[u8]) -> Facts<'_> {
    let Input::Program(program) = Input::read(bytes, 1, Default::default()).unwrap() else {
        panic!()
    };
    Facts::build(program, None).unwrap()
}

fn declaration(i: usize) -> Declaration {
    Declaration {
        proto: ProtoId(i as u32),
        binder: i as u64,
        statement: i,
        summary: OnceCell::new(),
        omitted: OnceCell::new(),
        shape: OnceCell::new(),
    }
}

fn solve(
    facts: &Facts<'_>,
    site: &Summary,
    caller: ProtoId,
    helper: ProtoId,
    pattern: &Summary,
) -> bool {
    let h = &facts.chunk.functions[helper.index()];
    let c = &facts.chunk.functions[caller.index()];
    let Some(prefix) = pattern.prefix(site) else {
        return false;
    };
    let Some(args) = pattern
        .solve(site, |slot| evidence::erased_argument(h, c, slot, prefix))
        .or_else(|| evidence::unused_effect(facts, helper, caller, pattern, site, prefix))
    else {
        return false;
    };
    pattern.certifies(&args, site)
        && evidence::witness(facts, helper, caller, &args, prefix).is_some()
}

#[test]
fn nomination_contains_every_witness_even_when_paths_and_results_disappear() {
    let mut total = 0;
    let mut omitted = 0;
    let mut projected = 0;
    let mut packs = 0;
    let mut flat = 0;
    for bytes in [
        include_bytes!("../../../../tests/fixtures/inlined_pairs.luaubc").as_slice(),
        include_bytes!("../../../../tests/fixtures/inlined_tuple.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_results.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_single_line.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_ordered_reads.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_reductions.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_eager_arguments.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_unread_actual.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_callback_bodies.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_dispatch.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_store_readback.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_scalar_slices.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_returned_closure.luaubc"),
        include_bytes!("../../../../tests/fixtures/inlined_record.luaubc"),
        include_bytes!("../../../../tests/fixtures/guarded_results.luaubc"),
    ] {
        let facts = fixtures(bytes);
        let funcs = &facts.chunk.functions;
        let decls = funcs
            .iter()
            .enumerate()
            .filter(|(_, f)| summary::eligible(f))
            .map(|(id, _)| declaration(id))
            .collect::<Vec<_>>();
        let mut index = evidence::Index::default();
        for (i, caller) in decls.iter().enumerate() {
            let found = index
                .candidates(caller.proto, &facts)
                .expect("small competition");
            index.insert(i, caller, &facts);
            assert!(found.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(found.iter().all(|&helper| helper < i));
            let c = &funcs[caller.proto.index()];
            for (h, helper) in decls[..i].iter().enumerate() {
                let f = &funcs[helper.proto.index()];
                if embedded::candidate(h, f, c, helper.proto, caller.proto).is_some() {
                    assert!(
                        found.contains(&h) && embedded::possible(c) && embedded::eligible(f, c)
                    );
                }
            }
            let Some(site) = caller.summary(&facts.chunk) else {
                continue;
            };
            let request = signature::Shape::required(site);
            let permitted = |helper: usize| {
                found.contains(&helper)
                    && signature::Shape::offered(&funcs[decls[helper].proto.index()])
                        .permits(request)
            };
            for (h, helper) in decls[..i].iter().enumerate() {
                let def = &funcs[helper.proto.index()];
                let alternate = Summary::omitted(helper.proto, def);
                for (specialized, pattern) in [
                    (false, helper.summary(&facts.chunk)),
                    (true, alternate.as_ref()),
                ] {
                    let Some(pattern) = pattern else { continue };
                    if let Some((prefix, _)) = site.before_read.as_deref()
                        && solve(&facts, prefix, caller.proto, helper.proto, pattern)
                    {
                        assert!(found.contains(&h));
                        assert!(
                            signature::Shape::offered(def)
                                .permits(signature::Shape::required(prefix))
                        );
                    }
                    if solve(&facts, site, caller.proto, helper.proto, pattern) {
                        assert!(permitted(h), "omitted helper {h} at {i}");
                        total += 1;
                        omitted += usize::from(specialized);
                        projected +=
                            usize::from(pattern.projection(site) == Some(Projection::First));
                        flat += usize::from(
                            def.line_defined == funcs[caller.proto.index()].line_defined,
                        );
                    }
                }
            }
            let exhaustive = (0..i).collect::<Vec<_>>();
            if let Some(cover) = select::pack(&decls, i, &exhaustive, site, &facts) {
                for choice in cover {
                    assert!(permitted(choice.helper));
                    packs += 1;
                }
            }
        }
    }
    assert!(
        total >= 5 && omitted > 0 && projected > 0 && flat > 0 && packs >= 2,
        "all={total}, omitted={omitted}, first={projected}, flat={flat}, subtuples={packs}"
    );
}

#[test]
fn argument_effects_are_bijective_ordered_and_verified_separately_from_the_uses() {
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_eager_arguments.luaubc"
    ));
    let funcs = &facts.chunk.functions;
    let get = |i: usize| Summary::read(ProtoId(i as u32), &funcs[i]).unwrap();
    let [a, b] = [Atom::Snapshot(0), Atom::Snapshot(1)];
    let helper = get(0);
    let site = get(1);
    assert_eq!(helper.solve(&site, |_| None).unwrap(), [a, b]);
    assert!(helper.certifies(&[a, b], &site));
    let params: [RcLocal; 3] = std::array::from_fn(|_| RcLocal::default());
    let emitted = arguments(&[a, b], &site, 2, &params, &facts.chunk.string_table).unwrap();
    for (i, value) in emitted.iter().enumerate() {
        let RValue::Select(ast::Select::Call(call)) = value else {
            panic!()
        };
        assert_eq!(call.value.as_local(), Some(&params[0]));
        assert_eq!(call.arguments[0].as_local(), Some(&params[i + 1]));
    }
    for bad in [[b, a], [a, a], [a, Atom::Nil], [a, Atom::Snapshot(2)]] {
        assert!(!helper.certifies(&bad, &site));
        assert!(arguments(&bad, &site, 2, &params, &facts.chunk.string_table).is_none());
    }
    for i in [2, 3] {
        // Structural matching can bind the two callback results in reverse.
        // Replaying that binding as arguments changes the order of effects.
        let manual = get(i);
        assert_eq!(helper.solve(&manual, |_| None).unwrap(), [b, a]);
        assert!(!helper.certifies(&[b, a], &manual));
        assert!(!helper.certifies(&[a, b], &manual));
    }
    assert!(get(4).certifies(&[a, b], &get(5)));
    let unused = get(7);
    let actual = get(6)
        .solve(&unused, |slot| {
            evidence::erased_argument(&funcs[6], &funcs[7], slot, &unused.snapshots)
        })
        .unwrap();
    assert_eq!(actual, [Atom::Argument(1), a]);
    assert!(get(6).certifies(&actual, &unused));
    assert!(!get(6).certifies(&[Atom::Argument(1), Atom::Nil], &unused));
    for i in [8, 9] {
        if let Some(other) = Summary::read(ProtoId(i), &funcs[i as usize]) {
            // A discarded call or a call consuming another result is not
            // two independent operands, even if both operations are known.
            assert!(other.snapshots.len() < 2);
            assert!(!other.replays_arguments(&[a, b], 2));
            assert!(!helper.certifies(&[a, b], &other));
        }
    }
}

#[test]
fn intermediate_evidence_matches_the_use_of_a_private_working_slot() {
    let mut facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_intermediate.luaubc"
    ));
    let links = RetainedCalls::find(&facts);
    let lookup = links.choice(1, 0, 0).unwrap();
    assert_eq!(lookup.evidence, evidence::Evidence::Intermediate);
    assert_eq!(lookup.args, [Atom::Snapshot(0)]);
    let math = links.choice(5, 0, 4).unwrap();
    assert_eq!(math.evidence, evidence::Evidence::Intermediate);
    assert_eq!(math.args, [Atom::Argument(1), Atom::Argument(0)]);
    for manual in [2, 3, 6, 7] {
        assert_eq!(links.owner(manual), None);
    }
    // The second instruction must read the intermediate, even if the
    // same sequence of opcodes and the same result slot remain.
    use crate::instruction::Instruction;
    for (id, at) in [(1, 2), (5, 1)] {
        let Instruction::BC { b, .. } = &mut facts.chunk.functions[id].instructions[at] else {
            panic!()
        };
        *b = 0;
        assert_eq!(RetainedCalls::find(&facts).owner(id), None);
    }
}

#[test]
fn result_transport_maps_every_working_slot_and_the_final_return() {
    use crate::instruction::Instruction;
    let build = || {
        fixtures(include_bytes!(
            "../../../../tests/fixtures/inlined_result_transport.luaubc"
        ))
    };
    let links = RetainedCalls::find(&build());
    for (target, owner) in [(1, 0), (4, 3), (7, 6)] {
        let chosen = links.choice(target, 0, owner).unwrap();
        assert_eq!(chosen.evidence, evidence::Evidence::ResultCopy);
        let expected = if target == 4 { [0, 1] } else { [1, 0] };
        assert_eq!(chosen.args, expected.map(Atom::Argument));
        for delta in [1, 2] {
            let mut facts = build();
            let code = &mut facts.chunk.functions[target].instructions;
            let i = code.len() - delta;
            let Instruction::BC { a, b, .. } = &mut code[i] else {
                panic!()
            };
            if delta == 1 {
                *a += 1;
            } else {
                *b = 2;
            }
            assert!(RetainedCalls::find(&facts).owner(target).is_none());
        }
    }
    for id in [2, 5, 8, 9] {
        assert!(links.owner(id).is_none());
    }
    let mut facts = build();
    let Instruction::AD { d, .. } = &mut facts.chunk.functions[4].instructions[2] else {
        panic!()
    };
    *d += 1;
    assert!(RetainedCalls::find(&facts).owner(4).is_none());

    // With matching register shapes the literal still belongs to the
    // independently replayed effects. The two callbacks differ by one.
    let mut facts = build();
    let c = &mut facts.chunk.functions[7];
    let Instruction::BC { c: key, .. } = c.instructions[4] else {
        panic!()
    };
    c.constants[key as usize] = crate::deserializer::constant::Constant::Number(2.0);
    assert!(RetainedCalls::find(&facts).owner(7).is_none());
}

#[test]
fn reserved_results_require_an_unusual_argument_schedule_and_one_owner() {
    use crate::instruction::Instruction;
    let mut facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_argument_schedule.luaubc"
    ));
    let links = RetainedCalls::find(&facts);
    let (x, y) = (Atom::Snapshot(0), Atom::Snapshot(1));
    let other = Atom::Argument(2);
    for (caller, helper, expected) in [(1, 0, [x, y]), (3, 2, [x, other]), (5, 4, [other, x])] {
        assert_eq!(links.owner(caller), Some(helper));
        let call = links.choice(caller, 0, helper).unwrap();
        assert_eq!(call.args, expected);
        assert_eq!(call.evidence, evidence::Evidence::ArgumentSchedule);
        assert!(links.keeps(caller) && links.keeps(helper));
        assert!(links.choice(caller, 0, helper + 1).is_none());
    }
    // Six independent manual bodies, then two indistinguishable helpers.
    for id in 6..=14 {
        assert!(
            links.owner(id).is_none() && !links.keeps(id),
            "unexpected p{id}"
        );
    }
    let root = facts.chunk.main;
    let children = &mut facts.chunk.functions[root].functions;
    children.retain(|&id| id != 13);
    assert_eq!(RetainedCalls::find(&facts).owner(14), Some(12));
    // Defeat the budget after a seemingly unique candidate.
    let original = facts.chunk.functions[root].functions.clone();
    facts.chunk.functions[root].functions.resize(65, 13);
    assert!(RetainedCalls::find(&facts).owner(1).is_none());
    facts.chunk.functions[root].functions = original;

    // Move the second evaluation into the first one's slot, then return
    // a different register. Neither may borrow the original certificate.
    let saved = facts.chunk.functions[1].instructions.clone();
    let Instruction::BC { a, .. } = &mut facts.chunk.functions[1].instructions[5] else {
        panic!()
    };
    *a -= 1;
    assert_eq!(RetainedCalls::find(&facts).owner(1), None);
    facts.chunk.functions[1].instructions = saved;
    let Instruction::BC { a, .. } = facts.chunk.functions[1].instructions.last_mut().unwrap()
    else {
        panic!()
    };
    *a += 1;
    assert_eq!(RetainedCalls::find(&facts).owner(1), None);
}

#[test]
fn only_one_unread_argument_can_hold_the_reserved_callback_effect() {
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_unread_actual.luaubc"
    ));
    let summary = |id: ProtoId| Summary::read(id, &facts.chunk.functions[id.index()]).unwrap();
    let [x, call] = [Atom::Argument(1), Atom::Snapshot(0)];
    // p6 passes nil to the formal and supplies the callback as a third
    // actual. It compiles like p1. Both get an equivalent call.
    for (helper, caller, expected) in [(0, 1, [x, call]), (2, 3, [call, x]), (0, 6, [x, call])] {
        let (h, c) = (ProtoId(helper), ProtoId(caller));
        let pattern = summary(h);
        let mut site = summary(c);
        assert!(pattern.solve(&site, |_| None).is_none());
        let solve = |site: &Summary| {
            evidence::unused_effect(&facts, h, c, &pattern, site, pattern.prefix(site)?)
        };
        let actual = solve(&site).unwrap();
        assert_eq!(actual, expected);
        assert!(pattern.certifies(&actual, &site));
        assert!(!pattern.certifies(&[x, x], &site));
        assert!(!pattern.certifies(&[call, call], &site));
        site.snapshots[0].register -= 1;
        assert!(solve(&site).is_none());
        site.snapshots[0].register += 1;
        site.snapshots[0].after.0 -= 1;
        assert!(solve(&site).is_none());
    }
    // A prior standalone call, a separate local and hand-written code.
    let h = ProtoId(0);
    let pattern = summary(h);
    for caller in [4, 5, 7] {
        let id = ProtoId(caller);
        let site = summary(id);
        assert!(
            pattern
                .prefix(&site)
                .and_then(|prefix| {
                    evidence::unused_effect(&facts, h, id, &pattern, &site, prefix)
                })
                .is_none()
        );
    }
}

#[test]
fn eager_lifetimes_nominate_the_original_direction_for_shared_source_lines() {
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_eager_arguments.luaubc"
    ));
    for (helper, caller) in [(0, 1), (4, 5), (6, 7)] {
        assert!(
            !facts.inlined[caller],
            "reversed a shared line for p{caller}"
        );
        let h = &facts.chunk.functions[helper];
        let c = &facts.chunk.functions[caller];
        let helper = ProtoId(helper as u32);
        let caller = ProtoId(caller as u32);
        let site = Summary::read(caller, c).unwrap();
        let pattern = Summary::read(helper, h).unwrap();
        let args = pattern
            .solve(&site, |slot| {
                evidence::erased_argument(h, c, slot, &site.snapshots)
            })
            .unwrap();
        assert_eq!(
            evidence::witness(&facts, helper, caller, &args, &site.snapshots),
            Some(evidence::Evidence::EagerArguments)
        );
        let mut shifted = site;
        shifted.snapshots.last_mut().unwrap().after.0 -= 1;
        assert_eq!(
            evidence::witness(&facts, helper, caller, &args, &shifted.snapshots),
            None
        );
    }
}

#[test]
fn invoke_boundaries_match_body_calls_and_preserve_exact_result_adjustment() {
    use super::summary::Token;
    use crate::engine::ir::Demand;
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_callback_bodies.luaubc"
    ));
    let get = |i: usize| Summary::read(ProtoId(i as u32), &facts.chunk.functions[i]).unwrap();
    for helper in (0..14).step_by(2) {
        let pattern = get(helper);
        let caller = get(helper + 1);
        let inputs = pattern.solve(&caller, |_| None).unwrap();
        assert_eq!(
            pattern.prefix(&caller).unwrap().len(),
            usize::from(helper == 6)
        );
        assert!(pattern.certifies(&inputs, &caller));
        assert_eq!(
            pattern.projection(&caller),
            Some(if helper == 0 {
                Projection::First
            } else {
                Projection::All
            })
        );
    }
    let mixed = get(6);
    let args = mixed.solve(&get(7), |_| None).unwrap();
    assert_eq!(args, [Atom::Snapshot(0), Atom::Argument(1)]);
    let mut changed = get(7);
    let Token::Invoke(_, values) = &mut changed.tokens[1] else {
        panic!()
    };
    values[1] = Atom::Argument(2);
    assert!(
        !mixed.certifies(&args, &changed),
        "must consume the eager result"
    );
    let mut wrongly_saved = get(5);
    let Token::Invoke(out, _) = &mut wrongly_saved.tokens[0] else {
        panic!()
    };
    *out = Demand::One;
    let logged = get(4);
    let args = logged.solve(&get(5), |_| None).unwrap();
    assert!(!logged.certifies(&args, &wrongly_saved));
    assert!(
        !logged.certifies(&args, &get(16)),
        "first call moved after addition"
    );
    assert!(
        get(2).projection(&get(15)).is_none(),
        "cannot expand a scalar back into a pack"
    );
    let manual = get(14);
    assert!(get(0).certifies(&[Atom::Argument(0), Atom::Argument(1)], &manual));
    assert!(
        !solve(&facts, &manual, ProtoId(14), ProtoId(0), &get(0)),
        "a handwritten equivalent has no witness"
    );
    assert!(!get(8).certifies(
        &[Atom::Argument(0), Atom::Number(17f64.to_bits())],
        &get(11)
    ));
}

#[test]
fn builtin_markers_import_names_and_fallback_operands_must_all_agree() {
    use super::summary::Token;
    use crate::instruction::Instruction;
    let mut facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_dispatch.luaubc"
    ));
    let funcs = &facts.chunk.functions;
    let get = |i: usize| Summary::read(ProtoId(i as u32), &funcs[i]).unwrap();
    for helper in (0..10).step_by(2) {
        let pattern = get(helper);
        let site = get(helper + 1);
        let args = pattern.solve(&site, |_| None).unwrap();
        assert!(pattern.certifies(&args, &site));
        assert_eq!(
            pattern.projection(&site),
            Some(if helper == 2 {
                Projection::First
            } else {
                Projection::All
            })
        );
    }
    let magnitude = get(0);
    let args = [Atom::Argument(0)];
    for change_path in [false, true] {
        let mut changed = get(1);
        let Token::Import(id, path) = &mut changed.tokens[0] else {
            panic!()
        };
        if change_path {
            path[1] += 1;
        } else {
            *id += 1;
        }
        assert!(!magnitude.certifies(&args, &changed));
        assert!(magnitude.solve(&changed, |_| None).is_none());
    }
    assert!(!solve(
        &facts,
        &get(10),
        ProtoId(10),
        ProtoId(0),
        &magnitude
    ));
    assert_eq!(
        get(8).solve(&get(9), |_| None).unwrap(),
        [Atom::Snapshot(0), Atom::Snapshot(1)]
    );
    assert!(!get(8).certifies(&[Atom::Snapshot(1), Atom::Snapshot(0)], &get(11)));
    let f = &mut facts.chunk.functions[0];
    let marker = f.instructions[0];
    let Instruction::BC { b, .. } = &mut f.instructions[0] else {
        panic!()
    };
    *b += 1;
    assert!(
        Summary::read(ProtoId(0), f).is_none(),
        "fallback copied a different argument"
    );
    f.instructions[0] = marker;
    let Instruction::AD { aux, .. } = &mut f.instructions[2] else {
        panic!()
    };
    *aux ^= 1;
    assert!(
        Summary::read(ProtoId(0), f).is_none(),
        "resolved import constant disagreed with the lookup"
    );
}

#[test]
fn a_statement_cut_keeps_exact_value_effects_and_requires_every_exit_to_reach_the_read() {
    use super::summary::Token;
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_store_readback.luaubc"
    ));
    let get = |i: usize| Summary::read(ProtoId(i as u32), &facts.chunk.functions[i]).unwrap();
    for helper in (0..10).step_by(2) {
        let pattern = get(helper);
        let full = get(helper + 1);
        let (prefix, read) = full.before_read.as_deref().unwrap();
        let args = pattern.solve(prefix, |_| None).unwrap();
        assert_eq!(pattern.width(), 0);
        assert_eq!(prefix.width(), 0);
        assert_eq!(full.width(), 1);
        assert!(pattern.certifies(&args, prefix));
        assert!(!pattern.certifies(&args, &full));
        assert!(read.outside(
            &facts,
            ProtoId(helper as u32),
            ProtoId(helper as u32 + 1),
            &args,
            evidence::Evidence::InnerParameter
        ));
        let mut shifted = *read;
        shifted.pc.0 += 1;
        assert!(!shifted.outside(
            &facts,
            ProtoId(helper as u32),
            ProtoId(helper as u32 + 1),
            &args,
            evidence::Evidence::InnerParameter
        ));
        let mut mutated = get(helper);
        let Token::Store(_, key, _) = mutated
            .tokens
            .iter_mut()
            .find(|t| matches!(t, Token::Store(..)))
            .unwrap()
        else {
            panic!()
        };
        *key = Atom::Nil;
        assert!(!mutated.certifies(&args, prefix));
    }
    let manual = get(10);
    let (prefix, _) = manual.before_read.as_deref().unwrap();
    assert!(!solve(&facts, prefix, ProtoId(10), ProtoId(0), &get(0)));
    assert!(get(11).before_read.is_none(), "different key");
    assert!(get(12).before_read.is_none(), "a path bypasses the read");
}

#[test]
fn embedded_results_keep_their_only_exit_and_require_exact_immediates() {
    use crate::deserializer::constant::Constant;
    use crate::instruction::Instruction;
    let mut facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_scalar_slices.luaubc"
    ));
    let matches = |facts: &Facts<'_>, def: usize, site: usize| {
        let functions = &facts.chunk.functions;
        embedded::candidate(
            def,
            &functions[def],
            &functions[site],
            ProtoId(def as u32),
            ProtoId(site as u32),
        )
        .is_some()
    };
    for i in (0..8).step_by(2) {
        assert!(!facts.inlined[i + 1], "assigned shared line to p{}", i + 1);
        assert!(matches(&facts, i, i + 1));
    }
    assert!(
        !matches(&facts, 0, 8),
        "same expression without private aliases"
    );
    // Let the suffix observe the other scratch register as well.
    let old = facts.chunk.functions[1].instructions[3];
    let Instruction::BC { c, .. } = &mut facts.chunk.functions[1].instructions[3] else {
        panic!()
    };
    *c = 6;
    assert!(!matches(&facts, 0, 1));
    facts.chunk.functions[1].instructions[3] = old;
    facts.chunk.functions[1].constants[1] = Constant::Number(2.5);
    assert!(!matches(&facts, 0, 1));
    let Instruction::AD { aux, .. } = &mut facts.chunk.functions[3].instructions[4] else {
        panic!()
    };
    *aux = 0;
    assert!(!matches(&facts, 2, 3), "branch reads different input");
    let Constant::Table(keys) = &mut facts.chunk.functions[7].constants[2] else {
        panic!()
    };
    keys.swap(0, 1);
    assert!(!matches(&facts, 6, 7), "template order");
    let inner = &mut facts.chunk.functions[5].debug_locals[0];
    inner.start_pc -= 1;
    assert!(
        !matches(&facts, 4, 5),
        "interval begins at a different instruction"
    );
}

#[test]
fn stripped_factories_require_one_owner_and_a_complete_capture_bijection() {
    use crate::instruction::Instruction;

    let build = || {
        let mut facts = fixtures(include_bytes!(
            "../../../../tests/fixtures/inlined_returned_closure.luaubc"
        ));
        for f in &mut facts.chunk.functions {
            f.function_name = 0;
            f.debug_locals.clear();
            f.debug_upvalue_name_indices.clear();
        }
        facts
    };
    let mut facts = build();
    let ids = RetainedCalls::find(&facts);
    assert_eq!(ids.owner(2), Some(1));
    assert_eq!(ids.owner(5), Some(4));
    assert_eq!(ids.owner(7), None);
    let choice = ids.choice(5, 0, 4).unwrap();
    assert_eq!(choice.args, vec![Atom::Argument(0), Atom::Argument(1)]);
    assert!(matches!(
        choice.evidence,
        evidence::Evidence::Embedded {
            by_capture: true,
            start: 0,
            child: Some(ProtoId(3)),
            ..
        }
    ));
    assert!(ids.choice(5, 0, 1).is_none());

    // The factory captures formal 1 before formal 0. Swapping the caller
    // operands must reverse the arguments of the reconstructed call.
    facts.chunk.functions[5].instructions.swap(1, 2);
    let swapped = RetainedCalls::find(&facts);
    assert_eq!(
        swapped.choice(5, 0, 4).unwrap().args,
        vec![Atom::Argument(1), Atom::Argument(0)]
    );
    for case in [
        "ref",
        "proto",
        "duplicate",
        "escape",
        "wrong_return",
        "rival",
        "foreign",
    ] {
        let mut facts = build();
        let main = facts.chunk.main;
        let fs = &mut facts.chunk.functions;
        match case {
            "ref" => {
                if let Instruction::BC { a, .. } = &mut fs[5].instructions[1] {
                    *a = 1
                }
            }
            "proto" => fs[5].functions[0] = 0,
            "duplicate" => fs[4].instructions[1] = fs[4].instructions[2],
            "escape" => {
                if let Instruction::BC { b, .. } = &mut fs[5].instructions[3] {
                    *b = 1
                }
            }
            "wrong_return" => {
                if let Instruction::BC { a, .. } = &mut fs[4].instructions[3] {
                    *a = 0
                }
            }
            "rival" => fs[main].functions.push(4),
            "foreign" => fs[main].functions.retain(|&id| id != 4),
            _ => unreachable!(),
        }
        assert_eq!(RetainedCalls::find(&facts).owner(5), None, "{case}");
    }
}

#[test]
fn returned_closures_need_exact_child_identity_and_ordered_by_value_inputs() {
    use crate::instruction::Instruction;
    let mut facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_returned_closure.luaubc"
    ));
    let proposal = |facts: &Facts<'_>, def: usize, site: usize| {
        let functions = &facts.chunk.functions;
        embedded::candidate(
            def,
            &functions[def],
            &functions[site],
            ProtoId(def as u32),
            ProtoId(site as u32),
        )
    };
    for (helper, caller, child) in [(1, 2, 0), (4, 5, 3)] {
        let choice = proposal(&facts, helper, caller).unwrap();
        assert!(
            matches!(choice.evidence,evidence::Evidence::Embedded{start:0,child:Some(id),..} if id.index()==child)
        );
    }
    assert!(
        proposal(&facts, 1, 7).is_none(),
        "named alike, different creation"
    );
    let original = facts.chunk.functions[2].functions[0];
    facts.chunk.functions[2].functions[0] = 6;
    assert!(
        proposal(&facts, 1, 2).is_none(),
        "same body, different prototype"
    );
    facts.chunk.functions[2].functions[0] = original;
    let Instruction::BC { a, .. } = &mut facts.chunk.functions[2].instructions[1] else {
        panic!()
    };
    *a = 1;
    assert!(proposal(&facts, 1, 2).is_none(), "reference capture");
    facts.chunk.functions[5].instructions.swap(1, 2);
    assert!(proposal(&facts, 4, 5).is_none(), "other capture order");
}

#[test]
fn a_hot_line_abstains_instead_of_truncating_the_last_rival() {
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_single_line.luaubc"
    ));
    let mut index = evidence::Index::default();
    for i in 0..129 {
        index.insert(i, &declaration(0), &facts);
    }
    assert!(index.candidates(ProtoId(1), &facts).is_none());
}

#[test]
fn fuel_never_admits_a_partial_competition() {
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_tuple.luaubc"
    ));
    // Deliberately supply two indistinguishable, independently bound
    // declarations, bypassing the production duplicate-prototype check.
    let mut twin = declaration(0);
    twin.binder = 99;
    let decls = [declaration(0), twin, declaration(1)];
    for (fuel, reason) in [(1, "search_budget"), (2, "ambiguous_helper")] {
        let mut report = crate::engine::observe::EngineReport::default();
        let mut audit = Audit {
            report: Some(&mut report),
            declarations: &decls,
        };
        assert!(proposals(&decls, &facts, &mut audit, fuel).is_empty());
        let decision = report.closed_helpers.last().unwrap();
        assert_eq!(decision.caller, 1);
        assert_eq!(decision.reason, reason);
        assert_eq!(decision.candidates, [0, 0]);
        assert!(decision.committed.is_empty());
    }
}

#[test]
fn audit_capacity_cannot_turn_an_unchecked_guess_into_a_call() {
    use crate::engine::observe::EngineReport;
    let mut report = EngineReport::default();
    for i in 0..1024 {
        report.helper(i, std::iter::empty(), std::iter::empty(), "test");
    }
    report.helper(
        1024,
        std::iter::once_with(|| panic!("already full")),
        std::iter::once_with(|| panic!("must not build evidence for an omitted row")),
        "test",
    );
    assert_eq!(report.omitted_helper_decisions, 1);
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_pairs.luaubc"
    ));
    let decls = [declaration(0), declaration(1)];
    let mut audit = Audit {
        report: Some(&mut report),
        declarations: &decls,
    };
    let plans = proposals(&decls, &facts, &mut audit, 1);
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].calls.len(), 2);
    assert_eq!(report.closed_helpers.len(), 1024);
}

#[test]
fn a_reduction_proof_keeps_initial_value_bounds_stride_and_operand_order() {
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_reductions.luaubc"
    ));
    let get = |id: usize| Summary::read(ProtoId(id as u32), &facts.chunk.functions[id]);
    let fold = get(0).unwrap();
    let caller = get(1).unwrap();
    let args = fold.solve(&caller, |_| None).unwrap();
    assert_eq!(args, [2, 1, 3, 0].map(Atom::Argument));
    assert!(fold.certifies(&args, &caller));
    for i in 0..args.len() {
        let mut changed = args.clone();
        changed.swap(i, (i + 1) % args.len());
        assert!(!fold.certifies(&changed, &caller));
    }
    for incorrect in [get(2).unwrap(), get(3).unwrap()] {
        assert!(!fold.certifies(&args, &incorrect));
        assert!(fold.solve(&incorrect, |_| None).is_none());
    }
    assert!(
        get(4).is_none(),
        "the caller also retains the original input"
    );
}

#[test]
fn a_shared_line_does_not_reverse_the_witness_or_collapse_repeated_field_reads() {
    let facts = fixtures(include_bytes!(
        "../../../../tests/fixtures/inlined_ordered_reads.luaubc"
    ));
    let get = |id: usize| Summary::read(ProtoId(id as u32), &facts.chunk.functions[id]).unwrap();
    for (helper, site) in [(0, 1), (2, 3), (4, 5)] {
        assert!(
            !facts.inlined[site],
            "the caller's alias came from the helper"
        );
        let h = get(helper);
        let c = get(site);
        let args = h.solve(&c, |_| None).unwrap();
        assert!(h.certifies(&args, &c));
        assert_eq!(
            evidence::witness(
                &facts,
                ProtoId(helper as u32),
                ProtoId(site as u32),
                &args,
                &[]
            ),
            Some(evidence::Evidence::InnerParameter)
        );
    }
    let square = get(0);
    let args = [Atom::Argument(0)];
    assert!(square.certifies(&args, &get(6)));
    assert_eq!(
        evidence::witness(&facts, ProtoId(0), ProtoId(6), &args, &[]),
        None
    );
    assert!(
        !square.certifies(&args, &get(7)),
        "different field access order"
    );
    assert!(
        !square.certifies(&args, &get(8)),
        "one access instead of two"
    );
    let args = get(2).solve(&get(3), |_| None).unwrap();
    let Atom::Text(key) = args[1] else { panic!() };
    assert_eq!(facts.chunk.string_table[key - 1], b"a\0z\xff");
}
