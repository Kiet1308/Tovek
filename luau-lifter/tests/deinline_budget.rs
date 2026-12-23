//! 300 copies of 30 functions, and every call comes back: no limit on the search is
//! reached by the size of a script alone.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_budget.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_budget.luaubc");

#[test]
fn every_site_of_a_large_module_is_reconstructed() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    let calls = source
        .lines()
        .filter(|line| line.trim_start().starts_with("apply") && line.contains("(list["))
        .count();
    assert_eq!(calls, 300, "{source}");
}
