//! Folded library constants read as the library wrote them, unless the caller
//! says that any library may be another one.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g0 --fflags=false --vector-lib=vector
//! --vector-ctor=create library_constants.luau`, which folds `math.pi`,
//! `math.huge` and the vector constructor into constants.

use luau_lifter::{EngineOptions, Libraries, Request, try_decompile_bytecode_with_options};

const BYTECODE: &[u8] = include_bytes!("fixtures/library_constants.luaubc");

/// `folded_angles.luau`, compiled the same way, then encoded as a Roblox client
/// encodes it (`scripts/roblox_opcodes.py`).
#[test]
fn bytecode_from_roblox_reads_as_the_library_wrote_it() {
    let bytecode = include_bytes!("fixtures/folded_angles.luaubc");
    let source = try_decompile_bytecode_with_options(bytecode, 203, None, Default::default()).unwrap();
    for spelled in ["math.rad(90)", "math.rad(-22.5)", "math.huge", "2 * math.pi", "math.pi / 180", "-math.pi", "math.rad(45), 1.57"] {
        assert!(source.contains(spelled), "{spelled} missing:\n{source}");
    }
    let mut job = Request::new(bytecode, 203);
    job.settings = EngineOptions::default().with_libraries(Libraries::Replaceable);
    let exact = job.execute().unwrap().source;
    assert!(exact.contains("1e999") && !exact.contains("math.pi"), "{exact}");
}

#[test]
fn exact_output_never_reads_the_environment_for_a_constant() {
    let mut job = Request::new(BYTECODE, 1);
    job.settings = EngineOptions::default().with_libraries(Libraries::Replaceable);
    let exact = job.execute().unwrap().source;
    assert!(exact.contains("3.141592653589793 * "), "{exact}");
    assert!(exact.contains("1e999") && !exact.contains("math.") && !exact.contains("Vector3"), "{exact}");
}

#[test]
fn standard_libraries_spell_folded_constants() {
    let friendly = try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default()).unwrap();
    // Outside of Roblox the constructor of the chunk is that of its library.
    assert!(friendly.contains("return math.pi * "), "{friendly}");
    assert!(friendly.contains(", math.huge, vector.create(1, 2, 3)\n"), "{friendly}");
}
