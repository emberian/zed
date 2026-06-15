#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::current_platform;

/// Returns a headless wgpu renderer for offscreen capture on Linux (no window /
/// no GPU; honours `ZED_OFFSCREEN_PREFER_CPU=1` for lavapipe), if the wgpu
/// backend is compiled in. This is the Linux counterpart of macOS's
/// `MetalHeadlessRenderer`; `gpui_platform::current_headless_renderer` routes
/// here. The capture chooses its size per render.
#[cfg(all(any(test, feature = "test-support"), any(feature = "wayland", feature = "x11")))]
pub fn current_headless_renderer() -> Option<Box<dyn gpui::PlatformHeadlessRenderer>> {
    match gpui_wgpu::WgpuHeadlessRenderer::new() {
        Ok(r) => Some(Box::new(r)),
        Err(e) => {
            log::error!("failed to create headless wgpu renderer: {e:#}");
            None
        }
    }
}
