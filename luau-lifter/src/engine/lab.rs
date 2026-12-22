//! Ways to run parts of the new core on files while it is being built. Goes
//! with the old engine. `cargo run --example lab -- MODE LIST`.

use super::Request;

/// One file through one part: its text, or why there is none.
pub fn run(mode: &str, bytecode: &[u8], key: u8, name: Option<&str>) -> Result<String, String> {
    let request = Request { script_name: name, ..Request::new(bytecode, key) };
    match mode {
        "old" => request.execute().map(|done| done.source).map_err(|failure| failure.message),
        _ => Err(format!("no mode {mode}")),
    }
}
