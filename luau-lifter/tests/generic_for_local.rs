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
