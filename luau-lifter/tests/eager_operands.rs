//! `local free = f() return on and free` calls `f` whatever `on` is.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g0 --fflags=false eager_operands.luau`, and -g1.

use luau_lifter::Request;

#[test]
fn a_call_before_an_and_or_an_or_stays_before_it() {
    for bytecode in [&include_bytes!("fixtures/eager_operands_g0.luaubc")[..], include_bytes!("fixtures/eager_operands_g1.luaubc")] {
        let source = Request::new(bytecode, 1).execute().expect("fixture decompiles").source;
        assert_eq!(source.matches(":Access(true)\n").count(), 2, "{source}");
        for line in source.lines().filter(|line| line.contains(":Access(true)")) {
            assert!(line.starts_with("\tlocal ") && !line.contains(" and ") && !line.contains(" or "), "{source}");
        }
    }
}
