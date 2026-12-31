//! `firkin watch` from the command line: signal handling and the watch loop's terminal output.

use super::{is_broken_pipe, write_block};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::ProjectOverrides;
use crate::file_io::canonicalize_best_effort;
use crate::output::{RenderOptions, render_generate};
use crate::session::{ExecutionTarget, Session};
use crate::watch::{WatchOptions, WatchRequest, watch_projects};

pub(super) struct SignalGuard {
    pub(super) ids: Vec<signal_hook::SigId>,
}

impl SignalGuard {
    pub(super) fn register_stop(stop: &Arc<AtomicBool>) -> Self {
        let mut ids = Vec::with_capacity(2);
        for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
            if let Ok(id) = signal_hook::flag::register(sig, Arc::clone(stop)) {
                ids.push(id);
            }
        }
        Self { ids }
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

pub(super) fn run_watch<W: std::io::Write>(
    target: ExecutionTarget,
    overrides: &ProjectOverrides,
    opts: WatchOptions,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let stop = Arc::new(AtomicBool::new(false));
    let _guard = SignalGuard::register_stop(&stop);
    run_watch_with_stop(target, overrides, opts, render_opts, &stop, stdout)
}

pub(super) fn run_watch_with_stop<W: std::io::Write>(
    target: ExecutionTarget,
    overrides: &ProjectOverrides,
    opts: WatchOptions,
    render_opts: RenderOptions,
    stop: &AtomicBool,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let session = Session::new();
    let base_dir = canonicalize_best_effort(target.base_dir());
    let skipped_diag = target.skipped_projects_diagnostic();
    let request = WatchRequest { target, overrides, options: opts };

    let mut initial_cycle = true;
    watch_projects(&session, &request, stop, |results, diags, stats| {
        let mut combined = diags.to_vec();
        if initial_cycle && let Some(skipped) = &skipped_diag {
            combined.push(skipped.clone());
        }
        initial_cycle = false;
        let Ok(rendered) = render_generate(&base_dir, results, &combined, stats, render_opts) else {
            return;
        };
        if let Err(err) = write_block(stdout, &rendered) {
            if is_broken_pipe(&err) {
                stop.store(true, Ordering::Relaxed);
            }
            return;
        }
        if let Err(err) = stdout.flush()
            && err.kind() == std::io::ErrorKind::BrokenPipe
        {
            stop.store(true, Ordering::Relaxed);
        }
    })?;
    Ok(ExitCode::SUCCESS)
}
