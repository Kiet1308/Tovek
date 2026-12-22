//! A call put back where its copy stood moves each argument to its slot of
//! the call. One argument can be made from another where that one stood
//! (`mix(high, low, 0, bit32.rshift(high, 1))`, with `high` a parameter of
//! the function the call was itself inlined from): moved, the first leaves
//! the function of the call in its old place, and the last argument read
//! that. The check that leaves such a copy alone counted the reads of an
//! instruction but not a MOVE out of the register, which is how the fallback
//! of a FASTCALL takes its operand. An EMI campaign found it (seed 301,
//! `murmur128_bit32` at -O2): `bit32.rshift` raised "number expected, got
//! function".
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
