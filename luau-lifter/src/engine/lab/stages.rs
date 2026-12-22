//! Where the time of the core goes: `lab new` built with `--features
//! stage-times`. A stage inside another counts for itself alone. Without the
//! feature nothing is left of it: reading the clock is dear next to the work
//! on a small function.

#[derive(Clone, Copy, Debug)]
pub(in crate::engine) enum Stage {
    Read,
    Validate,
    Facts,
    Calls,
    Values,
    Decide,
    Check,
    Build,
    Names,
    Print,
}

#[cfg(not(all(feature = "stage-times", target_arch = "x86_64")))]
#[inline(always)]
pub(in crate::engine) fn timed<T>(_: Stage, work: impl FnOnce() -> T) -> T {
    work()
}

#[cfg(not(all(feature = "stage-times", target_arch = "x86_64")))]
pub(super) fn report() -> String {
    String::new()
}

#[cfg(all(feature = "stage-times", target_arch = "x86_64"))]
pub(in crate::engine) use on::timed;
#[cfg(all(feature = "stage-times", target_arch = "x86_64"))]
pub(super) use on::report;

#[cfg(all(feature = "stage-times", target_arch = "x86_64"))]
mod on {
    use super::Stage::{self, *};
    use std::{
        cell::Cell,
        sync::atomic::{AtomicU64, Ordering::Relaxed},
    };

    const ALL: [Stage; 10] = [Read, Validate, Facts, Calls, Values, Decide, Check, Build, Names, Print];
    static CYCLES: [AtomicU64; ALL.len()] = [const { AtomicU64::new(0) }; ALL.len()];
    thread_local! { static NOW: Cell<(Option<Stage>, u64)> = const { Cell::new((None, 0)) }; }

    /// From here on another stage runs; the one before.
    fn turn(to: Option<Stage>) -> Option<Stage> {
        // SAFETY: every x86-64 has this counter.
        let time = unsafe { std::arch::x86_64::_rdtsc() };
        let (stage, since) = NOW.replace((to, time));
        if let Some(stage) = stage {
            CYCLES[stage as usize].fetch_add(time - since, Relaxed);
        }
        stage
    }

    pub(in crate::engine) fn timed<T>(stage: Stage, work: impl FnOnce() -> T) -> T {
        let before = turn(Some(stage));
        let done = work();
        turn(before);
        done
    }

    pub(in crate::engine::lab) fn report() -> String {
        let of = |stage: Stage| (stage, CYCLES[stage as usize].swap(0, Relaxed) / 1_000_000);
        let all = ALL.map(of);
        let each: String = all.iter().map(|(stage, cycles)| format!(", {stage:?} {cycles}")).collect();
        format!("; million cycles {}{each}", all.iter().map(|stage| stage.1).sum::<u64>())
    }
}
