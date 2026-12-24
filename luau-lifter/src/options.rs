//! What a caller can ask for, and its forms on the way in: bits, names and the
//! two together. The bits are those of cache keys, sidecars, HTTP headers and
//! JSON fields, so none ever changes its meaning. Some asked for a thing that
//! is gone; they are still taken and change nothing.

use std::str::FromStr;

/// No name comes twice in the file.
pub const DONT_REUSE_VAR: u32 = 1 << 0;
/// Without effect: nothing makes up helpers.
pub const NO_SYNTH_HELPERS: u32 = 1 << 1;
/// `not (a < b)` may become `a >= b`.
pub const ASSUME_NO_NAN: u32 = 1 << 2;
/// Without effect: control flow that Luau has no words for is always refused.
pub const STRICT_NO_SYNTHETIC_CONTROL: u32 = 1 << 3;
/// Tell in the analysis where every variable comes from. The source stays.
pub const EMIT_BINDING_PROVENANCE: u32 = 1 << 4;
/// Without effect: nothing makes up loops.
pub const SYNTHESIZE_ARITHMETIC_LOOPS: u32 = 1 << 5;
/// Shorter comments; the analysis has the whole text.
pub const COMPACT_ANNOTATIONS: u32 = 1 << 6;
/// Values that tests choose are `if` expressions.
pub const COMPACT_STYLE: u32 = 1 << 7;
/// Without effect: it says what is assumed anyway.
pub const ASSUME_STANDARD_LIBRARIES: u32 = 1 << 8;
/// Put no call back.
pub const NO_DEINLINE: u32 = 1 << 9;
/// Any library function may be another one, with as many results as it likes.
pub const PRESERVE_BUILTIN_ARITY: u32 = 1 << 10;
/// Without effect: there is one engine.
pub const FORCE_GENERAL_CFG: u32 = 1 << 11;
/// Put no call back, as [`NO_DEINLINE`].
pub const PRESERVE_CALL_FRAMES: u32 = 1 << 12;
/// See [`CallFrames::Relaxed`].
pub const RELAX_CALL_FRAMES: u32 = 1 << 13;
/// Take no names from public libraries, and do not say which are in a script.
pub const NO_LIBRARY_NAMES: u32 = 1 << 14;

const NAMES: [(&str, u32); 15] = [
    ("DONT_REUSE_VAR", DONT_REUSE_VAR),
    ("NO_SYNTH_HELPERS", NO_SYNTH_HELPERS),
    ("ASSUME_NO_NAN", ASSUME_NO_NAN),
    ("STRICT_NO_SYNTHETIC_CONTROL", STRICT_NO_SYNTHETIC_CONTROL),
    ("EMIT_BINDING_PROVENANCE", EMIT_BINDING_PROVENANCE),
    ("SYNTHESIZE_ARITHMETIC_LOOPS", SYNTHESIZE_ARITHMETIC_LOOPS),
    ("COMPACT_ANNOTATIONS", COMPACT_ANNOTATIONS),
    ("COMPACT_STYLE", COMPACT_STYLE),
    ("ASSUME_STANDARD_LIBRARIES", ASSUME_STANDARD_LIBRARIES),
    ("NO_DEINLINE", NO_DEINLINE),
    ("PRESERVE_BUILTIN_ARITY", PRESERVE_BUILTIN_ARITY),
    ("FORCE_GENERAL_CFG", FORCE_GENERAL_CFG),
    ("PRESERVE_CALL_FRAMES", PRESERVE_CALL_FRAMES),
    ("RELAX_CALL_FRAMES", RELAX_CALL_FRAMES),
    ("NO_LIBRARY_NAMES", NO_LIBRARY_NAMES),
];

/// The first ten bits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DecompileOptions {
    pub dont_reuse_var: bool,
    /// Without effect.
    pub no_synth_helpers: bool,
    pub assume_no_nan: bool,
    /// Without effect.
    pub control_flow_policy: ControlFlowOutputPolicy,
    /// Only where the caller asks for the analysis.
    pub emit_binding_provenance: bool,
    /// Without effect.
    pub synthesize_arithmetic_loops: bool,
    /// Only with `emit_binding_provenance`.
    pub compact_annotations: bool,
    pub compact_style: bool,
    /// Without effect.
    pub assume_standard_libraries: bool,
    pub no_deinline: bool,
}

/// Without effect. Control flow that no source has is refused either way.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ControlFlowOutputPolicy {
    #[default]
    AllowCertifiedDispatcher,
    StrictNoSyntheticControl,
}

