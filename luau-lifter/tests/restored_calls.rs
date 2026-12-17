//! Calls that Luau `-O2` replaced by the code of the function come back from
//! the bytecode itself.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g1 --fflags=false restored_calls.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/restored_calls.luaubc");

fn decompile() -> String {
    luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles")
}

/// The text of one function of the output.
fn function(source: &str, name: &str) -> String {
    let start = source.find(&format!("function v.{name}(")).unwrap_or_else(|| panic!("{name}: {source}"));
    let end = source[start..].find("\nend\n").expect("the function ends") + 5;
    source[start..start + end].to_owned()
}

#[test]
fn arguments_the_compiler_folded_away_come_back() {
    assert_eq!(
        function(&decompile(), "terrain"),
        "function v.terrain(p, p2)\n\
         \treturn noise(p, p2) + noise(p, p2, 5, 40) + noise(p, 0, 9, 7, true), noise(p2, p, nil, 3)\n\
         end\n"
    );
}

#[test]
fn ways_that_meet_with_different_values_are_followed() {
    assert_eq!(
        function(&decompile(), "clamps"),
        "function v.clamps(p, p2, p3)\n\
         \treturn clamped(p, p2, p3) - clamped(p3, p, p2)\n\
         end\n"
    );
}

#[test]
fn joined_strings_and_fields_of_a_template_are_taken_apart() {
    assert_eq!(
        function(&decompile(), "checks"),
        "function v.checks(p, p2)\n\
         \tcheck(p2 < p, \"order\")\n\
         \tcheck(p ~= 0, \"divisor\")\n\
         \treturn vector(0, 1), vector(p, 0), vector(p2, p)\n\
         end\n"
    );
}

#[test]
fn a_loop_the_compiler_wrote_out_counts_again() {
    assert_eq!(
        function(&decompile(), "lists"),
        "function v.lists(count, p)\n\
         \treturn fill(3, p), fill(count, 0)\n\
         end\n"
    );
}

#[test]
fn a_copy_within_a_copy_and_a_made_function_are_calls() {
    let source = decompile();
    assert_eq!(
        function(&source, "make"),
        "function v.make(p, p2)\n\
         \treturn wrapped(p), getter(p2), wrapped(p2)\n\
         end\n"
    );
    assert_eq!(source.matches("return function()").count(), 1, "{source}");
}

#[test]
fn a_function_that_changes_a_shared_variable_is_called() {
    assert_eq!(
        function(&decompile(), "bump"),
        "function v.bump(p)\n\treturn bump(p) + bump(1)\nend\n"
    );
}

#[test]
fn calls_the_bytecode_shows_carry_no_comment() {
    let source = decompile();
    assert!(!source.contains("equivalent call"), "{source}");
}
