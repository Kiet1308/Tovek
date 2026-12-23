//! The way in: a script is read here, and refused if Luau could not have
//! written it. No later stage looks for that again.

mod graph;
mod guards;
mod layout;

use super::{
    Limits, budget,
    program::{Facts, GUARDED, MISPLACED, Refused, facts},
    stages::{Stage, timed},
};
use crate::{
    DecompileDiagnostic, DecompileFailure,
    deserializer::{self, bytecode::Bytecode, chunk::Chunk},
};
pub(crate) use graph::validate_graph;
pub(super) use guards::Guarded;
pub(super) use layout::mend;

/// A chunk Luau could have written, and what the check of it saw.
pub(super) struct VerifiedChunk<'a> {
    pub chunk: Chunk<'a>,
    pub facts: Facts,
}

pub(super) enum Input<'a> {
    CompilerMessage(String),
    Program(VerifiedChunk<'a>),
}

fn rejected(code: &'static str, message: String) -> DecompileFailure {
    let diagnostic = DecompileDiagnostic {
        stage: "input".into(),
        code: code.into(),
        function: "chunk".into(),
        message: message.clone(),
    };
    DecompileFailure {
        message,
        diagnostics: vec![diagnostic],
    }
}

impl<'a> Input<'a> {
    pub(super) fn read(bytes: &'a [u8], key: u8, limits: Limits) -> Result<Self, DecompileFailure> {
        if bytes.len() > limits.input_bytes {
            return Err(budget::exceeded("input_bytes"));
        }
        let decoded = timed(Stage::Read, || deserializer::deserialize(bytes, key))
            .map_err(|err| rejected("invalid_encoding", format!("deserialize: {err}")))?;
        let mut chunk = match decoded {
            Bytecode::Error(message) => return Ok(Self::CompilerMessage(message)),
            Bytecode::Chunk(chunk) => chunk,
        };
        let facts = timed(Stage::Facts, || match facts(&chunk) {
            Err(refused) if refused.code == GUARDED => {
                let guarded = guards::fold(&mut chunk).map_err(|message| Box::new(Refused { code: "instruction", message }))?;
                Ok(Facts { guarded, ..facts(&chunk)? })
            }
            Err(refused) if refused.code == MISPLACED && mend(&mut chunk) => facts(&chunk).map_err(|_| refused),
            other => other,
        }).map_err(|refused| rejected(refused.code, refused.message))?;
        facts.expansion.admit(limits)?;
        Ok(Self::Program(VerifiedChunk { chunk, facts }))
    }
}
