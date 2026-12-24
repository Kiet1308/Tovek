//! What stands in the frame of a call stays there, and a `return` the compiler
//! copied is written once.
//!
//! Each `fixtures/<name>.luau` was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false <name>.luau`, with `-O1` for
//! `branches_without_a_body`, `-O0` for `list_after_a_scoped_local` and
//! without `--fflags=false` for `key_read_before_a_call`,
//! `value_held_over_a_call` and `methods_in_backtick_strings`;
//! `table_for_a_shared_variable` with `-O2 -g2`, `loop_returning_its_variable`
//! with `-O1 -g1`, both without `--fflags=false`.

use luau_lifter::{
    Request,
    engine::EngineReport,
};

/// What `bytecode` becomes has to pass `check`.
fn outputs(bytecode: &[u8], check: impl Fn(&str)) {
    check(&Request::new(bytecode, 1).execute().unwrap_or_else(|failure| panic!("{}", failure.message)).source);
}

/// `local v3 = { [Type] = value }` and `setmetatable(v3, meta)`, once even with
/// `local render = render` above it.
#[test]
fn a_table_of_computed_keys_stands_in_its_call() {
    outputs(include_bytes!("fixtures/tables_in_calls.luaubc"), |source| {
        assert!(source.contains("\treturn setmetatable({\n\t\t[Kinds] = Kinds.Binding,\n\t\t[Impl] = v2,\n\t}, v), v2.get\n"), "{source}");
        assert!(source.contains("\treturn render({\n\t\t[Kinds] = { name = \"a\", size = Kinds.measure(p) },\n"), "{source}");
    });
}

/// A value a line above its use was taken for a local, also where only an
/// operand of the call can stand: `local warn = warn` had to go above it.
#[test]
fn an_operand_on_a_line_of_its_own_is_no_local() {
    outputs(include_bytes!("fixtures/values_made_in_a_frame.luaubc"), |source| {
        assert!(!source.contains("local warn") && !source.contains("local formatted"), "{source}");
        assert!(source.contains("than it may be: `\n\t\t\t\t.. Limits.describe(p)\n\t\t)\n"), "{source}");
        assert!(source.contains("\tprint(value:format(1, 2) .. Limits.describe(p))\n"), "{source}");
    });
}

/// Luau ends the first arm in a copy of the `return` below the `if`, on the
/// line of the statement above it. A `return` of the source has its own line.
#[test]
fn a_return_copied_into_an_arm_is_written_once() {
    outputs(include_bytes!("fixtures/one_return_for_both_arms.luaubc"), |source| {
        assert!(source.contains("\t\tend)\n\telse\n\t\tself.direct = true\n\tend\n\treturn self\n"), "{source}");
        assert!(source.contains("\t\tself.signal = p.signal\n\t\treturn self\n\tend\n\tself.direct = true\n\treturn self\n"), "{source}");
        assert!(source.contains("\telseif p == 2 then\n\t\tself.second = 2\n\tend\n\treturn self\n"), "{source}");
        assert_eq!(source.matches("return self\n").count(), 4, "{source}");
        assert!(source.contains("\treturn p, p == nil and \"missing\" or \"present\"\n"), "{source}");
    });
}

/// `v + (if p then 0 else bump())` reads `v` before `bump` stores into it.
#[test]
fn a_variable_read_after_a_call_is_not_read_before_it() {
    outputs(include_bytes!("fixtures/reads_before_a_call.luaubc"), |source| {
        assert!(source.contains("local v2 = if flag then 0 else bump()") && source.contains("\treturn v + v2\n"), "{source}");
    });
}

/// `v2[v] = invoke(change)` reads `v` first only in a function of its own: where
/// Luau puts that code in place of the call, it reads the key after `invoke`.
#[test]
fn a_key_read_before_a_call_stays_in_its_local_in_an_inlined_function() {
    outputs(include_bytes!("fixtures/key_read_before_a_call.luaubc"), |source| {
        assert_eq!(source.matches("local key = v\n").count(), 1, "{source}");
        assert_eq!(source.matches("dict[key] = callback(change)\n").count(), 1, "{source}");
        assert!(source.contains("\tinner() -- inferred equivalent call\n"), "{source}");
    });
}