impl DecompileOptions {
    /// None for a bit that is not one of these.
    pub fn from_flag_bits(bits: u32) -> Option<Self> {
        let has = |bit| bits & bit != 0;
        let options = Self {
            dont_reuse_var: has(DONT_REUSE_VAR),
            no_synth_helpers: has(NO_SYNTH_HELPERS),
            assume_no_nan: has(ASSUME_NO_NAN),
            control_flow_policy: if has(STRICT_NO_SYNTHETIC_CONTROL) {
                ControlFlowOutputPolicy::StrictNoSyntheticControl
            } else {
                ControlFlowOutputPolicy::AllowCertifiedDispatcher
            },
            emit_binding_provenance: has(EMIT_BINDING_PROVENANCE),
            synthesize_arithmetic_loops: has(SYNTHESIZE_ARITHMETIC_LOOPS),
            compact_annotations: has(COMPACT_ANNOTATIONS),
            compact_style: has(COMPACT_STYLE),
            assume_standard_libraries: has(ASSUME_STANDARD_LIBRARIES),
            no_deinline: has(NO_DEINLINE),
        };
        (options.bits() == bits).then_some(options)
    }

    pub fn bits(self) -> u32 {
        let strict = self.control_flow_policy == ControlFlowOutputPolicy::StrictNoSyntheticControl;
        [
            (self.dont_reuse_var, DONT_REUSE_VAR),
            (self.no_synth_helpers, NO_SYNTH_HELPERS),
            (self.assume_no_nan, ASSUME_NO_NAN),
            (strict, STRICT_NO_SYNTHETIC_CONTROL),
            (self.emit_binding_provenance, EMIT_BINDING_PROVENANCE),
            (self.synthesize_arithmetic_loops, SYNTHESIZE_ARITHMETIC_LOOPS),
            (self.compact_annotations, COMPACT_ANNOTATIONS),
            (self.compact_style, COMPACT_STYLE),
            (self.assume_standard_libraries, ASSUME_STANDARD_LIBRARIES),
            (self.no_deinline, NO_DEINLINE),
        ]
        .into_iter()
        .fold(0, |bits, (set, bit)| if set { bits | bit } else { bits })
    }

    pub fn union(self, other: Self) -> Self {
        Self::from_flag_bits(self.bits() | other.bits()).expect("bits of options")
    }
}

/// What is known of the libraries the script will find.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Libraries {
    /// Those of Luau, unless the script itself replaces one.
    #[default]
    Compatibility,
    /// Any function may be another one, also in how many results it gives.
    Replaceable,
    /// The same, asked for.
    Standard,
}

/// Who may notice that a call put back has a frame of its own.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum CallFrames {
    /// Nobody: a script that may count frames keeps its copies.
    #[default]
    Conservative,
    /// Put no call back.
    Preserve,
    /// Functions that look at the frames around them, but for the called one
    /// itself.
    Relaxed,
}

/// Without effect.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum Engine {
    General,
    #[default]
    Adaptive,
}

/// All options that the source depends on, and so a key of the cache.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct EngineOptions {
    options: DecompileOptions,
    replaceable: bool,
    pub engine: Engine,
    pub frames: CallFrames,
    /// A function that is one of a public library does not take its names from
    /// there.
    pub no_library_names: bool,
}

impl From<DecompileOptions> for EngineOptions {
    fn from(options: DecompileOptions) -> Self {
        Self { options, ..Self::default() }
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
            | u32::from(self.replaceable) * PRESERVE_BUILTIN_ARITY
            | u32::from(self.engine == Engine::General) * FORCE_GENERAL_CFG
            | u32::from(self.frames == CallFrames::Preserve) * PRESERVE_CALL_FRAMES
            | u32::from(self.frames == CallFrames::Relaxed) * RELAX_CALL_FRAMES
            | u32::from(self.no_library_names) * NO_LIBRARY_NAMES
    }

    /// None for an unknown bit, and for two that contradict each other.
    pub fn from_flag_bits(bits: u32) -> Option<Self> {
        Self::checked(bits).ok()
    }

    fn checked(bits: u32) -> Result<Self, String> {
        let has = |bit| bits & bit != 0;
        if has(ASSUME_STANDARD_LIBRARIES) && has(PRESERVE_BUILTIN_ARITY) {
            return Err("assume-standard-libraries conflicts with preserve-builtin-arity".into());
        }
        if has(PRESERVE_CALL_FRAMES) && has(RELAX_CALL_FRAMES) {
            return Err("preserve-call-frames conflicts with relax-call-frames".into());
        }
        let own =
            PRESERVE_BUILTIN_ARITY | FORCE_GENERAL_CFG | PRESERVE_CALL_FRAMES | RELAX_CALL_FRAMES | NO_LIBRARY_NAMES;
        let options = DecompileOptions::from_flag_bits(bits & !own)
            .ok_or_else(|| format!("unsupported decompile flag bits: {bits}"))?;
        Ok(Self {
            options,
            replaceable: has(PRESERVE_BUILTIN_ARITY),
            engine: if has(FORCE_GENERAL_CFG) { Engine::General } else { Engine::Adaptive },
            frames: if has(PRESERVE_CALL_FRAMES) {
                CallFrames::Preserve
            } else if has(RELAX_CALL_FRAMES) {
                CallFrames::Relaxed
            } else {
                CallFrames::Conservative
            },
            no_library_names: has(NO_LIBRARY_NAMES),
        })
    }

