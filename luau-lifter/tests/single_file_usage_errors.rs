//! What a bad invocation of the command line says, and how it ends. The panic hook
//! says nothing, so an `expect` there would end without a word.

use std::process::Command;

fn run(args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_luau-lifter")).args(args).output().expect("run luau-lifter");
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn bad_invocations_say_why() {
    let bytecode = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/duptable_template.luaubc");
    for (args, message) in [
        (&[][..], "expected a bytecode file"),
        (&[bytecode, "--bogus"][..], "unexpected argument: --bogus"),
        (&[bytecode, "--style", "bogus"][..], "--style must be `default` or `compact`"),
        (&[bytecode, "--stats-json"][..], "--stats-json requires a path"),
        (&[bytecode, "--assume-standard-libraries", "--preserve-builtin-arity"][..], "conflicts with"),
        (&["no-such-file.luaubc"][..], "cannot read no-such-file.luaubc"),
        (&["-e", bytecode][..], "the bytecode file comes first, in front of -e"),
        (&["decompile-folder", bytecode, "out"][..], "is no folder"),
        (&["decompile-folder", env!("CARGO_MANIFEST_DIR"), bytecode][..], "is a file"),
    ] {
        let (code, stderr) = run(args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
    let (code, _) = run(&[bytecode]);
    assert_eq!(code, Some(0), "a good invocation still decompiles");
}

/// A file named as a script names the module it returns, as the folder mode
/// does; a file name that is no script's (`out.luaubc`) names nothing.
#[test]
fn a_file_named_as_a_script_names_its_module() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/register_phi_webs.luaubc");
    let folder = std::env::temp_dir().join(format!("tovek-script-name-{}", std::process::id()));
    let source = |file: &str, args: &[&str]| {
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(fixture, &path).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_luau-lifter")).arg(&path).args(args).output().expect("run luau-lifter");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    for (file, args, module) in [
        ("PlayerData.luaubc", &[][..], "PlayerData"),
        ("PlayerData.client.luaubc", &[][..], "PlayerData"),
        ("Inventory/init.luaubc", &[][..], "Inventory"),
        ("out.luaubc", &[][..], "Module"),
        ("A3F9C2B1e0.luaubc", &[][..], "Module"),
        ("PlayerData.luaubc", &["--script-name", ""][..], "Module"),
        ("out.luaubc", &["--script-name", "Shop"][..], "Shop"),
    ] {
        let source = source(file, args);
        assert!(source.contains(&format!("return {module}\n")), "{file} {args:?}:\n{source}");
    }
    let _ = std::fs::remove_dir_all(folder);
}

/// The scripts are often all there is of a game: nothing is written over them.
#[test]
fn a_folder_run_keeps_the_scripts_it_reads() {
    let folder = std::env::temp_dir().join(format!("tovek-in-place-{}", std::process::id()));
    let inner = folder.join("inner");
    std::fs::create_dir_all(inner.join("inner")).unwrap();
    // `out` would hold `inner/a.lua`, which is a script of `src`.
    let scripts = [folder.join("a.lua"), inner.join("a.lua")];
    scripts.iter().for_each(|script| std::fs::write(script, "-- Script Path: a\nAA==").unwrap());
    let [out, deeper] = [&folder, &inner].map(|out| out.to_str().unwrap());
    for out in [out, deeper] {
        let (code, stderr) = run(&["decompile-folder", folder.to_str().unwrap(), out, "--output-extension", "lua"]);
        assert_eq!(code, Some(2), "{stderr}");
        assert!(stderr.contains("would be written over"), "{stderr}");
    }
    assert!(scripts.iter().all(|script| std::fs::read(script).unwrap().ends_with(b"AA==")));
    // With another extension nothing is lost.
    let (_, stderr) = run(&["decompile-folder", folder.to_str().unwrap(), out]);
    assert!(stderr.contains("Output: "), "{stderr}");
    let _ = std::fs::remove_dir_all(folder);
}

/// The first thread decompiles there, on the stack that `build.rs` asks for.
#[cfg(target_env = "msvc")]
#[test]
fn the_first_thread_has_the_stack_to_decompile_on() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_luau-lifter")).unwrap();
    let header = u32::from_le_bytes(program[0x3c..0x40].try_into().unwrap()) as usize;
    let reserve = &program[header + 24 + 72..][..8];
    assert_eq!(u64::from_le_bytes(reserve.try_into().unwrap()), luau_lifter::DECOMPILE_STACK_BYTES as u64);
}
