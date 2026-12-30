//! Shared entry point for Luau decompilation.
//!
//! The old public options struct is still accepted by value. New policy
//! lives here so existing exhaustive struct literals continue to compile.

mod analysis;
mod budget;
mod driver;
mod facts;
mod flags;
pub use flags::Flags;
mod input;
mod ir;
mod observe;
mod plan;
mod present;
mod recover;
pub(crate) mod schedule;
mod scratch;
pub use schedule::BatchLimits;
mod verify;

pub use budget::Limits;
pub(crate) use input::validate_graph;
pub use observe::{EngineReport, HelperArgument, HelperDecision, HelperMatch, Route};

use crate::{DecompileArtifact, DecompileFailure, DecompileOptions};

/// Result adjustment depends on the environment, independently of whether a
/// control-flow dispatcher or compact presentation is permitted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Libraries {
    /// Retain the pre-V3 spelling heuristics for existing callers.
    #[default]
    Compatibility,
    /// A host may change builtin bindings, including their result count.
    Replaceable,
    /// The host supplies the standard libraries and keeps their signatures.
    Standard,
}

/// Extended flags never share a bit with the original options.
pub const PRESERVE_BUILTIN_ARITY: u32 = 1 << 10;
/// Force the general CFG structurer for comparison and recovery.
pub const FORCE_GENERAL_CFG: u32 = 1 << 11;
pub const PRESERVE_CALL_FRAMES: u32 = 1 << 12;
pub const RELAX_CALL_FRAMES: u32 = 1 << 13;
/// Opt-in: recover `receiver:method(...)` from `receiver.method(receiver, ...)`.
pub const RECOVER_METHOD_CALLS: u32 = 1 << 14;
/// Opt-in: omit `(builtin)(...)` call-grouping parens, fold single-use constant
/// import aliases, and apply safe readability simplifications.
pub const NO_GROUP_BUILTINS: u32 = 1 << 15;
/// Opt-in: omit `({})` parens around empty table initializers.
pub const NO_TABLE_HINT_PARENS: u32 = 1 << 16;

/// How to handle extra frames introduced by recovered calls.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum CallFrames {
    /// Keep the module-wide check for untracked frame observers.
    #[default]
    Conservative,
    /// Disable helper reconstruction and synthesis.
    Preserve,
    /// Allow indirect debug observers outside the matched helper to see
    /// another frame. Direct reads inside the helper remain disallowed.
    Relaxed,
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum Engine {
    /// Use the general CFG structurer throughout.
    General,
    /// Select checked regions before constructing general-purpose CFGs.
    #[default]
    Adaptive,
}

/// Settings covered by the artifact cache key. Analysis delivery and input
/// identity are carried separately in the request.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct EngineOptions {
    options: DecompileOptions,
    replaceable: bool,
    pub engine: Engine,
    pub frames: CallFrames,
    pub recover_method_calls: bool,
    pub no_group_builtins: bool,
    pub no_table_hint_parens: bool,
}

impl From<DecompileOptions> for EngineOptions {
    fn from(options: DecompileOptions) -> Self {
        Self {
            options,
            replaceable: false,
            engine: Engine::default(),
            frames: CallFrames::default(),
            recover_method_calls: false,
            no_group_builtins: false,
            no_table_hint_parens: false,
        }
    }
}

impl EngineOptions {
    pub fn libraries(self) -> Libraries {
        if self.options.assume_standard_libraries {
            Libraries::Standard
        } else if self.replaceable {
            Libraries::Replaceable
        } else {
            Libraries::Compatibility
        }
    }

    #[must_use]
    pub fn with_libraries(mut self, policy: Libraries) -> Self {
        self.options.assume_standard_libraries = policy == Libraries::Standard;
        self.replaceable = policy == Libraries::Replaceable;
        self
    }

    pub fn options(self) -> DecompileOptions {
        self.options
    }

    pub fn bits(self) -> u32 {
        self.options.bits()
            | (u32::from(self.replaceable) * PRESERVE_BUILTIN_ARITY)
            | (u32::from(self.engine == Engine::General) * FORCE_GENERAL_CFG)
            | (u32::from(self.frames == CallFrames::Preserve) * PRESERVE_CALL_FRAMES)
            | (u32::from(self.frames == CallFrames::Relaxed) * RELAX_CALL_FRAMES)
            | (u32::from(self.recover_method_calls) * RECOVER_METHOD_CALLS)
            | (u32::from(self.no_group_builtins) * NO_GROUP_BUILTINS)
            | (u32::from(self.no_table_hint_parens) * NO_TABLE_HINT_PARENS)
    }

