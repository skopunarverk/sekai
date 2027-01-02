#![warn(clippy::all, rust_2018_idioms)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::let_and_return)]
#![allow(clippy::derivable_impls)]

pub mod app;
/// Domain-neutral deterministic generation services.
pub mod engine;
/// Deterministic world-generation pipelines.
pub mod generators;
/// GPU presentation backends.
pub mod gpu;
mod resource;
/// Deterministic, data-only rule-pack and author-input contracts.
pub mod rules;
pub mod ui;
/// Renderer-neutral, read-only world presentation contracts.
pub mod view;
pub mod world;
#[cfg(target_os = "android")]
pub use app::register_android_data_dir;
#[cfg(not(target_arch = "wasm32"))]
pub use app::show_fatal_error_dialog;
pub use app::TemplateApp;

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
mod wasm_rayon {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Once;

    static REQUESTED_THREADS: AtomicUsize = AtomicUsize::new(4);
    static INIT: Once = Once::new();

    /// Records the hardware concurrency hint from the browser main thread and
    /// warms up the global Rayon Web Worker pool from a background worker
    /// (since `build_global` calls `Atomics.wait`, which is forbidden on the
    /// browser main thread).
    pub fn start_pool(num_threads: usize) {
        REQUESTED_THREADS.store(num_threads.clamp(2, 8), Ordering::Relaxed);
        let _ = wasm_thread::spawn(ensure_pool);
    }

    /// Blocks on a Web Worker thread until the global Rayon pool is ready.
    /// Must only be called from a Web Worker (never the browser main thread).
    pub(crate) fn ensure_pool() {
        INIT.call_once(|| {
            let num_threads = REQUESTED_THREADS.load(Ordering::Relaxed).clamp(2, 8);
            if let Err(error) = rayon::ThreadPoolBuilder::new()
                .num_threads(num_threads)
                .spawn_handler(|thread| {
                    wasm_thread::Builder::new()
                        .spawn(move || thread.run())
                        .map(|_| ())
                })
                .build_global()
            {
                log::warn!(
                    "failed to initialize wasm rayon thread pool ({num_threads} workers): {error}"
                );
            } else {
                log::info!("initialized wasm rayon thread pool with {num_threads} web workers");
            }
        });
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
pub use wasm_rayon::start_pool as start_wasm_rayon_pool;
