//! The public libraries that every build knows. `public_library.luaubc` is
//! `modules/timer` of Sleitnick/RbxUtil at commit 31f9120 (MIT, copyright 2025
//! Stephen Leitnick), compiled with Luau c2ec0d4: `luau-compile --binary -O1 -g1
//! --fflags=false`. The table is made of another build of it.
//!
//! If this fails after a change of what `decide` or `build` make of a program,
//! the table is stale: run `scripts/library_table.py` and build again.

use luau_lifter::{EMIT_BINDING_PROVENANCE, EngineOptions, NO_LIBRARY_NAMES, Request};

const TIMER: &[u8] = include_bytes!("fixtures/public_library.luaubc");

#[test]
fn a_public_library_is_told_and_gives_its_names() {
    let (text, ..) = super::reports::traced(Request::new(TIMER, 1));
    let heading = "-- 12 of 12 functions are the same as in timer 2.0.0 (Sleitnick/RbxUtil, MIT) and take their names from there\n\n";
    assert!(text.starts_with(heading), "{text}");
    assert!(text.contains("function Timer.simple(interval, callback, startNow, updateSignal, timeFn)\n"), "{text}");
    assert!(text.contains("\t\t\tnextTick = start + self.Interval * n\n"), "{text}");
}

#[test]
fn an_option_leaves_the_names_to_the_script() {
    let settings = EngineOptions::from_flag_bits(NO_LIBRARY_NAMES).unwrap();
    let text = Request { settings, ..Request::new(TIMER, 1) }.execute().unwrap().source;
    assert!(!text.contains("same as in"), "{text}");
}

/// They are not in the bytecode, and the reports do not say so.
#[test]
fn a_name_of_a_library_is_not_called_recorded() {
    let settings = EngineOptions::from_flag_bits(EMIT_BINDING_PROVENANCE).unwrap();
    let told = Request { settings, analysis: true, ..Request::new(TIMER, 1) }.execute().unwrap().upvalue_analysis.unwrap();
    let names = told.name_inference.unwrap();
    let reasons: Vec<_> = names["bindings"].as_array().unwrap().iter().map(|row| row["reason"].as_str().unwrap()).collect();
    assert!(reasons.contains(&"public_library") && !reasons.contains(&"recorded_variable"), "{names}");
}
