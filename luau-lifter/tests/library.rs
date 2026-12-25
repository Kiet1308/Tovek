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
    // There it says `n`, and `t` for the function that is called.
    assert!(text.contains("\t\t\tnextTick = start + self.Interval * count\n"), "{text}");
    assert!(text.contains("\tlocal timeFunction = self.TimeFunction\n"), "{text}");
}

/// A manifest of `scripts/library_table.py` has four kinds of sources. Here is a
/// module of each, compiled like `public_library.luaubc`; all are MIT:
/// `source/List/insert.luau` of duckarmor/Freeze 0.1.4 (copyright 2022 Benjamin
/// Brimeyer), `Modules/Guid` of MaximumADHD/Roblox-Utils at 5926d8b (copyright
/// 2025-present Max G.), `Dictionary/flip.lua` of freddylist/llama 1.0.0
/// (copyright 2020 Frederik List) and `src/shallowEqual.luau` of
/// jsdotlua/shared 17.2.1 (copyright 2020-2023 Roblox Corporation, copyright
/// Facebook, Inc. and its affiliates).
#[test]
fn every_kind_of_source_gives_its_names() {
    let kinds: [(&[u8], &str, &str); 4] = [
        // All files below a folder of a repository.
        (
            include_bytes!("fixtures/library_of_a_commit.luaubc"),
            "2 of 2 functions are the same as in freeze 0.1.4 (duckarmor/Freeze, MIT)",
            "function insert(list, index, ...)\n",
        ),
        // Files that are listed one by one.
        (
            include_bytes!("fixtures/library_of_a_file.luaubc"),
            "3 of 3 functions are the same as in guid 1.0.1 (MaximumADHD/Roblox-Utils, MIT)",
            "\n\tlocal stream = value:gsub(\"-\", \"\")\n",
        ),
        // A folder in the archive of a manifest.
        (
            include_bytes!("fixtures/library_of_an_archive.luaubc"),
            "1 of 1 functions is the same as in llama 1.0.0 (freddylist/llama, MIT)",
            "\n\tlocal dictionaryType = type(dictionary)\n",
        ),
        // A package of a registry.
        (
            include_bytes!("fixtures/library_of_a_package.luaubc"),
            "2 of 2 functions are the same as in shared 17.2.1 (jsdotlua/react-lua, MIT)",
            "function shallowEqual(objA, objB)",
        ),
    ];
    for (bytecode, heading, line) in kinds {
        let text = Request::new(bytecode, 1).execute().unwrap().source;
        assert!(text.starts_with(&format!("-- {heading} and take")) && text.contains(line), "{text}");
    }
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
