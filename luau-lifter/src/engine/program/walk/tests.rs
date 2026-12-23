use super::*;

fn bc(code: OpCode, a: u8, b: u8, c: u8) -> Word {
    Word::bc(code, a, b, c)
}

fn ad(code: OpCode, a: u8, d: i32, aux: u32) -> Word {
    Word::ad(code, a, d).with_aux(aux)
}

fn chunk(instructions: Vec<Word>, constants: Vec<Constant>) -> Chunk<'static> {
    let is_vararg = instructions[0].code == LOP_PREPVARARGS;
    Chunk { version: 9, main: 0, string_table: vec![b"assert", b"pcall"], userdata_type_names: vec![],
        classes: vec![], first_classes: false,
        functions: vec![Function { max_stack_size: 8, is_vararg, instructions, constants, ..Function::default() }] }
}

fn check(instructions: Vec<Word>, constants: Vec<Constant>) -> Result<(), String> {
    walk(&chunk(instructions, constants)).map(drop).map_err(|refused| refused.message)
}

#[test]
fn refuses_debugger_break_and_short_concat_before_lifting() {
    assert!(check(vec![bc(LOP_BREAK, 0, 0, 0)], vec![]).unwrap_err().contains("debugger BREAK"));
    for (b, c) in [(1, 1), (2, 1)] {
        assert!(check(vec![bc(LOP_CONCAT, 0, b, c)], vec![]).unwrap_err().contains("CONCAT register range"));
    }
    assert!(check(vec![bc(LOP_CONCAT, 0, 1, 2), bc(LOP_RETURN, 0, 2, 0)], vec![]).is_ok());
}

#[test]
fn refuses_what_the_vm_takes_for_granted() {
    let ret = || bc(LOP_RETURN, 0, 1, 0);
    let refused = |chunk: &Chunk, what: &str| {
        let error = walk(chunk).err().expect("refused").message;
        assert!(error.contains(what), "{error}");
    };
    let mut forged = chunk(vec![ret()], vec![]);
    forged.functions[0].is_vararg = true;
    refused(&forged, "not put aside");
    forged = chunk(vec![bc(LOP_PREPVARARGS, 1, 0, 0), ret()], vec![]);
    refused(&forged, "not put aside");
    forged.functions[0].num_parameters = 1;
    assert!(walk(&forged).is_ok());
    forged = chunk(vec![ret()], vec![]);
    forged.functions[0].num_upvalues = 1;
    refused(&forged, "upvalues, which nothing gives");
    refused(&chunk(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 9, 0, 0), bc(LOP_RETURN, 9, 0, 0)], vec![]), "register");
    refused(&chunk(vec![bc(LOP_NEWTABLE, 0, 0, 0).with_aux(1 << 27), bc(LOP_NOP, 0, 0, 0), ret()], vec![]), "table size");
    refused(&chunk(vec![bc(LOP_ADDK, 0, 0, 0), ret()], vec![Constant::String(1)]), "number constant");
    let template = |pairs| vec![Constant::String(1), Constant::String(1), Constant::Number(1.0), Constant::TableWithConstants(pairs)];
    refused(&chunk(vec![ad(LOP_DUPTABLE, 0, 3, 0), ret()], template(vec![(0, -1), (1, 2)])), "a name twice");
    refused(&chunk(vec![ad(LOP_DUPTABLE, 0, 3, 0), ret()], template(vec![(0, 9)])), "not an earlier scalar");
}

#[test]
fn refuses_nonliteral_constant_operands() {
    assert!(check(vec![ad(LOP_LOADK, 0, 0, 0)], vec![Constant::Table(vec![])])
        .unwrap_err().contains("literal constant"));
    assert!(check(vec![bc(LOP_ADDK, 0, 1, 0)], vec![Constant::Import(0)])
        .unwrap_err().contains("number constant"));
    assert!(check(vec![ad(LOP_LOADK, 0, 0, 0), bc(LOP_RETURN, 0, 2, 0)], vec![Constant::Number(1.0)]).is_ok());
}

/// The VM reads the constant of an import, or the path beside it.
#[test]
fn refuses_an_import_with_two_paths() {
    let import = |path| check(
        vec![ad(LOP_GETIMPORT, 0, 1, 1 << 30 | 9), bc(LOP_NOP, 0, 0, 0), bc(LOP_RETURN, 0, 2, 0)],
        vec![Constant::String(1), Constant::Import(path), Constant::String(2)],
    );
    // What stands behind the names is no part of it.
    assert!(import(1 << 30).is_ok());
    for other in [1 << 30 | 2 << 20, 2 << 30] {
        assert!(import(other).unwrap_err().contains("import path"));
    }
}

