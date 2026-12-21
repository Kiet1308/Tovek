use super::*;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        plan::{self, Action},
        present::emit,
        verify,
    },
};

fn program() -> Chunk<'static> {
    let global = |a, aux| Instruction::BC {
        op_code: LOP_GETGLOBAL,
        a,
        b: 0,
        c: 0,
        aux,
    };
    let set = |aux| Instruction::BC {
        op_code: LOP_SETTABLEKS,
        a: 3,
        b: 2,
        c: 0,
        aux,
    };
    let aux = bc(LOP_NOP, 0, 0, 0);
    let mut f = function(
        0,
        vec![
            global(0, 0),
            aux,
            global(1, 1),
            aux,
            ad(LOP_DUPTABLE, 2, 8),
            global(3, 2),
            aux,
            set(4),
            aux,
            global(3, 3),
            aux,
            set(5),
            aux,
            bc(LOP_SETTABLE, 2, 0, 1),
            bc(LOP_RETURN, 0, 1, 0),
        ],
    );
    f.constants = (1..=7).map(Constant::String).collect();
    f.constants.push(Constant::Number(17.0));
    f.constants
        .push(Constant::TableWithConstants(vec![(4, -1), (5, -1), (6, 7)]));
    Chunk {
        version: 9,
        string_table: vec![b"dst", b"key", b"A", b"B", b"x", b"y", b"z"],
        functions: vec![f],
        main: 0,
        userdata_type_names: Vec::new(),
    }
}

#[test]
fn computed_destination_keeps_every_effect_and_store_pc() {
    let chunk = program();
    let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
    let p = plan::propose(&ir).unwrap();
    assert_eq!(p.binding_count, 0);
    assert_eq!(p.steps[2].action, Action::Build(OpId(6)));
    let checked = verify::check(&ir, p).unwrap();
    let result = emit::emit(&checked, &chunk, &[], Some("root:p0"), true, &Default::default(), &[], None).unwrap();
    assert_eq!(
        result.body.to_string().trim(),
        "dst[key] = { x = A, y = B, z = 17 }"
    );
    let trace = result.trace.unwrap();
    assert_eq!(
        trace
            .lifted
            .values()
            .flat_map(|s| s.pcs.iter().copied())
            .collect::<Vec<_>>(),
        [0, 2, 4, 5, 7, 9, 11, 13, 14]
    );
    for i in [4, 6] {
        let stmt = &trace.lifted[&(0, i)];
        assert_eq!(stmt.read_registers.len(), 2);
        assert_eq!(
            stmt.read_registers[0],
            trace.lifted[&(0, 2)].written_registers[0]
        );
    }
}

#[test]
fn record_replay_rejects_missing_foreign_and_reordered_writes() {
    let chunk = program();
    let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
    let fresh = || plan::propose(&ir).unwrap();
    for (at, action) in [
        (2, Action::Build(OpId(2))),
        (2, Action::Build(OpId(4))),
        (2, Action::Build(OpId(5))),
        (2, Action::Build(OpId(7))),
        (2, Action::Build(OpId(255))),
        (2, Action::Inline),
        (4, Action::Statement),
        (6, Action::Omit),
        (3, Action::Omit),
        (7, Action::Field),
    ] {
        let mut bad = fresh();
        bad.steps[at].action = action;
        assert!(verify::check(&ir, bad).is_err(), "{at} {action:?}");
    }
    for changed in 0..2 {
        let mut bad = fresh();
        bad.inputs[ir.op(OpId(6)).reads.start as usize + changed] = ValueId(0);
        assert!(verify::check(&ir, bad).is_err());
    }

    for slots in [
        vec![(5, -1), (4, -1)],          // store order
        vec![(4, -1), (5, 7)],           // overwrites a preloaded constant
        vec![(4, -1), (5, -1), (6, -1)], // extra placeholder
        vec![(4, -1), (5, -1), (6, 8)],  // forward constant, nil at load time
        vec![(4, -1)],
    ] {
        let mut chunk = program();
        chunk.functions[0].constants[8] = Constant::TableWithConstants(slots);
        let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
        assert!(verify::check(&ir, plan::propose(&ir).unwrap()).is_err());
    }
}

#[test]
fn distinct_bytecode_slots_with_the_same_key_cannot_be_fused() {
    let print = |key: &'static [u8]| {
        let mut chunk = program();
        chunk.string_table[5] = key;
        let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
        let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
        emit::emit(&checked, &chunk, &[], None, false, &Default::default(), &[], None)
            .map(|output| output.body.to_string().trim().to_owned())
            .map_err(|issue| issue.cause)
    };
    assert_eq!(
        print(b"x"),
        Err(Refusal::Unsupported("constructor_field"))
    );
    for (key, spelled) in [(&b"if"[..], "[\"if\"]"), (b"a b", "[\"a b\"]")] {
        assert_eq!(
            print(key).unwrap(),
            format!("dst[key] = {{ x = A, {spelled} = B, z = 17 }}")
        );
    }
}

