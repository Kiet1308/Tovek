//! Code no jump reaches has no values in the IR. The core's constructor
//! finder and copy webs indexed its ops anyway and panicked, which lost the
//! whole file (Blox Fruits CannonController, Pet Simulator 99 OverlayGallery).
//! See the fixture's source for how the bytecode was made.

#[test]
fn code_after_an_unconditional_return_is_no_panic() {
    let bytecode = include_bytes!("fixtures/unreachable_after_return.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("a function with unreachable code decompiles");
    assert!(source.contains("local function targetAdded("), "{source}");
    assert!(source.contains(".enabled"), "{source}");
}
