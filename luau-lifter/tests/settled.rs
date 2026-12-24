//! Tests whose answer the code gives itself, and loops that only ask a number
//! which arm comes next. `settled_tests` and `states_in_a_row` compiled with
//! `luau-compile --binary -g1`, `-O0` and `-O1`.

use luau_lifter::engine::Request;

fn output(bytecode: &[u8]) -> String {
    Request::new(bytecode, 1).execute().unwrap_or_else(|failure| panic!("{}", failure.message)).source
}

#[test]
fn what_never_runs_goes_with_the_test_that_says_so() {
    let source = output(include_bytes!("fixtures/settled_tests_O0.luaubc"));
    // The constants come from the function around this one.
    let log = "local function log(p)\n\t-- never runs, left out: report(\"[debug]\", ..), warn(\"loud\", ..)\n\treport(\"info\", p)\n";
    assert!(source.contains(log), "{source}");
    let constants = "\t-- never runs, left out: report(\"both\"), report(..), report(\"greater\")\n\treport(\"once\")\n";
    assert!(source.contains(constants), "{source}");
    // A constant that is a value is no question.
    assert!(source.contains("\treturn if a then 1 else 2, b and \"yes\" or \"no\"\n"), "{source}");
    let fast = output(include_bytes!("fixtures/settled_tests_O1.luaubc"));
    for source in [source, fast] {
        assert!(source.contains("\tif flag then\n\t\treport(\"one\")\n\tend\n\n\tif p == 1 then\n\t\treport(\"two\")\n\tend\n"), "{source}");
        assert!(source.contains("\treturn not a and \"none\" or b and \"both\" or \"one\"\n"), "{source}");
    }
}

/// It says nothing new, but nothing goes with it: the source has it.
#[test]
fn a_test_that_only_repeats_another_one_stays() {
    let source = output(include_bytes!("fixtures/settled_tests_O1.luaubc"));
    assert!(source.contains("\twhile flag do\n\t\tp -= 1\n"), "{source}");
    assert!(source.contains("\treturn flag and p\n"), "{source}");
}

#[test]
fn the_arms_of_a_machine_follow_each_other() {
    for bytecode in [&include_bytes!("fixtures/states_in_a_row_O0.luaubc")[..], include_bytes!("fixtures/states_in_a_row_O1.luaubc")] {
        let source = output(bytecode);
        let turns = "\tlocal sum = 0\n\tlocal count = 1\n\twhile count <= x do\n\t\tsum += count\n\t\tcount += 1\n\tend\n\n\treport(\"done\", sum)\n";
        assert!(source.contains(turns), "{source}");
        assert!(source.contains("\t-- never runs, left out: report(\"junk\")\n"), "{source}");
        let halves = "\tif p > 3 then\n\t\treport(\"large\")\n\t\treport(\"skip\")\n\telse\n\t\treport(\"tiny\")\n\t\tp += #list\n\tend\n\n\treport(\"end\", p)\n";
        assert!(source.contains(halves), "{source}");
        assert!(source.contains("\tif p > 3 then\n\t\treport(\"big\")\n\telse\n\t\treport(\"small\")\n\tend\n\n\treport(\"last\", p)\n"), "{source}");
        let leaves = "\t\tlocal count2 = 0\n\t\twhile count2 < p2 do\n\t\t\tcount2 += 1\n\t\t\tif count * count2 == 6 then\n\t\t\t\treport(\"six\", count, count2)\n\t\t\t\treturn count\n\t\t\tend\n\t\tend\n\n\t\treport(\"turn\", count)\n\tuntil count == p2\n";
        assert!(source.contains(leaves), "{source}");
        assert!(source.contains("\t\t\tif p < 0 then\n\t\t\t\treport(\"below\")\n\t\t\t\tbreak\n\t\t\tend\n\n\t\t\tp -= 1\n"), "{source}");
        assert!(source.contains("\tend\n\n\treport(\"either\", p2)\n\treturn p\n"), "{source}");
        // Each number is worked out from the last one.
        assert!(source.contains("\treport(\"one\")\n\n\trepeat\n\t\treport(\"two\", p)\n\t\tp -= 1\n\tuntil not (p > 0)\n"), "{source}");
    }
}

/// Texts tell a reader what a state is, and what stands between the loop and its
/// tests would have to stand there for every state.
#[test]
fn a_machine_that_says_something_stays_one() {
    let source = output(include_bytes!("fixtures/states_in_a_row_O1.luaubc"));
    assert!(source.contains("\twhile kind ~= \"stop\" do\n\t\tif kind == \"start\" then\n"), "{source}");
    assert!(source.contains("\t\telseif v == 1 and char == \" \" then\n\t\t\tv = 0\n"), "{source}");
}

/// `settled_corners`: a call that is put back begins where the test of an upvalue
/// would stand, and behind a machine without an end a test that has an answer
/// leads to one place.
#[test]
fn what_looks_like_a_test_may_be_none() {
    let source = output(include_bytes!("fixtures/settled_corners_O2.luaubc"));
    assert!(source.contains("\t\treport((log(1))) -- inferred equivalent call\n"), "{source}");
    let source = output(include_bytes!("fixtures/settled_corners_O1.luaubc"));
    assert!(source.contains("\t\twhile true do\n\t\t\tif v ~= 3 and v == 1 then\n\t\t\t\tv = 5\n"), "{source}");
}

/// `settled_ends`: a loop with one turn is none, and one without an end may be
/// the last thing in a function.
#[test]
fn a_loop_whose_test_goes_keeps_no_jump_back() {
    for bytecode in [&include_bytes!("fixtures/settled_ends_O0.luaubc")[..], include_bytes!("fixtures/settled_ends_O1.luaubc")] {
        let source = output(bytecode);
        assert!(source.contains("\tif p then\n\t\treport(v, p)\n\tend\n\treturn dict[v]\nend\n"), "{source}");
        assert!(source.contains("\twhile true do\n\t\treport(\"again\", p)\n\tend\nend\n"), "{source}");
        assert!(source.contains("\treturn if ready then 1 elseif ready then other else 1\n"), "{source}");
    }
}

/// `states_of_a_tree`: no arm leaves the number as it was, and the tests cut the
/// numbers in halves.
#[test]
fn a_machine_searched_like_a_tree_is_unfolded_too() {
    for bytecode in [&include_bytes!("fixtures/states_of_a_tree_O0.luaubc")[..], include_bytes!("fixtures/states_of_a_tree_O1.luaubc")] {
        let source = output(bytecode);
        assert!(source.contains("\treport(\"first\", p)\n\n\treport(\"second\", p)\nend\n"), "{source}");
        assert!(source.contains("\trepeat\n\t\treport(\"more\", p)\n\t\tp += 1\n\tuntil p > 10\n\n\treport(\"last\", p)\n"), "{source}");
    }
}
