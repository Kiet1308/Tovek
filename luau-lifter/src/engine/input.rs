//! The way in: a script is read here, and refused if Luau could not have
//! written it. No later stage looks for that again.

mod act;
mod graph;
mod guards;
mod layout;
mod settle;

use super::{
    Limits, budget,
    program::{self, Facts, GUARDED, MISPLACED, Ops, Refused, facts},
    stages::{Stage, timed},
};
use crate::{
    DecompileDiagnostic, DecompileFailure,
    classes,
    deserializer::{
        self,
        bytecode::{Bytecode, CLASSES},
        chunk::Chunk,
        function::{DebugLocal, Lines, TypedLocal},
    },
    instruction::Word,
    op_code::OpCode::{LOP_GETPRIVATEFIELD, LOP_NEWCLASS, LOP_SETPRIVATEFIELD},
};
pub(crate) use graph::validate_graph;
pub(super) use guards::Guarded;
pub(super) use layout::{Behind, mend};
pub(super) use settle::{Kept, Settled, children, settle, settles};

/// What [`classes::lower`] has to look at.
const LOWERED: Ops = Ops::of(&[LOP_NEWCLASS, LOP_GETPRIVATEFIELD, LOP_SETPRIVATEFIELD]);

/// What a function was before.
#[derive(Default)]
pub(in crate::engine) struct Before<'a> {
    pub id: usize,
    instructions: Vec<Word>,
    lines: Option<Lines<'a>>,
    debug_locals: Vec<DebugLocal>,
    local_types: Vec<TypedLocal>,
    moved: bool,
    left_out: String,
}

/// Change places: what the functions were with what they are.
pub(in crate::engine) fn exchange<'a>(chunk: &mut Chunk<'a>, before: &mut [Before<'a>]) {
    for before in before {
        let function = &mut chunk.functions[before.id];
        std::mem::swap(&mut before.instructions, &mut function.instructions);
        std::mem::swap(&mut before.lines, &mut function.lines);
        std::mem::swap(&mut before.debug_locals, &mut function.debug_locals);
        std::mem::swap(&mut before.moved, &mut function.moved);
        std::mem::swap(&mut before.left_out, &mut function.left_out);
        if let Some(types) = &mut function.type_info {
            std::mem::swap(&mut before.local_types, &mut types.local_types);
        }
    }
}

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
        let mut facts = timed(Stage::Facts, || {
            let mut guarded = Vec::new();
            let mut misplaced = None;
            loop {
                let refused = match facts(&chunk) {
                    Ok(facts) => return Ok(Facts { guarded, ..facts }),
                    Err(refused) if misplaced.is_none() && matches!(refused.code, GUARDED | MISPLACED) => refused,
                    Err(refused) => return Err(misplaced.unwrap_or(refused)),
                };
                // Of the two one may hide the other.
                let folded = guards::fold(&mut chunk).map_err(|message| Box::new(Refused { code: "instruction", message }))?;
                guarded.extend(folded);
                if refused.code == MISPLACED {
                    if mend(&mut chunk, &mut guarded, |_| Behind::Most).is_empty() {
                        return Err(refused);
                    }
                    misplaced = Some(refused);
                }
            }
        }).map_err(|refused| rejected(refused.code, refused.message))?;
        if facts.protos.iter().any(|proto| proto.ops.any(LOWERED)) {
            if chunk.version != CLASSES {
                return Err(rejected("classes", format!("bytecode version {} has no classes", chunk.version)));
            }
            classes::lower(&mut chunk).map_err(|message| rejected("classes", message))?;
            let lowered = timed(Stage::Facts, || program::facts(&chunk)).map_err(|refused| rejected(refused.code, refused.message))?;
            facts = Facts { guarded: facts.guarded, ..lowered };
        }
        facts.expansion.admit(limits)?;
        Ok(Self::Program(VerifiedChunk { chunk, facts }))
    }
}
