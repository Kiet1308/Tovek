//! `local before = f f = function() return before() end` calls the function
//! `f` held, never itself.
//!
//! The accompanying source was compiled with `luau-compile --binary -O2 -g1`.

use std::process::Command;

#[test]
fn a_function_replacing_a_variable_keeps_the_value_it_copied() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/closure_over_the_value_before.luaubc");
    for engine in ["adaptive", "general"] {
        let run = Command::new(env!("CARGO_BIN_EXE_luau-lifter"))
            .args([fixture, "--engine", engine])
            .output()
            .unwrap();
        let source = String::from_utf8_lossy(&run.stdout).into_owned();
        assert!(run.status.success(), "{engine}: {}", String::from_utf8_lossy(&run.stderr));
        // What the function calls last is not the function.
        let body = &source[source.find("(...)\n").expect("the function")..];
        let called = body.split("return ").nth(2).and_then(|call| call.split('(').next()).expect("the call");
        for itself in [format!("local function {called}("), format!("\t{called} = function(")] {
            assert!(!source.contains(&itself), "{engine}: {source}");
        }
        // One that does name itself still does.
        assert!(source.contains(" + 1)"), "{engine}: {source}");
    }
}
