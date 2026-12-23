//! A call put back takes its arguments along. One of them can be made from
//! another (`mix(high, low, 0, bit32.rshift(high, 1))`, where `high` is itself a
//! parameter of a function that was copied around the call): each is read before
//! anything stands in its place.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary --fflags=false -O2 -g1`.

#[test]
fn an_argument_made_from_another_reads_that_one() {
    let bytecode = include_bytes!("fixtures/argument_read_after_its_copy.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles");
    // Never the function the call is of.
    assert!(!source.contains("bit32.rshift(mix"), "{source}");
    // The two calls written in `fold` are calls again, and so is the one inside
    // the copy of `through`: it shifts what `fold` holds, not a copy of that.
    assert_eq!(source.matches("p, p2 = mix(p, p2, 0, bit32.rshift(p, 1)) -- inferred equivalent call\n").count(), 3, "{source}");
    assert!(!source.contains("local v = p"), "{source}");
}
