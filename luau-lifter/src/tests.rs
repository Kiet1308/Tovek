//! Bytecode made by hand: what only an older or a newer compiler writes, what
//! none does, and what a batch makes of several scripts. The key is 1, so every
//! opcode stands as it is.

use super::*;
use deserializer::{constant::Constant, function::Function};
use instruction::Word;
use op_code::OpCode::{self, *};
use try_decompile_bytecode_with_script_name as decompile;

fn leb128(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (n & 0x7f) as u8;
        n >>= 7;
        if n != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if n == 0 {
            break;
        }
    }
    out
}

fn abc(op: OpCode, a: u8, b: u8, c: u8) -> u32 {
    (op as u32) | ((a as u32) << 8) | ((b as u32) << 16) | ((c as u32) << 24)
}

fn ad(op: OpCode, a: u8, d: i16) -> u32 {
    (op as u32) | ((a as u32) << 8) | ((d as u16 as u32) << 16)
}

fn const_string(string_index_1based: u64) -> Vec<u8> {
    let mut v = vec![3u8];
    v.extend(leb128(string_index_1based));
    v
}

fn const_closure(proto_id: u64) -> Vec<u8> {
    let mut value = vec![6u8];
    value.extend(leb128(proto_id));
    value
}

#[derive(Default)]
struct Proto {
    max_stack: u8,
    num_params: u8,
    num_upvalues: u8,
    is_vararg: u8,
    flags: u8,
    /// Raw 32-bit instruction words, INCLUDING aux words (as the on-wire stream).
    words: Vec<u32>,
    constants: Vec<Vec<u8>>,
    child_protos: Vec<usize>,
    function_name: usize,
    /// v11 feedback slots: (slot_type, pc). slot_type 0 == LFT_CALLTARGET.
    feedback: Vec<(u8, u64)>,
    cost: u64,
}

fn build_proto(p: &Proto, version: u8) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(p.max_stack);
    out.push(p.num_params);
    out.push(p.num_upvalues);
    out.push(p.is_vararg);
    out.push(p.flags);
    out.extend(leb128(0)); // typeinfo blob length = 0
    out.extend(leb128(p.words.len() as u64));
    for w in &p.words {
        out.extend(w.to_le_bytes());
    }
    out.extend(leb128(p.constants.len() as u64));
    for c in &p.constants {
        out.extend(c);
    }
    out.extend(leb128(p.child_protos.len() as u64));
    for &cp in &p.child_protos {
        out.extend(leb128(cp as u64));
    }
    out.extend(leb128(0)); // line_defined
    out.extend(leb128(p.function_name as u64)); // debugname (0 = none)
    out.push(0); // has line info
    out.push(0); // has debug info
    if version >= 11 {
        out.extend(leb128(p.feedback.len() as u64));
        for &(slot_type, pc) in &p.feedback {
            out.push(slot_type);
            out.extend(leb128(pc));
        }
    }
    if version >= 12 && p.flags & 8 != 0 {
        out.extend(leb128(p.cost));
    }
    out
}

fn build_chunk(
    version: u8,
    types_version: u8,
    strings: &[&str],
    protos: &[Proto],
    main: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(version);
    if version >= 4 {
        out.push(types_version);
    }
    out.extend(leb128(strings.len() as u64));
    for s in strings {
        out.extend(leb128(s.len() as u64));
        out.extend(s.as_bytes());
    }
    if types_version == 3 {
        out.push(0); // empty userdata type remapping table
    }
    out.extend(leb128(protos.len() as u64));
    for p in protos {
        let proto = build_proto(p, version);
        if version >= 12 {
            out.extend(leb128(proto.len() as u64));
        }
        out.extend(proto);
    }
    out.extend(leb128(main as u64));
    out
}

/// A one-proto chunk that does `LOADN r0, 1; return r0`.
fn simple_return_proto(feedback: Vec<(u8, u64)>) -> Proto {
    Proto {
        max_stack: 1,
        words: vec![ad(LOP_LOADN, 0, 1), abc(LOP_RETURN, 0, 2, 0)],
        feedback,
        ..Default::default()
    }
}

#[test]
fn fixed_entry_parameters_are_bound_from_the_module_arguments() {
    for n in 1..=3 {
        let root = Proto {
            num_params: n,
            max_stack: 5,
            words: vec![abc(LOP_RETURN, 0, n + 1, 0)],
            ..Default::default()
        };
        let output = decompile(&build_chunk(6, 1, &[], &[root], 0), 1, None).unwrap();
        let (binding, result) = output.trim().split_once(" = ...\nreturn ").unwrap();
        assert_eq!(binding.strip_prefix("local "), Some(result), "{output}");
        assert_eq!(result.split(", ").count(), usize::from(n));
    }
}

#[test]
fn variadic_entry_separates_fixed_parameters_from_open_results() {
    let root = Proto {
        num_params: 2,
        is_vararg: 1,
        max_stack: 5,
        words: vec![
            abc(LOP_PREPVARARGS, 2, 0, 0),
            abc(LOP_GETVARARGS, 2, 0, 0),
            abc(LOP_RETURN, 0, 0, 0),
        ],
        ..Default::default()
    };
    let output = decompile(&build_chunk(6, 1, &[], &[root], 0), 1, None).unwrap();
    assert_eq!(output, "local v, v2 = ...\nreturn v, v2, select(3, ...)");
}

#[test]
fn v11_empty_feedback() {
    let chunk = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);
    assert_eq!(decompile(&chunk, 1, None).unwrap(), "return 1");
}

/// A loop too long for the jumps of its words leaves and goes round through
/// `JUMP +1; JUMPX target` right before FORNPREP and FORNLOOP.
#[test]
fn numeric_loop_through_jump_trampolines() {
    let jumpx = |offset: i32| LOP_JUMPX as u32 | (offset as u32) << 8;
    let words = vec![
        ad(LOP_LOADN, 0, 2),      // 0: limit
        ad(LOP_LOADN, 1, 1),      // 1: step
        ad(LOP_LOADN, 2, 1),      // 2: counter
        ad(LOP_JUMP, 0, 1),       // 3: over the next
        jumpx(5),                 // 4: to the exit, 10
        ad(LOP_FORNPREP, 0, -2),  // 5: to 4
        ad(LOP_LOADN, 3, 7),      // 6: body
        ad(LOP_JUMP, 0, 1),       // 7: over the next
        jumpx(-3),                // 8: to the body, 6
        ad(LOP_FORNLOOP, 0, -2),  // 9: to 8
        abc(LOP_RETURN, 0, 1, 0), // 10
    ];
    let output = decompile(&build_chunk(6, 1, &[], &[Proto { max_stack: 4, words, ..Default::default() }], 0), 1, None);
    assert_eq!(output.unwrap(), "for _ = 1, 2 do\nend");
}

