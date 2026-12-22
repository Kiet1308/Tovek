//! What the printed program calls its variables.

use super::tree::Text;

/// Beside [`super::tree::Tree::locals`].
#[derive(Debug, Default)]
pub(in crate::engine) struct Names {
    pub of: Vec<Text>,
}