/// The VM runs the fast path, and source only has the call behind it.
#[test]
fn refuses_a_fast_path_with_other_arguments() {
    let two = |fast, second| check(
        vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_LOADNIL, 0, 0, 0), bc(LOP_LOADNIL, 1, 0, 0),
            bc(LOP_FASTCALL2, 1, 0, 5).with_aux(fast), bc(LOP_NOP, 0, 0, 0), bc(LOP_MOVE, 3, 0, 0), bc(LOP_MOVE, 4, second, 0),
            ad(LOP_GETIMPORT, 2, 1, 1 << 30), bc(LOP_NOP, 0, 0, 0), bc(LOP_CALL, 2, 3, 2), bc(LOP_RETURN, 2, 2, 0)],
        vec![Constant::String(1), Constant::Import(1 << 30)],
    );
    assert!(two(1, 1).is_ok());
    for (fast, second) in [(0, 1), (1, 0)] {
        assert!(two(fast, second).unwrap_err().contains("other arguments than its fast path"));
    }
    let constant = |fast| check(
        vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_LOADNIL, 0, 0, 0), bc(LOP_FASTCALL2K, 1, 0, 5).with_aux(fast), bc(LOP_NOP, 0, 0, 0),
            bc(LOP_MOVE, 2, 0, 0), ad(LOP_LOADK, 3, 2, 0), ad(LOP_GETIMPORT, 1, 1, 1 << 30), bc(LOP_NOP, 0, 0, 0),
            bc(LOP_CALL, 1, 3, 2), bc(LOP_RETURN, 1, 2, 0)],
        vec![Constant::String(1), Constant::Import(1 << 30), Constant::Number(1.0), Constant::Number(2.0)],
    );
    assert!(constant(2).is_ok());
    assert!(constant(3).unwrap_err().contains("other arguments than its fast path"));
}

#[test]
fn requires_one_matching_prep_per_generic_step() {
    let nop = || bc(LOP_NOP, 0, 0, 0);
    let ret = || bc(LOP_RETURN, 0, 1, 0);
    assert!(check(vec![ad(LOP_FORGPREP, 0, 0, 0), ret()], vec![])
        .unwrap_err().contains("FORGPREP/FORGLOOP pair"));
    assert!(check(vec![ad(LOP_FORGPREP, 0, 0, 0), ad(LOP_FORGLOOP, 1, 1, 1), nop(), ret()], vec![])
        .unwrap_err().contains("FORGPREP/FORGLOOP pair"));
    assert!(check(vec![ad(LOP_FORGPREP, 0, 1, 0), ad(LOP_FORGPREP, 0, 0, 0),
        ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![]).unwrap_err().contains("FORGPREP/FORGLOOP pair"));
    assert!(check(vec![ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![])
        .unwrap_err().contains("FORGLOOP without FORGPREP"));
    assert!(check(vec![ad(LOP_FORGPREP, 0, 0, 0), ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![]).is_ok());
    // Large loops use JUMP +1; JUMPX target; FORGPREP -2.
    assert!(check(vec![ad(LOP_JUMP, 0, 1, 0), ad(LOP_JUMPX, 0, 1, 0),
        ad(LOP_FORGPREP, 0, -2, 0), ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![]).is_ok());
}

#[test]
fn refuses_open_results_without_a_same_block_producer() {
    for instruction in [bc(LOP_RETURN, 0, 0, 0), bc(LOP_CALL, 0, 0, 1),
        bc(LOP_SETLIST, 0, 1, 0).with_aux(1)] {
        assert!(check(vec![instruction, bc(LOP_NOP, 0, 0, 0)], vec![])
            .unwrap_err().contains("open result list"));
    }
    assert!(check(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 1, 0, 0), bc(LOP_CALL, 0, 0, 0), bc(LOP_RETURN, 0, 0, 0)], vec![]).is_ok());
    assert!(check(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 0, 0, 0), ad(LOP_JUMP, 0, 0, 0), bc(LOP_RETURN, 0, 0, 0)], vec![])
        .unwrap_err().contains("open result list"));
    assert!(check(vec![bc(LOP_GETVARARGS, 1, 0, 0), bc(LOP_RETURN, 0, 0, 0)], vec![])
        .unwrap_err().contains("open result list"));
}

