//! A 700-arm `if`/`elseif` chain in a loop of the main chunk.
//!
//! The fixture was compiled with `luau-compile --binary -O2 -g1
//! --fflags=false` from
//!
//! ```lua
//! local out = 0
//! for i = 0, 3 do
//!     if i == 0 then out += 0
//!     elseif i == 1 then out += 1
//!     -- ... one arm per i up to 699
//!     else continue end
//! end
//! print(out)
//! ```
//!
//! Each `elseif` nests the next `if` in the previous `else`, and the passes
//! recurse once per level. On default stacks (1 MiB main thread, 2 MiB
//! workers) such a chain overflowed and aborted the process past any
//! `catch_unwind` (fr-dynamic F2: a 250-arm chain killed the CLI, a 900-arm
//! one the web-server). Every decompiling thread now gets
//! `DECOMPILE_STACK_BYTES`.

use luau_lifter::{DecompileOptions, try_decompile_bytecode_artifact_with_diagnostics};

const BYTECODE: &[u8] = include_bytes!("fixtures/long_elseif_chain.luaubc");

#[test]
fn long_elseif_chain_decompiles_on_the_decompile_stack() {
    let _ = luau_lifter::configure_thread_pool(0);
    let source = luau_lifter::with_decompile_stack(|| {
        try_decompile_bytecode_artifact_with_diagnostics(BYTECODE, 1, None, DecompileOptions::default())
            .map(|artifact| artifact.source)
    })
    .expect("the chain decompiles");
    assert_eq!(source.matches("elseif").count(), 699, "{}", &source[..source.len().min(400)]);
}

/// Guards in a row are written as one chain, or as one condition where all go to
/// one place. Luau reads up to a thousand of either. Built with
/// `luau-compile --binary -O1 -g0` from 1,100 times `if x == 1 then return "1"
/// end` and, in a loop, 1,100 times `if item.a1 then continue end`.
#[test]
fn guards_are_parted_where_luau_would_read_no_more() {
    let bytecode = include_bytes!("fixtures/many_guards.luaubc");
    let source = luau_lifter::with_decompile_stack(|| {
        luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, DecompileOptions::default())
    })
    .expect("decompiles");
    let (mut arms, mut operands) = (0, 0);
    let (mut most_arms, mut most_operands) = (0, 0);
    for line in source.lines().map(str::trim_start) {
        arms = if line.starts_with("elseif ") { arms + 1 } else if line.starts_with("if ") { 0 } else { arms };
        operands = if line.starts_with("or ") { operands + 1 } else { 0 };
        (most_arms, most_operands) = (most_arms.max(arms), most_operands.max(operands));
    }
    assert!((900..990).contains(&most_arms) && (900..990).contains(&most_operands), "{most_arms} {most_operands}");
    assert_eq!((source.matches("return \"").count(), source.matches("item.a").count()), (1100, 1100));
}
