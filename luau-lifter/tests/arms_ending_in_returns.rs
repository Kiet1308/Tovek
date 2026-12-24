//! Luau writes a `return` where an arm would jump to one, and sends a test
//! straight to the last `return` that gives the same. The arm of the inner test
//! ends in front of a `return` of another kind, and the outer test may not end
//! in there with it: the two would cross, and a flag had to keep them apart.
//!
//! The accompanying source was compiled with `luau-compile --binary
//! --fflags=true`, `-O2 -g2` and, stripped, `-O1 -g0`.

const SOURCE: &str = include_str!("fixtures/arms_ending_in_returns.luau");

#[test]
fn arms_that_end_in_returns_are_written_as_they_were() {
    let source = luau_lifter::decompile_bytecode(include_bytes!("fixtures/arms_ending_in_returns.luaubc"), 1);
    let wanted = SOURCE.replace("\r\n", "\n");
    // A lone `else return` is a guard.
    let both = "\tif p then\n\t\tif q() then\n\t\t\tprint(p)\n\t\t\treturn\n\t\tend\n\telse\n\t\treturn\n\tend\n\treturn r\n";
    assert!(wanted.contains(both));
    let guard = "\tif not p then\n\t\treturn\n\tend\n\n\tif q() then\n\t\tprint(p)\n\t\treturn\n\tend\n\n\treturn r\n";
    assert_eq!(source.trim_end(), wanted.replace(both, guard).trim_end());
}

#[test]
fn without_lines_no_flag_is_made_up_for_them() {
    let source = luau_lifter::decompile_bytecode(include_bytes!("fixtures/arms_ending_in_returns_stripped.luaubc"), 1);
    assert!(!source.contains("= true"), "{source}");
    let shared = "\t\tif callback() then\n\t\t\tprint(p)\n\t\telse\n\t\t\treturn p\n\t\tend\n\tend\nend\n";
    assert_eq!(source.matches(shared).count(), 2, "{source}");
}
