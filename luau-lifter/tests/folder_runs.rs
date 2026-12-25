//! `decompile-folder` as somebody starts it, where something goes wrong on the way.

use base64::prelude::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const OLD: &[u8] = b"-- what another version made of it\n";

struct Folders(PathBuf);

impl Folders {
    /// `src` with a script of each name.
    fn new(test: &str, scripts: impl IntoIterator<Item = String>) -> Self {
        let root = std::env::temp_dir().join(format!("tovek-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        // The longest names and paths there are, whatever the program is given.
        let root = std::fs::canonicalize(root).unwrap();
        let script = BASE64_STANDARD.encode(include_bytes!("fixtures/register_phi_webs.luaubc"));
        for name in scripts {
            let path = root.join("src").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &script).unwrap();
        }
        Self(root)
    }

    fn start(&self, out: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_luau-lifter"));
        command.arg("decompile-folder").arg(self.0.join("src")).arg(out).args(["--key", "1"]).args(args);
        command
    }

    fn run(&self, out: &Path, args: &[&str]) {
        let output = self.start(out, args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a run has written below `out`, however deep.
fn sources(out: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let files = walkdir::WalkDir::new(out).into_iter().filter_map(Result::ok).map(|entry| entry.into_path());
    let files = files.filter(|path| path.extension().is_some_and(|extension| extension == "luau"));
    files.map(|path| (path.strip_prefix(out).unwrap().into(), std::fs::read(&path).unwrap())).collect()
}

/// Ends a run as Ctrl+C does; `false` if it cannot be done here.
fn interrupt(run: &mut Child) -> bool {
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
        }
        // Ctrl+Break: only that can be sent to one program. None without a console.
        GenerateConsoleCtrlEvent(1, run.id()) != 0
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(run.id() as libc::pid_t, libc::SIGINT) == 0
    }
}

#[test]
fn a_run_that_is_stopped_keeps_what_was_there() {
    let folders = Folders::new("stopped", (0..400).map(|at| format!("F{}/S{at}.lua", at % 20)));
    let [whole, out] = ["whole", "out"].map(|name| folders.0.join(name));
    folders.run(&whole, &[]);
    let whole = sources(&whole);
    for (round, args) in [&[][..], &["--emit-upvalue-analysis"]].into_iter().cycle().take(24).enumerate() {
        let _ = std::fs::remove_dir_all(&out);
        // Half of them were there, from another version.
        for path in whole.keys().step_by(2).map(|name| out.join(name)) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, OLD).unwrap();
        }
        let mut run = folders.start(&out, args);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut run, 0x200); // a process group of its own
        let mut run = run.stderr(Stdio::null()).spawn().unwrap();
        // Somewhere among the files, however fast the machine is.
        let files = || walkdir::WalkDir::new(&out).into_iter().filter_map(Result::ok).filter(|entry| entry.file_type().is_file()).count();
        while files() < 205 + 7 * round && run.try_wait().unwrap().is_none() {}
        let gently = round % 4 < 2 && interrupt(&mut run);
        if !gently {
            run.kill().unwrap();
        }
        run.wait().unwrap();
        let left = sources(&out);
        for (at, (name, source)) in whole.iter().enumerate() {
            match left.get(name) {
                Some(found) if found == source || at % 2 == 0 && found == OLD => {}
                // Ended by force while the system made the file.
                Some(found) if at % 2 == 1 && !gently && found.is_empty() => {}
                None if at % 2 == 1 => {}
                found => panic!("round {round}, {}: {:?} bytes", name.display(), found.map(Vec::len)),
            }
        }
    }
    folders.run(&out, &[]);
    assert_eq!(sources(&out), whole);
}

#[test]
fn names_and_folders_may_be_as_long_as_they_can() {
    let folders = Folders::new("long", ["n".repeat(250) + ".lua"]);
    let out = ["o".repeat(100), "p".repeat(100), "q".repeat(100)].iter().fold(folders.0.clone(), |at, name| at.join(name));
    // As a user types it, without the prefix that lets Windows take long paths.
    let typed = PathBuf::from(out.to_str().unwrap().trim_start_matches(r"\\?\"));
    for args in [&[][..], &["--emit-upvalue-analysis"]] {
        folders.run(&typed, args);
        let written = sources(&out);
        let (name, source) = written.first_key_value().expect("one script");
        std::fs::write(out.join(name), OLD).unwrap();
        folders.run(&typed, args);
        assert_eq!(&sources(&out)[name], source);
    }
}

/// Below the output folder no link is followed. Where that folder itself is, its
/// user may say through a link, a mapped drive or a short name.
#[test]
fn the_output_folder_may_be_reached_through_a_link() {
    let folders = Folders::new("linked", ["Script.lua".to_string()]);
    let [real, link] = ["real", "link"].map(|name| PathBuf::from(folders.0.join(name).to_str().unwrap().trim_start_matches(r"\\?\")));
    std::fs::create_dir(&real).unwrap();
    #[cfg(windows)] // a junction, which everybody may make
    assert!(Command::new("cmd").args(["/C", "mklink", "/J"]).args([&link, &real]).output().unwrap().status.success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    for args in [&[][..], &["--emit-upvalue-analysis"]] {
        folders.run(&link.join("out"), args);
        assert_eq!(sources(&real.join("out")).len(), 1, "{args:?}");
        std::fs::remove_dir_all(real.join("out")).unwrap();
    }
}

#[test]
fn a_run_goes_on_when_nobody_reads_what_it_says() {
    let folders = Folders::new("unread", (0..300).map(|at| format!("Script with a name of some length {at}.lua")));
    let out = folders.0.join("out");
    let mut run = folders.start(&out, &["--verbose"]).stderr(Stdio::piped()).spawn().unwrap();
    drop(run.stderr.take());
    assert!(run.wait().unwrap().success());
    assert_eq!(sources(&out).len(), 300);
}
