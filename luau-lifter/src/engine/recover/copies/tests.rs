//! What is put back prints in `tests/restored_calls.rs`. Here: code that only
//! looks like a copy stays, and the bytecode stays whole.

use super::*;
use crate::{
    deserializer::{self, bytecode::Bytecode},
    upvalue_analysis::decode_source_lines,
};

const CALLS: &[u8] = include_bytes!("../../../../tests/fixtures/restored_calls.luaubc");
/// `luau-compile --binary -O2 -g1 restored_beside_pcall.luau`
const BESIDE: &[u8] = include_bytes!("../../../../tests/fixtures/restored_beside_pcall.luaubc");

fn chunk(bytecode: &[u8]) -> Option<Chunk<'_>> {
    match deserializer::deserialize(bytecode, 1) {
        Ok(Bytecode::Chunk(chunk)) => Some(chunk),
        _ => None,
    }
}

fn restored(chunk: &mut Chunk<'_>) -> Restored {
    restored_but_for(chunk, &[])
}

fn restored_but_for(chunk: &mut Chunk<'_>, kept: &[usize]) -> Restored {
    let mut lines: Vec<_> = chunk.functions.iter().map(decode_source_lines).collect();
    restore(chunk, &mut lines, Assumed { standard: true, ..Default::default() }, kept)
}

fn function_with(chunk: &Chunk<'_>, op: OpCode) -> usize {
    chunk.functions.iter().position(|f| f.instructions.iter().any(|&code| opcode(code) == op)).unwrap()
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
fn protected_calls_and_vector_constants_stand_beside_restored_calls() {
    let mut chunk = chunk(BESIDE).unwrap();
    let guarded = function_with(&chunk, LOP_FASTPCALL);
    // `fallback or vector.create(0, 1, 0)`
    let offset = chunk.functions.iter().position(|f| f.instructions.iter().any(|&code| {
        matches!(code, Instruction::BC { op_code: LOP_ORK, c, .. } if matches!(f.constants[usize::from(c)], Constant::Vector(..)))
    })).unwrap();
    let found = restored(&mut chunk);
    assert_eq!((found.calls[guarded].len(), found.calls[offset].len()), (2, 1));
}

/// The caller ends its own variable after the copy, for each of its closures
/// to have one.
#[test]
fn a_copy_takes_no_variable_of_its_caller_along() {
    let ends = |chunk: &Chunk<'_>| -> Vec<usize> {
        chunk.functions.iter()
            .map(|f| f.instructions.iter().filter(|&&code| opcode(code) == LOP_CLOSEUPVALS).count())
            .collect()
    };
    let mut chunk = chunk(BESIDE).unwrap();
    let counters = function_with(&chunk, LOP_CLOSEUPVALS);
    let before = ends(&chunk);
    assert_eq!(restored(&mut chunk).calls[counters].len(), 1);
    assert_eq!(ends(&chunk), before);
}

/// Only how far a function's jumps reach limits its size.
#[test]
fn a_long_function_gets_its_calls_back() {
    let mut short = chunk(CALLS).unwrap();
    let calls: Vec<usize> = restored(&mut short).calls.iter().map(Vec::len).collect();
    let caller = (0..calls.len()).max_by_key(|&function| calls[function]).unwrap();
    let mut long = chunk(CALLS).unwrap();
    let mut lines: Vec<_> = long.functions.iter().map(decode_source_lines).collect();
    let nothing = Instruction::BC { op_code: LOP_NOP, a: 0, b: 0, c: 0, aux: 0 };
    let length = long.functions[caller].instructions.len() + 40_000;
    long.functions[caller].instructions.resize(length, nothing);
    let last = *lines[caller].last().unwrap();
    lines[caller].resize(length, last);
    let found = restore(&mut long, &mut lines, Assumed { standard: true, ..Default::default() }, &[]);
    assert!(calls[caller] > 1);
    assert_eq!(found.calls[caller].len(), calls[caller]);
}

#[test]
fn a_function_that_failed_keeps_its_copies_alone() {
    let mut chunk = chunk(BESIDE).unwrap();
    let guarded = function_with(&chunk, LOP_FASTPCALL);
    let before = chunk.functions[guarded].instructions.len();
    let found = restored_but_for(&mut chunk, &[guarded]);
    assert!(found.calls[guarded].is_empty() && found.any());
    assert_eq!(chunk.functions[guarded].instructions.len(), before);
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
