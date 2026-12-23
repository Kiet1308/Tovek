//! The same for a function that is called as a statement: its argument may run code,
//! be a variable that closures share, or be a value that is stored through another
//! one (`part.Size = point / 2`).
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_first_read_statement.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_first_read_statement.luaubc");

#[test]
fn statement_helpers_take_a_first_read_argument() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    // Rebuilt where the source called it, the first value it returns.
    assert!(source.contains("return sCurve(toCurveSpace(math.abs("), "{source}");
    assert!(source.contains("syncTo(sum) --"), "{source}");
    assert!(source.contains("keep(Vector2.new("), "{source}");
}