    pub fn from_flag_bits(bits: u32) -> Option<Self> {
        let frames = match bits & (PRESERVE_CALL_FRAMES | RELAX_CALL_FRAMES) {
            0 => CallFrames::Conservative,
            PRESERVE_CALL_FRAMES => CallFrames::Preserve,
            RELAX_CALL_FRAMES => CallFrames::Relaxed,
            _ => return None,
        };
        let options = DecompileOptions::from_flag_bits(
            bits & !(PRESERVE_BUILTIN_ARITY
                | FORCE_GENERAL_CFG
                | PRESERVE_CALL_FRAMES
                | RELAX_CALL_FRAMES
                | RECOVER_METHOD_CALLS
                | NO_GROUP_BUILTINS
                | NO_TABLE_HINT_PARENS),
        )?;
        let engine = if bits & FORCE_GENERAL_CFG != 0 {
            Engine::General
        } else {
            Engine::Adaptive
        };
        let replaceable = bits & PRESERVE_BUILTIN_ARITY != 0;
        let recover_method_calls = bits & RECOVER_METHOD_CALLS != 0;
        let no_group_builtins = bits & NO_GROUP_BUILTINS != 0;
        let no_table_hint_parens = bits & NO_TABLE_HINT_PARENS != 0;
        if replaceable && options.assume_standard_libraries {
            return None;
        }
        Some(Self {
            options,
            replaceable,
            engine,
            frames,
            recover_method_calls,
            no_group_builtins,
            no_table_hint_parens,
        })
    }
}

/// A borrowed job. No input or caller-owned name escapes into the result.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub bytecode: &'a [u8],
    pub encode_key: u8,
    pub script_name: Option<&'a str>,
    pub settings: EngineOptions,
    pub analysis: bool,
}

impl<'a> Request<'a> {
    pub fn new(bytecode: &'a [u8], encode_key: u8) -> Self {
        Self {
            bytecode,
            encode_key,
            script_name: None,
            settings: EngineOptions::default(),
            analysis: false,
        }
    }

    pub fn execute(self) -> Result<DecompileArtifact, DecompileFailure> {
        self.execute_with_limits(Limits::default(), None)
    }

    /// Each decision includes its attempt, function occurrence and first
    /// affected PC. No diagnostic operation can request additional rewrites.
    pub fn execute_with_report(
        self,
        report: &mut EngineReport,
    ) -> Result<DecompileArtifact, DecompileFailure> {
        self.execute_with_limits(Limits::default(), Some(report))
    }

    /// Run with caller-supplied limits. A refusal never returns partial source.
    pub fn execute_with_limits(
        self,
        limits: Limits,
        mut report: Option<&mut EngineReport>,
    ) -> Result<DecompileArtifact, DecompileFailure> {
        if let Some(report) = report.as_deref_mut() {
            *report = EngineReport::default();
        }
        isolated(|| driver::run(self, limits, report, None))
    }
}

// A parse or recovery panic must fail only its original batch slot.
fn isolated<T>(work: impl FnOnce() -> Result<T, DecompileFailure>) -> Result<T, DecompileFailure> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|payload| {
        Err(DecompileFailure::message(format!(
            "panicked: {}",
            crate::panic_payload_message(payload.as_ref())
        )))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_unambiguous_and_round_trip() {
        for bits in 0..(NO_TABLE_HINT_PARENS << 1) {
            let parsed = EngineOptions::from_flag_bits(bits);
            let conflict = bits & PRESERVE_BUILTIN_ARITY != 0
                && bits & crate::ASSUME_STANDARD_LIBRARIES != 0
                || bits & RELAX_CALL_FRAMES != 0 && bits & PRESERVE_CALL_FRAMES != 0;
            assert_eq!(parsed.map(EngineOptions::bits), (!conflict).then_some(bits));
        }
        assert!(EngineOptions::from_flag_bits(1 << 31).is_none());
        assert!(DecompileOptions::from_flag_bits(PRESERVE_BUILTIN_ARITY).is_none());
    }

    #[test]
    fn bad_input_has_a_stable_stage_and_a_legacy_message() {
        for bytes in [&[][..], &[99, 0], &[9, 0, 255]] {
            let failure = Request::new(bytes, 1).execute().unwrap_err();
            assert!(failure.message.starts_with("deserialize:"));
            assert_eq!(failure.diagnostics[0].code, "invalid_encoding");
            assert_eq!(failure.diagnostics[0].stage, "input");
        }
    }
}