/// The same for a table something is stored into and for the first operand of a
/// comparison: both are read behind the call.
#[test]
fn a_value_held_over_a_call_stays_in_its_local_in_an_inlined_function() {
    outputs(include_bytes!("fixtures/value_held_over_a_call.luaubc"), |source| {
        assert!(source.contains("\t\tlocal v2 = v\n\t\tv2.field = callback(change)\n"), "{source}");
        assert!(source.contains("\t\tlocal v2 = v\n\t\tif callback(change) > v2 then return \"below\" end\n"), "{source}");
        assert_eq!(source.matches("\tinner() -- inferred equivalent call\n").count(), 1, "{source}");
        assert_eq!(source.matches("\treturn inner() -- inferred equivalent call\n").count(), 1, "{source}");
    });
}

/// `("-"):rep(n)` gives one value, so a backtick string can end with it.
#[test]
fn a_backtick_string_can_end_with_a_method_of_a_string() {
    outputs(include_bytes!("fixtures/methods_in_backtick_strings.luaubc"), |source| {
        assert!(source.contains(".title = `{list}\\n{(\"-\"):rep(#list)}`\n"), "{source}");
        assert!(source.contains(".total = (\"%s %d\"):format(list, (\"7\"):rep(count))\n"), "{source}");
        assert!(source.contains(":Reply(`{(\"=\"):rep(count)}`)\n"), "{source}");
        assert!(source.contains("\treturn `{list}: {(\".\"):rep(count)}`\n"), "{source}");
    });
}

/// A closure shares the variable a table is assigned to: Luau fills the table in
/// that variable just as well.
#[test]
fn a_shared_table_takes_the_entries_between_its_items() {
    outputs(include_bytes!("fixtures/entries_of_a_shared_table.luaubc"), |source| {
        let flat = source.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("{ [1] = size(), { 3, \"x\" }, [2] = 1, tail(1), tail(2) }"), "{source}");
        assert!(flat.contains("{ tail(1) + 1, { 0 }, [1] = size(), tail(2) }"), "{source}");
    });
}

/// Not `local _ = status == failure`; and `x == nil`, not `not (x ~= nil)`.
#[test]
fn an_if_with_nothing_in_it_is_still_one() {
    outputs(include_bytes!("fixtures/branches_without_a_body.luaubc"), |source| {
        assert!(!source.contains("local _ = "), "{source}");
        assert!(source.contains("\tif assetFetchStatus == Enum.AssetFetchStatus.Failure then\n\tend\n"), "{source}");
        assert!(source.contains("\t\tif v < 3 then\n\t\tend\n"), "{source}");
        assert!(source.contains(" = value.open == nil or value.open\n"), "{source}");
        // `not not flag` is a boolean, `flag` need not be one.
        assert!(source.contains("if flag then true else false"), "{source}");
        assert!(source.contains("if flag then value.other else false"), "{source}");
    });
}

/// A body that stores in the variable of
/// its loop, `return`s copied into the arms of a chain, a closure's variable
/// returned, a table tested by the `and` it is in, an arm that ends in a
/// `return` after jumping past its `else`, a condition on several lines.
#[test]
fn loop_variables_and_copied_returns_are_planned_as_regions() {
    const BYTECODE: &[u8] = include_bytes!("fixtures/loop_variables_and_returns.luaubc");
    let mut report = EngineReport::default();
    Request::new(BYTECODE, 1).execute_with_report(&mut report).unwrap();
    assert!(report.functions.iter().all(|row| row.path == "region"));
    outputs(BYTECODE, |source| {
        assert!(source.contains("\t\t\tv, item = item:await()\n\t\t\tif not v then\n\t\t\t\treturn item\n"), "{source}");
        assert!(source.contains("\telseif p == 3 then\n\t\tv = data.c\n\tend\n\treturn v\n"), "{source}");
        assert!(source.contains("\tend)\n\treturn connection\n"), "{source}");
        assert!(source.contains("\treturn p.name and { name = p.name } or nil\n"), "{source}");
        assert!(source.contains(" or not flag and state.written == written then\n\t\treturn\n"), "{source}");
    });
}

/// `local _, _ = pcall(f)` and `local part, _, _ = ray(list)` name results
/// nothing reads. `Vector3.new(1, 2, 3)` alone would look like a call that
/// does something; the older path drops what nothing reads already.
#[test]
fn results_nothing_reads_have_no_name() {
    outputs(include_bytes!("fixtures/loop_variables_and_returns.luaubc"), |source| {
        assert!(source.contains("\tpcall(callback, p)\n\tlocal success = pcall(callback)\n\tlocal result = callback(p)\n\tcallback(1)\n"), "{source}");
    });
    let job = Request::new(include_bytes!("fixtures/loop_variables_and_returns.luaubc"), 1);
    let source = job.execute().unwrap().source;
    assert!(source.contains("\tlocal _ = Vector3.new(1, p.x, 3)\n"), "{source}");
}

