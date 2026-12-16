//! Shared entry point for Luau decompilation.
//!
//! The old public options struct is still accepted by value. New policy
//! lives here so existing exhaustive struct literals continue to compile.

mod driver;
mod facts;
mod input;
mod present;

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

/// Settings covered by the artifact cache key. Analysis delivery and input
/// identity are carried separately in the request.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct EngineOptions {
    options: DecompileOptions,
    replaceable: bool,
}

impl From<DecompileOptions> for EngineOptions {
    fn from(options: DecompileOptions) -> Self {
        Self {
            options,
            replaceable: false,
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
        self.options.bits() | (u32::from(self.replaceable) * PRESERVE_BUILTIN_ARITY)
    }

    pub fn from_flag_bits(bits: u32) -> Option<Self> {
        let options = DecompileOptions::from_flag_bits(bits & !PRESERVE_BUILTIN_ARITY)?;
        let replaceable = bits & PRESERVE_BUILTIN_ARITY != 0;
        if replaceable && options.assume_standard_libraries {
            return None;
        }
        Some(Self {
            options,
            replaceable,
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
        // Isolate every phase, including input validation and presentation.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| driver::run(self))).unwrap_or_else(
            |payload| {
                Err(DecompileFailure::message(format!(
                    "panicked: {}",
                    crate::panic_payload_message(payload.as_ref())
                )))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_unambiguous_and_round_trip() {
        for bits in 0..(PRESERVE_BUILTIN_ARITY << 1) {
            let parsed = EngineOptions::from_flag_bits(bits);
            let conflict =
                bits & PRESERVE_BUILTIN_ARITY != 0 && bits & crate::ASSUME_STANDARD_LIBRARIES != 0;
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