/// The same around a generic loop: FORGPREP goes to FORGLOOP that way.
#[test]
fn generic_loop_through_jump_trampolines() {
    let jumpx = |offset: i32| LOP_JUMPX as u32 | (offset as u32) << 8;
    let words = vec![
        abc(LOP_LOADNIL, 0, 0, 0),  // 0: generator
        abc(LOP_LOADNIL, 1, 0, 0),  // 1: state
        abc(LOP_LOADNIL, 2, 0, 0),  // 2: control
        ad(LOP_JUMP, 0, 1),         // 3: over the next
        jumpx(4),                   // 4: to FORGLOOP, 9
        ad(LOP_FORGPREP, 0, -2),    // 5: to 4
        ad(LOP_LOADN, 5, 7),        // 6: body
        ad(LOP_JUMP, 0, 1),         // 7: over the next
        jumpx(-3),                  // 8: to the body, 6
        ad(LOP_FORGLOOP, 0, -2), 2, // 9: to 8; two variables
        abc(LOP_RETURN, 0, 1, 0),   // 11
    ];
    let output = decompile(&build_chunk(6, 1, &[], &[Proto { max_stack: 6, words, ..Default::default() }], 0), 1, None);
    assert_eq!(output.unwrap(), "for _, _ in nil do\nend");
}

#[test]
fn operands_reach_the_last_register() {
    let words = vec![ad(LOP_LOADN, 253, 1), ad(LOP_LOADN, 254, 2), abc(LOP_RETURN, 253, 3, 0)];
    let chunk = build_chunk(6, 1, &[], &[Proto { max_stack: 255, words, ..Default::default() }], 0);
    assert_eq!(decompile(&chunk, 1, None).unwrap(), "return 1, 2");
}

/// Two ways into a loop that has no head: no statement of Luau does that.
#[test]
fn control_flow_that_luau_has_no_words_for_is_refused() {
    // A loop that is entered in the middle too, with more on both sides of that
    // place than anybody would read twice.
    let part = |register| std::iter::repeat_n(abc(LOP_NOT, register, register, 0), 200);
    let mut words = vec![ad(LOP_JUMPIF, 0, 200)];
    words.extend(part(1).chain(part(2)));
    words.extend([ad(LOP_JUMPIF, 1, -401), abc(LOP_RETURN, 0, 1, 0)]);
    let chunk = build_chunk(6, 1, &[], &[Proto { max_stack: 3, num_params: 3, words, ..Default::default() }], 0);
    for bits in [0, STRICT_NO_SYNTHETIC_CONTROL] {
        let options = DecompileOptions::from_flag_bits(bits).unwrap();
        let error = try_decompile_bytecode_with_options(&chunk, 1, None, options).unwrap_err();
        assert!(error.starts_with("prototype 0, pc "), "{error}");
    }
}

#[test]
fn every_constant_is_written_as_it_is() {
    let of = |kind: u8, bytes: &[&[u8]]| [&[kind][..], &bytes.concat()].concat();
    let vector: Vec<u8> = [1f32, -0.0, 3.5, 0.0].iter().flat_map(|part| part.to_le_bytes()).collect();
    let constants = [
        (of(0, &[]), "nil"),
        (of(1, &[&[1]]), "true"),
        (of(2, &[&f64::INFINITY.to_le_bytes()]), "math.huge"),
        (of(2, &[&(-0.0f64).to_le_bytes()]), "-0"),
        (const_string(2), "\"\""),
        (const_string(1), "\"value\""),
        (of(7, &[&vector]), "vector.create(1, -0, 3.5)"),
        (of(9, &[&[1], &leb128(1 << 63)]), "0x8000000000000000i"),
    ];
    for (constant, written) in constants {
        let words = vec![ad(LOP_LOADK, 0, 0), abc(LOP_RETURN, 0, 2, 0)];
        let proto = Proto { max_stack: 1, words, constants: vec![constant], ..Default::default() };
        let output = decompile(&build_chunk(13, 1, &["value", ""], &[proto], 0), 1, None);
        assert_eq!(output.unwrap(), format!("return {written}"));
    }
}

