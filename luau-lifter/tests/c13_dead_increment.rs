//! A self-update nothing reads is no variable of its own.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g0 --fflags=false dead_self_update.luau`.
//! The last increment on a branch is dead (nothing reads it, no loop phi
//! rescues it), so out-of-SSA left it a class of its own and it printed as
//! `local _ = count + 1`, hiding the source `count += 1`. The same shape was
//! found in a real dump (SkyGarden `MeteorShower`). Counting on for nobody
//! says nothing, so only the increment the test below reads is left.

const BYTECODE: &[u8] = include_bytes!("fixtures/dead_self_update.luaubc");

#[test]
fn a_dead_self_update_is_no_throwaway_local() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(!source.contains("local _ ="), "a dead increment became a throwaway local:\n{source}");
    assert!(source.contains("\t\t\tcount += 1\n\t\tend\n\n\t\tif count == 0 then\n"), "{source}");
    assert_eq!(source.matches("count").count(), 3, "{source}");
}
