//! At -O2 Luau gives a builtin that takes one number one value of its
//! argument, whether the source parenthesized the call or not: `math.abs(
//! a:Dot(b))` compiles to the code of `math.abs((a:Dot(b)))`. Roblox compiles
//! at -O2, and the game corpus read `math.rad((..))` and the like about 3,600
//! times, parentheses no source had. Given no value such a builtin raises
//! either way, and it drops any more, so where the standard libraries stand
//! the parentheses say nothing and go. They stay where they tell: `tostring`
//! and `type` take no value for other than `nil`, `math.max` takes every
//! value there is.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary --fflags=false -O2 -g1`.

#[test]
fn a_builtin_taking_numbers_needs_no_parentheses_around_the_last() {
    let bytecode = include_bytes!("fixtures/number_builtin_arguments.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles");
    assert!(source.contains("math.abs(instance.RightVector:Dot(p)) * half(instance.Size.X)"), "{source}");
    assert!(source.contains("= math.rad(instance:GetAttribute(\"Angle\"))\n"), "{source}");
    assert!(source.contains("= math.clamp(value, 0, object:Limit())\n"), "{source}");
    for kept in ["tostring((object:First()))", "type((object:First()))", "math.max((object:Sizes()))"] {
        assert!(source.contains(kept), "{kept}\n{source}");
    }
}
