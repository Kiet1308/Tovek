//! Values that are read before a call which changes them. Compiled as the
//! input was, the text reads them in the same order.
//!
//! Rebuild from docs/failure_fixtures/{fastcall_fallback_prefix_write,
//! semantic_roundtrip/incoming_operand_read_timing}.luau with luau-compile
//! --binary -O1 -g0 --fflags=false --vector-lib=vector --vector-ctor=create.

use crate::reports::traced;
use luau_lifter::{Libraries, Request, engine::Engine};

const PREFIX: &[u8] = include_bytes!("fixtures/fastcall_fallback_prefix_write_O1g0.luaubc");
const OPERANDS: &[u8] = include_bytes!("fixtures/incoming_operand_read_timing_O1g0.luaubc");

fn source(bytes: &[u8], engine: Engine, libraries: Libraries) -> String {
    let mut job = Request::new(bytes, 1);
    job.settings = job.settings.with_libraries(libraries);
    job.settings.engine = engine;
    let (source, trace, _) = traced(job);
    // No variable holds a value that no register of the bytecode has.
    assert_eq!(trace["summary"]["introduced"], 0);
    source
}

/// The callee is a library function, which nobody sees read before or after
/// the argument.
#[test]
fn an_argument_that_changes_a_capture_goes_into_its_call() {
    for engine in [Engine::General, Engine::Adaptive] {
        for libraries in [Libraries::Compatibility, Libraries::Replaceable, Libraries::Standard] {
            let source = source(PREFIX, engine, libraries);
            assert!(source.contains("return math.max(fn(), 2), fn\n"), "{source}");
        }
    }
}

#[test]
fn mutable_captures_are_read_before_their_sibling_call() {
    for engine in [Engine::General, Engine::Adaptive] {
        let source = source(OPERANDS, engine, Libraries::Replaceable);
        for pattern in [
            // The variable stays one the closures share, not a value of its own.
            "return { [key] = callback(",
            "v[key] = callback(",
            "v3.field = callback(",
            "v3[key] = callback(",
            "return v + callback(",
            "return v < callback(",
            "return math.max(v, (callback(",
            "return v:method(callback(",
        ] {
            assert!(source.contains(pattern), "{pattern} in {source}");
        }
    }
}
