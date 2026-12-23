//! What is put back prints in `tests/restored_calls.rs`. Here: code that only
//! looks like a copy stays.

use super::*;
use crate::{
    deserializer::{bytecode::Bytecode, chunk::Chunk, deserialize},
    instruction::Instruction,
};

const CALLS: &[u8] = include_bytes!("../../../tests/fixtures/restored_calls.luaubc");

fn chunk() -> Chunk<'static> {
    let Ok(Bytecode::Chunk(chunk)) = deserialize(CALLS, 1) else { panic!("a chunk") };
    chunk
}

/// Every call that is put back, by its function and its words.
fn restored(chunk: &Chunk) -> Vec<(usize, std::ops::Range<usize>)> {
    let program = Program::new(chunk, 1, false);
    let recovered = recover(&program, CallFrames::default(), &mut Workspace::default());
    let of = |id: usize| recovered.calls(ProtoId(id as u32)).iter().map(move |call| (id, call.start.index()..call.end.index()));
    (0..program.protos.len()).flat_map(of).collect()
}

/// The word with another operation that takes the same operands.
fn changed(word: Instruction) -> Option<Instruction> {
    let other = |op_code| {
        Some(match op_code {
            LOP_ADD => LOP_SUB,
            LOP_SUB => LOP_ADD,
            LOP_MUL => LOP_DIV,
            LOP_ADDK => LOP_SUBK,
            LOP_SUBK => LOP_ADDK,
            LOP_MULK => LOP_DIVK,
            LOP_DIVK => LOP_MULK,
            LOP_JUMPIF => LOP_JUMPIFNOT,
            LOP_JUMPIFNOT => LOP_JUMPIF,
            LOP_JUMPIFNOTLT => LOP_JUMPIFLT,
            LOP_JUMPIFNOTLE => LOP_JUMPIFLE,
            _ => return None,
        })
    };
    Some(match word {
        Instruction::BC { op_code, a, b, c, aux } => Instruction::BC { op_code: other(op_code)?, a, b, c, aux },
        Instruction::AD { op_code, a, d, aux } => Instruction::AD { op_code: other(op_code)?, a, d, aux },
        Instruction::E { .. } => return None,
    })
}

#[test]
fn code_that_does_something_else_is_no_copy() {
    let whole = chunk();
    let mut tried = 0;
    for (id, words) in restored(&whole) {
        for pc in words {
            let Some(word) = changed(whole.functions[id].instructions[pc]) else { continue };
            let mut other = chunk();
            other.functions[id].instructions[pc] = word;
            let copy = restored(&other).into_iter().find(|(owner, words)| *owner == id && words.contains(&pc));
            assert_eq!(copy, None, "p{id} {pc}: {word:?}");
            tried += 1;
        }
    }
    assert!(tried > 30, "{tried}");
}
