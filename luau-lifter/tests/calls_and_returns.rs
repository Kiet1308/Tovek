//! What stands in the frame of a call stays there, and a `return` the compiler
//! copied is written once.
//!
//! Each `fixtures/<name>.luau` was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false <name>.luau`, without
//! `--fflags=false` for `key_read_before_a_call`.

use luau_lifter::{Request, engine::Engine};

/// What each engine makes of `bytecode` has to pass `check`.
fn outputs(bytecode: &[u8], check: impl Fn(&str)) {
    for engine in [Engine::Adaptive, Engine::General] {
        let mut job = Request::new(bytecode, 1);
        job.settings.engine = engine;
        check(&job.execute().unwrap_or_else(|failure| panic!("{engine:?}: {}", failure.message)).source);
    }
}

/// `local v3 = { [Type] = value }` and `setmetatable(v3, meta)`, once even with
/// `local render = render` above it.
#[test]
fn a_table_of_computed_keys_stands_in_its_call() {
    outputs(include_bytes!("fixtures/tables_in_calls.luaubc"), |source| {
        assert!(source.contains("\treturn setmetatable({\n\t\t[Kinds] = Kinds.Binding,\n\t\t[named] = v2,\n\t}, v), v2.get\n"), "{source}");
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
        assert!(source.contains("\treturn p, if p == nil then \"missing\" else \"present\"\n"), "{source}");
    });
}

/// `v + (if p then 0 else bump())` reads `v` before `bump` stores into it.
#[test]
fn a_variable_read_after_a_call_is_not_read_before_it() {
    outputs(include_bytes!("fixtures/reads_before_a_call.luaubc"), |source| {
        assert!(source.contains("local v2 = if p then 0 else bump()") && source.contains("\treturn v + v2\n"), "{source}");
    });
}

/// `v2[v] = invoke(change)` reads `v` first only in a function of its own: where
/// Luau puts that code in place of the call, it reads the key after `invoke`.
#[test]
fn a_key_read_before_a_call_stays_in_its_local_in_an_inlined_function() {
    outputs(include_bytes!("fixtures/key_read_before_a_call.luaubc"), |source| {
        assert_eq!(source.matches("local v3 = v\n").count(), 1, "{source}");
        assert_eq!(source.matches("v2[v3] = invoke(change)\n").count(), 1, "{source}");
        assert_ne!(source.contains("\tinner() --"), source.contains("\t\tv2[v] = invoke(change)\n"), "{source}");
    });
}

/// A closure shares the variable a table is assigned to: Luau fills the table in
/// that variable just as well.
#[test]
fn a_shared_table_takes_the_entries_between_its_items() {
    outputs(include_bytes!("fixtures/entries_of_a_shared_table.luaubc"), |source| {
        let flat = source.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("{ [1] = size(), { 3, \"x\" }, [2] = 1, tail(1), tail(2), }"), "{source}");
        assert!(flat.contains("{ tail(1) + 1, { 0 }, [1] = size(), tail(2), }"), "{source}");
    });
}
