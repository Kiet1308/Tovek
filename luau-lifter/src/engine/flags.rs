//! Contract shared by native and wasm request transports. The binary
//! batch v1 header remains one byte; extended options travel in the
//! HTTP header or JSON field. Conflicting combinations fail on merge
//! even when both inputs independently denote valid settings.

use super::{
    EngineOptions, FORCE_GENERAL_CFG, PRESERVE_BUILTIN_ARITY, PRESERVE_CALL_FRAMES,
    RECOVER_METHOD_CALLS, RELAX_CALL_FRAMES,
};
use crate::{
    ASSUME_NO_NAN, ASSUME_STANDARD_LIBRARIES, COMPACT_ANNOTATIONS, COMPACT_STYLE, DONT_REUSE_VAR,
    EMIT_BINDING_PROVENANCE, NO_DEINLINE, NO_SYNTH_HELPERS, STRICT_NO_SYNTHETIC_CONTROL,
    SYNTHESIZE_ARITHMETIC_LOOPS,
};
use std::str::FromStr;

#[derive(Debug, serde::Deserialize)]
#[serde(untagged)]
pub enum Flags {
    Text(String),
    Bits(u32),
}

impl EngineOptions {
    fn checked(bits: u32) -> Result<Self, String> {
        if bits & ASSUME_STANDARD_LIBRARIES != 0 && bits & PRESERVE_BUILTIN_ARITY != 0 {
            return Err("assume-standard-libraries conflicts with preserve-builtin-arity".into());
        }
        if bits & PRESERVE_CALL_FRAMES != 0 && bits & RELAX_CALL_FRAMES != 0 {
            return Err("preserve-call-frames conflicts with relax-call-frames".into());
        }
        Self::from_flag_bits(bits).ok_or_else(|| format!("unsupported decompile flag bits: {bits}"))
    }

    pub fn try_union(self, other: Self) -> Result<Self, String> {
        Self::checked(self.bits() | other.bits())
    }

    /// Add the legacy boolean alias. False never cancels a flag sent in
    /// another part of the request.
    #[must_use]
    pub fn with_dont_reuse_var(mut self, value: bool) -> Self {
        self.options.dont_reuse_var |= value;
        self
    }

    pub fn with_request_flags(
        self,
        flags: Option<&Flags>,
        dont_reuse_var: bool,
    ) -> Result<Self, String> {
        let combined = match flags {
            None => self,
            Some(Flags::Text(s)) => self.try_union(s.parse()?)?,
            Some(Flags::Bits(bits)) => Self::checked(self.bits() | bits)?,
        };
        Ok(combined.with_dont_reuse_var(dont_reuse_var))
    }
}

impl FromStr for EngineOptions {
    type Err = String;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let raw = raw.trim();
        if let Ok(bits) = raw.parse::<u32>() {
            return Self::checked(bits);
        }
        let mut bits = 0;
        for token in raw
            .split(|c: char| matches!(c, ',' | '|' | ';') || c.is_ascii_whitespace())
            .filter(|s| !s.is_empty())
        {
            bits |= match token.replace('-', "_").to_ascii_uppercase().as_str() {
                "NONE" => 0,
                "DONT_REUSE_VAR" => DONT_REUSE_VAR,
                "NO_SYNTH_HELPERS" => NO_SYNTH_HELPERS,
                "ASSUME_NO_NAN" => ASSUME_NO_NAN,
                "STRICT_NO_SYNTHETIC_CONTROL" => STRICT_NO_SYNTHETIC_CONTROL,
                "EMIT_BINDING_PROVENANCE" => EMIT_BINDING_PROVENANCE,
                "SYNTHESIZE_ARITHMETIC_LOOPS" => SYNTHESIZE_ARITHMETIC_LOOPS,
                "COMPACT_ANNOTATIONS" => COMPACT_ANNOTATIONS,
                "COMPACT_STYLE" => COMPACT_STYLE,
                "ASSUME_STANDARD_LIBRARIES" => ASSUME_STANDARD_LIBRARIES,
                "NO_DEINLINE" => NO_DEINLINE,
                "PRESERVE_BUILTIN_ARITY" => PRESERVE_BUILTIN_ARITY,
                "FORCE_GENERAL_CFG" => FORCE_GENERAL_CFG,
                "PRESERVE_CALL_FRAMES" => PRESERVE_CALL_FRAMES,
                "RELAX_CALL_FRAMES" => RELAX_CALL_FRAMES,
                "RECOVER_METHOD_CALLS" => RECOVER_METHOD_CALLS,
                _ => return Err(format!("unsupported decompile flag: {token}")),
            };
        }
        Self::checked(bits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_round_trips_bits_and_checks_cross_channel_conflicts() {
        for mask in 0..(RECOVER_METHOD_CALLS << 1) {
            assert_eq!(
                mask.to_string().parse::<EngineOptions>().ok(),
                EngineOptions::from_flag_bits(mask)
            );
        }
        let header: EngineOptions =
            "strict-no-synthetic-control, preserve_builtin_arity|force-general-cfg"
                .parse()
                .unwrap();
        let body: Flags =
            serde_json::from_str(r#""compact-style;no-deinline PRESERVE_CALL_FRAMES""#).unwrap();
        let bits = COMPACT_STYLE | NO_DEINLINE | PRESERVE_CALL_FRAMES;
        let numeric: Flags = serde_json::from_str(&bits.to_string()).unwrap();
        let actual = header.with_request_flags(Some(&body), true).unwrap();
        assert_eq!(actual.bits(), header.bits() | bits | DONT_REUSE_VAR);
        assert_eq!(
            actual,
            header.with_request_flags(Some(&numeric), true).unwrap()
        );
        assert!(
            actual
                .try_union("relax-call-frames".parse().unwrap())
                .is_err()
        );
        assert!(
            header
                .with_request_flags(Some(&Flags::Bits(ASSUME_STANDARD_LIBRARIES)), false)
                .is_err()
        );
        assert!("invalid".parse::<EngineOptions>().is_err());
        assert!(
            "ASSUME_STANDARD_LIBRARIES,PRESERVE_BUILTIN_ARITY"
                .parse::<EngineOptions>()
                .is_err()
        );
        assert_eq!(
            "".parse::<EngineOptions>().unwrap(),
            EngineOptions::default()
        );
    }
}
