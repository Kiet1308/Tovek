use super::*;
use crate::deserializer::chunk::Chunk;
use crate::engine::{plan, present::emit, verify};

fn store(value: u8, object: u8, aux: u32) -> Instruction {
    Instruction::BC {
        op_code: LOP_SETTABLEKS,
        a: value,
        b: object,
        c: 0,
        aux,
    }
}

fn nested() -> Chunk<'static> {
    let aux = bc(LOP_NOP, 0, 0, 0);
    let mut f = function(
        0,
        vec![
            ad(LOP_DUPTABLE, 0, 5),
            ad(LOP_DUPTABLE, 1, 4),
            ad(LOP_LOADN, 2, 7),
            store(2, 1, 2),
            aux,
            store(1, 0, 0),
            aux,
            ad(LOP_LOADN, 1, 9),
            store(1, 0, 1),
            aux,
            bc(LOP_RETURN, 0, 2, 0),
        ],
    );
    f.constants = vec![
        Constant::String(1),
        Constant::String(2),
        Constant::String(3),
        Constant::Boolean(true),
        Constant::TableWithConstants(vec![(2, -1), (0, 3)]),
        Constant::Table(vec![0, 1]),
    ];
    Chunk {
        version: 9,
        string_table: vec![b"left", b"right", b"value"],
        functions: vec![f],
        main: 0,
        userdata_type_names: Vec::new(),
    }
}

fn grouped(chunk: &Chunk<'_>) -> bool {
    let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
    let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    verify::returned::fields(&checked, &chunk.string_table).is_some()
}

#[test]
fn pinned_module_returns_one_tree_with_every_vm_operation_in_its_trace() {
    use crate::engine::input::Input;
    let data = include_bytes!("../../../../tests/fixtures/returned_table_tree.luaubc");
    let Input::Program(program) = Input::read(data, 1, Default::default()).unwrap() else {
        panic!()
    };
    let chunk = program.into_chunk();
    let ir = for_output(ProtoId(chunk.main as u32), &chunk.functions[chunk.main]).unwrap();
    let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    assert!(verify::returned::fields(&checked, &chunk.string_table).is_some());
    let emitted = emit::emit(&checked, &chunk, &[], Some("root:p0"), true, &Default::default(), &[], None).unwrap();
    assert!(matches!(
        emitted.body.0.as_slice(),
        [ast::Statement::Return(_)]
    ));
    let trace = emitted.trace.unwrap();
    for op in &ir.ops {
        assert!(
            trace
                .lifted
                .values()
                .any(|row| row.pcs.contains(&op.pc.index())),
            "{op:?}"
        );
    }
}

#[test]
fn complete_private_tree_preserves_store_order_and_locations() {
    let chunk = nested();
    assert!(grouped(&chunk));
    let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
    let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let result = emit::emit(&checked, &chunk, &[], Some("root:p0"), true, &Default::default(), &[], None).unwrap();
    let [ast::Statement::Return(ret)] = &result.body.0[..] else {
        panic!()
    };
    assert_eq!(ret.site.address, 11);
    assert_eq!(ret.site.register, 0);
    let ast::RValue::Table(table) = &ret.values[0] else {
        panic!()
    };
    assert!(matches!(table.2, ast::TableShape::Template { keys: 2, .. }));
    let compact: String = result.body.to_string().split_whitespace().collect();
    assert_eq!(
        compact.replace(",}", "}"),
        "return{left={value=7,left=true},right=9}"
    );
    let trace = result.trace.unwrap();
    assert_eq!(
        trace
            .lifted
            .values()
            .flat_map(|s| s.pcs.iter().copied())
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 5, 7, 8, 10]
    );
}

#[test]
fn incomplete_reordered_or_observable_builders_remain_statements() {
    let mut duplicate = nested();
    duplicate.string_table[1] = b"left";
    assert!(!grouped(&duplicate));
    let mut wrong = nested();
    wrong.functions[0].instructions[5] = store(1, 0, 1);
    wrong.functions[0].instructions[8] = store(1, 0, 0);
    assert!(!grouped(&wrong));
    let mut overwrite = nested();
    overwrite.functions[0].instructions[3] = store(2, 1, 0);
    assert!(!grouped(&overwrite));
    let mut missing = nested();
    missing.functions[0].instructions.drain(7..10);
    assert!(!grouped(&missing));
    let mut escapes = nested();
    escapes.functions[0]
        .instructions
        .splice(1..1, [bc(LOP_SETGLOBAL, 0, 0, 0), bc(LOP_NOP, 0, 0, 0)]);
    assert!(!grouped(&escapes));
    let mut aliases = nested();
    aliases.functions[0].instructions[8] = store(0, 0, 1);
    aliases.functions[0].instructions.remove(7);
    assert!(!grouped(&aliases));
}

#[test]
fn newtable_needs_its_exact_hash_capacity_and_distinct_key_bytes() {
    let keys = (0..35).map(|i| format!("field{i}")).collect::<Vec<_>>();
    let mut code = vec![bc(LOP_NEWTABLE, 0, 7, 0), bc(LOP_NOP, 0, 0, 0)];
    for i in 0..keys.len() {
        code.extend([
            ad(LOP_LOADN, 1, i as i16),
            store(1, 0, i as u32),
            bc(LOP_NOP, 0, 0, 0),
        ]);
    }
    code.push(bc(LOP_RETURN, 0, 2, 0));
    let mut f = function(0, code);
    f.constants = (1..=keys.len()).map(Constant::String).collect();
    let mut chunk = Chunk {
        version: 9,
        string_table: keys.iter().map(String::as_bytes).collect(),
        functions: vec![f],
        main: 0,
        userdata_type_names: Vec::new(),
    };
    assert!(grouped(&chunk));
    for hash in [0, 4, 6, 8] {
        chunk.functions[0].instructions[0] = bc(LOP_NEWTABLE, 0, hash, 0);
        assert!(!grouped(&chunk));
    }
    chunk.functions[0].instructions[0] = bc(LOP_NEWTABLE, 0, 7, 0);
    chunk.string_table[34] = chunk.string_table[0];
    assert!(!grouped(&chunk));
}
