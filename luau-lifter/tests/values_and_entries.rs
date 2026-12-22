//! Constructors, loops, calls and powers whose output did something else, or
//! was none at all.
//!
//! Each `fixtures/<name>.luau` was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O1 -g1 --fflags=false <name>.luau`, `-O0` for
//! `one_value_of_a_call`, `closed_before_the_loop_returns` and
//! `constant_over_a_waiting_copy`, `-O2` for `counting_down_to_zero`.

use luau_lifter::{Request, engine::Engine};

/// What each engine makes of `bytecode` has to pass `check`.
fn outputs(bytecode: &[u8], check: impl Fn(&str)) {
    for engine in [Engine::Adaptive, Engine::General] {
        let mut job = Request::new(bytecode, 1);
        job.settings.engine = engine;
        check(&job.execute().unwrap_or_else(|failure| panic!("{engine:?}: {}", failure.message)).source);
    }
}

/// "an open SETLIST without a proved native constructor": `[1] = 10` stands
/// between the list items, in a slot one of them fills.
#[test]
fn keyed_entries_stay_between_the_items_they_were_written_between() {
    outputs(include_bytes!("fixtures/entries_between_items.luaubc"), |source| {
        let flat = source.split_whitespace().collect::<Vec<_>>().join(" ");
        for table in [
            "{ 1, [1] = 10, { 5 }, fn(0, 1) }",
            "{ fn2(), k = 1, [\"\"] = tostring(fn2), [1] = 10, fn(0.5) }",
            "{ 1, 2, [10] = 5, 3, fn() }",
            "{ [1] = fn2(), { 3, \"x\" }, [2] = 1, fn(1), fn(2) }",
            "{ fn(1) + 1, { 0 }, [1] = fn2(), fn(2) }",
        ] {
            assert!(flat.contains(table), "{table} missing:\n{source}");
        }
        assert!(!source.contains("table.pack"), "{source}");
    });
}

/// `(true and two(5))` passes one value, `two(5)` as the last argument two.
#[test]
fn a_call_that_a_constant_chose_gives_one_value() {
    outputs(include_bytes!("fixtures/one_value_of_a_call.luaubc"), |source| {
        for last in ["5", "6", "7"] {
            for (at, _) in source.match_indices(&format!("two({last})")) {
                let before = &source[..at];
                assert!(["(", "and ", "or ", "then ", "else "].iter().any(|one| before.ends_with(one))
                    && !before.ends_with("print("), "{source}");
            }
        }
    });
}

/// "residual goto/label would be invalid Luau": the back edge of a loop whose
/// body begins with a jump goes where that jump does.
#[test]
fn a_loop_left_at_once_is_still_a_loop() {
    outputs(include_bytes!("fixtures/loop_left_at_once.luaubc"), |source| {
        assert_eq!(source.matches("for _ = 1, count do").count(), 2, "{source}");
        assert_eq!(source.matches(" in ").count(), 1, "{source}");
    });
}

/// The VM multiplied, the compiler folds with `pow`: one bit apart.
#[test]
fn a_power_the_vm_computed_keeps_its_last_bit() {
    outputs(include_bytes!("fixtures/computed_powers.luaubc"), |source| {
        // The variable is stored again, so the VM computes this one as well.
        assert!(source.contains("v = (-(v / math.pi)) ^ 3\n"), "{source}");
        // `sqrt(-0)`, and a power both make the same of.
        assert!(source.contains("v2 ^= 0.5\n") && source.contains("v3 ^= 3\n"), "{source}");
    });
}

/// `debug.info(f, "n")` tells `local f = function` from `local function f`.
#[test]
fn a_function_without_a_name_gets_none_where_names_are_read() {
    outputs(include_bytes!("fixtures/unnamed_functions.luaubc"), |source| {
        for line in ["local fn = function(_) end", ".field = function(_) end", "function v.named(_) end", "local function name("] {
            assert!(source.contains(line), "{line} missing:\n{source}");
        }
    });
}

/// `local total` of a loop body stood above the loop, one for all the functions
/// the loop makes: a `nil` nothing reads had its register before. So did the
/// step of a `for` loop (`step = 1` and `for i = 1, 3, step do`).
#[test]
fn a_variable_of_a_loop_body_is_new_on_every_turn() {
    outputs(include_bytes!("fixtures/closed_before_the_loop_returns.luaubc"), |source| {
        assert!(source.contains("\n\tlocal v2 = i * 2\n\tv[i] = function(p)\n\t\tv2 += p\n"), "{source}");
        assert_eq!(source.matches("for i = 1, 3 do\n").count(), 2, "{source}");
    });
}

/// `state, limit = "ready", 1e300`: the number went above a copy that was still
/// to be replaced, which then replaced the number.
#[test]
fn a_constant_moved_up_is_not_replaced_by_the_copy_below_it() {
    outputs(include_bytes!("fixtures/constant_over_a_waiting_copy.luaubc"), |source| {
        // What the constants decide is not said.
        assert!(source.contains("local v = \"ready\"\n") && source.contains("while count < 1 do\n"), "{source}");
        assert!(source.contains("local v2 = 1e300\n") && source.contains("shop, item, v2, owner)"), "{source}");
    });
}

/// `-i` of an unrolled `for i = 2, 0, -1` ends at `-0`, which no counter does.
#[test]
fn a_loop_rolled_up_again_counts_to_the_same_zero() {
    outputs(include_bytes!("fixtures/counting_down_to_zero.luaubc"), |source| {
        assert!(source.contains("print(\"step\", -0)"), "{source}");
        assert!(source.contains("for i = -2, -1 do\n\tprint(\"near\", i)\nend"), "{source}");
    });
}
