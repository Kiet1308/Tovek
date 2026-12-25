//! `new`: the whole of the core, from bytecode to source. `new+unnamed`:
//! nobody says what the script is called; `new+unique`: no name twice; `new+own`:
//! without the names of public libraries.

use super::Job;
use crate::engine::{
    input::VerifiedChunk,
    run::{self, Settings, Stop, Workspace},
    ssa,
};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

thread_local! { static WORK: RefCell<Option<Workspace>> = RefCell::default(); }

static TIME: AtomicU64 = AtomicU64::new(0);

/// What `NAME` and any of `+unnamed`, `+unique`, `+raw` (no call put back),
/// `+replaceable` and `+own` (no names of public libraries) ask for.
pub(super) fn settings<'a>(mode: &str, name: &str, job: &Job<'a>) -> Option<Settings<'a>> {
    let mut with = mode.strip_prefix(name)?.split('+');
    let mut settings = Settings {
        key: job.key, script: job.name, calls: true, frames: Default::default(), replaceable: false, no_nan: false,
        unique: false, compact: false, longest: usize::MAX, library: super::library::table(), game: job.game,
    };
    if with.next() != Some("") {
        return None;
    }
    for with in with {
        match with {
            "unnamed" => settings.script = None,
            "unique" => settings.unique = true,
            "raw" => settings.calls = false,
            "replaceable" => settings.replaceable = true,
            "own" => settings.library = None,
            _ => return None,
        }
    }
    Some(settings)
}

pub(super) fn refusal(stop: Stop) -> String {
    match stop {
        Stop::Refused(proto, fault) => format!("prototype {}, pc {}: {}", proto.0, fault.pc.0, fault.reason),
        Stop::TooLong => "too long".into(),
        Stop::Asks(_) => ssa::ASKS.into(),
    }
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let settle = mode == "settle";
    let settings = settings(if settle { "new" } else { mode }, "new", job)?;
    Some(job.input(|VerifiedChunk { mut chunk, mut facts }| {
        let start = Instant::now();
        if settle {
            let some = !super::super::input::settle(&mut chunk, &[], None).is_empty();
            if !some && std::env::var_os("ALL").is_none() {
                return Ok(String::new());
            }
            facts = super::super::program::facts(&chunk).map_err(|refused| format!("SETTLED {}", refused.message))?;
        }
        // What a panic leaves behind is no good for the next file.
        let mut work = WORK.take().unwrap_or_default();
        let done = run::in_order(&mut chunk, facts, |chunk, facts, left| run::source(chunk, facts, left, &settings, &mut work));
        WORK.set(Some(work));
        TIME.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        done.map(|(text, _)| text).map_err(refusal)
    }))
}

pub(super) fn report() -> Option<String> {
    let time = TIME.swap(0, Relaxed);
    (time != 0).then(|| format!("the new core {:.1} ms{}", time as f64 / 1e6, crate::engine::stages::report()))
}
