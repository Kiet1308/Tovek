//! Copies whose constant arguments Luau folded into text, operands and
//! defaults, function literals as arguments, and several copies in one
//! statement.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 deinline_folded_arguments.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_folded_arguments.luaubc");

#[test]
fn folded_arguments_are_passed_again() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    for call in [
        "test(\"adds\", function()",
        "test(\"100%\", function()",
        "near(data.x, 2)",
        "near(data.y, 2, 0.5)",
        "connect(data, nil, false)",
        "connect(data, 443, true)",
        // `value and tonumber(value)` reads the argument it tests.
        "store(\"7\")",
        "data.use(tag(\"a\"), tag(\"b\"))",
    ] {
        assert!(source.contains(call), "{call}\n{source}");
    }
}