/// A global no identifier spells is written `getfenv(1)["name"]`, which
/// needs the standard `getfenv` over the environment the global is read
/// from: refused once code names getfenv or setfenv (a constant, as a
/// global or a key).
#[test]
fn unspellable_global_in_a_chunk_naming_getfenv_or_setfenv_is_refused() {
    let chunk = |words: Vec<u32>, strings: &[&str]| {
        let constants = (1..=strings.len() as u64).map(const_string).collect();
        build_chunk(6, 1, strings, &[Proto { max_stack: 1, words, constants, ..Default::default() }], 0)
    };
    let read = vec![abc(LOP_GETGLOBAL, 0, 0, 0), 0, abc(LOP_RETURN, 0, 2, 0)];
    let output = decompile(&chunk(read.clone(), &["bad name"]), 1, None).unwrap();
    assert!(output.contains(r#"getfenv(1)["bad name"]"#), "{output}");
    let assign = vec![abc(LOP_GETGLOBAL, 0, 0, 0), 0, abc(LOP_SETGLOBAL, 0, 0, 0), 1, abc(LOP_RETURN, 0, 2, 0)];
    assert!(decompile(&chunk(assign, &["bad name", "getfenv"]), 1, None).is_err());
    assert!(decompile(&chunk(read, &["bad name", "setfenv"]), 1, None).is_err());
}

/// Only `object:name(...)` compiles to NAMECALL, and only `0 / 0` and
/// `-(0 / 0)` spell a NaN: bytecode patched past either is refused.
#[test]
fn unspelled_method_and_nan_payload_are_refused() {
    let namecall = |method: &str| {
        let words = vec![
            abc(LOP_GETGLOBAL, 0, 0, 0), 0, abc(LOP_NAMECALL, 0, 0, 0), 1, abc(LOP_CALL, 0, 2, 1), abc(LOP_RETURN, 0, 1, 0),
        ];
        let constants = vec![const_string(1), const_string(2)];
        build_chunk(6, 1, &["obj", method], &[Proto { max_stack: 3, words, constants, ..Default::default() }], 0)
    };
    assert!(decompile(&namecall("method"), 1, None).unwrap().contains("obj:method()"));
    assert!(decompile(&namecall("bad name"), 1, None).unwrap_err().contains("method name"));
    let number = |bits: u64| {
        let mut constant = vec![2u8];
        constant.extend(f64::from_bits(bits).to_le_bytes());
        let words = vec![ad(LOP_LOADK, 0, 0), abc(LOP_RETURN, 0, 2, 0)];
        build_chunk(6, 1, &[], &[Proto { max_stack: 1, words, constants: vec![constant], ..Default::default() }], 0)
    };
    for spelled in [0x7ff8_0000_0000_0000, 0xfff8_0000_0000_0000] {
        assert!(decompile(&number(spelled), 1, None).unwrap().contains("(0 / 0)"));
    }
    assert!(decompile(&number(0x7ff8_0000_0000_1234), 1, None).unwrap_err().contains("NaN"));
}

/// A FASTCALL runs its builtin by number; only the call behind it, which runs
/// where the environment is not the standard one, names it.
#[test]
fn fastcall_fallback_naming_another_function_is_refused() {
    let chunk = |name: &str| {
        // The one name of a path, constant 0.
        let import = 1u32 << 30;
        let words = vec![
            abc(LOP_FASTCALL1, 40, 0, 3), // `type`, its call at 4
            abc(LOP_MOVE, 2, 0, 0),
            ad(LOP_GETIMPORT, 1, 1),
            import,
            abc(LOP_CALL, 1, 2, 2),
            abc(LOP_RETURN, 1, 2, 0),
        ];
        let constants = vec![const_string(1), [&[4][..], &import.to_le_bytes()].concat()];
        build_chunk(6, 1, &[name], &[Proto { max_stack: 3, num_params: 1, words, constants, ..Default::default() }], 0)
    };
    assert_eq!(decompile(&chunk("type"), 1, None).unwrap(), "local v = ...\nreturn type(v)");
    for other in ["typ ", "typeof"] {
        let error = decompile(&chunk(other), 1, None).unwrap_err();
        assert!(error.contains("a builtin call names another function"), "{error}");
    }
}

/// Its fast path reads registers and a constant of its own.
#[test]
fn a_fast_path_with_other_arguments_is_refused() {
    let import = 1u32 << 30;
    let constants = |name: u64| vec![const_string(name), [&[4][..], &import.to_le_bytes()].concat(), {
        let mut number = vec![2u8];
        number.extend(12f64.to_le_bytes());
        number
    }];
    let one_with = |at: usize, word: u32| {
        let mut words = vec![
            abc(LOP_FASTCALL1, 40, 0, 3),
            abc(LOP_MOVE, 3, 0, 0),
            ad(LOP_GETIMPORT, 2, 1),
            import,
            abc(LOP_CALL, 2, 2, 2),
            abc(LOP_RETURN, 2, 2, 0),
        ];
        words[at] = word;
        build_chunk(6, 1, &["type"], &[Proto { max_stack: 4, num_params: 2, words, constants: constants(1), ..Default::default() }], 0)
    };
    let one = |read: u8| one_with(0, abc(LOP_FASTCALL1, 40, read, 3));
    assert!(decompile(&one(0), 1, None).is_ok());
    assert!(decompile(&one(1), 1, None).unwrap_err().contains("other arguments"));
    // One that ends before the call, one that leaves out more than loads, and
    // one whose call calls what was there before.
    for (at, word) in [(0, abc(LOP_FASTCALL1, 40, 0, 2)), (1, abc(LOP_NOT, 3, 0, 0)), (2, ad(LOP_GETIMPORT, 3, 1))] {
        let error = decompile(&one_with(at, word), 1, None).unwrap_err();
        assert!(error.contains("fast path of a call"), "{error}");
    }
    let folded = |loaded: i16| {
        let words = vec![
            abc(LOP_FASTCALL2K, 50, 0, 5), // `rawget`
            2,
            abc(LOP_MOVE, 3, 0, 0),
            ad(LOP_LOADN, 4, loaded),
            ad(LOP_GETIMPORT, 2, 1),
            import,
            abc(LOP_CALL, 2, 3, 2),
            abc(LOP_RETURN, 2, 2, 0),
        ];
        build_chunk(6, 1, &["rawget"], &[Proto { max_stack: 5, num_params: 2, words, constants: constants(1), ..Default::default() }], 0)
    };
    assert!(decompile(&folded(12), 1, None).is_ok(), "{:?}", decompile(&folded(12), 1, None));
    assert!(decompile(&folded(13), 1, None).unwrap_err().contains("other arguments"));
}

/// FORNPREP keeps limit and step in registers a source `for` has no name
/// for: crafted bytecode reading the limit register after the loop must
/// not become `for _ = 1, 3 do end; local v; return v`.
#[test]
fn numeric_for_hidden_limit_read_after_the_loop_is_refused() {
    let proto = Proto {
        max_stack: 3,
        words: vec![
            ad(LOP_LOADN, 0, 3),
            ad(LOP_LOADN, 1, 1),
            ad(LOP_LOADN, 2, 1),
            ad(LOP_FORNPREP, 0, 1),
            ad(LOP_FORNLOOP, 0, -1),
            abc(LOP_RETURN, 0, 2, 0),
        ],
        ..Default::default()
    };
    let blob = build_chunk(6, 1, &[], &[proto], 0);
    assert!(decompile(&blob, 1, None).is_err());
}

/// The size in front of a function counts, whatever a later compiler puts at
/// its end.
#[test]
fn v12_functions_are_told_apart_by_their_sizes() {
    let mut first = simple_return_proto(vec![]);
    first.flags = 8;
    let mut longer = build_proto(&first, 12);
    longer.push(0xa5);
    let second = build_proto(&simple_return_proto(vec![]), 12);
    // No strings, two functions, the first is the script.
    let mut chunk = [&[12, 1][..], &leb128(0), &leb128(2)].concat();
    for proto in [longer, second] {
        chunk.extend(leb128(proto.len() as u64));
        chunk.extend(proto);
    }
    chunk.extend(leb128(0));
    assert_eq!(decompile(&chunk, 1, None).unwrap(), "return 1");
}

#[test]
fn v12_malformed_proto_sizes_are_rejected() {
    let valid = build_chunk(12, 1, &[], &[simple_return_proto(vec![])], 0);
    // The first proto-size varint is immediately after the zero string and
    // one-proto list prefixes. A zero size cannot contain the known proto.
    let mut zero = valid.clone();
    zero.splice(4..5, leb128(0));
    assert!(decompile(&zero, 1, None).is_err());

    let mut oversized = valid;
    oversized.splice(4..5, leb128(usize::MAX as u64));
    assert!(decompile(&oversized, 1, None).is_err());
}

#[test]
fn v13_vectord_preserves_double_precision() {
    let mut vectord = vec![11u8];
    for value in [1e300f64, 1e-300, 16777217.0, 4.0] {
        vectord.extend(value.to_le_bytes());
    }
    let proto = Proto {
        max_stack: 1,
        words: vec![ad(LOP_LOADK, 0, 0), abc(LOP_RETURN, 0, 2, 0)],
        constants: vec![vectord],
        ..Default::default()
    };
    let output = decompile(&build_chunk(13, 1, &[], &[proto], 0), 1, None).unwrap();
    assert_eq!(output, "return vector.create(1e300, 1e-300, 16777217, 4)");
}

/// `return pcall(g, h.k)` as compiled with FASTPCALL (v14): the arguments
/// are evaluated first and the importable `pcall` is fetched last, in the
/// fallback between FASTPCALL and CALL.
fn fastpcall_proto(with_fastpcall: bool) -> Proto {
    let mut words = vec![
        abc(LOP_GETGLOBAL, 1, 0, 0), 0,
        abc(LOP_GETGLOBAL, 2, 0, 0), 1,
        abc(LOP_GETTABLEKS, 2, 2, 0), 2,
    ];
    if with_fastpcall {
        words.push(abc(LOP_FASTPCALL, 0, 2, 2));
    }
    words.extend([abc(LOP_GETGLOBAL, 0, 0, 0), 3, abc(LOP_CALL, 0, 3, 0), abc(LOP_RETURN, 0, 0, 0)]);
    Proto {
        max_stack: 3,
        words,
        constants: (1..=4).map(const_string).collect(),
        ..Default::default()
    }
}

#[test]
fn v14_fastpcall_preserves_arguments_before_callee_lookup() {
    let strings = ["g", "h", "k", "pcall"];
    let blob = build_chunk(14, 3, &strings, &[fastpcall_proto(true)], 0);
    let out = decompile(&blob, 1, None).expect("v14 FASTPCALL chunk must decompile");
    assert_eq!(out.trim(), "return pcall(g, h.k)");
}

/// Nothing a source compiles to. Each took minutes, or all of the stack.
#[test]
fn code_that_nests_or_crosses_without_end_is_refused_at_once() {
    let refused = |words: Vec<u32>| {
        let proto = Proto { max_stack: 3, num_params: 1, words, ..Default::default() };
        decompile(&build_chunk(6, 1, &[], &[proto], 0), 1, None).unwrap_err()
    };
    let not = || abc(LOP_NOT, 0, 0, 0);
    // `while` in `while`, each with an end of its own.
    let loops = |count: i32| {
        let mut words = vec![not(); count as usize];
        for at in 0..count {
            let head = count - 1 - at;
            words.push(ad(LOP_JUMPIF, 0, 1));
            words.push(ad(LOP_JUMPBACK, 0, (head - words.len() as i32 - 1) as i16));
        }
        words.push(abc(LOP_RETURN, 0, 1, 0));
        words
    };
    let error = refused(loops(1100));
    assert!(error.contains("nested deeper than Luau reads"), "{error}");
    // Each jump ends behind the next one.
    let count = 1500;
    let mut words = Vec::new();
    for at in 0..count {
        words.extend([ad(LOP_JUMPIFNOT, 0, (2 * (count - at) - 1 + 3 * at) as i16), not()]);
    }
    words.extend(vec![not(); 3 * count as usize + 3]);
    words.push(abc(LOP_RETURN, 0, 1, 0));
    let error = refused(words);
    assert!(error.contains("more jumps past code"), "{error}");
}

#[test]
fn late_global_callee_without_fastpcall_stays_ordered() {
    // What is read for an argument may put another function in its place,
    // where the host lets it.
    let strings = ["g", "h", "k", "pcall"];
    let blob = build_chunk(14, 3, &strings, &[fastpcall_proto(false)], 0);
    assert_eq!(decompile(&blob, 1, None).unwrap(), "return pcall(g, h.k)");
    let settings = EngineOptions::default().with_libraries(Libraries::Replaceable);
    let out = try_decompile_bytecode_with_settings(&blob, 1, None, settings).unwrap();
    assert_eq!(out, "local g = g\nlocal k = h.k\nreturn pcall(g, k)");
}

#[test]
fn v15_is_rejected() {
    install_quiet_panic_hook();
    let blob = build_chunk(15, 3, &[], &[simple_return_proto(vec![])], 0);
    let result = std::panic::catch_unwind(|| decompile(&blob, 1, None));
    assert!(result.map_or(true, |out| out.is_err()));
}

fn prototype_graph_functions(prototypes: &[Proto]) -> Vec<Function<'static>> {
    let encoded = build_chunk(11, 1, &[], prototypes, 0).leak();
    let deserializer::bytecode::Bytecode::Chunk(chunk) =
        deserializer::deserialize(encoded, 1).unwrap() else { panic!() };
    chunk.functions
}

#[test]
fn prototype_graph_duplicate_edges_preserve_exact_boundary_errors() {
    let new = |index| ad(LOP_NEWCLOSURE, 0, index);
    let check = |prototypes: Vec<Proto>, main, expected: Option<&str>| {
        let functions = prototype_graph_functions(&prototypes);
        let actual = engine::validate_graph(&functions, main).map(|_| ());
        match expected {
            Some(message) => assert_eq!(actual.unwrap_err(), message),
            None => assert_eq!(actual, Ok(())),
        }
    };
    check(vec![], 0, Some("malformed prototype graph: main prototype 0 is outside 0 prototypes"));
    check(vec![simple_return_proto(vec![])], 1,
        Some("malformed prototype graph: main prototype 1 is outside 1 prototypes"));
    check(vec![Proto { child_protos: vec![99], words: vec![new(-1)], ..Default::default() }], 0,
        Some("malformed prototype graph: prototype 0 references out-of-range child 99"));
    check(vec![Proto { child_protos: vec![1], words: vec![new(i16::MIN)], ..Default::default() }, simple_return_proto(vec![])], 0,
        Some("malformed prototype graph: prototype 0 has negative LOP_NEWCLOSURE index -32768"));
    check(vec![Proto { child_protos: vec![1], words: vec![new(1)], ..Default::default() }, simple_return_proto(vec![])], 0,
        Some("malformed prototype graph: prototype 0 NEWCLOSURE references out-of-range child-table index 1"));
    check(vec![Proto { words: vec![ad(LOP_DUPCLOSURE, 0, -1)], ..Default::default() }], 0,
        Some("malformed prototype graph: prototype 0 has negative LOP_DUPCLOSURE index -1"));
    check(vec![Proto { words: vec![ad(LOP_DUPCLOSURE, 0, i16::MAX)], ..Default::default() }], 0,
        Some("malformed prototype graph: prototype 0 DUPCLOSURE references out-of-range constant 32767"));
    check(vec![Proto { words: vec![ad(LOP_DUPCLOSURE, 0, 0)], constants: vec![vec![0]], ..Default::default() }], 0,
        Some("malformed prototype graph: prototype 0 DUPCLOSURE constant 0 is not a closure"));
    check(vec![Proto { words: vec![ad(LOP_DUPCLOSURE, 0, 0)], constants: vec![const_closure(7)], ..Default::default() }], 0,
        Some("malformed prototype graph: prototype 0 closure constructor references out-of-range child 7"));
    // Invalid instructions in later prototypes still precede cycle checking.
    check(vec![Proto { child_protos: vec![0], ..simple_return_proto(vec![]) },
        Proto { words: vec![new(-1)], ..Default::default() }], 0,
        Some("malformed prototype graph: prototype 1 has negative LOP_NEWCLOSURE index -1"));
    // Unreachable cycles remain invalid; child sorting determines which
    // backedge is reported when several cycles are present.
    check(vec![simple_return_proto(vec![]), Proto { child_protos: vec![1], ..simple_return_proto(vec![]) }], 0,
        Some("malformed prototype graph: cycle from prototype 1 to ancestor 1"));
    check(vec![Proto { child_protos: vec![2, 1, 2], words: vec![new(0), new(1), new(2)], ..Default::default() },
        Proto { child_protos: vec![0], ..simple_return_proto(vec![]) },
        Proto { child_protos: vec![0], ..simple_return_proto(vec![]) }], 0,
        Some("malformed prototype graph: cycle from prototype 1 to ancestor 0"));
    check(vec![Proto { words: vec![ad(LOP_DUPCLOSURE, 0, 0)], constants: vec![const_closure(1)], ..Default::default() },
        Proto { words: vec![ad(LOP_DUPCLOSURE, 0, 0)], constants: vec![const_closure(0)], ..Default::default() }], 0,
        Some("malformed prototype graph: cycle from prototype 1 to ancestor 0"));
    // Maximum positive AD index, repeated instantiations, duplicate child
    // table entries, and an unused closure constant preserve acceptance.
    check(vec![Proto { child_protos: vec![1; i16::MAX as usize + 1],
        words: vec![new(i16::MAX); 2048], constants: vec![const_closure(7)], ..Default::default() },
        simple_return_proto(vec![])], 0, None);
}

#[test]
fn a_graph_is_refused_for_its_cycles_alone() {
    for seed in 1..=256u64 {
        let mut state = seed;
        let mut random = |limit: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 32) as usize) % limit
        };
        let count = 1 + random(24);
        let acyclic = seed % 2 == 1;
        let mut prototypes = Vec::new();
        for parent in 0..count {
            let first = if acyclic { parent + 1 } else { 0 };
            let targets = count - first;
            let child_protos = if targets == 0 { Vec::new() } else {
                (0..random(8)).map(|_| first + random(targets)).collect::<Vec<_>>()
            };
            let constants = if targets == 0 { Vec::new() } else {
                (0..random(4)).map(|_| const_closure((first + random(targets)) as u64)).collect::<Vec<_>>()
            };
            let mut words = Vec::new();
            for _ in 0..random(20) {
                if !child_protos.is_empty() && random(2) == 0 {
                    words.push(ad(LOP_NEWCLOSURE, 0, random(child_protos.len()) as i16));
                } else if !constants.is_empty() {
                    words.push(ad(LOP_DUPCLOSURE, 0, random(constants.len()) as i16));
                }
            }
            words.push(abc(LOP_RETURN, 0, 1, 0));
            prototypes.push(Proto { words, constants, child_protos, ..Default::default() });
        }
        let functions = prototype_graph_functions(&prototypes);
        // Take out those without children until none is left, or a cycle.
        let mut children: Vec<Vec<usize>> = functions.iter().map(|function| {
            let shared = function.constants.iter().enumerate().filter_map(|(at, constant)| match constant {
                Constant::Closure(child) if function.instructions.iter().any(
                    |word| matches!(*word, Word { code: LOP_DUPCLOSURE, .. } if word.d() as usize == at),
                ) => Some(*child),
                _ => None,
            });
            function.functions.iter().copied().chain(shared).collect()
        }).collect();
        let mut left: Vec<usize> = (0..count).collect();
        while let Some(at) = left.iter().position(|&id| children[id].is_empty()) {
            let gone = left.swap_remove(at);
            children.iter_mut().for_each(|children| children.retain(|&child| child != gone));
        }
        assert!(left.is_empty() || !acyclic);
        for main in [0, count - 1, count, usize::MAX] {
            let actual = engine::validate_graph(&functions, main);
            assert_eq!(actual.is_ok(), left.is_empty() && main < count, "seed={seed}, main={main}: {actual:?}");
        }
    }
}

