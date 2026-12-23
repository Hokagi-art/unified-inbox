//! One Tokio runtime for the whole app.
//!
//! The UI thread must never block on the network, and Slint is not async, so background work runs
//! here and reports back through `slint::invoke_from_event_loop`.

use std::sync::OnceLock;

use tokio::runtime::Runtime;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("unified-inbox-io")
            .build()
            .expect("a Tokio runtime is required for network work")
    })
}

/// Run a future in the background. The result has to be pushed into the UI from inside the future,
/// because the caller cannot await it.
pub fn spawn<F>(future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    runtime().spawn(future);
}