    /// Both together, or why they cannot be.
    pub fn try_union(self, other: Self) -> Result<Self, String> {
        Self::checked(self.bits() | other.bits())
    }

    /// The field that was there before the flags. False takes nothing back
    /// that another part of the request asked for.
    #[must_use]
    pub fn with_dont_reuse_var(mut self, value: bool) -> Self {
        self.options.dont_reuse_var |= value;
        self
    }

    pub fn with_request_flags(self, flags: Option<&Flags>, dont_reuse_var: bool) -> Result<Self, String> {
        let combined = match flags {
            None => self,
            Some(Flags::Text(names)) => self.try_union(names.parse()?)?,
            Some(Flags::Bits(bits)) => Self::checked(self.bits() | bits)?,
        };
        Ok(combined.with_dont_reuse_var(dont_reuse_var))
    }
}

/// The flags of a request in JSON: names, or the number of their bits.
#[derive(Debug, serde::Deserialize)]
#[serde(untagged)]
pub enum Flags {
    Text(String),
    Bits(u32),
}

/// Names with anything between them, `-` as good as `_`, or a number.
impl FromStr for EngineOptions {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if let Ok(bits) = raw.parse::<u32>() {
            return Self::checked(bits);
        }
        let mut bits = 0;
        let between = |c: char| matches!(c, ',' | '|' | ';') || c.is_ascii_whitespace();
        for token in raw.split(between).filter(|token| !token.is_empty()) {
            let name = token.replace('-', "_").to_ascii_uppercase();
            bits |= match NAMES.iter().find(|(known, _)| *known == name) {
                Some(&(_, bit)) => bit,
                None if name == "NONE" => 0,
                None => return Err(format!("unsupported decompile flag: {token}")),
            };
        }
        Self::checked(bits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bit_is_one_option_and_one_name() {
        for (at, &(name, bit)) in NAMES.iter().enumerate() {
            assert_eq!(bit, 1 << at, "{name}");
            let alone: EngineOptions = name.parse().unwrap();
            assert_eq!((alone.bits(), EngineOptions::from_flag_bits(bit)), (bit, Some(alone)));
            assert_eq!(name.replace('_', "-").to_lowercase().parse(), Ok(alone));
            assert_ne!(alone, EngineOptions::default());
            if at < 10 {
                let options = DecompileOptions::from_flag_bits(bit).unwrap();
                assert_eq!(EngineOptions::from(options), alone);
                assert_eq!(DecompileOptions::default().union(options), options);
                assert_eq!(options.union(DecompileOptions::default()), options);
            } else {
                assert_eq!(DecompileOptions::from_flag_bits(bit), None);
            }
        }
        assert_eq!(DecompileOptions::from_flag_bits(1 << 31), None);
        assert_eq!(EngineOptions::from_flag_bits(1 << 31), None);
    }

    #[test]
    fn all_bits_go_there_and_back_but_for_those_that_contradict() {
        for bits in 0..(NO_LIBRARY_NAMES << 1) {
            let parsed = EngineOptions::from_flag_bits(bits);
            let conflict = bits & PRESERVE_BUILTIN_ARITY != 0 && bits & ASSUME_STANDARD_LIBRARIES != 0
                || bits & RELAX_CALL_FRAMES != 0 && bits & PRESERVE_CALL_FRAMES != 0;
            assert_eq!(parsed.map(EngineOptions::bits), (!conflict).then_some(bits));
            assert_eq!(bits.to_string().parse::<EngineOptions>().ok(), parsed);
        }
    }

    #[test]
    fn a_header_and_a_body_ask_together() {
        let header: EngineOptions =
            "strict-no-synthetic-control, preserve_builtin_arity|force-general-cfg".parse().unwrap();
        let body: Flags = serde_json::from_str(r#""compact-style;no-deinline PRESERVE_CALL_FRAMES""#).unwrap();
        let bits = COMPACT_STYLE | NO_DEINLINE | PRESERVE_CALL_FRAMES;
        let numeric: Flags = serde_json::from_str(&bits.to_string()).unwrap();
        let actual = header.with_request_flags(Some(&body), true).unwrap();
        assert_eq!(actual.bits(), header.bits() | bits | DONT_REUSE_VAR);
        assert_eq!(actual, header.with_request_flags(Some(&numeric), true).unwrap());
        assert!(actual.try_union("relax-call-frames".parse().unwrap()).is_err());
        assert!(header.with_request_flags(Some(&Flags::Bits(ASSUME_STANDARD_LIBRARIES)), false).is_err());
        assert!("invalid".parse::<EngineOptions>().is_err());
        assert!("ASSUME_STANDARD_LIBRARIES,PRESERVE_BUILTIN_ARITY".parse::<EngineOptions>().is_err());
        assert_eq!("".parse::<EngineOptions>().unwrap(), EngineOptions::default());
        assert_eq!("none".parse::<EngineOptions>().unwrap(), EngineOptions::default());
    }
}
