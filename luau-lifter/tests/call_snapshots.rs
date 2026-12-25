//! Values that are read before a call which changes them. Compiled as the
//! input was, the text reads them in the same order.
//!
//! Rebuild from docs/failure_fixtures/{fastcall_fallback_prefix_write,
//! semantic_roundtrip/incoming_operand_read_timing}.luau with luau-compile
//! --binary -O1 -g0 --fflags=false --vector-lib=vector --vector-ctor=create.

use crate::reports::traced;
use luau_lifter::{Libraries, Request};

const PREFIX: &[u8] = include_bytes!("fixtures/fastcall_fallback_prefix_write_O1g0.luaubc");
const OPERANDS: &[u8] = include_bytes!("fixtures/incoming_operand_read_timing_O1g0.luaubc");

fn source(bytes: &[u8], libraries: Libraries) -> String {
    let mut job = Request::new(bytes, 1);
    job.settings = job.settings.with_libraries(libraries);
    let (source, trace, _) = traced(job);
    // No variable holds a value that no register of the bytecode has.
    assert_eq!(trace["summary"]["introduced"], 0);
    source
}

/// The callee is a library function, which nobody sees read before or after
/// the argument. That is in a register below the call: a variable.
#[test]
fn an_argument_that_changes_a_capture_is_a_variable() {
    for libraries in [Libraries::Compatibility, Libraries::Replaceable, Libraries::Standard] {
        let source = source(PREFIX, libraries);
        assert!(source.contains("\tlocal result = fn()\n\treturn math.max(result, 2), fn\n"), "{source}");
    }
}

#[test]
fn mutable_captures_are_read_before_their_sibling_call() {
    let source = source(OPERANDS, Libraries::Replaceable);
    for pattern in [
        // What stands before the call is a variable the closures share, not
        // a value of its own.
        "return { [key] = callback(",
        "] = callback(",
        ".field = callback(",
        " + callback(",
        " < callback(",
        ", (callback(",
        ":method(callback(",
    ] {
        assert!(source.contains(pattern), "{pattern} in {source}");
    }
}
