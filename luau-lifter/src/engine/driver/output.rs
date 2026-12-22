//! The text, within its limit.

use super::Context;
use crate::DecompileFailure;

pub(super) fn write(ctx: &Context<'_, '_>, body: &ast::Block, output_limit: usize) -> Result<String, DecompileFailure> {
    ptime!(S_FORMAT);
    let expected = ctx.facts.pc_count.saturating_mul(24).max(256);
    let mut output = crate::engine::budget::Output::new(expected, output_limit);
    ast::formatter::Formatter::format(body, &mut output, Default::default()).map_err(|_| output.error())?;
    Ok(output.source)
}
