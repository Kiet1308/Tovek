use luau_lifter::{BatchInput, decompile_batch, try_decompile_bytecode_with_options};

fn abc(op: u8, a: u8, b: u8, c: u8) -> u32 {
    u32::from(op) | (u32::from(a) << 8) | (u32::from(b) << 16) | (u32::from(c) << 24)
}

fn chunk(words: &[u32]) -> Vec<u8> {
    let mut bytes = vec![6, 3, 0, 0, 1, 3, 0, 0, 0, 0, 0, words.len() as u8];
    for word in words {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend([0; 7]);
    bytes
}

#[test]
fn loadb_does_not_execute_skipped_instructions() {
    let bytes = chunk(&[abc(3, 0, 1, 1), abc(4, 0, 5, 0), abc(22, 0, 2, 0)]);
    let source = try_decompile_bytecode_with_options(&bytes, 1, None, Default::default()).unwrap();
    assert_eq!(source.trim(), "return true");
}

#[test]
fn a_sparse_setlist_keeps_the_size_of_the_list() {
    let bytes = chunk(&[
        abc(53, 0, 0, 0),
        0,
        abc(4, 1, 42, 0),
        abc(55, 0, 1, 2),
        5,
        abc(22, 0, 2, 0),
    ]);
    let source = try_decompile_bytecode_with_options(&bytes, 1, None, Default::default()).unwrap();
    // `{ [5] = 42 }` would have no list part, so another length.
    assert_eq!(source, "return { nil, nil, nil, nil, 42 }");
}

#[test]
fn invalid_operands_are_errors_and_do_not_abort_batch() {
    let good = chunk(&[abc(4, 0, 7, 0), abc(22, 0, 2, 0)]);
    let samples = [
        chunk(&[abc(23, 0, 100, 0), abc(4, 0, 5, 0), abc(22, 0, 2, 0)]),
        chunk(&[
            abc(53, 0, 0, 0),
            0,
            abc(4, 1, 42, 0),
            abc(55, 0, 1, 2),
            0,
            abc(22, 0, 2, 0),
        ]),
        chunk(&[abc(4, 255, 1, 0), abc(22, 0, 2, 0)]),
    ];
    for bad in samples {
        let result = std::panic::catch_unwind(|| {
            try_decompile_bytecode_with_options(&bad, 1, None, Default::default())
        });
        assert!(
            result
                .expect("try API must never unwind to its caller")
                .is_err()
        );
        let output = decompile_batch(&[
            BatchInput {
                bytecode: &bad,
                encode_key: 1,
                script_name: None,
            },
            BatchInput {
                bytecode: &good,
                encode_key: 1,
                script_name: None,
            },
        ]);
        assert!(output[0].is_err());
        assert_eq!(output[1].as_ref().unwrap().trim(), "return 7");
    }
}

#[test]
fn a_loop_without_its_end_is_refused_and_no_panic() {
    let bad = chunk(&[abc(56, 0, 0, 0), abc(22, 0, 1, 0)]);
    let result = std::panic::catch_unwind(|| {
        try_decompile_bytecode_with_options(&bad, 1, None, Default::default())
    });
    let error = result.expect("try API leaked an unwind").unwrap_err();
    assert_eq!(error, "prototype 0, pc 0: a loop without an end");
}

fn ad(op: u8, a: u8, d: i16) -> u32 {
    u32::from(op) | (u32::from(a) << 8) | (u32::from(d as u16) << 16)
}

/// One prototype of a hand-built v6 module: 8 registers, no debug info.
struct Proto {
    upvalues: u8,
    code: Vec<u32>,
    constants: Vec<Vec<u8>>,
    children: Vec<u8>,
}

/// A v6 module whose main prototype is the last one.
fn module(strings: &[&[u8]], protos: &[Proto]) -> Vec<u8> {
    let mut bytes = vec![6, 3, strings.len() as u8];
    for string in strings {
        bytes.push(string.len() as u8);
        bytes.extend_from_slice(string);
    }
    bytes.push(0); // no userdata type names
    bytes.push(protos.len() as u8);
    for proto in protos {
        bytes.extend([8, 0, proto.upvalues, 0, 0, 0, proto.code.len() as u8]);
        for word in &proto.code {
            bytes.extend(word.to_le_bytes());
        }
        bytes.push(proto.constants.len() as u8);
        for constant in &proto.constants {
            bytes.extend(constant);
        }
        bytes.push(proto.children.len() as u8);
        bytes.extend(&proto.children);
        bytes.extend([0, 0, 0, 0]); // line defined, name, no line info, no debug info
    }
    bytes.push(protos.len() as u8 - 1);
    bytes
}

fn main_only(strings: &[&[u8]], code: Vec<u32>, constants: Vec<Vec<u8>>) -> Vec<u8> {
    module(strings, &[Proto { upvalues: 0, code, constants, children: vec![] }])
}

fn decompile(bytes: &[u8]) -> Result<String, String> {
    try_decompile_bytecode_with_options(bytes, 1, None, Default::default())
}

/// `t:<method>()` on a fresh table, with the method name as string constant 1.
fn method_call(method: &[u8]) -> Vec<u8> {
    main_only(&[method], vec![abc(53, 0, 0, 0), 0, abc(20, 1, 0, 0), 0, abc(21, 1, 2, 1), abc(22, 0, 1, 0)],
        vec![vec![3, 1]])
}

/// Only `object:name(...)` compiles to NAMECALL, and no other call keeps
/// its dispatch (`__namecall`), its one read of the object or its frame: a
/// method no identifier names is refused.
#[test]
fn namecall_keys_that_are_not_identifiers_are_refused() {
    assert!(decompile(&method_call(b"Timeout")).unwrap().contains(":Timeout()"));
    for method in [b"foo bar".as_slice(), b"T\xe9meout", b"end"] {
        let error = decompile(&method_call(method)).unwrap_err();
        assert!(error.contains("a method name no identifier spells"), "{error}");
    }
}

#[test]
fn namecall_must_be_followed_by_its_call() {
    let constants = || vec![vec![3, 1]];
    for code in [
        vec![abc(20, 1, 0, 0), 0, abc(22, 0, 1, 0)],
        vec![abc(53, 0, 0, 0), 0, abc(20, 1, 0, 0), 0, abc(21, 2, 2, 1), abc(22, 0, 1, 0)],
        // A branch into the CALL separates it from its NAMECALL.
        vec![abc(53, 0, 0, 0), 0, ad(23, 0, 2), abc(20, 1, 0, 0), 0, abc(21, 1, 2, 1), abc(22, 0, 1, 0)],
    ] {
        let error = decompile(&main_only(&[b"Run"], code, constants())).unwrap_err();
        assert!(error.contains("invalid method call"), "{error}");
    }
}

#[test]
fn closures_must_carry_exactly_their_captures() {
    let child = || Proto { upvalues: 1, code: vec![abc(9, 0, 0, 0), abc(22, 0, 2, 0)], constants: vec![], children: vec![] };
    let main = |code: Vec<u32>| Proto { upvalues: 0, code, constants: vec![], children: vec![0] };
    let with = |code: Vec<u32>| decompile(&module(&[], &[child(), main(code)]));

    let source = with(vec![ad(4, 1, 5), ad(19, 0, 0), abc(70, 0, 1, 0), abc(22, 0, 2, 0)]).unwrap();
    assert!(source.contains("return function()"), "{source}");
    for (code, expected) in [
        (vec![ad(19, 0, 0), abc(22, 0, 2, 0)], "invalid closure capture list"),
        (vec![ad(19, 0, 0), abc(70, 0, 1, 0), abc(70, 0, 1, 0), abc(22, 0, 2, 0)], "capture outside a closure"),
        (vec![ad(23, 0, 1), ad(19, 0, 0), abc(70, 0, 1, 0), abc(22, 0, 2, 0)], "invalid closure capture list"),
        (vec![abc(70, 0, 1, 0), abc(22, 0, 1, 0)], "capture outside a closure"),
    ] {
        let error = with(code).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn carried_join_is_not_dropped_into_select() {
    // Two chained boolean comparisons both jumping to `MOVE r0, r1` carry a
    // join on r1 into the else block. Folding that Test with the then-branch
    // Value into a Select on r0 would discard r1's carried join and force the
    // second comparison into a statement inside an expression.
    let code = vec![
        abc(7, 0, 0, 0), 0,          //  0: GETGLOBAL r0, 'g'
        abc(7, 4, 0, 0), 1,          //  2: GETGLOBAL r4, 'type'
        abc(6, 5, 0, 0),             //  4: MOVE r5, r0
        abc(21, 4, 2, 2),            //  5: CALL r4, 1, 1
        ad(5, 2, 2),                 //  6: LOADK r2, 'table'
        ad(30, 4, 2), 2,             //  7: JUMPIFNOTEQ r4, r2 -> 10
        abc(3, 1, 1, 1),             //  9: LOADB r1, true, +1
        abc(3, 1, 0, 0),             // 10: LOADB r1, false
        ad(26, 1, 16),               // 11: JUMPIFNOT r1 -> 28
        abc(7, 4, 0, 0), 1,          // 12: GETGLOBAL r4, 'type'
        abc(15, 5, 0, 0), 3,         // 14: GETTABLEKS r5, r0, 'ByName'
        abc(21, 4, 2, 2),            // 16: CALL r4, 1, 1
        ad(5, 2, 2),                 // 17: LOADK r2, 'table'
        ad(30, 4, 2), 2,             // 18: JUMPIFNOTEQ r4, r2 -> 21
        abc(3, 1, 1, 1),             // 20: LOADB r1, true, +1
        abc(3, 1, 0, 0),             // 21: LOADB r1, false
        ad(26, 1, 5),                // 22: JUMPIFNOT r1 -> 28
        abc(15, 0, 0, 0), 3,         // 23: GETTABLEKS r0, r0, 'ByName'
        abc(15, 0, 0, 0), 4,         // 25: GETTABLEKS r0, r0, 'Key'
        ad(23, 0, 1),                // 27: JUMP -> 29
        abc(6, 0, 1, 0),             // 28: MOVE r0, r1
        abc(22, 0, 2, 0),            // 29: RETURN r0, 1
    ];
    let constants = vec![vec![3, 1], vec![3, 2], vec![3, 3], vec![3, 4], vec![3, 5]];
    let bytes = main_only(&[b"g", b"type", b"table", b"ByName", b"Key"], code, constants);
    let source = decompile(&bytes).expect("carried join keeps its condition separate from select");
    assert!(source.contains("type(v) == \"table\" and type(v.ByName) == \"table\""), "{source}");
    assert!(source.contains("v.Key"), "{source}");
}
