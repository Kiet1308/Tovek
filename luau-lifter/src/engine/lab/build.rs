//! `new`: the whole of the new core, from bytecode to source. `new+unnamed`:
//! nobody says what the script is called; `new+unique`: no name twice.

use super::Job;
use crate::engine::run::{self, Settings, Stop, Workspace};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

thread_local! { static WORK: RefCell<Workspace> = RefCell::default(); }

static TIME: AtomicU64 = AtomicU64::new(0);

/// What `NAME`, `NAME+unnamed` and `NAME+unique` ask for.
pub(super) fn settings<'a>(mode: &str, name: &str, job: &Job<'a>) -> Option<Settings<'a>> {
    let (script, unique) = match mode.strip_prefix(name)? {
        "" => (job.name, false),
        "+unnamed" => (None, false),
        "+unique" => (job.name, true),
        _ => return None,
    };
    Some(Settings { key: job.key, script, calls: true, frames: Default::default(), replaceable: false, no_nan: false, unique, compact: false, longest: usize::MAX })
}

pub(super) fn refusal(stop: Stop) -> String {
    match stop {
        Stop::Refused(proto, fault) => format!("prototype {}, pc {}: {}", proto.0, fault.pc.0, fault.reason),
        Stop::TooLong => "too long".into(),
    }
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let settings = settings(mode, "new", job)?;
    Some(job.chunk(|chunk, _| {
        let start = Instant::now();
        // What a panic leaves behind is no good for the next file.
        let mut work = WORK.take();
        let done = run::source(chunk, &settings, &mut work);
        WORK.set(work);
        TIME.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        done.map_err(refusal)
    }))
}

pub(super) fn report() -> Option<String> {
    let time = TIME.swap(0, Relaxed);
    (time != 0).then(|| format!("the new core {:.1} ms{}", time as f64 / 1e6, super::stages::report()))
}