#[test]
fn cyclic_prototype_graph_is_rejected_before_lifting() {
    let mut self_cycle = simple_return_proto(vec![]);
    self_cycle.child_protos.push(0);
    let error = decompile(&build_chunk(11, 1, &[], &[self_cycle], 0), 1, None)
        .expect_err("self-referencing prototype must be rejected");
    assert!(error.contains("prototype graph: cycle"), "{error}");

    let mut first = simple_return_proto(vec![]);
    first.child_protos.push(1);
    let mut second = simple_return_proto(vec![]);
    second.child_protos.push(0);
    let error = decompile(&build_chunk(11, 1, &[], &[first, second], 0), 1, None)
        .expect_err("mutually recursive prototype references must be rejected");
    assert!(error.contains("prototype graph: cycle"), "{error}");
}

#[test]
fn out_of_range_child_prototype_is_rejected_before_lifting() {
    let mut invalid = simple_return_proto(vec![]);
    invalid.child_protos.push(7);
    let error = decompile(&build_chunk(11, 1, &[], &[invalid], 0), 1, None)
        .expect_err("out-of-range child prototype must be rejected");
    assert!(error.contains("out-of-range child 7"), "{error}");
}

#[test]
fn dupclosure_self_cycle_is_rejected_before_lifting() {
    let proto = Proto {
        max_stack: 1,
        words: vec![ad(LOP_DUPCLOSURE, 0, 0), abc(LOP_RETURN, 0, 2, 0)],
        constants: vec![const_closure(0)],
        ..Default::default()
    };
    let error = decompile(&build_chunk(11, 1, &[], &[proto], 0), 1, None)
        .expect_err("DUPCLOSURE self-cycle must be rejected");
    assert!(error.contains("prototype graph: cycle"), "{error}");
}

