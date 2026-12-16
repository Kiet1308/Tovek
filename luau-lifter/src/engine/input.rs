//! Only this module can admit a decoded chunk into the recovery pipeline.

use crate::{
    DecompileDiagnostic, DecompileFailure, bytecode_validate,
    deserializer::{self, bytecode::Bytecode, chunk::Chunk},
    validate_prototype_graph, validate_source_spellings,
};

pub(super) struct VerifiedChunk<'a>(Chunk<'a>);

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
    pub(super) fn read(bytes: &'a [u8], key: u8) -> Result<Self, DecompileFailure> {
        let decoded = deserializer::deserialize(bytes, key)
            .map_err(|err| rejected("invalid_encoding", format!("deserialize: {err}")))?;
        let chunk = match decoded {
            Bytecode::Error(message) => return Ok(Self::CompilerMessage(message)),
            Bytecode::Chunk(chunk) => chunk,
        };
        validate_prototype_graph(&chunk.functions, chunk.main)
            .map_err(|err| rejected("prototype_graph", err))?;
        validate_source_spellings(&chunk).map_err(|err| rejected("unspellable", err))?;
        bytecode_validate::validate(&chunk).map_err(|err| rejected("instruction", err))?;
        bytecode_validate::admit_open_call_order(&chunk)
            .map_err(|err| rejected("open_call_order", err))?;
        Ok(Self::Program(VerifiedChunk(chunk)))
    }
}

impl<'a> VerifiedChunk<'a> {
    pub(super) fn into_chunk(self) -> Chunk<'a> {
        self.0
    }
}
