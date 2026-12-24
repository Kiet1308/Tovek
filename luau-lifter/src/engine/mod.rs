//! One script from bytecode to source.
//!
//! `input` reads it and refuses what no source has, `program` gathers what
//! concerns all functions, `calls` finds the calls that Luau copied a function
//! to. Then each function goes through `ssa` (operations and values), `decide`
//! (a plan of what the source said), `check` (which proves the plan) and
//! `build` (statements in one `tree`). On the finished tree `library` finds the
//! functions of public libraries, `names` calls everything something, and `print` writes it down. `run` drives them;
//! `request` and `report` are what a caller sees of it.

mod budget;
mod build;
mod calls;
mod check;
mod decide;
mod input;
#[doc(hidden)]
pub mod lab;
#[doc(hidden)]
pub mod library;
mod names;
mod print;
mod program;
mod report;
mod request;
mod run;
pub(crate) mod schedule;
mod ssa;
mod stages;
mod tree;

pub use crate::options::{
    CallFrames, Engine, EngineOptions, FORCE_GENERAL_CFG, Flags, Libraries, NO_LIBRARY_NAMES,
    PRESERVE_BUILTIN_ARITY, PRESERVE_CALL_FRAMES, RELAX_CALL_FRAMES,
};
pub use budget::Limits;
pub(crate) use input::validate_graph;
#[doc(hidden)]
pub use names::script_module_hint;
pub use names::game::{Game, Told};
pub(crate) use program::is_name;
pub use report::{EngineReport, HelperCalls, OwnedCalls, RestoredCalls, Route};
pub(crate) use run::forget_storage;
pub use schedule::BatchLimits;

use crate::{DecompileArtifact, DecompileFailure, stats};

/// A script to decompile, and how.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub bytecode: &'a [u8],
    pub encode_key: u8,
    pub script_name: Option<&'a str>,
    pub settings: EngineOptions,
    /// Whether to analyze the upvalues too.
    pub analysis: bool,
    /// The scripts it is one of. An object whose methods only one of them has is
    /// called after that one, so the names depend on more than this script.
    pub game: Option<&'a Game>,
}

impl<'a> Request<'a> {
    pub fn new(bytecode: &'a [u8], encode_key: u8) -> Self {
        Self {
            bytecode,
            encode_key,
            script_name: None,
            settings: EngineOptions::default(),
            analysis: false,
            game: None,
        }
    }

    pub fn execute(self) -> Result<DecompileArtifact, DecompileFailure> {
        self.execute_with_limits(Limits::default(), None)
    }

    /// The source alone, whatever `analysis` says.
    pub fn source(self) -> Result<String, DecompileFailure> {
        if stats::enabled() {
            return self.execute().map(|artifact| artifact.source);
        }
        isolated(|| request::source(self, Limits::default(), None)).map(|artifact| artifact.source)
    }

    /// The same, and how every function went.
    pub fn execute_with_report(self, report: &mut EngineReport) -> Result<DecompileArtifact, DecompileFailure> {
        self.execute_with_limits(Limits::default(), Some(report))
    }

    /// The same within other limits. What does not fit is refused.
    pub fn execute_with_limits(
        self,
        limits: Limits,
        mut report: Option<&mut EngineReport>,
    ) -> Result<DecompileArtifact, DecompileFailure> {
        if let Some(report) = report.as_deref_mut() {
            *report = EngineReport::default();
        }
        isolated(|| request::run(self, limits, report, None))
    }
}

/// A panic only costs the request it happened in.
fn isolated<T>(work: impl FnOnce() -> Result<T, DecompileFailure>) -> Result<T, DecompileFailure> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|payload| {
        let text = payload.downcast_ref::<String>().map(String::as_str);
        let text = text.or_else(|| payload.downcast_ref::<&str>().copied()).unwrap_or("<non-string panic payload>");
        Err(DecompileFailure::message(format!("panicked: {text}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_that_is_no_bytecode_says_so() {
        for bytes in [&[][..], &[99, 0], &[9, 0, 255]] {
            let failure = Request::new(bytes, 1).execute().unwrap_err();
            assert!(failure.message.starts_with("deserialize:"));
            assert_eq!(failure.diagnostics[0].code, "invalid_encoding");
            assert_eq!(failure.diagnostics[0].stage, "input");
        }
    }
}