/// On one line everything looks like a copy of a helper. A hash part for keys
/// that are no names still tells `c = { [2] = a }` from stores into `c = {}`.
#[test]
fn a_constructor_on_the_only_line_stays_whole() {
    outputs(include_bytes!("fixtures/minified_open_cells.luaubc"), |source| {
        assert!(source.contains("\t\t\t\tv3 = { [2] = p, [3] = key }\n\t\t\t\tv2[key] = v3\n"), "{source}");
    });
}


/// Locals of a `do` block are out of scope at its end, and Luau gives their
/// registers to the items of the list below: those are no stores into the
/// locals.
#[test]
fn items_in_the_registers_of_ended_locals_stay_in_their_list() {
    let source = Request::new(include_bytes!("fixtures/list_after_a_scoped_local.luaubc"), 1)
        .execute()
        .unwrap_or_else(|failure| panic!("{}", failure.message))
        .source;
    assert!(source.contains(" = {\n\t0,\n\t1,\n\t2,\n"), "{source}");
    assert!(source.contains("\tfn(7, 8, 9),\n}\n"), "{source}");
}

/// Luau builds a table in a register of its own and moves it to a variable a
/// closure shares once it is filled. The older path, which takes `-g2`, made
/// them one variable from the start: the stores that run code came after the
/// variable held the table, and the list could not be proved. No output.
#[test]
fn a_table_for_a_shared_variable_is_filled_before_it_goes_there() {
    outputs(include_bytes!("fixtures/table_for_a_shared_variable.luaubc"), |source| {
        assert!(source.contains(", [2] = 1, tail(1), tail(2) }\n"), "{source}");
    });
}

/// A body that always leaves never reaches the step of its loop, and a
/// variable of the loop a closure shares is returned after its cell closes:
/// `return x` closes the cell and then reads the register.
#[test]
fn a_loop_that_returns_its_shared_variable_is_one_region() {
    const BYTECODE: &[u8] = include_bytes!("fixtures/loop_returning_its_variable.luaubc");
    let mut report = EngineReport::default();
    let source = Request::new(BYTECODE, 1).execute_with_report(&mut report).unwrap().source;
    assert!(report.functions.iter().all(|row| row.path == "region"), "{source}");
    assert!(source.contains("\t\titem = item:await()\n\t\treturn item\n\tend\n"), "{source}");
    assert!(source.contains("\t\titem = 1\n\t\treturn item\n"), "{source}");
    // The older path, which takes `-g2`, proved no cell for the `return`.
    outputs(BYTECODE, |source| assert!(source.contains(" = item:await()\n\t\treturn item\n"), "{source}"));
}

/// Native code records where the variables of a copied function are, but not
/// their names: its parameters were taken for variables of the caller, and one
/// in an `and` takes a flag to say. Compiled with `-O2 -g1 -t1`.
#[test]
fn arguments_of_a_copy_in_native_code_are_no_variables() {
    outputs(include_bytes!("fixtures/arguments_of_native_copies.luaubc"), |source| {
        assert!(source.contains(" = pretty and \"\\n\" .. indent(data.char, data.size, data.depth) or \"\" -- inferred equivalent call\n"), "{source}");
        assert!(source.contains("\tlocal size: number = data.size\n"), "{source}");
        assert!(!source.contains("local char") && !source.contains("local depth"), "{source}");
    });
}

/// A variable that every arm stores once and only the `return` below reads.
#[test]
fn a_value_carried_to_the_return_is_returned_where_it_is_made() {
    outputs(include_bytes!("fixtures/boolean_choice.luaubc"), |source| {
        assert!(source.contains(" then\n\t\treturn value == value2\n\tend\n\treturn false\nend"), "{source}");
        assert!(!source.contains("local v\n"), "{source}");
    });
}

/// `upvalue_beside_a_chosen_value`: `kept` says the same wherever it is written,
/// so a jump to the shared `return` may write it.
#[test]
fn a_return_that_is_jumped_to_may_have_an_upvalue() {
    let bytecode = include_bytes!("fixtures/upvalue_beside_a_chosen_value.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\t\tif v then\n\t\t\treturn result, v\n\t\tend\n"), "{source}");
}
