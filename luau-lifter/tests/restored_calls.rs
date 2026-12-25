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
         \tlocal clamped2 = clamped(p, p2, p3) -- inferred equivalent call\n\
         \tlocal clamped3 = clamped(p3, p, p2) -- inferred equivalent call\n\n\
         \treturn clamped2 - clamped3\n\
         end\n"
    );
}

#[test]
fn joined_strings_and_fields_of_a_template_are_taken_apart() {
    assert_eq!(
        function(&decompile(), "checks"),
        "function v.checks(p, x)\n\
         \tcheck(p > x, \"order\") -- inferred equivalent call\n\
         \tcheck(p ~= 0, \"divisor\") -- inferred equivalent call\n\
         \treturn vector(0, 1), vector(p, 0), vector(x, p) -- inferred equivalent call\n\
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
        "\t\t\tv2 = joined(\"good\", a, p, p2) -- inferred equivalent call\n",
        "\t\t\tv3 = joined(\"bad\", b, p, p2) -- inferred equivalent call\n",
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
    let alpha = ["local alpha2 = alpha(pixel)", "buffer.writeu32(buf, mix(bits, bits2, 1, alpha2) * 4, pixel)"];
    assert_eq!(calls, ["fill()", "choose(1)", "fill()", "choose(2)", "fill()", "return choose()", alpha[0], alpha[1]], "{source}");
    // No call of what is being made: `set(box, "set", set)`.
    assert!(source.contains("\tset = function("), "{source}");
}

/// `luau-compile --binary -O2 -g1 --fflags=false restored_results.luau`
#[test]
fn results_and_arguments_keep_their_values_on_the_way() {
    const RESULTS: &[u8] = include_bytes!("fixtures/restored_results.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(RESULTS, 1, None, Default::default())
        .expect("fixture decompiles");
    // The argument moved into the call without `many`, whose values it takes.
    assert!(source.contains("show(math.max(many())) -- inferred equivalent call\n"), "{source}");
    // `c, nil, d, d`: all it gives, in order.
    assert!(source.contains("local function read(_, _, p, p2)\n\treturn project(p2, nil, p) -- inferred equivalent call\n"), "{source}");
}

/// `put` compares with 0, and that is loaded first. `once` leaves nothing where
/// it is called without its second argument, so the 0 could be such a call.
#[test]
fn a_constant_that_a_copy_loads_is_no_call_of_another_function() {
    let bytecode = include_bytes!("fixtures/constant_of_a_copy.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("list[i] = put(p) -- inferred equivalent call"), "{source}");
    assert!(!source.contains("once(0)"), "{source}");
}

/// `luau-compile --binary -O2 -g1 --fflags=false restored_other_side.luau`
#[test]
fn what_the_compiler_decides_anew_for_each_copy_makes_no_difference() {
    const OTHER_SIDE: &[u8] = include_bytes!("fixtures/restored_other_side.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(OTHER_SIDE, 1, None, Default::default())
        .expect("fixture decompiles");
    let run = &source[source.find("local function run(").expect("the caller")..];
    for call in [
        // Nobody takes what it returns, so the copies do not load it.
        "\tsetMuted(true) -- inferred equivalent call\n\tsetMuted(state.muted) -- inferred equivalent call\n",
        // `copyOf` is called in `check`, and copied for constants in its copies.
        "\tcheck(100, \"text\") -- inferred equivalent call\n\tcheck(state) -- inferred equivalent call\n",
        // Nil is what a function gives that returns nothing.
        "\tstate.items = clear(state.items) -- inferred equivalent call\n",
    ] {
        assert!(run.contains(call), "{call}\n{source}");
    }
}

/// `luau-compile --binary -O2 -g1 arguments_seen_in_parts.luau`
#[test]
fn an_argument_is_put_together_from_the_bits_that_show() {
    let source = luau_lifter::Request::new(include_bytes!("fixtures/arguments_seen_in_parts.luaubc"), 1).execute().unwrap().source;
    for call in [
        // `band(by, 0xFFFF)` and `rshift(by, 16)`; `0 * first` stands behind the rest.
        " = widen(#list, 7, 2246822535) -- inferred equivalent call\n",
        " = widen(0, v, 3) -- inferred equivalent call\n",
        "\nflags(80, \"small\") -- inferred equivalent call\n",
        // `300 + i` is `i + 300` where the compiler knows both for numbers.
        "\nplace(300, tostring(v)) -- inferred equivalent call\n",
        "\nplace(#list, \"a longer name\")\n",
        // What shows says it, before anything made up.
        "\nshow(\"\") -- inferred equivalent call\nshow(nil) -- inferred equivalent call\nshow(\"done\")",
    ] {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

/// `x or count` takes a jump in the function, where `count` is an upvalue, and
/// is one operation in the copy, where it is a register.
/// `luau-compile --binary -O2 -g1 restored_choices_of_registers.luau`
#[test]
fn a_choice_with_an_upvalue_is_one_with_a_register_in_the_copy() {
    let source = luau_lifter::Request::new(include_bytes!("fixtures/restored_choices_of_registers.luaubc"), 1).execute().unwrap().source;
    for call in [
        "\tadd(list, text, i * 2).last = true -- inferred equivalent call\n",
        "\nadd(list, \"c\") -- inferred equivalent call\n",
        "\nprint(named(list[1].text), named(list[9]), list[3].order) -- inferred equivalent call\n",
        "\nwhile waits(now) and #list < 9 do -- inferred equivalent call\n",
        "\treturn named(order), add(list, text, order) -- inferred equivalent call\n",
    ] {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

/// A copy starts with what sets up the first local of the function, not with
/// the first operation that does something: `local value = first` stood above
/// the call. `luau-compile --binary -O2 -g2 restored_from_the_first_local.luau`
#[test]
fn a_copy_starts_with_the_first_local_of_the_function() {
    let source = luau_lifter::Request::new(include_bytes!("fixtures/restored_from_the_first_local.luaubc"), 1).execute().unwrap().source;
    let calls = "\tlocal greeting = shout(person.name) -- inferred equivalent call\n\
                 \tlocal chosen = pick(first, second) -- inferred equivalent call\n\
                 \tlocal all = total(second, first) -- inferred equivalent call\n";
    assert!(source.contains(calls), "{source}");
    let own = "\tlocal kept = person.name\n\tprint(shout(kept), kept) -- inferred equivalent call\n";
    assert!(source.contains(own), "{source}");
}

/// Native code records where a variable lives from above its initializer. That
/// of a parameter of the copy was taken for one of the caller, and every
/// argument got a variable. `luau-compile --binary -O2 -g1`.
#[test]
fn the_variable_of_a_parameter_in_native_code_is_none_of_the_caller() {
    let source = luau_lifter::Request::new(include_bytes!("fixtures/restored_in_native_code.luaubc"), 1).execute().unwrap().source;
    for lines in [
        "\tif isRed(p.right) then -- inferred equivalent call\n\t\tp = lean(p, \"right\") -- inferred equivalent call\n",
        "\tif isRed(p.left) and isRed(p.left.left) then -- inferred equivalent call\n",
        "pretty and \"\\n\" .. indent(data.mark, data.width, data.depth) or \"\" -- inferred equivalent call\n",
    ] {
        assert!(source.contains(lines), "{lines}\n{source}");
    }
    // One the caller goes on with is its own.
    let width = source.split(" = data.width * 2\n").next().unwrap().rsplit("local ").next().unwrap();
    assert!(source.contains(&format!("indent(data.mark, {width}, 1) -- inferred equivalent call\n")), "{source}");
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

/// `state = read("b")` has the function that `read` calls in the register of
/// `state` while the arguments are made. It is no variable a closure stores in:
/// "an order no statements can have".
#[test]
fn a_function_waiting_in_a_shared_variable_is_still_that_function() {
    let bytecode = include_bytes!("fixtures/result_in_a_shared_variable.luaubc");
    let source = luau_lifter::Request::new(bytecode, 1).execute().unwrap().source;
    assert!(source.contains("\nv = fn(\"b\") -- inferred equivalent call\nprint(success, v)"), "{source}");
}

/// `second` is `first` but for the `v` it changes in its loop: where the copy
/// begins with the loop, the `v` of its start is no argument. Built with
/// `luau-compile --binary -O2 -g0`.
#[test]
fn a_loop_that_changes_what_it_was_given_is_no_copy_of_one_that_does_not() {
    let bytecode = include_bytes!("fixtures/loop_that_changes_its_argument.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    let second = &source[source.rfind("local function").expect("two functions")..];
    assert!(!second.contains("inferred") && second.contains("while p < 0"), "{source}");
}

/// Luau worked out a part of the copy, which is then no call. What is left of
/// it at the end must not pass for one whose operations are all gone:
/// `product(nil)`. Built with `luau-compile --binary -O2 -g1`.
#[test]
fn the_end_of_a_copy_is_no_call_of_the_function() {
    let bytecode = include_bytes!("fixtures/end_of_a_folded_copy.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    let (solved, not) = source.split_at(source.find("local function mix(").expect("the second function"));
    assert!(!not.contains("inferred") && not.contains("if SLOW then\n\tend\n"), "{source}");
    // Here the bits that show say what the arguments were, as far as it matters.
    assert!(solved.contains(" = product(0, x, 2654404608, 51847) -- inferred equivalent call\n"), "{source}");
    assert!(!solved.contains("nil"), "{source}");
}

/// Luau copies a function that is handed over and called in the copy, too. What
/// that one stores in variables of the caller is there behind the outer call as
/// well, though the function called knows nothing of them: "a register nothing
/// has written on one way".
#[test]
fn a_function_handed_over_stores_for_its_own_function() {
    let source = luau_lifter::Request::new(include_bytes!("fixtures/handed_function_that_stores.luaubc"), 1).execute().unwrap().source;
    assert!(source.contains("\tnear(p2.at, p2.radius, function(p3) -- inferred equivalent call\n\t\tcount += 1\n\t\tv = p3\n"), "{source}");
    assert!(source.contains("\n\treturn count, v\n"), "{source}");
}

/// `setup` and `finish` stand in one constructor, where the table has no name
/// yet: neither can call the other through it. Built with
/// `luau-compile --binary -O2 -g1`.
#[test]
fn functions_of_one_constructor_do_not_call_each_other() {
    let bytecode = include_bytes!("fixtures/functions_of_one_constructor.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert_eq!(source.matches("clean(true) -- inferred").count(), 2, "{source}");
    assert!(!source.contains("finish()"), "{source}");
}

/// `x + t.SomeField` does what `sum(x)` does, but reads `x` behind the lookup,
/// and a metamethod may have stored in it by then.
#[test]
fn a_metamethod_may_store_in_a_variable_before_it_is_read() {
    let bytecode = include_bytes!("fixtures/read_behind_a_metamethod.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("print(fn(1), fn(2)) -- inferred equivalent call\n"), "{source}");
    assert!(source.ends_with("local sum = count + object.SomeField\nprint(sum)"), "{source}");
}

/// Luau copies no function that is in a variable something stores in, and by the
/// time code like it runs that name means another one.
#[test]
fn code_like_a_function_whose_name_changes_is_no_call() {
    let bytecode = include_bytes!("fixtures/helper_stored_again.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(!source.contains("inferred"), "{source}");
}

#[test]
fn a_result_nothing_reads_stands_before_one_that_is_an_argument() {
    let bytecode = include_bytes!("fixtures/result_nothing_reads.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.ends_with("fn(nil, nil, v) -- inferred equivalent call"), "{source}");
}

/// A function made in a loop has no name behind it, though it is made on every
/// way there.
#[test]
fn code_like_a_function_of_a_loop_is_no_call_behind_the_loop() {
    let bytecode = include_bytes!("fixtures/helper_of_a_loop.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert_eq!(source.matches("-- inferred equivalent call").count(), 4, "{source}");
    assert!(source.contains("local sum = x * 2 + Offset.Size\n") && source.contains("local sum = x / 2 + Offset.Size\n"), "{source}");
    assert!(source.contains("local sum = count * 2 + Offset.Size\n"), "{source}");
}

/// No statement stands between the items of a list, so what is stored there is
/// a call, however little of the function is left. Built with
/// `luau-compile --binary -O2 -g0`.
#[test]
fn a_store_between_the_items_of_a_list_is_a_call() {
    let bytecode = include_bytes!("fixtures/stores_between_items.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    let list = "\treturn {\n\t\t[key] = 9,\n\t\tlater = fn2(), -- inferred equivalent call\n\t\tif fn3() then 1 else 2, -- inferred \
        equivalent call\n\t\tfn(), -- inferred equivalent call\n\t\tcallback(),\n\t}\n";
    assert!(source.contains(list), "{source}");
}

/// Where the calls of small functions were left in place, Luau copied none.
#[test]
fn code_written_twice_is_no_call_where_calls_were_left() {
    let bytecode = include_bytes!("fixtures/code_written_twice.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(!source.contains("inferred"), "{source}");
}

/// `luau-compile --binary -O2 -g0 result_only_closures_read.luau`, and `-g1`: the
/// frame of the last call in the helper is in the variable itself, which nothing
/// but closures reads. `p = p or fn()` would run it beside the variable, and a
/// closure that is called meanwhile would see that.
#[test]
fn a_result_only_closures_read_is_that_of_a_call() {
    for bytecode in [
        &include_bytes!("fixtures/result_only_closures_read_g0.luaubc")[..],
        include_bytes!("fixtures/result_only_closures_read_g1.luaubc"),
    ] {
        let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles");
        assert_eq!(source.matches(" -- inferred equivalent call\n\tend\n").count(), 2, "{source}");
        assert!(source.contains("\tif not p then\n\t\tp = "), "{source}");
        assert!(source.contains("\tif not p2 then\n\t\tp2 = "), "{source}");
    }
}

/// Nobody writes a loop into a function that nothing calls, so the one other
/// loop like it is a copy, though no line or name tells. Built with
/// `luau-compile --binary -O2 -g0`.
#[test]
fn a_loop_in_a_function_nothing_calls_was_copied() {
    let bytecode = include_bytes!("fixtures/helper_of_one_loop.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\tlocal result = fn(a, b) -- inferred equivalent call\n"), "{source}");
}

/// A copy whose first value is a parameter, where the turns of a loop meet and
/// nothing reads it: that is none of the values of the function around it.
#[test]
fn what_a_copy_gives_back_may_be_read_by_nothing_behind_it() {
    let bytecode = include_bytes!("fixtures/copied_getter_in_a_loop.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\twhile true do\n\t\tp3 = get() == 3 -- inferred equivalent call\n\tend\n"), "{source}");
}

/// The same without a loop around it: only closures read the variable it goes into.
#[test]
fn what_a_copy_gives_back_may_be_kept_for_closures_alone() {
    let bytecode = include_bytes!("fixtures/copy_for_a_variable_closures_keep.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("return fn(), a -- inferred equivalent call\n"), "{source}");
    assert!(source.ends_with("\nc = fn2() -- inferred equivalent call"), "{source}");
}

/// Luau makes the table of `x = { .. }` elsewhere and moves it. One that is made in
/// a variable closures share comes from the code of a function, and they see it
/// before it is full: no constructor does that. Built with `luau-compile --binary
/// -O2 -g0`.
#[test]
fn a_table_that_closures_see_while_it_fills_is_that_of_a_call() {
    let bytecode = include_bytes!("fixtures/table_seen_while_it_fills.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert_eq!(source.matches(" -- inferred equivalent call\n").count(), 1, "{source}");
    assert!(source.contains("\t\tresult = fn(nil) -- inferred equivalent call\n"), "{source}");
    let mut request = luau_lifter::engine::Request::new(bytecode, 1);
    request.settings.frames = luau_lifter::engine::CallFrames::Preserve;
    let source = request.execute().unwrap_or_else(|failure| panic!("{}", failure.message)).source;
    assert!(source.contains("\t\tresult = {}\n\t\tresult[1] = nil\n\t\tresult[2] = nil + 1\n\t\tresult.k = nil\n"), "{source}");
}

/// A copy that calls a variable closures share, right behind an `if` that stores in
/// it: what meets there is no value of the function, since nothing reads it.
#[test]
fn a_copy_may_call_what_nothing_reads_by_itself() {
    let bytecode = include_bytes!("fixtures/copy_that_calls_what_is_joined.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\t\tend\n\t\tgive() -- inferred equivalent call\n\t\treturn give\n"), "{source}");
}