#[test]
fn dupclosure_mutual_cycle_is_rejected_before_lifting() {
    let first = Proto {
        max_stack: 1,
        words: vec![ad(LOP_DUPCLOSURE, 0, 0), abc(LOP_RETURN, 0, 2, 0)],
        constants: vec![const_closure(1)],
        ..Default::default()
    };
    let second = Proto {
        max_stack: 1,
        words: vec![ad(LOP_DUPCLOSURE, 0, 0), abc(LOP_RETURN, 0, 2, 0)],
        constants: vec![const_closure(0)],
        ..Default::default()
    };
    let error = decompile(&build_chunk(11, 1, &[], &[first, second], 0), 1, None)
        .expect_err("mutual DUPCLOSURE cycle must be rejected");
    assert!(error.contains("prototype graph: cycle"), "{error}");
}

#[test]
fn dupclosure_out_of_range_target_is_rejected_before_lifting() {
    let proto = Proto {
        max_stack: 1,
        words: vec![ad(LOP_DUPCLOSURE, 0, 0), abc(LOP_RETURN, 0, 2, 0)],
        constants: vec![const_closure(7)],
        ..Default::default()
    };
    let error = decompile(&build_chunk(11, 1, &[], &[proto], 0), 1, None)
        .expect_err("out-of-range DUPCLOSURE target must be rejected");
    assert!(error.contains("pc 0: invalid closure prototype"), "{error}");
}