#[test]
fn an_escaped_object_or_reused_field_cannot_be_treated_as_a_private_constructor() {
    for r in [2, 3] {
        let mut chunk = program();
        chunk.functions[0].instructions[14] = bc(LOP_RETURN, r, 2, 0);
        let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
        // A statement of its own for either would run above the destination.
        assert!(verify::check(&ir, plan::propose(&ir).unwrap()).is_err());
        let mut p = plan::propose(&ir).unwrap();
        p.arrange(&ir, Evaluation::default(), &[]).unwrap();
        if r == 2 {
            assert_eq!(p.steps[2].action, Action::Bind);
            verify::check(&ir, p).unwrap();
        } else {
            // No local can start while the constructor is being filled.
            assert!(verify::check(&ir, p).is_err());
        }
    }
}

#[test]
fn long_straight_line_records_have_a_bounded_trace_and_no_dangling_inputs() {
    let mut chunk = program();
    let f = &mut chunk.functions[0];
    let tail = f.instructions.pop().unwrap();
    f.instructions = f.instructions.repeat(4000);
    f.instructions.push(tail);
    let f = &chunk.functions[0];
    assert!(fits_direct(f));
    let ir = for_output(ProtoId(0), f).unwrap();
    let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let write = |trace| emit::emit(&checked, &chunk, &[], Some("root:p0"), trace, &Default::default(), &[], None).unwrap();
    let observed = write(true);
    assert_eq!(observed.body.len(), 4000);
    assert_eq!(observed.body.to_string(), write(false).body.to_string());
    let trace = observed.trace.unwrap();
    assert_eq!(
        trace.registers.len() + trace.lifted.len() + trace.definitions.len() + trace.values.len(),
        cfg::provenance::RECORD_LIMIT
    );
    assert!(trace.dropped_records > 0);
    let last = observed.body.last().unwrap().as_assign().unwrap();
    for origin in [
        &last.node_origin,
        ast::node_origins::value(&last.right[0]).unwrap(),
    ] {
        let data = origin.0.as_ref().unwrap();
        assert!(data.incomplete);
        assert!(data.inputs.is_empty());
    }
    assert!(
        trace
            .values
            .iter()
            .all(|v| trace.lifted.contains_key(&(v.block, v.statement)))
    );
}

#[test]
fn large_frames_skip_aux_payloads_and_decline_non_linear_or_unbounded_work() {
    let nop = bc(LOP_NOP, 0, 0, 0);
    let ret = bc(LOP_RETURN, 0, 1, 0);
    let mut f = function(0, vec![nop; 65536]);
    f.instructions[0] = bc(LOP_GETGLOBAL, 0, 0, 0);
    // A payload alone is never a branch or a terminating instruction.
    f.instructions[1] = ad(LOP_JUMPBACK, 0, -1);
    *f.instructions.last_mut().unwrap() = ret;
    assert!(fits_direct(&f));
    f.instructions.insert(10, nop);
    assert!(!fits_direct(&f));
    f.instructions.remove(10);
    for exceptional in [
        ret,
        ad(LOP_JUMPBACK, 0, -1),
        bc(LOP_LOADB, 0, 0, 1),
        bc(LOP_MOVE, 1, 0, 0),
        ad(LOP_NEWCLOSURE, 0, 0),
    ] {
        f.instructions[2] = exceptional;
        assert!(!fits_direct(&f));
    }
    f.instructions[2] = nop;
    f.num_upvalues = 1;
    assert!(!fits_direct(&f));
    f.num_upvalues = 0;
    *f.instructions.last_mut().unwrap() = bc(LOP_GETGLOBAL, 0, 0, 0);
    assert!(!fits_direct(&f));
}

#[test]
fn constants_keep_their_slots_before_between_and_after_lookups() {
    for (pairs, expected) in [
        (
            vec![(6, 7), (4, -1), (5, -1)],
            "dst[key] = { z = 17, x = A, y = B }",
        ),
        (
            vec![(4, -1), (6, 7), (5, -1)],
            "dst[key] = { x = A, z = 17, y = B }",
        ),
        (
            vec![(4, -1), (5, -1), (6, 7)],
            "dst[key] = { x = A, y = B, z = 17 }",
        ),
    ] {
        let mut chunk = program();
        chunk.functions[0].constants[8] = Constant::TableWithConstants(pairs);
        let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
        let p = plan::propose(&ir).unwrap();
        assert_eq!(p.steps[2].action, Action::Build(OpId(6)));
        let checked = verify::check(&ir, p).unwrap();
        let result = emit::emit(&checked, &chunk, &[], None, false, &Default::default(), &[], None).unwrap();
        assert_eq!(result.body.to_string().trim(), expected);
    }
}
