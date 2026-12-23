//! `a, b = b, a` where `a` is shared with a closure, in a loop beside a copied
//! function that reads it: `b` is not the same variable as `a`, though it held its
//! value once.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false cell_swap_beside_copy.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/cell_swap_beside_copy.luaubc");

#[test]
fn cell_swap_keeps_both_variables() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    let self_assignment = source.lines().map(str::trim).find(|line| {
        line.split_once(" = ").is_some_and(|(left, right)| left == right && !left.contains(' '))
    });
    assert!(self_assignment.is_none(), "{source}");
}
