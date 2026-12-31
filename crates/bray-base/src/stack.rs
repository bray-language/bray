use std::cell::Cell;
use std::io;
use std::panic::resume_unwind;
use std::thread::{Builder, Scope, ScopedJoinHandle};

/// The stack of a thread that follows expressions. It has room for the deepest expression that the parser accepts, also
/// in an unoptimized compiler. A thread takes memory only for the part of its stack that it uses.
const LARGE_STACK_BYTES: usize = 256 * 1024 * 1024;

// rust-style: allow(global-mutable-state, reason = "how large a stack is belongs to its thread, not to the work on it")
thread_local! {
    static HAS_LARGE_STACK: Cell<bool> = const { Cell::new(false) };
}

/// Whether the current thread has a large stack.
pub fn has_large_stack() -> bool {
    HAS_LARGE_STACK.get()
}

/// Runs `work` on a new thread with a large stack.
///
/// Default stacks are too small to follow a deep expression, and the main thread's stack differs between platforms.
pub fn spawn_on_large_stack<'scope, T: Send + 'scope>(
    scope: &'scope Scope<'scope, '_>,
    work: impl FnOnce() -> T + Send + 'scope,
) -> io::Result<ScopedJoinHandle<'scope, T>> {
    Builder::new().stack_size(LARGE_STACK_BYTES).spawn_scoped(scope, || {
        HAS_LARGE_STACK.set(true);

        work()
    })
}

/// Runs `work` on a thread with a large stack while the current thread waits. That is the current thread when it has
/// one.
pub fn with_large_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    if has_large_stack() {
        return work();
    }

    let mut work = Some(work);

    let finished = std::thread::scope(|scope| {
        // Without a new thread, the work runs on the current one. That is enough for almost every program.
        let thread = spawn_on_large_stack(scope, || work.take().map(|work| work())).ok()?;

        thread.join().unwrap_or_else(|panic| resume_unwind(panic))
    });

    finished.unwrap_or_else(|| {
        let work = work.take().expect("work that no thread took is still here");

        work()
    })
}

#[cfg(test)]
mod tests {
    use std::thread::current;

    use super::{has_large_stack, with_large_stack};

    #[test]
    fn work_gets_a_large_stack_once() {
        assert!(!has_large_stack());

        let (outer, inner) = with_large_stack(|| {
            assert!(has_large_stack());

            (current().id(), with_large_stack(|| current().id()))
        });

        assert_ne!(outer, current().id());
        assert_eq!(outer, inner);
    }
}
