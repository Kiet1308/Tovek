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

/// `checkArgs(name, kind, v)` leaves its flag out: Luau folds `(v == nil and
/// optional) or type(v) == kind` to `type(v) == kind` for a `nil` one, which
/// the copy keeps alone, and the flag only admits more.
#[test]
fn an_optional_flag_left_out_is_left_out_again() {
    const FLAG: &[u8] = include_bytes!("fixtures/deinline_optional_flag.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(FLAG, 1, None, Default::default())
        .expect("fixture decompiles");
    for call in ["checkArgs(\"t\", \"table\", list) --", "checkArgs(\"n\", \"number\", value, true)"] {
        assert!(source.contains(call), "{call}\n{source}");
    }
    assert_eq!(source.matches("error(").count(), 1, "{source}");
}

/// Defaults declared as locals and a flag choosing between two returns:
/// constant arguments fold the declarations and the branch away, and two such
/// copies can follow each other with no code of the caller between.
#[test]
fn constant_arguments_of_a_helper_with_defaults_are_passed_again() {
    const DEFAULTS: &[u8] = include_bytes!("fixtures/inlined_default_arguments.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(DEFAULTS, 1, None, Default::default())
        .expect("fixture decompiles");
    for call in ["noise(p, p2, p3, 2, 50)", "noise(p + noise(p, 0, p3, 5, 7, true) * 10, 0, p3, 17, 40)", "noise(p, p2, p3) --"] {
        assert!(source.contains(call), "{call}\n{source}");
    }
    // Written by hand in the caller: one equal to a copy, one no seed gives.
    for written in ["p3 / 50 - 4)", "p3 / 50 - 5)"] {
        assert!(source.contains(written), "{written}\n{source}");
    }
}

/// A constant only compared (`if bit == 0`, `if mode == "open"`) leaves one
/// arm and nothing of itself; an argument that is no constant leaves the
/// whole branch, which is one call and not one per arm.
#[test]
fn constants_a_helper_compares_are_passed_again() {
    const COMPARED: &[u8] = include_bytes!("fixtures/inlined_compared_constants.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(COMPARED, 1, None, Default::default())
        .expect("fixture decompiles");
    for call in [
        "encode(state, list2, 1, 0)",
        "encode(state, list2, 2, 1)",
        "encode(state, list2, position + 1, position)",
        "price(list2, 1, 0) + price(list2, position + 1, 1)",
        "apply(state2, \"open\", position2)",
        "apply(state2, \"closed\", position)",
        "apply(state2, mode, 3)",
    ] {
        assert!(source.contains(call), "{call}\n{source}");
    }
    // One shift in the helper and one written by hand in the caller.
    assert_eq!(source.matches(".range, 3)").count(), 2, "{source}");
}
