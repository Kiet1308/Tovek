//! `new`: the whole of the new core, from bytecode to source. `new-time`: with
//! the time of it alone.

use super::Job;
use crate::engine::run::{self, Settings, Stop, Workspace};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

thread_local! { static WORK: RefCell<Workspace> = RefCell::default(); }

static TIME: AtomicU64 = AtomicU64::new(0);

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let (mode, with) = mode.split_once('+').unwrap_or((mode, ""));
    (mode == "new").then(|| {
        job.chunk(|chunk, key| {
            let settings = Settings { key, script: job.name, calls: with != "raw", frames: Default::default(), replaceable: with == "replaceable", no_nan: false, unique: false, longest: usize::MAX };
            let start = Instant::now();
            // What a panic leaves behind is no good for the next file.
            let mut work = WORK.take();
            let done = run::source(chunk, &settings, &mut work);
            WORK.set(work);
            TIME.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
            done.map_err(|stop| match stop {
                Stop::Refused(proto, fault) => format!("prototype {}, pc {}: {}", proto.0, fault.pc.0, fault.reason),
                Stop::TooLong => "too long".into(),
            })
        })
    })
}

pub(super) fn report() -> Option<String> {
    let time = TIME.swap(0, Relaxed);
    (time != 0).then(|| format!("the new core {:.1} ms", time as f64 / 1e6))
}
