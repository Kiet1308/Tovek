//! A helper calling `debug.traceback` is never rebuilt from its copies.
//!
//! The fixture `traceback_helper.luau` was compiled with `luau-compile
//! --binary -O2 -g1 --fflags=false`: Luau inlines `stamp` into `run` and into
//! the main chunk, so the trace taken there lists no `stamp` frame. Rebuilt
//! as `stamp(x)`, the trace gained that frame, and the program printed one
//! more line count than the bytecode (checked on the VM at -O2 -g1/-g2: 14/18
//! before). The trace lists every frame, as `debug.info` reads one, so the
//! frame gate refuses the helper. (An error handler, `xpcall(f,
//! debug.traceback)`, traces an error, a diagnostic like the position
//! `error` prefixes, and closes nothing.)

use luau_lifter::{DecompileOptions, try_decompile_bytecode_artifact_with_diagnostics};

const BYTECODE: &[u8] = include_bytes!("fixtures/traceback_helper.luaubc");

#[test]
fn copies_of_a_tracing_helper_stay_written_out() {
    let source = try_decompile_bytecode_artifact_with_diagnostics(BYTECODE, 1, None, DecompileOptions::default())
        .expect("decompiles")
        .source;
    assert!(source.contains("debug.traceback"), "{source}");
    assert!(!source.contains("inferred equivalent call"), "{source}");
}

/// `repeat s += 1 until debug.info(s, "s") ~= debug.info(1, "s")` only finds
/// the first frame of another script for `error` to blame, also from within
/// `if warn then error(msg, s) else print(msg) end`: a helper adds a frame of
/// this script, which the scan passes, so the module still rebuilds calls.
#[test]
fn a_frame_scan_blaming_within_a_branch_keeps_calls_rebuilt() {
    const SCAN: &[u8] = include_bytes!("fixtures/frame_scan_blame.luaubc");
    let source = try_decompile_bytecode_artifact_with_diagnostics(SCAN, 1, None, DecompileOptions::default())
        .expect("decompiles")
        .source;
    assert!(source.contains("scale(vector, 2) + scale(vector2, 3)"), "{source}");
}
