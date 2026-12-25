//! One Rayon pool for files and functions. Large files start first. If
//! concurrent input bytes exceed the batch allowance, pick the largest
//! pending job that fits after each completion.

mod admission;
mod jobs;
pub(crate) use jobs::requests;

use rayon::prelude::*;
use std::{
    cell::Cell,
    cmp::Reverse,
    sync::{
        Mutex, MutexGuard, PoisonError,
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

thread_local! {
    // The bytes of the files that wait, for each thread. Each request restores
    // the scope it interrupted, including work stolen while executing another
    // script's function queue.
    static WAITING: Cell<usize> = const { Cell::new(0) };
}

/// Set by a program that decompiles one small script and is done: starting
/// the threads of a pool would take longer than the script.
static ALONE: AtomicBool = AtomicBool::new(false);

pub(crate) fn alone() {
    ALONE.store(true, Ordering::Relaxed);
}

/// So many words are worth one more thread for the functions of a script.
/// Planning them takes about 0.1 ms, some times as long as waking one.
const WORDS_FOR_A_THREAD: usize = 1024;

struct FileScope(usize);

impl FileScope {
    fn enter(waiting: usize) -> Self {
        Self(WAITING.replace(waiting))
    }
}
impl Drop for FileScope {
    fn drop(&mut self) {
        WAITING.set(self.0);
    }
}

/// The large ones first, which would be the last to end. What is less than a
/// hundredth of a thread's share may come at any time, and stays in the order of
/// the input: the files of one folder are written together then.
fn order(sizes: &[usize], workers: usize) -> Vec<usize> {
    let small = sizes.iter().fold(0, |sum: usize, &size| sum.saturating_add(size)) / workers / 100 + 1;
    let mut order = (0..sizes.len()).collect::<Vec<_>>();
    order.sort_unstable_by_key(|&i| (Reverse(sizes[i] / small), i));
    order
}

fn fits(sizes: &[usize], workers: usize, budget: usize) -> bool {
    // Check only the largest possible simultaneous set. Once it fits,
    // every subset also fits and we need no synchronized reservations.
    let mut largest = sizes.to_vec();
    if largest.len() > workers {
        largest.select_nth_unstable_by_key(workers, |&size| Reverse(size));
        largest.truncate(workers);
    }
    largest.iter().try_fold(budget, |left, &size| left.checked_sub(size)).is_some()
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
    let order = order(sizes, workers);
    let mut results: Vec<_> = (0..sizes.len()).map(|_| None).collect();
    if fits(sizes, workers, budget) {
        let left = AtomicUsize::new(sizes.iter().sum());
        scatter(&order, workers, &mut results, |index| {
            let waiting = left.fetch_sub(sizes[index], Ordering::Relaxed) - sizes[index];
            let _scope = FileScope::enter(waiting / workers);
            work(index)
        });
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
    // A thread with a file of its own is worth more, and all functions planned
    // at once have to be kept. But a script that is larger than what waits for
    // each thread would be the last one to end.
    if WAITING.get() > words * size_of::<u32>() { 1 } else { worth.min(rayon::current_num_threads()) }
}

/// Process an owned set of functions in cost order while preserving the
/// original occurrence number for stable local IDs and diagnostics.
pub(super) fn functions<T: Send, R: Send>(
    inputs: Vec<T>,
    words: usize,
    weight: impl Fn(&T) -> usize,
    run: impl Fn((usize, T)) -> R + Sync,
) -> Vec<R> {
    let workers = workers(inputs.len(), words);
    if workers <= 1 {
        return inputs.into_iter().enumerate().map(run).collect();
    }
    let weights = inputs.iter().map(weight).collect::<Vec<_>>();
    if weights.iter().filter(|&&n| n > 0).take(2).count() < 2 {
        return inputs.into_iter().enumerate().map(run).collect();
    }
    let mut order = (0..inputs.len()).collect::<Vec<_>>();
    order.sort_unstable_by_key(|&i| (Reverse(weights[i]), i));
    let mut results: Vec<_> = (0..inputs.len()).map(|_| None).collect();
    let inputs: Vec<_> = inputs
        .into_iter()
        .map(|input| Mutex::new(Some(input)))
        .collect();
    scatter(&order, workers, &mut results, |index| {
        let task = locked(&inputs[index])
            .take()
            .expect("one owner per occurrence");
        run((index, task))
    });
    finish(results)
}

/// A worker owns its completed items until the join. There is no global
/// output mutex and no lock is held when invoking nested work.
fn scatter<R: Send>(
    order: &[usize],
    workers: usize,
    results: &mut [Option<R>],
    work: impl Fn(usize) -> R + Sync,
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
    fn nested_work_returns_in_input_order_under_pressure() {
        let sizes = [17, 15, 10, 7, 5, 2, 2, 1, 0];
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let result = pool.install(|| {
            files(&sizes, 16, |i| {
                functions(vec![1, 4, 2, 5], 4096, |&w| w, |(id, v)| (i, id, v))
            })
        });
        for (i, values) in result.iter().enumerate() {
            assert_eq!(values, &[(i, 0, 1), (i, 1, 4), (i, 2, 2), (i, 3, 5)]);
        }
    }

    #[test]
    fn a_script_gets_threads_by_its_size_and_none_while_files_wait() {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
        pool.install(|| {
            let all = [(9, 2047), (9, 2048), (1, 9000), (3, 9000), (9, 9000)];
            assert_eq!(all.map(|(functions, words)| workers(functions, words)), [1, 2, 1, 3, 4]);
            let _scope = FileScope::enter(40_000);
            assert_eq!([9999, 10_000].map(|words| workers(9, words)), [1, 4]);
        });
    }

    #[test]
    fn only_the_large_ones_leave_the_order_of_the_input() {
        assert_eq!(order(&[30, 5000, 2, 50, 9000, 4], 1), [4, 1, 0, 2, 3, 5]);
        // With more threads the share of each is smaller, and 30 is much of it.
        assert_eq!(order(&[2, 30, 90, 4], 4), [2, 1, 3, 0]);
        assert_eq!(order(&[0, usize::MAX, 1], 2), [1, 0, 2]);
    }

    #[test]
    fn reservations_never_overflow() {
        assert!(!fits(&[1, usize::MAX], 2, usize::MAX));
        assert!(!fits(&[usize::MAX], 1, 0));
        assert!(fits(&[1, usize::MAX], 1, usize::MAX));
        // The largest count, wherever they are.
        assert!(fits(&[1, 5, 2, 7, 3], 2, 12));
        assert!(!fits(&[1, 5, 2, 7, 3], 2, 11));
    }
}
