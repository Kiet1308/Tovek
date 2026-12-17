//! What is put back prints in `tests/restored_calls.rs`. Here: code that only
//! looks like a copy stays, and the bytecode stays whole.

use super::*;
use crate::{
    deserializer::{self, bytecode::Bytecode},
    upvalue_analysis::decode_source_lines,
};

const CALLS: &[u8] = include_bytes!("../../../../tests/fixtures/restored_calls.luaubc");

fn chunk(bytecode: &[u8]) -> Option<Chunk<'_>> {
    match deserializer::deserialize(bytecode, 1) {
        Ok(Bytecode::Chunk(chunk)) => Some(chunk),
        _ => None,
    }
}

fn restored(chunk: &mut Chunk<'_>) -> Restored {
    let mut lines: Vec<_> = chunk.functions.iter().map(decode_source_lines).collect();
    restore(chunk, &mut lines, false)
}

/// The instructions of the input that calls replaced.
fn replaced(chunk: &Chunk<'_>, restored: &Restored) -> Vec<(usize, usize)> {
    let mut gone = Vec::new();
    for (function, f) in chunk.functions.iter().enumerate() {
        if let Some(Some(origins)) = restored.origins.get(function) {
            let calls = &restored.calls[function];
            let stays = |pc: usize| {
                (0..origins.len() - 1).any(|new| origins[new] as usize == pc && !calls.contains(&(new as u32)))
            };
            gone.extend((0..f.instructions.len()).filter(|&pc| !stays(pc)).map(|pc| (function, pc)));
        }
    }
    gone
}

/// The instruction with another operation that takes the same operands.
fn changed(instruction: Instruction) -> Option<Instruction> {
    let other = |op_code| {
        Some(match op_code {
            LOP_ADD => LOP_SUB,
            LOP_SUB => LOP_ADD,
            LOP_MUL => LOP_DIV,
            LOP_ADDK => LOP_SUBK,
            LOP_SUBK => LOP_ADDK,
            LOP_MULK => LOP_DIVK,
            LOP_DIVK => LOP_MULK,
            LOP_SETTABLE => LOP_GETTABLE,
            LOP_SETTABLEKS => LOP_GETTABLEKS,
            LOP_JUMPIF => LOP_JUMPIFNOT,
            LOP_JUMPIFNOT => LOP_JUMPIF,
            LOP_JUMPIFNOTLT => LOP_JUMPIFLT,
            LOP_JUMPIFNOTLE => LOP_JUMPIFLE,
            _ => return None,
        })
    };
    Some(match instruction {
        Instruction::BC { op_code, a, b, c, aux } => Instruction::BC { op_code: other(op_code)?, a, b, c, aux },
        Instruction::AD { op_code, a, d, aux } => Instruction::AD { op_code: other(op_code)?, a, d, aux },
        Instruction::E { .. } => return None,
    })
}

#[test]
fn code_that_does_something_else_is_no_copy() {
    let original = chunk(CALLS).unwrap();
    let mut whole = chunk(CALLS).unwrap();
    let found = restored(&mut whole);
    let mut tried = 0;
    for (function, pc) in replaced(&original, &found) {
        let Some(instruction) = changed(original.functions[function].instructions[pc]) else {
            continue;
        };
        let mut other = chunk(CALLS).unwrap();
        other.functions[function].instructions[pc] = instruction;
        let found = restored(&mut other);
        let gone = replaced(&original, &found);
        assert!(!gone.contains(&(function, pc)), "p{function} {pc}: {instruction:?}");
        tried += 1;
    }
    assert!(tried > 30, "{tried}");
}

#[test]
fn rewritten_bytecode_is_valid() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut calls = 0;
    for entry in std::fs::read_dir(fixtures).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "luaubc") {
            continue;
        }
        let bytecode = std::fs::read(&path).unwrap();
        let Some(mut chunk) = chunk(&bytecode) else { continue };
        if crate::bytecode_validate::validate(&chunk).is_err() {
            continue;
        }
        let found = restored(&mut chunk);
        calls += found.calls.iter().map(Vec::len).sum::<usize>();
        if let Err(error) = crate::bytecode_validate::validate(&chunk) {
            panic!("{}: {error}", path.display());
        }
        for (f, calls) in chunk.functions.iter().zip(&found.calls) {
            for &pc in calls {
                assert!(matches!(f.instructions[pc as usize], Instruction::BC { op_code: LOP_CALL, .. }));
            }
        }
    }
    assert!(calls > 50, "{calls}");
}

#[test]
fn a_function_without_line_info_stays() {
    let mut chunk = chunk(CALLS).unwrap();
    for f in &mut chunk.functions {
        f.line_info_delta = None;
        f.abs_line_info_delta = None;
    }
    assert!(restored(&mut chunk).calls.iter().all(Vec::is_empty));
}
