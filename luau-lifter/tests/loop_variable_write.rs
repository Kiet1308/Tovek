//! A nested conditional whose tests share an arm is folded into one test
//! only where that does not walk past the node at which its caller resumes.
//!
//! `luau-compile --binary -O1 -g0 loop_variable_write.luau`. Each path of the
//! loop body assigns the loop variable and then meets `best = lane`. The
//! folding consumed that shared assignment, so the outer conditional never
//! met its join: "residual goto/label would be invalid Luau".

const BYTECODE: &[u8] = include_bytes!("fixtures/loop_variable_write.luaubc");

#[test]
fn shared_assignment_after_nested_tests_is_printed_once() {
    let source =
        luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
            .expect("fixture decompiles");
    // The body stores in the variable of its loop, `lane` here.
    assert!(source.contains("if v and v.a <= a then"), "{source}");
    assert_eq!(source.matches("\tv = v2\n").count(), 1, "{source}");
    assert_eq!(source.matches("v2 = v\n").count(), 2, "{source}");
}
