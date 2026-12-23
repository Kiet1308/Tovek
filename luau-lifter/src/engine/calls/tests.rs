//! What is put back prints in `tests/restored_calls.rs`. Here: code that only
//! looks like a copy stays.

use super::*;
use crate::{
    deserializer::{bytecode::Bytecode, chunk::Chunk, deserialize},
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
fn changed(word: Word) -> Option<Word> {
    let code = match word.code {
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
    };
    Some(Word { code, ..word })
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

/// Functions that do the same are left out for all who ask later, but not those
/// behind them, and not those that came later.
#[test]
fn what_is_left_out_of_a_row_stays_out() {
    let of = |helper: u32| Start::bare(3, ProtoId(helper));
    let mut starts = Starts::new(true);
    starts.add((0..6).map(of));
    let rest = |starts: &Starts, same: std::ops::Range<u32>| {
        let mut row = starts.at(3, [0; 3]);
        let first = row.next().expect("the first").helper.0;
        row.leave_out(|start| same.contains(&start.helper.0));
        [first].into_iter().chain(row.map(|start| start.helper.0)).collect::<Vec<_>>()
    };
    assert_eq!(rest(&starts, 0..3), [0, 3, 4, 5]);
    // Known by now, whatever is asked.
    assert_eq!(rest(&starts, 0..0), [0, 3, 4, 5]);
    assert_eq!(rest(&starts, 0..5), [0, 5]);
    starts.add([of(6)]);
    assert_eq!(rest(&starts, 0..6), [0, 6]);
    assert_eq!(starts.at(3, [0; 3]).count(), 7);
}
