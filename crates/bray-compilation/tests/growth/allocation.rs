use std::alloc::System;
use std::sync::{Mutex, MutexGuard, PoisonError};

use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};

#[global_allocator]
static ALLOCATOR: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// The count belongs to the process, so its tests take turns.
static TURN: Mutex<()> = Mutex::new(());

/// Returns how many bytes the process has asked for so far. Freed memory still counts.
pub(crate) fn allocated() -> usize {
    ALLOCATOR.stats().bytes_allocated
}

/// Waits until no other test counts.
pub(crate) fn alone() -> MutexGuard<'static, ()> {
    // A test that failed leaves nothing behind that the next one could read.
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}
