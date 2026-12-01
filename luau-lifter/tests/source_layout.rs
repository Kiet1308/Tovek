//! With line info, a script prints laid out as its source: blank lines, the
//! rows of a table, arguments and methods on lines of their own, and
//! statement bodies on their header's line.
//!
//! The accompanying source was compiled with `luau-compile --binary -O1 -g2`.

const BYTECODE: &[u8] = include_bytes!("fixtures/source_layout.luaubc");

#[test]
fn output_is_laid_out_as_the_source() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    let expected = include_str!("fixtures/source_layout.luau").replace('\r', "");
    assert_eq!(source.trim_end(), expected.trim_end());
}
