//! One Rayon pool for files and functions. Large files start first. If
//! concurrent input bytes exceed the batch allowance, pick the largest
//! pending job that fits after each completion.

mod admission;
mod jobs;
pub(crate) use jobs::requests;

use rayon::prelude::*;
use std::{
    cmp::Reverse,
    panic::AssertUnwindSafe,
    sync::{
        Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

/// Concurrency limits are independent of the limits on any one request.
/// An oversize job can run alone and retains its full logical budget.
#[derive(Clone, Copy, Debug)]
pub struct BatchLimits {
    pub request: super::Limits,
    pub parallel_input_bytes: usize,
    /// Combined reservation for active recovery jobs, estimated from
    /// validated closure expansion. This is not an RSS limit. Use zero
    /// for exclusive execution or usize::MAX for input-byte scheduling only.
    pub parallel_work_bytes: usize,
}

impl Default for BatchLimits {
    fn default() -> Self {
        Self {
            request: super::Limits::default(),
            parallel_work_bytes: if cfg!(target_arch = "wasm32") {
                32 << 20
            } else {
                512 << 20
            },
            parallel_input_bytes: if cfg!(target_arch = "wasm32") {
                4 << 20
            } else {
                32 << 20
            },
        }
    }
}

/// Set by a program that decompiles one small script and is done: starting
/// the threads of a pool would take longer than the script.
static ALONE: AtomicBool = AtomicBool::new(false);

pub(crate) fn alone() {
    ALONE.store(true, Ordering::Relaxed);
}

/// So many words are worth one more thread. Planning them takes about 0.1 ms,
/// some times as long as waking one.
const WORDS_FOR_A_THREAD: usize = 1024;

fn fits(order: &[usize], sizes: &[usize], workers: usize, budget: usize) -> bool {
    // Check only the largest possible simultaneous set. Once it fits,
    // every subset also fits and we need no synchronized reservations.
    order
        .iter()
        .take(workers)
        .try_fold(budget, |left, &i| left.checked_sub(sizes[i]))
        .is_some()
}

pub(crate) fn files<R: Send>(
    sizes: &[usize],
    budget: usize,
    work: impl Fn(usize) -> R + Sync,
) -> Vec<R> {
    if sizes.is_empty() {
        return Vec::new();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if rayon::current_thread_index().is_none() {
        return rayon::join(|| in_pool(sizes, budget, &work), || ()).0;
    }
    in_pool(sizes, budget, &work)
}

fn in_pool<R: Send>(sizes: &[usize], budget: usize, work: &(impl Fn(usize) -> R + Sync)) -> Vec<R> {
    let workers = rayon::current_num_threads();
    if workers == 1 || sizes.len() < 2 {
        return (0..sizes.len()).map(work).collect();
    }
    let mut order = (0..sizes.len()).collect::<Vec<_>>();
    order.sort_unstable_by_key(|&i| (Reverse(sizes[i]), i));
    let mut results: Vec<_> = (0..sizes.len()).map(|_| None).collect();
    if fits(&order, sizes, workers, budget) {
        scatter(&order, workers, &mut results, work);
    } else {
        admission::run(sizes, &mut results, workers, budget, work);
    }
    finish(results)
}

/// How many threads the functions of a script are worth.
pub(super) fn workers(functions: usize, words: usize) -> usize {
    let worth = (words / WORDS_FOR_A_THREAD).min(functions);
    // The wasm builds have one thread, and need no pool to find that out.
    if cfg!(target_arch = "wasm32") || worth < 2 || ALONE.load(Ordering::Relaxed) {
        return 1;
    }
    worth.min(rayon::current_num_threads())
}

/// Things to do that idle threads begin with while this one goes on: see [`ahead`].
pub(super) struct Ahead<T, R> {
    steps: Mutex<Steps<T, R>>,
    done: Condvar,
}

struct Steps<T, R> {
    each: Vec<Step<T, R>>,
    /// Those to begin with, the last one first.
    order: Vec<usize>,
}

pub(super) enum Step<T, R> {
    /// Nobody has begun with it.
    Open(T),
    Begun,
    Done(R),
    /// It was taken before, or came to nothing.
    Gone,
}

impl<T, R> Ahead<T, R> {
    /// What there is for `index`: its result, or what it is made from if no
    /// other thread has begun with it.
    pub fn take(&self, index: usize) -> Step<T, R> {
        let mut steps = locked(&self.steps);
        while matches!(steps.each[index], Step::Begun) {
            steps = self.done.wait(steps).unwrap_or_else(PoisonError::into_inner);
        }
        std::mem::replace(&mut steps.each[index], Step::Gone)
    }

    fn begin(&self) -> Option<(usize, T)> {
        let steps = &mut *locked(&self.steps);
        while let Some(index) = steps.order.pop() {
            match std::mem::replace(&mut steps.each[index], Step::Begun) {
                Step::Open(input) => return Some((index, input)),
                other => steps.each[index] = other,
            }
        }
        None
    }

    fn work(&self, mut run: impl FnMut(usize, T) -> R) {
        while let Some((index, input)) = self.begin() {
            // Whoever needs what panics here does it again, and panics himself.
            let done = std::panic::catch_unwind(AssertUnwindSafe(|| run(index, input)));
            let panicked = done.is_err();
            locked(&self.steps).each[index] = done.map_or(Step::Gone, Step::Done);
            self.done.notify_all();
            if panicked {
                // What is left in the storage is no good for the next.
                return;
            }
        }
    }
}

/// `needs` everything in an order of its own, which nobody has to know before.
/// Threads with nothing else to do run ahead of it, the heaviest first. On a
/// pool that is busy all of it is left to the thread that needs it, and then no
/// more than one result is there at a time. `W`: storage of one thread.
pub(super) fn ahead<T: Send, R: Send, W: Default, O>(
    inputs: Vec<T>,
    workers: usize,
    weight: impl Fn(usize) -> usize,
    run: impl Fn(&mut W, usize, T) -> R + Sync,
    needs: impl FnOnce(&Ahead<T, R>) -> O,
) -> O {
    let mut order: Vec<_> = (0..inputs.len()).collect();
    order.sort_unstable_by_key(|&index| (weight(index), Reverse(index)));
    let each = inputs.into_iter().map(Step::Open).collect();
    let ahead = Ahead { steps: Mutex::new(Steps { each, order }), done: Condvar::new() };
    rayon::in_place_scope(|scope| {
        (1..workers).for_each(|_| scope.spawn(|_| {
            let mut work = W::default();
            ahead.work(|index, input| run(&mut work, index, input));
        }));
        let done = needs(&ahead);
        locked(&ahead.steps).order.clear();
        done
    })
}

/// A worker owns its completed items until the join. There is no global
/// output mutex and no lock is held when invoking nested work.
fn scatter<R: Send>(
    order: &[usize],
    workers: usize,
    results: &mut [Option<R>],
    work: &(impl Fn(usize) -> R + Sync),
) {
    let cursor = AtomicUsize::new(0);
    let workers = workers.min(order.len());
    let lanes: Vec<_> = (0..workers)
        .into_par_iter()
        .map(|_| {
            let mut done = Vec::with_capacity(order.len().div_ceil(workers));
            loop {
                let pos = cursor.fetch_add(1, Ordering::Relaxed);
                let Some(&index) = order.get(pos) else { break };
                done.push((index, work(index)));
            }
            done
        })
        .collect();
    for (index, result) in lanes.into_iter().flatten() {
        results[index] = Some(result);
    }
}

/// What a lock guards here is whole at any time, also if somebody panicked.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn finish<R>(results: Vec<Option<R>>) -> Vec<R> {
    results
        .into_iter()
        .map(|result| result.expect("complete indexed schedule"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_done_ahead_comes_out_as_if_it_was_done_when_it_is_needed() {
        let run = |done: &mut usize, index: usize, input: usize| {
            *done += 1;
            assert_ne!(input, 7, "somebody else does it again");
            index * 100 + input
        };
        let script = |file: usize| {
            ahead((0..40).collect(), 4, |index| index % 5, run, |ahead| {
                let mut here = 0;
                let needed = (0..40).rev().chain([3, 7]).map(|index| match ahead.take(index) {
                    Step::Done(result) => result,
                    Step::Open(input) if input != 7 => run(&mut here, index, input),
                    _ => index * 100 + index + file,
                });
                needed.collect::<Vec<_>>()
            })
        };
        for threads in [1, 4] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let files = pool.install(|| files(&[17, 15, 10, 7, 5, 2, 2, 1, 0], 16, script));
            for (file, results) in files.iter().enumerate() {
                let again = [303 + file, 707 + file];
                let expected = (0..40).rev().map(|index| index * 101 + if index == 7 { file } else { 0 }).chain(again);
                assert!(results.iter().copied().eq(expected), "{results:?}");
            }
        }
    }

    #[test]
    fn reservations_never_overflow() {
        assert!(!fits(&[0, 1], &[usize::MAX, 1], 2, usize::MAX));
        assert!(!fits(&[0], &[usize::MAX], 1, 0));
        assert!(fits(&[0, 1], &[usize::MAX, 1], 1, usize::MAX));
    }
}
