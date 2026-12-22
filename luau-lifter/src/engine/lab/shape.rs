//! `shape`: the final program of the old engine, every block closed again.

use super::Job;

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    (mode == "shape").then(|| super::tree::through(job, false, super::tree::shaped))
}
