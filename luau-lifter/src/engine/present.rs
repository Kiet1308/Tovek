//! Commit source spellings only after binding and result demand are known.

mod closures;
pub(super) mod emit;
mod decisions;
use super::Libraries;
use crate::{DecompileOptions, builtins, deserializer::chunk::Chunk};
use ast::untruncate_arguments::BuiltinContract;

pub(super) fn standard_libraries(options: DecompileOptions, globals: &ast::ChunkGlobals) -> bool {
    options.assume_standard_libraries
        && !globals.dynamic_environment
        && !globals.unspellable
        && globals.written.is_empty()
}

pub(super) fn builtin_contract(
    policy: Libraries,
    chunk: &Chunk<'_>,
    globals: &ast::ChunkGlobals,
    inlines: bool,
) -> BuiltinContract {
    match policy {
        Libraries::Standard
            if !globals.dynamic_environment
                && !globals.unspellable
                && globals.written.is_empty() =>
        {
            BuiltinContract::Standard
        }
        // A compiler that inlines takes one value of a builtin that gives one,
        // with parentheses around the call or without. So does Roblox's,
        // which compiles what it ships at that level whether or not the
        // chunk has a call to inline.
        Libraries::Compatibility if !builtins::spreads_one_result(chunk) => {
            if inlines || globals.reused_registers { BuiltinContract::Standard } else { BuiltinContract::Legacy }
        }
        _ => BuiltinContract::Replaceable,
    }
}
