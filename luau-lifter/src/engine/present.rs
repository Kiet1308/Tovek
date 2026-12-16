//! Commit source spellings only after binding and result demand are known.

mod closures;
pub(super) mod emit;
mod selections;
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
) -> BuiltinContract {
    match policy {
        Libraries::Standard
            if !globals.dynamic_environment
                && !globals.unspellable
                && globals.written.is_empty() =>
        {
            BuiltinContract::Standard
        }
        Libraries::Compatibility if !builtins::spreads_one_result(chunk) => BuiltinContract::Legacy,
        _ => BuiltinContract::Replaceable,
    }
}
