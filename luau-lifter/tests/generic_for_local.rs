//! `for k, v in t do` goes over the local `t`, without `, nil, nil`. A call that
//! gives one value stays so: `in make() do` would hand all its results to the loop.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g0 --fflags=false generic_for_local.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/generic_for_local.luaubc");

fn decompile() -> String {
    luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles")
}

#[test]
fn iterated_local_drops_protocol_nils() {
    let source = decompile();
    assert!(source.contains(" in clone do"), "{source}");
    // An explicitly truncated call stays so: its other results would drive the
    // iterator protocol.
    assert!(source.contains(" in (callback()) do"), "{source}");
    assert!(!source.contains(", nil"), "{source}");
}

#[test]
fn single_result_call_stays_out_of_the_iterator_slot() {
    let source = decompile();
    assert!(!source.contains(" in callback() do"), "{source}");
    assert_eq!(source.matches("= callback()").count(), 1, "{source}");
}

/// `luau-compile --binary -O1 -g1 next_called_by_itself.luau`, and `-O0`, where
/// Luau makes the same of both loops.
#[test]
fn a_loop_that_calls_next_by_itself_says_its_nil() {
    let decompile = |bytecode: &[u8]| {
        luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles")
    };
    let source = decompile(include_bytes!("fixtures/next_called_by_itself_O1.luaubc"));
    assert_eq!(source.matches(" in next, items do\n").count(), 1, "{source}");
    assert_eq!(source.matches(" in next, items, nil do\n").count(), 1, "{source}");
    let source = decompile(include_bytes!("fixtures/next_called_by_itself_O0.luaubc"));
    assert_eq!(source.matches(" in next, items do\n").count(), 2, "{source}");
}
