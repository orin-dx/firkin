//! Entry points that panic on purpose, built only with the `panic-trigger` feature, so a test can load the compiled
//! addon and check that a panic reaches JavaScript as an error on both the JavaScript thread and the libuv pool.

#![expect(clippy::panic, reason = "these entry points exist to panic")]

use napi::bindgen_prelude::AsyncTask;
use napi_derive::napi;

use super::{GenerateTask, NapiGenerateResult, NapiOptions};
use crate::contain_panic;

fn panicking_runner(_: Option<&NapiOptions>) -> napi::Result<NapiGenerateResult> {
    std::panic::panic_any("panic trigger on the pool thread")
}

/// Panics on the JavaScript thread under the same containment as every other entry point.
#[napi(catch_unwind)]
pub fn panic_for_test() -> napi::Result<()> {
    contain_panic(|| std::panic::panic_any("panic trigger on the JavaScript thread"))
}

/// Panics inside an async task's `compute`, which runs on a libuv pool thread.
#[napi(catch_unwind, ts_return_type = "Promise<NapiGenerateResult>")]
pub fn panic_for_test_async() -> AsyncTask<GenerateTask> {
    AsyncTask::new(GenerateTask::new(None, panicking_runner))
}