#[test]
fn v11_nonempty_feedback_consumes_exact_bytes() {
    // Single proto, main=0, but a NON-empty feedback vector. If the feedback read
    // miscounts bytes, the trailing `main` varint desyncs (reads main=1, which is
    // out of bounds for a 1-proto chunk) and this fails — so success proves the
    // per-slot read (1 byte type + 1 varint pc) is exact.
    let empty = decompile(
        &build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0),
        1,
        None,
    )
    .unwrap();
    let with_fb = decompile(
        &build_chunk(11, 1, &[], &[simple_return_proto(vec![(0, 7)])], 0),
        1,
        None,
    )
    .expect("v11 non-empty feedback must deserialize");
    assert_eq!(
        empty, with_fb,
        "feedback vector must not affect source output"
    );
}

#[test]
fn v11_multislot_feedback_no_desync_across_protos() {
    // proto0 carries a 2-slot feedback vector and is followed by proto1 (the main).
    // If proto0's feedback read desyncs, proto1's header parses as garbage and the
    // chunk fails — success proves alignment is preserved across protos.
    let proto0 = simple_return_proto(vec![(0, 3), (0, 9)]);
    let proto1 = simple_return_proto(vec![]);
    let blob = build_chunk(11, 1, &[], &[proto0, proto1], 1);
    let out = decompile(&blob, 1, None).expect("multi-slot feedback must not desync");
    assert!(out.contains("return"), "got: {out:?}");
}

#[test]
fn v11_unknown_feedback_slot_type_is_error_not_panic() {
    // slot_type 1 is not LFT_CALLTARGET — must surface as a clean Err, never a
    // silent skip (which would desync) or a panic.
    let blob = build_chunk(11, 1, &[], &[simple_return_proto(vec![(1, 0)])], 0);
    let err = decompile(&blob, 1, None);
    assert!(
        err.is_err(),
        "unknown feedback slot type must be a deserialize error"
    );
}

#[test]
fn v11_getudataks_lifts_like_field_access() {
    // r0 = obj (global); r1 = r0.field (GETUDATAKS); return r1.
    // The aux carries the constant index in its LOW 16 bits (1 -> "field") and a
    // userdata atom-cache value (5) in its HIGH 16 bits. If the lifter failed to
    // mask with & 0xFFFF it would index constant 0x50001 (out of bounds -> panic),
    // so this fixture genuinely exercises the mask rather than passing trivially.
    let proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0, // aux: constant index 0 ("obj")
            abc(LOP_GETUDATAKS, 1, 0, 0),
            (5 << 16) | 1, // aux: high16 = atom cache, low16 = const index 1 ("field")
            abc(LOP_RETURN, 1, 2, 0),
        ],
        constants: vec![const_string(1), const_string(2)],
        ..Default::default()
    };
    let blob = build_chunk(11, 1, &["obj", "field"], &[proto], 0);
    let out = decompile(&blob, 1, None).expect("GETUDATAKS chunk must deserialize+lift");
    assert!(out.contains("field"), "GETUDATAKS key must appear: {out:?}");
}

#[test]
fn v11_setudataks_lifts_like_field_write() {
    // r0 = obj (global); r1 = 5; obj.field = r1 (SETUDATAKS); return r0.
    // aux high16 (7) is the atom cache; low16 (1) is the constant index for "field".
    let proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0, // aux: "obj"
            ad(LOP_LOADN, 1, 5),
            abc(LOP_SETUDATAKS, 1, 0, 0),
            (7 << 16) | 1, // aux: atom cache | const index 1 ("field")
            abc(LOP_RETURN, 0, 2, 0),
        ],
        constants: vec![const_string(1), const_string(2)],
        ..Default::default()
    };
    let blob = build_chunk(11, 1, &["obj", "field"], &[proto], 0);
    let out = decompile(&blob, 1, None).expect("SETUDATAKS chunk must deserialize+lift");
    assert!(out.contains("field"), "SETUDATAKS key must appear: {out:?}");
}

