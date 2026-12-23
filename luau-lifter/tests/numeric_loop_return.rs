//! A value returned from inside a counting loop of a copied function leaves through a
//! jump past the rest of it, and a `break` ends in that rest. The register of the
//! result is that of the counter, which the code behind the loop reads.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false numeric_loop_return.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/numeric_loop_return.luaubc");

#[test]
fn numeric_loop_returns_structure_and_rebuild() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(!source.contains("goto"), "{source}");
    for call in ["= indexOf(", "= lastIndexOf(", "= firstOver(", "= indexOrCount(", "if contains(", "classify(list, p), classify(list, p2)"] {
        assert!(source.contains(call), "{call} not rebuilt:\n{source}");
    }
}

/// Built with `luau-compile --binary -O1 -g0`: the variable of the loop and the
/// value behind the loop are in one register where they are returned, but no
/// jump takes the variable out of its loop.
#[test]
fn a_loop_variable_is_returned_inside_the_loop() {
    let bytecode = include_bytes!("fixtures/loop_variable_returned.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\t\tprint(i)\n\t\treturn i\n\tend\n"), "{source}");
    assert!(source.contains("\n\treturn math\nend\n"), "{source}");
}