#[test]
fn open_calls_cannot_cross_operations_without_a_tuple_order_proof() {
    let nop = || bc(LOP_NOP, 0, 0, 0);
    let ret = || bc(LOP_RETURN, 0, 0, 0);
    let import = || ad(LOP_GETIMPORT, 0, 1, 1 << 30);
    let import_into = |register| ad(LOP_GETIMPORT, register, 1, 1 << 30);
    for operation in [import(), bc(LOP_GETGLOBAL, 0, 0, 0),
        bc(LOP_GETTABLE, 0, 0, 1), bc(LOP_MOVE, 0, 1, 0)] {
        let aux = matches!(operation.code, LOP_GETIMPORT | LOP_GETGLOBAL);
        let mut code = vec![bc(LOP_CALL, 2, 1, 0), operation];
        if aux { code.push(nop()); }
        code.extend([bc(LOP_CALL, 0, 0, 0), ret()]);
        assert!(check(code, vec![Constant::String(1), Constant::Import(1 << 30)]).unwrap_err()
            .contains("cannot preserve open call results across an operation without a tuple-order proof"));
    }
    // Pure varargs do not run code before the intervening lookup.
    assert!(check(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 2, 0, 0), import(), nop(),
        bc(LOP_CALL, 0, 0, 0), ret()], vec![Constant::String(1), Constant::Import(1 << 30)]).is_ok());
    // An adjacent native consumer retains every result, including zero or nil.
    for consumer in [bc(LOP_CALL, 0, 0, 0), ret(),
        bc(LOP_SETLIST, 0, 1, 0).with_aux(1)] {
        let aux = consumer.code == LOP_SETLIST;
        let returns = consumer.code == LOP_CALL;
        let mut code = vec![bc(LOP_CALL, 2, 1, 0), consumer];
        if aux { code.push(nop()); }
        code.push(if returns { ret() } else { bc(LOP_RETURN, 0, 1, 0) });
        assert!(check(code, vec![]).is_ok());
    }
    assert!(check(vec![bc(LOP_CALL, 2, 1, 0), bc(LOP_CLOSEUPVALS, 0, 0, 0),
        bc(LOP_FASTCALL, 0, 0, 0), bc(LOP_CALL, 0, 0, 0), ret()], vec![]).is_ok());
    // `assert(f())`: the fallback loads only the consuming CALL's callee.
    let fallback = |target| vec![bc(LOP_CALL, 2, 1, 0), bc(LOP_FASTCALL, 1, 0, 2), import_into(target), nop(),
        bc(LOP_CALL, 0, 0, 0), ret()];
    assert!(check(fallback(0), vec![Constant::String(1), Constant::Import(1 << 30)]).is_ok());
    assert!(check(fallback(1), vec![Constant::String(1), Constant::Import(1 << 30)]).is_err());
    // `pcall(g, f())` is the same through FASTPCALL, and `m.max(f())` of a
    // `local m = math` loads the callee from the alias below the arguments.
    assert!(check(vec![bc(LOP_CALL, 3, 1, 0), bc(LOP_FASTPCALL, 0, 0, 2), import(), nop(),
        bc(LOP_CALL, 0, 0, 0), ret()], vec![Constant::String(2), Constant::Import(1 << 30)]).is_ok());
    let member = |target| vec![bc(LOP_CALL, 3, 1, 0), bc(LOP_FASTCALL, 18, 0, 2),
        bc(LOP_GETTABLEKS, target, 0, 0), nop(), bc(LOP_CALL, 1, 0, 0), bc(LOP_RETURN, 1, 0, 0)];
    assert!(check(member(1), vec![Constant::String(1), Constant::Import(1 << 30)]).is_ok());
    assert!(check(member(2), vec![Constant::String(1), Constant::Import(1 << 30)]).is_err());
    // NAMECALL performs its lookup after the spreading argument in source too.
    assert!(check(vec![bc(LOP_CALL, 2, 1, 0), bc(LOP_NAMECALL, 0, 1, 0), nop(),
        bc(LOP_CALL, 0, 0, 0), ret()], vec![Constant::String(1), Constant::Import(1 << 30)]).is_ok());
}
