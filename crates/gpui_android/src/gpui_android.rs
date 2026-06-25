#![cfg(target_os = "android")]
//! The android platform backend for gpui.
//!
//! Mirrors `gpui_web`: a non-native, single-surface platform whose draw path
//! rides `gpui_wgpu` over a `raw_window_handle`. On android the handle comes
//! from the `ANativeWindow` the `android-activity` runtime hands us, wired to
//! the Vulkan surface wgpu builds. The dispatcher uses real OS threads (closer
//! to `gpui_linux` than to the wasm single-thread model); the main-thread queue
//! is drained from inside the android event loop.
//!
//! Lifecycle: `AndroidPlatform::run` owns the `android-activity` event loop. The
//! window is (re)created on `InitWindow` / destroyed on `TerminateWindow`
//! (onResume/onPause surface churn); input + IME flow through `events`.

mod dispatcher;
mod display;
mod events;
mod keyboard;
mod platform;
mod text_system;
mod window;

pub use dispatcher::AndroidDispatcher;
pub use display::AndroidDisplay;
pub use keyboard::AndroidKeyboardLayout;
pub use platform::{AndroidPlatform, set_android_app};
pub use window::AndroidWindow;

/// Initialize android logging (logcat) and a panic hook that routes to logcat.
/// Call from the consuming crate's `android_main` before constructing the app.
pub fn init_logging() {
    // `android_logger` is pulled by the consuming app; here we only install a
    // panic hook that surfaces in logcat via `log::error!` (the app's logger
    // forwards it). Keeping this crate logger-agnostic mirrors gpui_web, which
    // delegates the concrete sink to the embedder.
    std::panic::set_hook(Box::new(|info| {
        log::error!("gpui_android panic: {info}");
    }));
}
