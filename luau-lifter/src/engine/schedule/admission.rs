//! Pressure-only path for batches whose largest jobs cannot all run
//! together. A worker never waits for bytes while holding its job. The
//! next completion refills every slot for which a smaller job still fits.

use super::{FileScope, Mutex, Reverse, locked};
use rayon::ScopeFifo;
use std::collections::BTreeSet;

struct Queue<'a, R> {
    sizes: &'a [usize],
    pending: BTreeSet<(usize, Reverse<usize>)>,
    results: &'a mut [Option<R>],
    workers: usize,
    budget: usize,
    active: usize,
    used: usize,
    /// The sizes of all that is pending.
    left: usize,
}

impl<'a, R> Queue<'a, R> {
    fn new(
        sizes: &'a [usize],
        results: &'a mut [Option<R>],
        workers: usize,
        budget: usize,
    ) -> Self {
        Self {
            sizes,
            results,
            workers,
            budget,
            pending: sizes
                .iter()
                .enumerate()
                .map(|(i, &size)| (size, Reverse(i)))
                .collect(),
            active: 0,
            used: 0,
            left: sizes.iter().fold(0, |sum: usize, &size| sum.saturating_add(size)),
        }
    }

    /// The next job, and how much waits for each worker behind it.
    fn take(&mut self) -> Option<(usize, usize)> {
        if self.active == self.workers {
            return None;
        }
        // An oversized job runs alone, including when the allowance is
        // zero. Otherwise choose the largest fit, then the earliest input.
        let &(size, Reverse(index)) = if self.active == 0 {
            self.pending.last()?
        } else {
            let remaining = self.budget.checked_sub(self.used)?;
            self.pending.range(..=(remaining, Reverse(0))).next_back()?
        };
        self.pending.remove(&(size, Reverse(index)));
        self.left = self.left.saturating_sub(size);
        // An oversized job has all workers to itself.
        let waiting = if size > self.budget { 0 } else { self.left / self.workers };
        self.used += size;
        self.active += 1;
        Some((index, waiting))
    }

    fn publish(&mut self, index: usize, result: R) {
        self.used -= self.sizes[index];
        self.active -= 1;
        debug_assert!(self.results[index].is_none());
        self.results[index] = Some(result);
    }
}

fn fill<'scope, R: Send, F: Fn(usize) -> R + Sync>(
    scope: &ScopeFifo<'scope>,
    queue: &'scope Mutex<Queue<'_, R>>,
    work: &'scope F,
) {
    loop {
        let Some((index, waiting)) = locked(queue).take() else {
            return;
        };
        scope.spawn_fifo(move |scope| {
            let result = {
                let _scope = FileScope::enter(waiting);
                work(index)
            };
            locked(queue).publish(index, result);
            fill(scope, queue, work);
        });
    }
}

pub(super) fn run<R: Send>(
    sizes: &[usize],
    results: &mut [Option<R>],
    workers: usize,
    budget: usize,
    work: &(impl Fn(usize) -> R + Sync),
) {
    let queue = Mutex::new(Queue::new(sizes, results, workers, budget));
    rayon::scope_fifo(|scope| fill(scope, &queue, work));
    debug_assert!(locked(&queue).pending.is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_jobs_fill_open_slots_without_waiting_for_a_wave() {
        let sizes = [8, 7, 3, 2, 1, 2];
        let mut result = [None; 6];
        let mut q = Queue::new(&sizes, &mut result, 4, 10);
        assert_eq!(q.take().unwrap().0, 0);
        assert_eq!(q.take().unwrap().0, 3);
        assert!(q.take().is_none());
        q.publish(3, 3);
        assert_eq!(q.take().unwrap().0, 5);
        q.publish(0, 0);
        assert_eq!(q.take().unwrap().0, 1);
        assert_eq!(q.take().unwrap().0, 4);
        assert_eq!(q.used, 10);
        q.publish(1, 1);
        assert_eq!(q.take().unwrap().0, 2);
    }

    #[test]
    fn every_completion_order_respects_the_limit_or_admits_only_one_job() {
        fn explore(sizes: &[usize], workers: usize, limit: usize, done: &mut Vec<usize>) {
            let mut result = vec![None; sizes.len()];
            let mut queue = Queue::new(sizes, &mut result, workers, limit);
            let mut active = Vec::new();
            for completion in done.iter().copied().map(Some).chain([None]) {
                while let Some((id, _)) = queue.take() {
                    assert!(active.len() < workers);
                    assert!(!active.contains(&id) && queue.results[id].is_none());
                    active.push(id);
                    let charged = active.iter().map(|&i| sizes[i] as u128).sum::<u128>();
                    assert_eq!(charged, queue.used as u128);
                    assert!(charged <= limit as u128 || active.len() == 1);
                }
                if let Some(id) = completion {
                    let at = active.iter().position(|&i| i == id).unwrap();
                    active.swap_remove(at);
                    queue.publish(id, id);
                }
            }
            if active.is_empty() {
                assert_eq!(done.len(), sizes.len());
                assert!(queue.pending.is_empty());
                assert_eq!((queue.used, queue.active), (0, 0));
                return;
            }
            for index in active {
                done.push(index);
                explore(sizes, workers, limit, done);
                done.pop();
            }
        }
        for workers in 1..=5 {
            for limit in [0, 1, 3, 4, 5, 7, 9, 11, usize::MAX] {
                explore(&[1, 3, 0, 3, 5], workers, limit, &mut Vec::new());
                explore(
                    &[usize::MAX, 1, usize::MAX, 0, 0],
                    workers,
                    limit,
                    &mut Vec::new(),
                );
            }
        }
    }
}
