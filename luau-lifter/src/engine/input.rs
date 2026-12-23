//! Only this module can admit a decoded chunk into the recovery pipeline.

mod graph;
mod spelled;

use super::{
    Limits, budget,
    lab::stages::{Stage, timed},
};
use crate::{
    DecompileDiagnostic, DecompileFailure,
    bytecode_validate::{self, set},
    classes,
    deserializer::{self, bytecode::Bytecode, chunk::Chunk},
    op_code::OpCode::{LOP_GETPRIVATEFIELD, LOP_NEWCLASS, LOP_SETPRIVATEFIELD},
};
pub(crate) use graph::validate_graph;

const CLASSES: u128 = set(&[LOP_NEWCLASS, LOP_GETPRIVATEFIELD, LOP_SETPRIVATEFIELD]);

pub(super) struct VerifiedChunk<'a>(Chunk<'a>, budget::Expansion);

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
        timed(Stage::Validate, || {
            let graph = |seen| validate_graph(&chunk.functions, chunk.main, seen).map_err(|err| rejected("prototype_graph", err));
            if chunk.main >= chunk.functions.len() {
                graph(&[])?;
            }
            let seen = bytecode_validate::validate(&chunk).map_err(|err| rejected("instruction", err))?;
            let expansion = graph(&seen)?;
            expansion.admit(limits)?;
            spelled::validate(&chunk, &seen).map_err(|err| rejected("unspellable", err))?;
            if seen.iter().any(|seen| seen.any(CLASSES)) {
                classes::lower(&mut chunk).map_err(|err| rejected("classes", err))?;
            }
            bytecode_validate::admit_open_call_order(&chunk, &seen)
                .map_err(|err| rejected("open_call_order", err))?;
            Ok(Self::Program(VerifiedChunk(chunk, expansion)))
        })
    }
}

impl<'a> VerifiedChunk<'a> {
    pub fn expansion(&self) -> budget::Expansion {
        self.1
    }

    pub(super) fn into_chunk(self) -> Chunk<'a> {
        self.0
    }
}
