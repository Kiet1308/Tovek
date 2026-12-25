//! Every form in which scripts are stored, for the command line: by the content of a
//! file, without a flag. A run that finds nothing is no success.

use base64::prelude::*;
use std::{collections::BTreeMap, path::PathBuf, process::Command};

/// Key 1, with one name in it that comes from the file.
const SCRIPT: &[u8] = include_bytes!("fixtures/register_phi_webs.luaubc");
/// The same without what version 4 brought.
const VERSION_3: &[u8] = include_bytes!("fixtures/register_phi_webs_version_3.luaubc");
/// Key 203.
const ROBLOX: &[u8] = include_bytes!("fixtures/vector_spelling_roblox.luaubc");
const SOURCE: &[u8] = b"local Bag = {}\nBag.size = 4\nreturn Bag\n";

struct Folder(PathBuf);

impl Folder {
    fn new(test: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("tovek-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    /// The exit code, what was printed, and what was said of it.
    fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_luau-lifter")).current_dir(&self.0).args(args).output().unwrap();
        let [out, error] = [output.stdout, output.stderr].map(|text| String::from_utf8_lossy(&text).into_owned());
        (output.status.code(), out, error)
    }

    /// Decompiles a folder with only these files; the sources by name.
    fn sources(&self, files: &[(&str, Vec<u8>)], args: &[&str]) -> (Option<i32>, BTreeMap<String, String>, String) {
        for folder in ["src", "out"] {
            let _ = std::fs::remove_dir_all(self.0.join(folder));
        }
        std::fs::create_dir(self.0.join("src")).unwrap();
        for (name, bytes) in files {
            std::fs::write(self.0.join("src").join(name), bytes).unwrap();
        }
        let (code, _, said) = self.run(&[&["decompile-folder", "src", "out"], args].concat());
        let written = std::fs::read_dir(self.0.join("out")).into_iter().flatten().map(|entry| entry.unwrap().path());
        let sources = written.filter(|path| path.extension().is_some_and(|ending| ending == "luau")).map(|path| {
            (path.file_stem().unwrap().to_str().unwrap().into(), std::fs::read_to_string(&path).unwrap())
        });
        (code, sources.collect(), said)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> Vec<u8> {
    format!("-- Script Path: game.Bag\r\n{}\r\n", BASE64_STANDARD.encode(bytes)).into_bytes()
}

#[test]
fn a_folder_is_read_by_what_is_in_its_files() {
    let folder = Folder::new("forms");
    let marked = |bytes: &[u8]| [b"\xef\xbb\xbf", &text(bytes)[..]].concat();
    let raw = |names: &[&'static str]| names.iter().map(|&name| (name, ROBLOX.to_vec())).collect::<Vec<_>>();
    let both = [ROBLOX, ROBLOX].concat();
    // Files, the exit code, how many sources, something that is said.
    let cases = [
        (raw(&["a.luac", "b.luauc", "c.bin", "d.lua", "E.LUAC"]), 0, 5, "Done: 5 decompiled"),
        (vec![("a.lua", text(ROBLOX))], 0, 1, "Done: 1 decompiled"),
        (vec![("a.lua", text(ROBLOX)), ("b.luac", ROBLOX.into()), ("c.luac", text(ROBLOX))], 0, 3, "Done: 3 decompiled"),
        (vec![("a.lua", marked(ROBLOX))], 0, 1, "Done: 1 decompiled"),
        (vec![], 1, 0, "error: no scripts found: no .lua, .luac, .luauc, .bin files under src"),
        (vec![("a.luau", SOURCE.into()), ("b.txt", ROBLOX.into())], 1, 0, "error: no scripts found"),
        (vec![("a.lua", SOURCE.into()), ("b.lua", text(ROBLOX))], 1, 1, "FAIL a.lua\n      this is source text, not bytecode\n"),
        (vec![("a.lua", text(ROBLOX)), ("a.luac", ROBLOX.into()), ("b.luac", ROBLOX.into())], 1, 1, "output a.luau is also written by a.lua\n"),
        (vec![("a.luac", ROBLOX.into()), ("b.luac", SCRIPT.into()), ("c.lua", text(VERSION_3))], 0, 3, "Scripts read with key 1 instead of 203: 2\n"),
        (vec![("a.luac", both)], 0, 1, "a.luac: a second script stands behind this one and was left out\n"),
        (vec![("a.luac", [ROBLOX, &[7; 24]].concat())], 0, 1, "Done: 1 decompiled"),
    ];
    let source = folder.sources(&raw(&["a.luac"]), &[]).1["a"].clone();
    assert!(source.contains("Vector3.new(4, 1, 2)"), "{source}");
    for (files, code, count, said) in cases {
        let (exit, sources, text) = folder.sources(&files, &[]);
        let names: Vec<_> = files.iter().map(|file| file.0).collect();
        assert_eq!((exit, sources.len()), (Some(code), count), "{names:?}: {text}");
        assert!(text.contains(said), "{names:?}: {text}");
        assert!(sources.values().filter(|&other| *other == source).count() >= count.min(1), "{names:?}");
        assert_eq!(text.contains("second script"), said.contains("second script"), "{names:?}: {text}");
    }
}

#[test]
fn a_folder_of_comments_is_no_success() {
    let folder = Folder::new("comments");
    let comment = ("a.lua", b"-- Failed to get bytecode\n".to_vec());
    for (files, code) in [(vec![comment.clone(), ("b.lua", vec![])], 1), (vec![comment, ("b.lua", text(ROBLOX))], 0)] {
        let (exit, _, said) = folder.sources(&files, &[]);
        // Nothing to look at, so any program will do.
        let validated = (code == 1).then(|| folder.run(&["validate-folder", "src", "out", "--analyze", env!("CARGO_BIN_EXE_luau-lifter")]));
        for (exit, said) in [(exit, said)].into_iter().chain(validated.map(|(exit, _, said)| (exit, said))) {
            assert_eq!(exit, Some(code), "{said}");
            assert_eq!(said.contains("error: no file under src has bytecode in it, only comment lines"), code == 1, "{said}");
        }
    }
}

/// `PlayerData.luac` is the module `PlayerData`, not the module `luac`.
#[test]
fn a_script_is_called_as_its_file_without_the_ending() {
    let folder = Folder::new("endings");
    let files = [("Bag.lua", text(SCRIPT)), ("Bin.luac", SCRIPT.into()), ("Cart.server.luauc", SCRIPT.into()), ("Dock.bin", SCRIPT.into())];
    let (_, sources, _) = folder.sources(&files, &["--key", "1"]);
    for (name, module) in [("Bag", "Bag"), ("Bin", "Bin"), ("Cart.server", "Cart"), ("Dock", "Dock")] {
        assert!(sources[name].contains(&format!("return {module}\n")), "{name}: {}", sources[name]);
    }
}

#[test]
fn one_file_is_read_like_those_of_a_folder() {
    let folder = Folder::new("form");
    let run = |bytes: &[u8], args: &[&str]| {
        std::fs::write(folder.0.join("a.lua"), bytes).unwrap();
        folder.run(&[&["a.lua"], args].concat())
    };
    let script = run(SCRIPT, &[]);
    assert_eq!((script.0, script.2.as_str()), (Some(0), ""));
    for bytes in [text(SCRIPT), VERSION_3.into(), text(VERSION_3)] {
        assert_eq!(run(&bytes, &[]), script);
    }
    // The key that is used says what the program runs on, not the one given. Only
    // who gave one hears of it.
    let roblox = run(ROBLOX, &["-e"]);
    assert!(roblox.1.contains("Vector3.new(4, 1, 2)") && roblox.2.is_empty(), "{roblox:?}");
    assert_eq!(run(ROBLOX, &[]), roblox);
    let told = run(SCRIPT, &["-e"]);
    assert_eq!((told.0, told.1, told.2.trim()), (Some(0), script.1.clone(), "read with key 1 instead of 203"));
    let second = run(&[SCRIPT, ROBLOX].concat(), &[]);
    assert_eq!((second.0, second.1, second.2.trim()), (Some(0), script.1, "a second script stands behind this one and was left out"));
    for (bytes, said) in [
        (SOURCE, "error: a.lua: this is source text, not bytecode"),
        (b"-- Failed to get bytecode", "error: a.lua: no bytecode in it"),
        (&[15, 3, 0], "deserialize: no version of Luau bytecode that is known"),
    ] {
        let (code, out, error) = run(bytes, &[]);
        assert_eq!((code, out.as_str(), error.trim()), (Some(1), "", said));
    }
}

/// The analysis names the bytecode by its key as well, and a cache keeps a source
/// under the key it was read with.
#[test]
fn analysis_and_cache_go_by_the_key_that_was_used() {
    let folder = Folder::new("keys");
    let files = [("a.luac", SCRIPT.to_vec()), ("b.luac", ROBLOX.to_vec())];
    let scripts = |args: &[&str]| {
        let (code, sources, said) = folder.sources(&files, &[&["--emit-upvalue-analysis"], args].concat());
        assert_eq!(code, Some(0), "{said}");
        let manifest = std::fs::read(folder.0.join("out/.tovek-analysis/manifest.json")).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
        let ids = manifest["scripts"].as_array().unwrap().iter().map(|script| script["bytecode_artifact_id"].clone());
        (sources, ids.collect::<Vec<_>>(), said)
    };
    let (sources, ids, _) = scripts(&["--key", "203"]);
    assert_eq!(scripts(&["--key", "1"]).1, ids);
    let cache = ["--cache-dir", "cache"];
    for hits in ["\"hits\":0", "\"hits\":2"] {
        let (cached, cached_ids, said) = scripts(&cache);
        assert!(said.contains(hits) && said.contains("\"entries\":2"), "{said}");
        assert_eq!((&cached, &cached_ids), (&sources, &ids));
    }
}

#[test]
fn every_program_here_tells_its_key() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let paths = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut told = 0;
    for path in paths.filter(|path| path.extension().is_some_and(|ending| ending == "luaubc")) {
        let bytes = std::fs::read(&path).unwrap();
        for key in [1, 203] {
            if luau_lifter::try_decompile_bytecode_with_script_name(&bytes, key, None).is_ok() {
                assert_eq!(luau_lifter::key_of(&bytes), Some(key), "{}", path.display());
                told += 1;
            }
        }
    }
    assert!(told > 400);
}
