//! The async runtime for the forge and AI calls (reqwest). One multi-threaded
//! tokio runtime for the life of the process; the app calls [`block_on`] from
//! its background threads, never from the UI thread.
use std::future::Future;
use std::sync::OnceLock;

pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("gitnoob-rt")
            .enable_all()
            .build()
            .expect("could not start the async runtime")
    })
}

/// Runs a future to completion on the shared runtime. Blocks the calling
/// thread; call it from a background thread.
pub fn block_on<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}
