//! The result of a small function that was put back stands in the expression that
//! uses it: `Color3.new(inverse(c.R), ...)`, without a local for each.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false arithmetic_result_fold.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/arithmetic_result_fold.luaubc");

#[test]
fn arithmetic_results_fold_into_their_use() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("return Color3.new(inverse("), "{source}");
    assert!(source.contains("return outBounce(t * 2 - 1) / 2 + 0.5"), "{source}");
    assert!(!source.contains("local new"), "{source}");
}
