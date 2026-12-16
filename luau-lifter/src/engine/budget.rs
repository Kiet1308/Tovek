//! Deterministic request limits. Host limits do not change transformations:
//! a request either fits the same plan or returns a diagnostic.

use crate::{DecompileDiagnostic, DecompileFailure};

/// The unobserved and source-mapped formatters share this byte gate.
pub(super) struct Output {
    pub source: String,
    limit: usize,
    exceeded: bool,
}

impl Output {
    pub fn new(estimate: usize, limit: usize) -> Self {
        Self {
            source: String::with_capacity(estimate.min(limit).min(1 << 20)),
            limit,
            exceeded: false,
        }
    }

    pub fn error(&self) -> DecompileFailure {
        if self.exceeded {
            exceeded("output_bytes")
        } else {
            DecompileFailure::message("formatting failed")
        }
    }
}

impl std::fmt::Write for Output {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if text.len() > self.limit - self.source.len() {
            self.exceeded = true;
            return Err(std::fmt::Error);
        }
        self.source.push_str(text);
        Ok(())
    }
}

/// Bounds for one request, including all retries. These affect admission
/// only. Cached artifacts must still fit the consumer's delivery limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub input_bytes: usize,
    /// Total VM words across actual closure instances, including AUX.
    pub expanded_words: usize,
    pub instances: usize,
    pub closure_depth: usize,
    pub attempts: usize,
    pub output_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        let wasm = cfg!(target_arch = "wasm32");
        Self {
            input_bytes: if wasm { 16 << 20 } else { 256 << 20 },
            expanded_words: if wasm { 2 << 20 } else { 16 << 20 },
            instances: if wasm { 32 << 10 } else { 256 << 10 },
            closure_depth: if wasm { 256 } else { 1024 },
            // Initial attempt plus three sharing levels, compact branches
            // and two progressively stricter list-reconstruction settings.
            attempts: 7,
            output_bytes: if wasm { 32 << 20 } else { 256 << 20 },
        }
    }
}

pub(super) fn exceeded(name: &str) -> DecompileFailure {
    let message = format!("decompilation budget exceeded: {name}");
    DecompileFailure {
        message: message.clone(),
        diagnostics: vec![DecompileDiagnostic {
            stage: "budget".into(),
            code: name.into(),
            function: "chunk".into(),
            message,
        }],
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Expansion {
    pub words: usize,
    pub instances: usize,
    pub depth: usize,
}

impl Expansion {
    pub fn include(&mut self, child: Self) {
        self.words = self.words.saturating_add(child.words);
        self.instances = self.instances.saturating_add(child.instances);
        self.depth = self.depth.max(child.depth.saturating_add(1));
    }

    pub fn admit(self, limits: Limits) -> Result<(), DecompileFailure> {
        if self.words > limits.expanded_words {
            return Err(exceeded("expanded_words"));
        }
        if self.instances > limits.instances {
            return Err(exceeded("instances"));
        }
        if self.depth > limits.closure_depth {
            return Err(exceeded("closure_depth"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_child_is_charged_for_every_occurrence() {
        let mut parent = Expansion {
            words: 4,
            instances: 1,
            depth: 1,
        };
        let child = Expansion {
            words: 3,
            instances: 1,
            depth: 1,
        };
        parent.include(child);
        parent.include(child);
        assert_eq!(
            parent,
            Expansion {
                words: 10,
                instances: 3,
                depth: 2
            }
        );
        for _ in 0..usize::BITS {
            parent.include(parent);
        }
        assert_eq!(parent.words, usize::MAX);
        assert!(parent.admit(Limits::default()).is_err());
    }
}
