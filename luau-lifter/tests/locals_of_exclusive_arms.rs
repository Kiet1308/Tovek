//! Arms that each return a local of their own from one register, and variables
//! that change places. The fixture compiled with `luau-compile --binary -g0`,
//! `-O0` and `-O1`.

use luau_lifter::engine::Request;

fn outputs() -> [String; 2] {
    [
        &include_bytes!("fixtures/locals_of_exclusive_arms_O0.luaubc")[..],
        include_bytes!("fixtures/locals_of_exclusive_arms_O1.luaubc"),
    ].map(|bytecode| Request::new(bytecode, 1).execute().unwrap_or_else(|failure| panic!("{}", failure.message)).source)
}

/// What an arm reads twice is a variable, and one that nothing gave a value
/// above the arm is declared in it: the arms do not meet in one `return`.
#[test]
fn each_arm_returns_a_local_of_its_own() {
    for source in outputs() {
        let ladder = "\telseif p == 1 then\n\t\tlocal v = p2 * 2\n\t\twhile v > 10 do\n\t\t\tv -= 3\n\t\tend\n\n\t\treturn v\n\tend\n\n\tlocal v = p2 - 1\n";
        assert!(source.contains(ladder), "{source}");
        let lookup = "\telseif p == 2 then\n\t\treturn (report(\"two\", p2))\n\tend\n\n\treturn nil\n";
        assert!(source.contains(lookup), "{source}");
    }
}

#[test]
fn a_variable_from_above_the_arms_stays_one() {
    for source in outputs() {
        assert!(source.contains("\tlocal v = 0\n\n\tif p == 1 then\n\t\tv = p2 * 2\n"), "{source}");
        assert!(source.contains("\t\tv = p2 + 1\n\tend\n\n\treturn v\n"), "{source}");
    }
}

/// Also where one reader alone could do without the copy.
#[test]
fn variables_change_places_in_one_statement() {
    for source in outputs() {
        let swapped = "\tp, p2 = p2, p\n\treport(p, p2)\n\tp, p2, p3 = p3, p, p2\n\treturn p - p2, p, p3\n";
        assert!(source.contains(swapped), "{source}");
        assert!(source.contains("\t\tp, p2 = p2, p\n\t\tp += p2\n"), "{source}");
    }
}
