//! Ways to run parts of the core on many files, for the example `lab`. Each
//! part has its own file of modes.

use super::{Game, input::{Input, VerifiedChunk}};
use crate::deserializer::chunk::Chunk;

mod broken;
mod build;
mod calls;
mod check;
mod flow;
mod library;
mod names;
mod ssa;
mod values;

struct Job<'a> {
    bytecode: &'a [u8],
    key: u8,
    name: Option<&'a str>,
    game: Option<&'a Game>,
}

impl Job<'_> {
    fn input(&self, show: impl FnOnce(VerifiedChunk) -> Result<String, String>) -> Result<String, String> {
        match Input::read(self.bytecode, self.key, Default::default()).map_err(|failure| failure.message)? {
            Input::CompilerMessage(message) => Ok(message),
            Input::Program(program) => show(program),
        }
    }

    /// `show` on the chunk; the message of a script that is one.
    fn chunk(&self, show: impl FnOnce(&Chunk, u8) -> Result<String, String>) -> Result<String, String> {
        self.input(|program| show(&program.chunk, self.key))
    }
}

/// What a mode measured on all files so far.
pub fn report() -> Option<String> {
    broken::report().or_else(build::report).or_else(check::report).or_else(values::report)
}

/// One file through one part: its text, or why there is none.
pub fn run(mode: &str, bytecode: &[u8], key: u8, name: Option<&str>, game: Option<&Game>) -> Result<String, String> {
    let job = Job { bytecode, key, name, game };
    let parts = [names::run, ssa::run, flow::run, values::run, check::run, build::run, calls::run, broken::run, library::run];
    parts.iter().find_map(|run| run(mode, &job)).unwrap_or_else(|| Err(format!("no mode {mode}")))
}
