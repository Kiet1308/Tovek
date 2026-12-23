//! Windows loads every library a program names, and all that those name, before
//! its first line: a millisecond for two of them that no small script needs.
//! The linker can leave them for when something is called in them.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        for library in ["advapi32", "bcryptprimitives"] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