#[test]
fn v11_namecalludata_and_callfb_followup_match_namecall() {
    // The most delicate change: NAMECALLUDATA lifts like NAMECALL (with an aux & 0xFFFF
    // key mask), and a NAMECALL/NAMECALLUDATA may be followed by CALLFB instead of CALL
    // (whose injected aux NOP must be consumed by the next loop iteration, not here).
    // Build `obj:method()` three ways and assert all produce identical source.
    let strings = ["obj", "method"];
    // aux for the method name: high16 atom cache (only honored by the UDATA variant) | low16 const idx 1.
    let masked_method_aux: u32 = (9 << 16) | 1;

    // (1) plain NAMECALL + CALL
    let nc_call = Proto {
        max_stack: 3,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0, // aux: "obj"
            abc(LOP_NAMECALL, 0, 0, 0),
            1, // aux: full aux = const idx 1 ("method")
            abc(LOP_CALL, 0, 2, 1),
            abc(LOP_RETURN, 0, 1, 0),
        ],
        constants: vec![const_string(1), const_string(2)],
        ..Default::default()
    };
    // (2) NAMECALLUDATA + CALL — exercises the aux & 0xFFFF method-key mask
    let ncu_call = Proto {
        max_stack: 3,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0,
            abc(LOP_NAMECALLUDATA, 0, 0, 0),
            masked_method_aux, // high bits must be masked off -> const idx 1
            abc(LOP_CALL, 0, 2, 1),
            abc(LOP_RETURN, 0, 1, 0),
        ],
        constants: vec![const_string(1), const_string(2)],
        ..Default::default()
    };
    // (3) NAMECALL + CALLFB — exercises the CALLFB followup + its injected NOP
    let nc_callfb = Proto {
        max_stack: 3,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0,
            abc(LOP_NAMECALL, 0, 0, 0),
            1,
            abc(LOP_CALLFB, 0, 2, 1),
            0xFFFF_FFFF, // aux: feedback slot id (sealed) — discarded
            abc(LOP_RETURN, 0, 1, 0),
        ],
        constants: vec![const_string(1), const_string(2)],
        ..Default::default()
    };

    let out_nc_call = decompile(&build_chunk(11, 1, &strings, &[nc_call], 0), 1, None).unwrap();
    let out_ncu_call =
        decompile(&build_chunk(11, 1, &strings, &[ncu_call], 0), 1, None).unwrap();
    let out_nc_callfb =
        decompile(&build_chunk(11, 1, &strings, &[nc_callfb], 0), 1, None).unwrap();

    assert!(
        out_nc_call.contains("method"),
        "method name must appear: {out_nc_call:?}"
    );
    assert!(
        out_nc_call.contains(':'),
        "should be a colon method call: {out_nc_call:?}"
    );
    assert_eq!(
        out_nc_call, out_ncu_call,
        "NAMECALLUDATA must lift identically to NAMECALL (masked key)"
    );
    assert_eq!(
        out_nc_call, out_nc_callfb,
        "a CALLFB followup must lift identically to a CALL followup"
    );
}

#[test]
fn v11_callfb_lifts_identically_to_call() {
    // print(1): GETGLOBAL r0,"print"; LOADN r1,1; <CALL|CALLFB> r0; return
    let strings = ["print"];
    let call_proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0, // aux: "print"
            ad(LOP_LOADN, 1, 1),
            abc(LOP_CALL, 0, 2, 1),
            abc(LOP_RETURN, 0, 1, 0),
        ],
        constants: vec![const_string(1)],
        ..Default::default()
    };
    let callfb_proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0,
            ad(LOP_LOADN, 1, 1),
            abc(LOP_CALLFB, 0, 2, 1),
            0xFFFF_FFFF, // aux: feedback slot id (sealed) — discarded
            abc(LOP_RETURN, 0, 1, 0),
        ],
        constants: vec![const_string(1)],
        ..Default::default()
    };
    let call_out = decompile(&build_chunk(11, 1, &strings, &[call_proto], 0), 1, None).unwrap();
    let callfb_out =
        decompile(&build_chunk(11, 1, &strings, &[callfb_proto], 0), 1, None).unwrap();
    assert!(call_out.contains("print"), "got: {call_out:?}");
    assert_eq!(call_out, callfb_out, "CALLFB must lift identically to CALL");
}

#[test]
fn v11_newclassmember_is_refused() {
    // A member of a class is no field, and here is no class.
    let proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_NEWTABLE, 0, 0, 0),
            0, // aux: array size
            ad(LOP_LOADN, 1, 5),
            abc(LOP_NEWCLASSMEMBER, 0, 0, 1),
            0, // aux: member-name constant index 0 ("method")
            abc(LOP_RETURN, 0, 2, 0),
        ],
        constants: vec![const_string(1)],
        ..Default::default()
    };
    let blob = build_chunk(11, 1, &["method"], &[proto], 0);
    assert_eq!(decompile(&blob, 1, None).unwrap_err(), "prototype 0, pc 3: invalid class member outside of its class");
}

/// The VM asks whether a register holds a closure of one function. Where that is
/// no call it wrote anew, no source says it: with nil the jump is taken.
#[test]
fn a_question_for_the_number_of_a_function_is_refused() {
    for version in [11, 12, 13] {
        for value in [abc(LOP_LOADNIL, 0, 0, 0), abc(LOP_LOADB, 0, 0, 0), ad(LOP_LOADN, 0, 1)] {
            for offset in [0, 1, 3] {
                let words = vec![
                    value,
                    ad(LOP_CMPPROTO, 0, offset),
                    0,
                    ad(LOP_LOADN, 1, 111),
                    ad(LOP_JUMP, 0, 1),
                    ad(LOP_LOADN, 1, 222),
                    abc(LOP_RETURN, 1, 2, 0),
                ];
                let chunk = build_chunk(version, 3, &[], &[Proto { max_stack: 2, words, ..Default::default() }], 0);
                let error = decompile(&chunk, 1, None).unwrap_err();
                assert!(error.starts_with("prototype 0, pc 1: a CMPPROTO "), "{error}");
            }
        }
    }
}

#[test]
fn v12_wide_cost_preserves_next_prototype() {
    for cost in [0, 127, 128, 1u64 << 32, 1u64 << 63, u64::MAX] {
        let proto = Proto {
            max_stack: 1, flags: 8, cost,
            words: vec![abc(LOP_RETURN, 0, 1, 0)],
            ..Default::default()
        };
        let main = Proto {
            max_stack: 1,
            words: vec![ad(LOP_LOADN, 0, 43), abc(LOP_RETURN, 0, 2, 0)],
            ..Default::default()
        };
        let blob = build_chunk(12, 3, &[], &[proto, main], 1);
        assert_eq!(decompile(&blob, 1, None).unwrap().trim(), "return 43");
    }
}

#[test]
fn v10_newclassmember_without_feedback_vector() {
    // Same NEWCLASSMEMBER program but as a v10 chunk: no feedback vector is read,
    // proving the version gate is correct (v10 must NOT try to read v11's section).
    let proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_NEWTABLE, 0, 0, 0),
            0,
            ad(LOP_LOADN, 1, 5),
            abc(LOP_NEWCLASSMEMBER, 0, 0, 1),
            0,
            abc(LOP_RETURN, 0, 2, 0),
        ],
        constants: vec![const_string(1)],
        ..Default::default()
    };
    let blob = build_chunk(10, 1, &["method"], &[proto], 0);
    // Refused for the class, not for bytes read as something else.
    assert_eq!(decompile(&blob, 1, None).unwrap_err(), "prototype 0, pc 3: invalid class member outside of its class");
}

