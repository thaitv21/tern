//! Bridge between the egui thread and a background tokio runtime.

use std::future::Future;
use std::sync::{Arc, Mutex};

pub struct Rt {
    runtime: tokio::runtime::Runtime,
}

impl Rt {
    pub fn new() -> Rt {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("postman-rust-io")
            .build()
            .expect("failed to start tokio runtime");
        Rt { runtime }
    }

    pub fn handle(&self) -> &tokio::runtime::Handle {
        self.runtime.handle()
    }

    /// Spawn `fut`; the result lands in the returned [`Pending`] and the UI is woken up.
    pub fn spawn<T, F>(&self, ctx: &egui::Context, fut: F) -> Pending<T>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let slot = Arc::new(Mutex::new(None));
        let out = slot.clone();
        let ctx = ctx.clone();
        let handle = self.runtime.spawn(async move {
            let v = fut.await;
            if let Ok(mut s) = out.lock() {
                *s = Some(v);
            }
            ctx.request_repaint();
        });
        Pending { slot, handle }
    }

    /// Run a future to completion on the runtime (blocking the caller). Use for quick shutdown work only.
    pub fn block_on<F: Future>(&self, fut: F) -> F::Output {
        self.runtime.block_on(fut)
    }
}

/// A value being computed on the runtime.
pub struct Pending<T> {
    slot: Arc<Mutex<Option<T>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl<T> Pending<T> {
    /// Take the result if it is ready.
    pub fn take(&self) -> Option<T> {
        self.slot.lock().ok().and_then(|mut s| s.take())
    }

    pub fn abort(&self) {
        self.handle.abort();
    }
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        self.handle.abort();
    }
}
