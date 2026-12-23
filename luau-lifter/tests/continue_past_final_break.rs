//! `while true do ... if c then continue end ... if done() then break end end`:
//! the `continue` goes round again without calling `done()`. Written as `repeat ...
//! until done()` it would call it once more on every skipped item.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g1`.

#[test]
fn a_continue_that_skips_the_test_keeps_the_loop_a_while() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        include_bytes!("fixtures/continue_past_final_break.luaubc"), 1, None, Default::default(),
    )
    .expect("fixture decompiles");
    assert!(!source.contains("until"), "{source}");
    assert!(source.contains("while true do"), "{source}");
    assert!(source.contains("continue"), "{source}");
}
