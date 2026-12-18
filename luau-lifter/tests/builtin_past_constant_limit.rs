//! A function with over 1023 constants cannot name `math.floor` in one import
//! once `floor` sits past that index: Luau imports `math` and reads `floor`
//! off it. The builtin check read the import alone, took the call to name
//! another function and refused the file (seen in Fisch and RIVALS scripts).
//!
//! The accompanying source was compiled with `luau-compile --binary -O2 -g1`.

#[test]
fn a_builtin_reached_through_a_split_import_is_its_own() {
    let bytecode = include_bytes!("fixtures/builtin_past_constant_limit.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the split import names math.floor");
    assert!(source.contains("math.floor(x)") || source.contains("math.floor(p"), "{source}");
}