#[test]
fn batch_matches_individual_and_preserves_order() {
    // Three distinguishable chunks so order-preservation is observable.
    let ret = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);

    let print_proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0, // aux: "print"
            ad(LOP_LOADN, 1, 1),
            abc(LOP_CALL, 0, 2, 1),
            abc(LOP_RETURN, 0, 1, 0),
        ],
        constants: vec![const_string(1)],
        ..Default::default()
    };
    let print = build_chunk(11, 1, &["print"], &[print_proto], 0);

    let field_proto = Proto {
        max_stack: 2,
        words: vec![
            abc(LOP_GETGLOBAL, 0, 0, 0),
            0, // aux: "obj"
            abc(LOP_GETUDATAKS, 1, 0, 0),
            (5 << 16) | 1, // aux: atom cache | const idx 1 ("field")
            abc(LOP_RETURN, 1, 2, 0),
        ],
        constants: vec![const_string(1), const_string(2)],
        ..Default::default()
    };
    let field = build_chunk(11, 1, &["obj", "field"], &[field_proto], 0);

    // Individual (serial) decompilation — the gold standard.
    let i_ret = decompile(&ret, 1, None).unwrap();
    let i_print = decompile(&print, 1, None).unwrap();
    let i_field = decompile(&field, 1, None).unwrap();
    assert_ne!(i_ret, i_print);
    assert_ne!(i_print, i_field);

    // Batch (outer-parallel) decompilation must match item-for-item, in order.
    let inputs = vec![
        BatchInput {
            bytecode: &ret,
            encode_key: 1,
            script_name: None,
        },
        BatchInput {
            bytecode: &print,
            encode_key: 1,
            script_name: None,
        },
        BatchInput {
            bytecode: &field,
            encode_key: 1,
            script_name: None,
        },
    ];
    let out = decompile_batch(&inputs);
    assert_eq!(out.len(), 3);
    assert_eq!(out[0].as_ref().unwrap(), &i_ret);
    assert_eq!(out[1].as_ref().unwrap(), &i_print);
    assert_eq!(out[2].as_ref().unwrap(), &i_field);
}

#[test]
fn batch_isolates_per_item_failure() {
    // Quiet the panic the bad item triggers (kept idempotent/global by Once).
    install_quiet_panic_hook();

    // First byte 99 is an unsupported bytecode version → the deserializer
    // `panic!`s. decompile_batch's outer catch_unwind must turn that into this
    // item's own Err, leaving the good item byte-identical and in order.
    let good = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);
    let good_src = decompile(&good, 1, None).unwrap();
    let garbage: &[u8] = &[99u8, 0, 0];

    let inputs = vec![
        BatchInput {
            bytecode: garbage,
            encode_key: 1,
            script_name: None,
        },
        BatchInput {
            bytecode: &good,
            encode_key: 1,
            script_name: None,
        },
    ];
    let out = decompile_batch(&inputs);
    assert_eq!(out.len(), 2);
    assert!(
        out[0].is_err(),
        "a panicking item must fail only its own slot, got: {:?}",
        out[0]
    );
    assert_eq!(
        out[1].as_ref().unwrap(),
        &good_src,
        "the good item must be byte-identical and stay at index 1"
    );
}

#[test]
fn results_by_size_keep_index_order() {
    for sizes in [vec![], vec![0], vec![0, 0, 0], vec![5, 900, 1, 40, 40, 3, 0, 2, 7]] {
        let started = std::sync::Mutex::new(Vec::new());
        let results = par_by_size(&sizes, |index| { started.lock().unwrap().push(index); index * 2 });
        assert_eq!(results, (0..sizes.len()).map(|index| index * 2).collect::<Vec<_>>());
        assert_eq!(started.lock().unwrap().len(), sizes.len());
    }
}

#[test]
fn batch_empty_is_empty() {
    assert!(decompile_batch(&[]).is_empty());
}

#[test]
fn batch_dedup_uses_exact_bytes_decode_key_and_normalized_module_context() {
    let good = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);
    let items = [
        BatchInput { bytecode: &good, encode_key: 1, script_name: Some("A/Widget/init.lua") },
        BatchInput { bytecode: &good, encode_key: 1, script_name: Some("B/Widget.lua") },
        BatchInput { bytecode: &good, encode_key: 1, script_name: Some("B/Gadget.lua") },
        BatchInput { bytecode: &good, encode_key: 203, script_name: Some("B/Widget.lua") },
        BatchInput { bytecode: &[99], encode_key: 1, script_name: Some("B/Widget.lua") },
        BatchInput { bytecode: &[99], encode_key: 1, script_name: Some("C/Widget/init.lua") },
    ];
    let (representatives, slots, counts) = batch_layout(&items);
    assert_eq!(representatives, [0, 2, 3, 4]);
    assert_eq!(slots, [0, 0, 1, 2, 3, 3]);
    assert_eq!(counts, [2, 1, 1, 2]);
    let expected = items.iter().map(|item| decompile(item.bytecode, item.encode_key, item.script_name)).collect::<Vec<_>>();
    assert_eq!(decompile_batch(&items), expected);
}

/// Roblox stores a script it could not compile as a zero version byte and
/// the compiler's message (VoltMCP `ReplicatedStorage/BuilderGui`).
#[test]
fn a_roblox_compile_error_is_written_as_comments() {
    let decompile = |bytes: &[u8]| try_decompile_bytecode_with_script_name(bytes, 1, None).unwrap();
    assert_eq!(
        decompile(b"\0:16: Expected identifier when parsing method name, got 'end'"),
        "-- Roblox could not compile this script:\n-- :16: Expected identifier when parsing method name, got 'end'"
    );
    // Every line stays a comment, one ended by a lone carriage return too.
    assert_eq!(
        decompile(b"\0first\r\n\nsecond\rthird\n"),
        "-- Roblox could not compile this script:\n-- first\n--\n-- second\n-- third"
    );
    assert_eq!(decompile(b"\0"), "-- Roblox could not compile this script");
    assert_eq!(decompile(b"\0:1: got '\x01'"), "-- Roblox could not compile this script:\n-- :1: got '\x01'");
    // The start of an icon.
    let icon = try_decompile_bytecode_with_script_name(b"\0\0\x01\0\x02\0", 1, None);
    assert_eq!(icon, Err("deserialize: no version of Luau bytecode that is known".into()));
}
