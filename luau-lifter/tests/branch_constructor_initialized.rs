//! A branch that stores a field which the constructor gives already keeps its
//! stores: the choice does not move into the constructor, where the key would
//! stand twice.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false branch_constructor_initialized.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/branch_constructor_initialized.luaubc");

#[test]
fn an_initialized_property_keeps_its_branch_stores() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    // The constructor's own `Value = p`, on one line or one per line.
    assert_eq!(source.matches(" Value = ").count() + source.matches("\tValue = ").count(), 1, "{source}");
    assert_eq!(source.matches(".Value = ").count(), 2, "{source}");
}
