//! The thread pool planning runs on. OXC's parser recurses once per nesting level, so a deeply nested source file
//! needs more stack than the 2 MiB a spawned thread gets by default; an overflow aborts the process, which
//! `catch_unwind` cannot contain.

use std::sync::OnceLock;

use rayon::{ThreadPool, ThreadPoolBuilder};

use crate::error::{FirkinError, Result};

/// Stack size of every planning thread. An optimized OXC parse spends about 0.5 KiB of stack per nesting level, so
/// this holds about 20,000 nested parentheses with room for the frames around the parse; 8 MiB held about 15,000.
const PLANNING_STACK_BYTES: usize = 16 * 1024 * 1024;

static PLANNING_POOL: OnceLock<ThreadPool> = OnceLock::new();

/// Runs `op` on a planning thread, unless the caller already runs on a `rayon` pool: then `op` runs in place, so a
/// caller that sized its own pool keeps that thread count, and owns that pool's stack size.
pub(super) fn on_planning_threads<R: Send>(op: impl FnOnce() -> R + Send) -> Result<R> {
    if rayon::current_thread_index().is_some() {
        return Ok(op());
    }
    Ok(planning_pool()?.install(op))
}

fn planning_pool() -> Result<&'static ThreadPool> {
    if let Some(pool) = PLANNING_POOL.get() {
        return Ok(pool);
    }
    let built = ThreadPoolBuilder::new()
        .stack_size(PLANNING_STACK_BYTES)
        .thread_name(|index| format!("firkin-plan-{index}"))
        .build()
        .map_err(|source| FirkinError::PlanningThreads { source })?;
    // Another thread may have built one first; its pool is kept and this one is dropped.
    Ok(PLANNING_POOL.get_or_init(|| built))
}

#[cfg(test)]
mod tests;
