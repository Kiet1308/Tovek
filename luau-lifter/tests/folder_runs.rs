//! `decompile-folder` as somebody starts it, where something goes wrong on the way.

use base64::prelude::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
            std::fs::write(root.join("src").join(name), &script).unwrap();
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

fn sources(out: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let files = std::fs::read_dir(out).into_iter().flatten().map(|entry| entry.unwrap().path());
    let files = files.filter(|path| path.extension().is_some_and(|extension| extension == "luau"));
    files.map(|path| (path.file_name().unwrap().into(), std::fs::read(&path).unwrap())).collect()
}

/// Elsewhere the end may come between the making of a new file and its text.
#[cfg(windows)]
#[test]
fn a_run_ended_by_force_leaves_whole_files() {
    let folders = Folders::new("ended", (0..400).map(|at| format!("S{at}.lua")));
    let [whole, out] = ["whole", "out"].map(|name| folders.0.join(name));
    folders.run(&whole, &[]);
    let whole = sources(&whole);
    for (round, args) in [&[][..], &["--emit-upvalue-analysis"]].into_iter().cycle().take(16).enumerate() {
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        // Half of them were there, from another version.
        whole.keys().step_by(2).for_each(|name| std::fs::write(out.join(name), OLD).unwrap());
        let mut run = folders.start(&out, args).stderr(Stdio::null()).spawn().unwrap();
        // Somewhere among the files, however fast the machine is.
        let files = || std::fs::read_dir(&out).unwrap().count();
        while files() < 205 + 10 * round && run.try_wait().unwrap().is_none() {}
        run.kill().unwrap();
        run.wait().unwrap();
        let left = sources(&out);
        assert!(whole.keys().step_by(2).all(|name| left.contains_key(name)), "an old file is gone");
        for (name, source) in &left {
            assert!(source == OLD || *source == whole[name], "{} has {} bytes", name.display(), source.len());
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

#[test]
fn a_run_goes_on_when_nobody_reads_what_it_says() {
    let folders = Folders::new("unread", (0..300).map(|at| format!("Script with a name of some length {at}.lua")));
    let out = folders.0.join("out");
    let mut run = folders.start(&out, &["--verbose"]).stderr(Stdio::piped()).spawn().unwrap();
    drop(run.stderr.take());
    assert!(run.wait().unwrap().success());
    assert_eq!(sources(&out).len(), 300);
}
