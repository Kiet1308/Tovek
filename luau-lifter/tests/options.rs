//! What each option bit does to the fixtures as a whole: nothing, the same as
//! another one, or something.

use luau_lifter::{
    ASSUME_NO_NAN, ASSUME_STANDARD_LIBRARIES, COMPACT_STYLE, DONT_REUSE_VAR, EngineOptions, NO_DEINLINE,
    NO_LIBRARY_NAMES, NO_SYNTH_HELPERS, PRESERVE_BUILTIN_ARITY, STRICT_NO_SYNTHETIC_CONTROL, SYNTHESIZE_ARITHMETIC_LOOPS,
    engine::{FORCE_GENERAL_CFG, PRESERVE_CALL_FRAMES, RELAX_CALL_FRAMES},
    try_decompile_bytecode_with_settings,
};

/// The programs with these bits set, the refusals among them.
fn all(bits: u32) -> Vec<(std::path::PathBuf, Result<String, String>)> {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let settings = EngineOptions::from_flag_bits(bits).expect("bits that go together");
    let paths = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut paths: Vec<_> = paths.filter(|path| path.extension().is_some_and(|kind| kind == "luaubc")).collect();
    paths.sort();
    let run = |path: std::path::PathBuf| {
        let done = try_decompile_bytecode_with_settings(&std::fs::read(&path).unwrap(), 1, None, settings);
        (path, done)
    };
    paths.into_iter().map(run).collect()
}

/// A thread keeps its storage from script to script.
#[test]
fn a_script_comes_out_the_same_whatever_came_before_it() {
    for (path, done) in all(0) {
        let bytes = std::fs::read(&path).unwrap();
        let alone = std::thread::spawn(move || try_decompile_bytecode_with_settings(&bytes, 1, None, EngineOptions::default()));
        assert_eq!(alone.join().unwrap(), done, "{}", path.display());
    }
}

#[test]
fn every_option_bit_does_what_it_says_or_nothing() {
    let plain = all(0);
    assert!(plain.iter().filter(|(_, done)| done.is_ok()).count() > 200);
    // Accepted for those who still send them. The libraries are standard anyway.
    for ignored in [
        NO_SYNTH_HELPERS,
        STRICT_NO_SYNTHETIC_CONTROL,
        SYNTHESIZE_ARITHMETIC_LOOPS,
        FORCE_GENERAL_CFG,
        ASSUME_STANDARD_LIBRARIES,
    ] {
        assert_eq!(all(ignored), plain, "bit {ignored}");
    }
    // A call that is put back is a frame that was not there.
    let copied = all(NO_DEINLINE);
    assert_eq!(all(PRESERVE_CALL_FRAMES), copied);
    // The VM itself had copied those of `guarded_calls`, and they are in its code.
    let by_compiler = copied.iter().filter(|(path, _)| !path.to_string_lossy().contains("guarded_calls"));
    assert!(by_compiler.flat_map(|(_, done)| done).all(|source| !source.contains("inferred")));
    for used in
        [DONT_REUSE_VAR, ASSUME_NO_NAN, COMPACT_STYLE, NO_DEINLINE, NO_LIBRARY_NAMES, PRESERVE_BUILTIN_ARITY, RELAX_CALL_FRAMES]
    {
        assert_ne!(all(used), plain, "bit {used}");
    }
}
