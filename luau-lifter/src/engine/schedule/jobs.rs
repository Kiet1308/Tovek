//! A bounded window of validated inputs gives the scheduler the actual
//! closure expansion. A shared child is charged once per occurrence.
//! Persist the parsed program until its owner runs, never parse it twice.

use super::{BatchLimits, Mutex, files};
use crate::{
    DecompileFailure,
    engine::{Request, budget::Expansion, driver, input::Input, isolated},
    prof, profile,
};

type Output = Result<String, String>;

struct Ready<'a> {
    request: Request<'a>,
    input: Result<Input<'a>, DecompileFailure>,
}

// Reservation units, not an RSS guarantee. Include the retained encoding,
// an allowance for decoded metadata, per-word structures and per-function
// state. Output strings, allocator page reuse and host stacks are external.
fn reservation(bytes: usize, expansion: Expansion) -> usize {
    bytes
        .saturating_mul(4)
        .saturating_add(expansion.words.saturating_mul(1024))
        .saturating_add(expansion.instances.saturating_mul(8 << 10))
        .saturating_add(64 << 10)
}

impl<'a> Ready<'a> {
    fn read(request: Request<'a>, limits: BatchLimits) -> Self {
        let input = isolated(|| {
            let _total = prof::Timer::new(&prof::TOTAL);
            let _timer = prof::Timer::new(&prof::DESER_LIFT);
            let _context =
                ast::telemetry::enter(profile::context(request.script_name, request.bytecode));
            let _span = ast::telemetry::Span::new("BATCH_DECODE");
            Input::read(request.bytecode, request.encode_key, limits.request)
        });
        Self { request, input }
    }

    fn weight(&self) -> usize {
        let expansion = match &self.input {
            Ok(Input::Program(program)) => program.expansion(),
            _ => Expansion::default(),
        };
        reservation(self.request.bytecode.len(), expansion)
    }

    fn run(self, limits: BatchLimits) -> Output {
        isolated(|| driver::run(self.request, limits.request, None, Some(self.input)))
            .map(|result| result.source)
            .map_err(|error| error.message)
    }
}

// Restrict pending validated programs as well as running requests. Any
// single oversized request follows the usual single-input path.
fn window(sizes: &[usize], limit: usize) -> usize {
    let mut left = limit;
    let max = sizes.len().min(2048);
    for (i, &size) in sizes[..max].iter().enumerate() {
        let Some(next) = left.checked_sub(size) else {
            return i.max(1);
        };
        left = next;
    }
    max
}

pub(crate) fn requests<'a>(
    len: usize,
    limits: BatchLimits,
    request: impl Fn(usize) -> Request<'a> + Sync,
) -> Vec<Output> {
    let sizes = (0..len)
        .map(|i| request(i).bytecode.len())
        .collect::<Vec<_>>();
    let single = |i| {
        request(i)
            .execute_with_limits(limits.request, None)
            .map(|result| result.source)
            .map_err(|error| error.message)
    };
    if len < 2 || limits.parallel_work_bytes == usize::MAX || rayon::current_num_threads() == 1 {
        return files(&sizes, limits.parallel_input_bytes, single);
    }

    let cap = limits
        .parallel_input_bytes
        .min(limits.parallel_work_bytes / 16)
        .min(8 << 20);
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let start = out.len();
        let count = window(&sizes[start..], cap);
        let raw = &sizes[start..start + count];
        if count == 1 {
            out.extend(files(raw, limits.parallel_input_bytes, |_| single(start)));
            continue;
        }
        let prepared = files(raw, cap, |index| {
            let job = Ready::read(request(start + index), limits);
            (job.weight(), Mutex::new(Some(job)))
        });
        let costs = prepared.iter().map(|(cost, _)| *cost).collect::<Vec<_>>();
        out.extend(files(&costs, limits.parallel_work_bytes, |i| {
            let job = prepared[i]
                .1
                .lock()
                .take()
                .expect("one owner per validated request");
            job.run(limits)
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_bytes_are_bounded_even_with_empty_or_oversized_programs() {
        for limit in [0, 1, 2, 4, 9, 12, usize::MAX] {
            let sizes = [0, 5, 1, 0, usize::MAX, 1, 6, 3, 3, 3, 0];
            let mut rest = sizes.as_slice();
            while !rest.is_empty() {
                let n = window(rest, limit);
                assert!(n > 0);
                let sum: u128 = rest[..n].iter().map(|&s| s as u128).sum();
                assert!(sum <= limit as u128 || n == 1);
                rest = &rest[n..];
            }
        }
        assert_eq!(window(&[0; 4096], 0), 2048);
    }

    #[test]
    fn reserved_work_counts_actual_closure_occurrences_and_saturates() {
        let f = Expansion {
            words: 10,
            instances: 1,
            depth: 1,
        };
        let mut expanded = f;
        expanded.include(f);
        assert!(reservation(10, expanded) > reservation(10, f));
        assert_eq!(reservation(usize::MAX, f), usize::MAX);
        assert_eq!(
            reservation(
                1,
                Expansion {
                    words: usize::MAX,
                    ..f
                }
            ),
            usize::MAX
        );
        assert_eq!(
            reservation(
                1,
                Expansion {
                    instances: usize::MAX,
                    ..f
                }
            ),
            usize::MAX
        );
        let job = Ready::read(
            Request::new(
                include_bytes!("../../../tests/fixtures/guarded_results.luaubc"),
                1,
            ),
            BatchLimits::default(),
        );
        assert!(matches!(job.input, Ok(Input::Program(_))));
        assert!(job.weight() > reservation(job.request.bytecode.len(), Expansion::default()));
    }
}
