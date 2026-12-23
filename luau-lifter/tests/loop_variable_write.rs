//! Tests one in the other that share an arm are one test only where that does not
//! run past the place where the outer one goes on: here every way through the body
//! stores into the loop variable first and then meets `best = lane`.
//!
//! `luau-compile --binary -O1 -g0 loop_variable_write.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/loop_variable_write.luaubc");

#[test]
fn shared_assignment_after_nested_tests_is_printed_once() {
    let source =
        luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
            .expect("fixture decompiles");
    // The body stores in the variable of its loop, `lane` here.
    assert!(source.contains("if v and a >= v.a then"), "{source}");
    assert_eq!(source.matches("\tv = v2\n").count(), 1, "{source}");
    assert_eq!(source.matches("v2 = v\n").count(), 2, "{source}");
}
