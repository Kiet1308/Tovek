//! Luau drops a branch that is never taken, but keeps the functions in it.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g1 --fflags=false functions_nothing_creates.luau`.

#[test]
fn functions_of_a_dropped_branch_stand_behind_the_script() {
    let source = luau_lifter::decompile_bytecode(include_bytes!("fixtures/functions_nothing_creates.luaubc"), 1);
    let lost = "
-- Functions the bytecode holds but nothing creates:
do
\tlocal v, v2 -- captured from code that is gone
\tlocal function report(p)
\t\tprint(p, v.name, v2)
\t\tv2 = 0
\tend

\tlocal v3, v4 -- captured from code that is gone
\tlocal function unused(p)
\t\tprint(p, v3.name, v4)
\t\tv4 = 0

\t\tv3.changed(p)
\tend
end

return {
";
    assert!(source.contains(lost), "{source}");
    // The code of the other one is in the script already.
    assert_eq!(source.matches(":sub(1, 8)").count(), 1, "{source}");
}
