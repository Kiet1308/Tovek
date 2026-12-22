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
         \treturn noise(p, p2) + noise(p, p2, 5, 40) + noise(p, 0, 9, 7, true), noise(p2, p, nil, 3) -- inferred equivalent call\n\
         end\n"
    );
}

#[test]
fn ways_that_meet_with_different_values_are_followed() {
    assert_eq!(
        function(&decompile(), "clamps"),
        "function v.clamps(p, p2, p3)\n\
         \treturn clamped(p, p2, p3) - clamped(p3, p, p2) -- inferred equivalent call\n\
         end\n"
    );
}

#[test]
fn joined_strings_and_fields_of_a_template_are_taken_apart() {
    assert_eq!(
        function(&decompile(), "checks"),
        "function v.checks(p, p2)\n\
         \tcheck(p2 < p, \"order\") -- inferred equivalent call\n\
         \tcheck(p ~= 0, \"divisor\") -- inferred equivalent call\n\
         \treturn vector(0, 1), vector(p, 0), vector(p2, p) -- inferred equivalent call\n\
         end\n"
    );
}

#[test]
fn a_loop_the_compiler_wrote_out_counts_again() {
    assert_eq!(
        function(&decompile(), "lists"),
        "function v.lists(count, p)\n\
         \treturn fill(3, p), fill(count, 0) -- inferred equivalent call\n\
         end\n"
    );
}

#[test]
fn a_copy_within_a_copy_and_a_made_function_are_calls() {
    let source = decompile();
    assert_eq!(
        function(&source, "make"),
        "function v.make(p, p2)\n\
         \treturn wrapped(p), getter(p2), wrapped(p2) -- inferred equivalent call\n\
         end\n"
    );
    assert_eq!(source.matches("return function()").count(), 1, "{source}");
}

#[test]
fn a_function_that_changes_a_shared_variable_is_called() {
    assert_eq!(
        function(&decompile(), "bump"),
        "function v.bump(p)\n\treturn bump(p) + bump(1) -- inferred equivalent call\nend\n"
    );
}

#[test]
fn a_result_goes_into_the_local_the_caller_has() {
    let source = decompile();
    let either = function(&source, "either");
    for line in [
        "\t\t\tv2 = joined(\"good\", p, p3, p4) -- inferred equivalent call\n",
        "\t\t\tv3 = joined(\"bad\", p2, p3, p4) -- inferred equivalent call\n",
    ] {
        assert!(either.contains(line), "{either}");
    }
}

/// The comment tells that the function does not run as a call there: a hook on
/// it catches nothing.
#[test]
fn every_call_and_every_helper_says_what_was_inlined() {
    let source = decompile();
    for helper in ["noise", "clamped", "check", "vector", "fill", "getter", "wrapped", "bump", "joined"] {
        let head = source.lines().find(|line| line.starts_with(&format!("local function {helper}("))).unwrap();
        assert!(head.contains(" inferred from this helper"), "{head}");
        let call = format!("{helper}(");
        for line in source.lines().filter(|line| line.contains(&call) && !line.contains("local function")) {
            let own = line.contains(&format!(".{call}"));
            assert!(own || line.ends_with("-- inferred equivalent call"), "{line}");
        }
    }
}

/// `luau-compile --binary -O2 -g1 restored_beside_pcall.luau`
const BESIDE: &[u8] = include_bytes!("fixtures/restored_beside_pcall.luaubc");

#[test]
fn a_function_handed_to_a_call_is_no_local_to_call() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BESIDE, 1, None, Default::default())
        .expect("fixture decompiles");
    // Both functions do what `update` does. Neither has a name to call it by.
    for handed in ["\tdata.changed:connect(function()\n\t\tupdate()", "\t\t\tdata.other.changed:connect(function()\n\t\t\t\tupdate()"] {
        assert!(source.contains(handed), "{source}");
    }
    assert!(source.contains("local function update() -- 3 equivalent calls inferred from this helper"), "{source}");
}

/// `luau-compile --binary -O2 -g1 --fflags=false restored_among_handlers.luau`
#[test]
fn a_register_used_again_is_another_function() {
    const HANDLERS: &[u8] = include_bytes!("fixtures/restored_among_handlers.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(HANDLERS, 1, None, Default::default())
        .expect("fixture decompiles");
    // What was handed to `Opened:Connect` was where `hide` is now.
    let closed = &source[source.find("Closed:Connect").expect("the last handler")..];
    assert!(closed.contains("\thide() -- inferred equivalent call\n\tshow(false) -- inferred equivalent call\n"), "{source}");
    // A function inside prints what `paint` got.
    assert!(source.contains("\tpaint(nil) -- inferred equivalent call\n"), "{source}");
}

/// `luau-compile --binary -O2 -g1 --fflags=false restored_side_by_side.luau`
#[test]
fn a_call_leaves_the_functions_beside_it_where_they_are() {
    const BESIDE: &[u8] = include_bytes!("fixtures/restored_side_by_side.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(BESIDE, 1, None, Default::default())
        .expect("fixture decompiles");
    let calls: Vec<&str> = source.lines().filter(|line| line.ends_with("-- inferred equivalent call"))
        .map(|line| line.trim().split(" -- ").next().unwrap()).collect();
    let mixed = "buffer.writeu32(buf, mix(v, v2, 1, alpha(pixel)) * 4, pixel)";
    assert_eq!(calls, ["fill()", "choose(1)", "fill()", "choose(2)", "fill()", "return choose(...)", mixed], "{source}");
    // No call of what is being made: `set(box, "set", set)`.
    assert!(source.contains("function box:set(key, value)\n"), "{source}");
}

/// `luau-compile --binary -O2 -g1 --fflags=false restored_results.luau`
#[test]
fn results_and_arguments_keep_their_values_on_the_way() {
    const RESULTS: &[u8] = include_bytes!("fixtures/restored_results.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(RESULTS, 1, None, Default::default())
        .expect("fixture decompiles");
    // The argument moved into the call without `many`, whose values it takes.
    assert!(source.contains("show(math.max(many())) -- inferred equivalent call\n"), "{source}");
    // `c, nil, d, d`: one result went where another was still to be taken from.
    assert!(
        source.contains(
            "local v, v2, v3 = project(p, nil, p2) -- inferred equivalent call\n\
             \tlocal v4, _, v5 = project(v, nil, p2) -- inferred equivalent call\n\
             \treturn v3, v2, v4, v5\n"
        ),
        "{source}"
    );
}

/// `bind(player.Character)`, whose copy holds one of `reset()`: what that stores
/// in the variables closures share is what they hold behind the outer call too.
/// "a register nothing has written": without it the closure behind the copy took
/// nothing, and the function was written with the code of both.
#[test]
fn a_call_in_a_copy_stores_for_the_call_around_it() {
    let source = luau_lifter::Request::new(include_bytes!("fixtures/calls_that_store_in_shared_variables.luaubc"), 1).execute().unwrap().source;
    assert!(source.contains("\n\tbind(player.Character) -- inferred equivalent call\n\tplayer.Added:Connect(bind)\n"), "{source}");
    assert!(source.contains("\n\t\treset() -- inferred equivalent call\n"), "{source}");
}
