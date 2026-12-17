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

/// Compiled with `-O1 -g1`. Both functions return where the first arm ends.
#[test]
fn an_else_on_the_line_of_its_if_is_no_early_return() {
    let bytecode = include_bytes!("fixtures/else_on_one_line.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("fixture decompiles");
    assert_eq!(source.matches("\telse\n").count(), 1, "{source}");
    assert_eq!(source.matches("\t\treturn\n").count(), 1, "{source}");
    assert!(source.contains(":writeX(v, p)\n\telse\n"), "{source}");
}
