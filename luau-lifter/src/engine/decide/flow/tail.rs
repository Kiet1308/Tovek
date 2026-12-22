//! Jumps past code.

use super::*;

/// A way that goes to no label a statement leads to.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(super) struct Exit {
    pub at: u32,
    pub last: u32,
    pub to: u32,
}

impl Flow<'_, '_> {
    /// Whether a jump above went past code into `first..end`.
    pub(super) fn passed(&self, first: u32, end: u32) -> bool {
        self.work.exits.iter().any(|exit| first <= exit.to && exit.to < end)
    }

    pub(super) fn passes(&mut self, at: u32, last: u32, to: u32) -> Result<Leave, Fault> {
        self.work.exits.push(Exit { at, last, to });
        if std::env::var_os("FLOW").is_some() {
            eprintln!("exit {at}..{last} to {to}");
            for frame in &self.work.frames {
                eprintln!("   {}..{} next {} from {} behind {} body {}", frame.first, frame.end, frame.next, frame.from, frame.behind, frame.body);
            }
        }
        Err(self.fault(last, "a jump past code"))
    }

    pub(super) fn tails(&mut self) -> Result<(), Fault> {
        Ok(())
    }
}
