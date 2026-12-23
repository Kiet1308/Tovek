//! A last `count += 1` that nothing reads stores into `count` like the ones before
//! it, and is no `local _ = count + 1`. Counting on for nobody says nothing, so only
//! the increment that is read is left.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g0 --fflags=false dead_self_update.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/dead_self_update.luaubc");

#[test]
fn a_dead_self_update_is_no_throwaway_local() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(!source.contains("local _ ="), "a dead increment became a throwaway local:\n{source}");
    assert!(source.contains("\t\t\tcount += 1\n\t\tend\n\n\t\tif count == 0 then\n"), "{source}");
    assert_eq!(source.matches("count").count(), 3, "{source}");
}
