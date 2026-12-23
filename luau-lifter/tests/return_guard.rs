//! A guard with a `return` stays a statement: `return c and a or b` would compile to
//! one RETURN, and here are two. One that returns whether its test holds is the test
//! itself: `return p < 1`.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g0 --fflags=false return_guard.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/return_guard.luaubc");

fn decompile() -> String {
    luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles")
}

#[test]
fn guard_return_is_not_fused_into_and_or() {
    let source = decompile();
    assert!(!source.contains(" and 1 or "), "{source}");
    assert!(source.contains("\t\treturn 1\n\tend\n"), "{source}");
    // The call stores into the local it reads.
    assert!(source.contains("\tvalue = math.clamp(value, 0, 1)\n\treturn 1 + value * (p3 - 1)\n"), "{source}");
}

#[test]
fn boolean_returns_fold_only_on_a_boolean_condition() {
    let source = decompile();
    assert!(!source.contains("and true or false"), "{source}");
    assert!(source.contains("\tif callback(p) then\n\t\treturn true\n\tend\n\n\treturn false\n"), "{source}");
    assert!(!source.contains("return callback(p)\n"), "truthy values must still become booleans: {source}");
    assert!(source.contains("\treturn x < 1\n"), "{source}");
}
