//! The client's own tokio runtime.
//!
//! One small multi-thread runtime per process, created on first use and never
//! dropped: platform UI threads never block on it, and a signed-out client
//! shuts down its *tasks* (cancellation token) rather than a runtime — dropping
//! a runtime from inside async context panics, and sign-out/sign-in cycles
//! would otherwise churn OS threads.
//!
//! Every public `async fn` in this crate spawns its work onto this runtime and
//! awaits the join handle, so the returned futures are executor-agnostic:
//! UniFFI's Swift/Kotlin executors (or any other) can poll them directly.
//!
//! That is a rule, not a description: a future here is polled on the platform's
//! thread (Swift concurrency, an Android dispatcher), which has never entered a
//! Tokio runtime, so it must never do Tokio work on its poller. `reqwest` asks
//! the ambient `Handle::current()` for its request timeout and DNS and panics
//! "there is no reactor running, must be called from the context of a Tokio 1.x
//! runtime" when there is none (issue #215: the pairing probe). Put the work
//! inside [`run`] (or [`handle`]`().spawn`), as the `auth` and `pairing`
//! helpers do.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::{Handle, Runtime};

use crate::error::ClientError;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// The shared runtime (2 worker threads — sync is I/O bound; decode work is
/// per-changed-entry and small).
pub fn shared() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("zeron-client")
            .enable_all()
            .build()
            .expect("zeron-client runtime")
    })
}

pub fn handle() -> Handle {
    shared().handle().clone()
}

/// Run `fut` on the client runtime and await its result from any executor.
pub async fn run<F, T>(fut: F) -> Result<T, ClientError>
where
    F: Future<Output = Result<T, ClientError>> + Send + 'static,
    T: Send + 'static,
{
    match shared().spawn(fut).await {
        Ok(result) => result,
        Err(err) if err.is_cancelled() => Err(ClientError::Closed),
        Err(err) => Err(ClientError::Internal(format!("task panicked: {err}"))),
    }
}
