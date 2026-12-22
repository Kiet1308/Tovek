//! Ways to run parts of the new core on files while it is being built. Goes
//! with the old engine. `cargo run --example lab -- MODE LIST`. Each part has
//! its own file of modes.

use super::input::Input;
use crate::deserializer::chunk::Chunk;

mod broken;
mod build;
mod calls;
mod check;
mod flow;
mod names;
mod print;
mod shape;
mod ssa;
mod tree;
mod values;

pub(super) use tree::tap;

struct Job<'a> {
    bytecode: &'a [u8],
    key: u8,
    name: Option<&'a str>,
}

impl Job<'_> {
    /// `show` on the chunk; the message of a script that is one.
    fn chunk(&self, show: impl FnOnce(&Chunk, u8) -> Result<String, String>) -> Result<String, String> {
        match Input::read(self.bytecode, self.key, Default::default()).map_err(|failure| failure.message)? {
            Input::CompilerMessage(message) => Ok(message),
            Input::Program(program) => show(&program.into_chunk(), self.key),
        }
    }
}

/// What a mode measured on all files so far.
pub fn report() -> Option<String> {
    names::report().or_else(broken::report).or_else(build::report).or_else(check::report).or_else(values::report)
}

/// One file through one part: its text, or why there is none.
pub fn run(mode: &str, bytecode: &[u8], key: u8, name: Option<&str>) -> Result<String, String> {
    let job = Job { bytecode, key, name };
    let parts = [tree::run, names::run, ssa::run, flow::run, values::run, check::run, build::run, shape::run, calls::run, broken::run];
    parts.iter().find_map(|run| run(mode, &job)).unwrap_or_else(|| Err(format!("no mode {mode}")))
}
