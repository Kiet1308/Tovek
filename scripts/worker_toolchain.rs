//! Local Windows counterpart of the cargo toolchain shim in CI.
//! worker-build probes rustc and rustup as well as invoking cargo.

use std::{env, ffi::OsString, path::PathBuf, process::Command};

fn main() -> std::io::Result<()> {
    let exe = env::current_exe()?;
    let tool = match exe.file_stem().and_then(|s| s.to_str()) {
        Some("rustup") => env!("TOVEK_RUSTUP"),
        Some("rustc") => env!("TOVEK_RUSTC"),
        Some("cargo") => env!("TOVEK_CARGO"),
        _ => return Err(std::io::Error::other("unknown worker tool")),
    };
    let pinned = env!("TOVEK_TOOLCHAIN");
    let mut command = Command::new(PathBuf::from(tool));
    let mut toolchain = false;
    for (i, arg) in env::args_os().skip(1).enumerate() {
        let next = arg == "--toolchain";
        command.arg(if i == 0 && arg == "+nightly" {
            OsString::from(format!("+{pinned}"))
        } else if toolchain && arg == "nightly" {
            OsString::from(pinned)
        } else {
            arg
        });
        toolchain = next;
    }
    std::process::exit(command.status()?.code().unwrap_or(1))
}
