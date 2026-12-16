//! One Rayon pool for files and functions. Large files start first. If
//! concurrent input bytes exceed the batch allowance, admit a smaller
//! wave. No worker waits on a semaphore while holding decompiler state.

use parking_lot::Mutex;
use rayon::prelude::*;
use std::{
    cell::Cell,
    cmp::Reverse,
    sync::atomic::{AtomicUsize, Ordering},
};

/// Admission is based on input bytes, independent of the limits on any one
/// request. An oversize job can run alone and retains its full logical budget.
#[derive(Clone, Copy, Debug)]
pub struct BatchLimits {
    pub request: super::Limits,
    pub parallel_input_bytes: usize,
}

impl Default for BatchLimits {
    fn default() -> Self {
        Self {
            request: super::Limits::default(),
            parallel_input_bytes: if cfg!(target_arch = "wasm32") {
                4 << 20
            } else {
                32 << 20
            },
        }
    }
}

thread_local! {
    // Each request restores the scope it interrupted, including work stolen
    // while executing another script's function queue.
    static FILE_PRESSURE: Cell<usize> = const { Cell::new(1) };
}

struct FileScope(usize);

impl FileScope {
    fn enter(remaining: usize) -> Self {
        Self(FILE_PRESSURE.replace(remaining.max(1)))
    }
}
impl Drop for FileScope {
    fn drop(&mut self) {
        FILE_PRESSURE.set(self.0);
    }
}

fn wave(order: &[usize], sizes: &[usize], workers: usize, budget: usize) -> usize {
    let mut left = budget;
    for (position, &index) in order.iter().take(workers).enumerate() {
        let Some(next) = left.checked_sub(sizes[index]) else {
            return position.max(1);
        };
        left = next;
    }
    // Even the largest simultaneous jobs fit. Stream the entire suffix.
    order.len()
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
    let mut remaining = order.as_slice();
    while !remaining.is_empty() {
        let length = wave(remaining, sizes, workers, budget);
        let (current, next) = remaining.split_at(length);
        if length == 1 {
            let _scope = FileScope::enter(1);
            results[current[0]] = Some(work(current[0]));
        } else {
            scatter(current, workers, &mut results, |index, pending| {
                let _scope = FileScope::enter(pending);
                work(index)
            });
        }
        remaining = next;
    }
    finish(results)
}

/// Process an owned set of functions in cost order while preserving the
/// original occurrence number for stable local IDs and diagnostics.
pub(super) fn functions<T: Send, R: Send>(
    inputs: Vec<T>,
    words: usize,
    weight: impl Fn(&T) -> usize,
    run: impl Fn((usize, T)) -> R + Sync,
) -> Vec<R> {
    let workers = if words < crate::PARALLEL_INSTRUCTIONS || inputs.len() < 2 {
        1
    } else {
        let pressure = FILE_PRESSURE.get();
        let capacity = rayon::current_num_threads();
        // With files waiting, prefer file-level parallelism. Permit a
        // large straggler to lend its functions to idle workers.
        if pressure >= capacity && words < 8 * crate::PARALLEL_INSTRUCTIONS {
            1
        } else {
            capacity.min(inputs.len())
        }
    };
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
    scatter(&order, workers, &mut results, |index, _| {
        let task = inputs[index]
            .lock()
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
    work: impl Fn(usize, usize) -> R + Sync,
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
                done.push((index, work(index, order.len() - pos)));
            }
            done
        })
        .collect();
    for (index, result) in lanes.into_iter().flatten() {
        results[index] = Some(result);
    }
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
    fn all_waves_are_bounded_or_exclusive_and_every_index_runs_once() {
        let sizes = [17, 15, 10, 7, 5, 2, 2, 1, 0];
        for workers in 1..=12 {
            for limit in 0..=64 {
                let order: Vec<_> = (0..sizes.len()).collect();
                let mut left = order.as_slice();
                while !left.is_empty() {
                    let n = wave(left, &sizes, workers, limit);
                    assert!(n > 0);
                    let peak: usize = left[..n].iter().take(workers).map(|&i| sizes[i]).sum();
                    assert!(peak <= limit || n == 1);
                    left = &left[n..];
                }
            }
        }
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
    fn reservations_never_overflow() {
        assert_eq!(wave(&[0, 1], &[usize::MAX, 1], 2, usize::MAX), 1);
        assert_eq!(wave(&[0], &[usize::MAX], 1, 0), 1);
    }
}
