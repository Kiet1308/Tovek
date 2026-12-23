//! How large a request may be. A limit only admits or refuses: no source ever
//! depends on one.

use crate::{DecompileDiagnostic, DecompileFailure};

/// The limits of one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub input_bytes: usize,
    /// The words of all functions, each as often as it is made at a place.
    pub expanded_words: usize,
    /// How many functions that are.
    pub instances: usize,
    /// How deep they lie in each other.
    pub closure_depth: usize,
    /// One is made. None refuses every program.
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
