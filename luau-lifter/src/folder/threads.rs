//! Threads for files. To open, make or write one is mostly waiting, so they
//! stand beside the threads that decompile, however few of those there are.

use rayon::{Scope, ThreadPool, ThreadPoolBuilder};
use std::sync::LazyLock;

/// As many as there are cores: a virus scanner looks at a dump that nobody has
/// read yet file by file, on as many cores as files are opened at once. What it
/// has seen, 24 threads read in half the time that eight take.
pub(super) static FILES: LazyLock<ThreadPool> = LazyLock::new(|| {
    let threads = std::thread::available_parallelism().map_or(8, |cores| cores.get().max(8));
    // They look into the scripts as well, which wants the stack of the others.
    ThreadPoolBuilder::new().num_threads(threads).stack_size(luau_lifter::DECOMPILE_STACK_BYTES).build().expect("start the threads for files")
});

/// Does `work` for `first`, for all that gives, and so on. Each is a task of
/// its own: to go down a tree of folders depth by depth would be to wait for
/// the slowest thread at every depth.
pub(super) fn everywhere<T: Send>(first: T, work: impl Fn(T) -> Vec<T> + Sync) {
    fn go<'a, T: Send + 'a>(scope: &Scope<'a>, at: T, work: &'a (impl Fn(T) -> Vec<T> + Sync)) {
        for next in work(at) {
            scope.spawn(move |scope| go(scope, next, work));
        }
    }
    FILES.scope(|scope| go(scope, first, &work));
}
