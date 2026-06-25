use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyWindowHandle, Bounds, Capslock, Decorations, DevicePixels, DispatchEventResult, GpuSpecs,
    Modifiers, Pixels, PlatformAtlas, PlatformDisplay, PlatformInput, PlatformInputHandler,
    PlatformWindow, Point, PromptButton, PromptLevel, RequestFrameOptions, Scene, Size,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowControls,
    px,
};
use gpui_wgpu::wgpu;
use gpui_wgpu::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
use ndk::native_window::NativeWindow;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};

use crate::display::AndroidDisplay;

/// A `NativeWindow` wrapper that supplies BOTH the window handle (delegated to
/// ndk's `HasWindowHandle` for the `ANativeWindow`) and the display handle
/// (`AndroidDisplayHandle`), and is `Clone + Send + Sync + Debug + 'static` —
/// the bound `WgpuRenderer::new` requires.
#[derive(Clone, Debug)]
pub(crate) struct AndroidRawHandle {
    native_window: NativeWindow,
}

impl AndroidRawHandle {
    pub(crate) fn new(native_window: NativeWindow) -> Self {
        Self { native_window }
    }
}

impl HasWindowHandle for AndroidRawHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.native_window.window_handle()
    }
}

impl HasDisplayHandle for AndroidRawHandle {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}

#[derive(Default)]
pub(crate) struct AndroidWindowCallbacks {
    pub(crate) request_frame: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    pub(crate) input: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    pub(crate) active_status_change: Option<Box<dyn FnMut(bool)>>,
    pub(crate) hover_status_change: Option<Box<dyn FnMut(bool)>>,
    pub(crate) resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    pub(crate) moved: Option<Box<dyn FnMut()>>,
    pub(crate) should_close: Option<Box<dyn FnMut() -> bool>>,
    pub(crate) close: Option<Box<dyn FnOnce()>>,
    pub(crate) appearance_changed: Option<Box<dyn FnMut()>>,
    pub(crate) hit_test_window_control: Option<Box<dyn FnMut() -> Option<WindowControlArea>>>,
}

pub(crate) struct AndroidWindowState {
    pub(crate) renderer: WgpuRenderer,
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) scale_factor: f32,
    pub(crate) title: String,
    pub(crate) input_handler: Option<PlatformInputHandler>,
    pub(crate) is_active: bool,
    pub(crate) mouse_position: Point<Pixels>,
    pub(crate) modifiers: Modifiers,
    pub(crate) capslock: Capslock,
    /// Logical bounds of the IME caret, so we can position the soft keyboard.
    pub(crate) ime_bounds: Option<Bounds<Pixels>>,
}

pub(crate) struct AndroidWindowInner {
    pub(crate) raw_handle: AndroidRawHandle,
    pub(crate) state: RefCell<AndroidWindowState>,
    pub(crate) callbacks: RefCell<AndroidWindowCallbacks>,
    /// Set while an IME composition is in flight (the soft keyboard is editing
    /// uncommitted text). The IME commit path that reads this is named remaining
    /// work; the field is the hook point.
    #[allow(dead_code)]
    pub(crate) is_composing: Cell<bool>,
}

/// A handle to the (single) android window. Cloning shares the same underlying
/// surface/renderer/callbacks (`Rc<AndroidWindowInner>`), so the platform event
/// loop and the `Box<dyn PlatformWindow>` gpui holds drive ONE window.
#[derive(Clone)]
pub struct AndroidWindow {
    pub(crate) inner: Rc<AndroidWindowInner>,
    display: Rc<dyn PlatformDisplay>,
    #[allow(dead_code)]
    handle: AnyWindowHandle,
}

impl AndroidWindow {
    /// Build a window over a live `ANativeWindow`. `scale_factor` is the
    /// display density (dpi / 160). The wgpu surface is created from the native
    /// window's raw handle via the shared GPU context.
    pub fn new(
        handle: AnyWindowHandle,
        native_window: NativeWindow,
        scale_factor: f32,
        gpu_context: GpuContext,
    ) -> anyhow::Result<Self> {
        let physical_width = native_window.width().max(1) as i32;
        let physical_height = native_window.height().max(1) as i32;

        let device_size = Size {
            width: DevicePixels(physical_width),
            height: DevicePixels(physical_height),
        };

        let raw_handle = AndroidRawHandle::new(native_window);

        let renderer_config = WgpuSurfaceConfig {
            size: device_size,
            transparent: false,
            // Mobile prefers triple-buffering to avoid blocking in
            // get_current_texture during lifecycle transitions.
            preferred_present_mode: Some(wgpu_present_mailbox()),
        };

        let renderer = WgpuRenderer::new(gpu_context, &raw_handle, renderer_config, None)?;

        let scale_factor = if scale_factor <= 0.0 { 1.0 } else { scale_factor };
        let logical_size = Size {
            width: px(physical_width as f32 / scale_factor),
            height: px(physical_height as f32 / scale_factor),
        };
        let bounds = Bounds {
            origin: Point::default(),
            size: logical_size,
        };

        let display: Rc<dyn PlatformDisplay> = Rc::new(AndroidDisplay::new(logical_size));

        let state = AndroidWindowState {
            renderer,
            bounds,
            scale_factor,
            title: String::new(),
            input_handler: None,
            is_active: true,
            mouse_position: Point::default(),
            modifiers: Modifiers::default(),
            capslock: Capslock::default(),
            ime_bounds: None,
        };

        let inner = Rc::new(AndroidWindowInner {
            raw_handle,
            state: RefCell::new(state),
            callbacks: RefCell::new(AndroidWindowCallbacks::default()),
            is_composing: Cell::new(false),
        });

        Ok(Self {
            inner,
            display,
            handle,
        })
    }

    /// Drive one frame: invoke gpui's request_frame callback (it paints into the
    /// surface via `draw`). Called by the platform loop on RedrawNeeded / when
    /// the app schedules a frame.
    pub(crate) fn request_frame(&self) {
        with_callback(
            &self.inner.callbacks,
            |cbs| cbs.request_frame.take(),
            |cbs, cb| cbs.request_frame = Some(cb),
            |callback| {
                callback(RequestFrameOptions {
                    require_presentation: true,
                    force_render: false,
                })
            },
        );
    }

    /// Feed a translated input event into gpui.
    pub(crate) fn dispatch_input(&self, input: PlatformInput) {
        {
            let mut state = self.inner.state.borrow_mut();
            if let PlatformInput::MouseMove(e) = &input {
                state.mouse_position = e.position;
            } else if let PlatformInput::MouseDown(e) = &input {
                state.mouse_position = e.position;
            } else if let PlatformInput::MouseUp(e) = &input {
                state.mouse_position = e.position;
            }
        }
        with_callback(
            &self.inner.callbacks,
            |cbs| cbs.input.take(),
            |cbs, cb| cbs.input = Some(cb),
            |callback| {
                callback(input);
            },
        );
    }

    pub(crate) fn set_mouse_position(&self, position: Point<Pixels>) {
        self.inner.state.borrow_mut().mouse_position = position;
    }

    /// React to a surface resize (WindowResized / ContentRectChanged).
    pub(crate) fn handle_resize(&self, physical_width: i32, physical_height: i32) {
        let scale_factor = self.inner.state.borrow().scale_factor;
        let w = physical_width.max(1);
        let h = physical_height.max(1);
        {
            let mut state = self.inner.state.borrow_mut();
            state.renderer.update_drawable_size(Size {
                width: DevicePixels(w),
                height: DevicePixels(h),
            });
            state.bounds.size = Size {
                width: px(w as f32 / scale_factor),
                height: px(h as f32 / scale_factor),
            };
        }
        let new_size = self.inner.state.borrow().bounds.size;
        with_callback(
            &self.inner.callbacks,
            |cbs| cbs.resize.take(),
            |cbs, cb| cbs.resize = Some(cb),
            |callback| callback(new_size, scale_factor),
        );
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.inner.state.borrow_mut().is_active = active;
        with_callback(
            &self.inner.callbacks,
            |cbs| cbs.active_status_change.take(),
            |cbs, cb| cbs.active_status_change = Some(cb),
            |callback| callback(active),
        );
    }
}

fn wgpu_present_mailbox() -> wgpu::PresentMode {
    wgpu::PresentMode::Mailbox
}

/// Invoke a window callback without holding the `callbacks` borrow across the
/// call (gpui re-enters `PlatformWindow` methods synchronously during a frame).
/// Mirrors the same guard in `gpui_web`.
pub(crate) fn with_callback<C, R>(
    callbacks: &RefCell<AndroidWindowCallbacks>,
    take: impl FnOnce(&mut AndroidWindowCallbacks) -> Option<C>,
    put: impl FnOnce(&mut AndroidWindowCallbacks, C),
    invoke: impl FnOnce(&mut C) -> R,
) -> Option<R> {
    let mut callback = take(&mut callbacks.borrow_mut())?;
    let result = invoke(&mut callback);
    put(&mut callbacks.borrow_mut(), callback);
    Some(result)
}

impl HasWindowHandle for AndroidWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.inner.raw_handle.window_handle()
    }
}

impl HasDisplayHandle for AndroidWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        self.inner.raw_handle.display_handle()
    }
}

impl PlatformWindow for AndroidWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.inner.state.borrow().bounds
    }

    fn is_maximized(&self) -> bool {
        true
    }

    fn window_bounds(&self) -> WindowBounds {
        // A phone app is always full-screen.
        WindowBounds::Fullscreen(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        self.inner.state.borrow().bounds.size
    }

    fn resize(&mut self, _size: Size<Pixels>) {
        // The OS owns the surface size on android; resizes arrive as events.
    }

    fn scale_factor(&self) -> f32 {
        self.inner.state.borrow().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Dark
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.display.clone())
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.inner.state.borrow().mouse_position
    }

    fn modifiers(&self) -> Modifiers {
        self.inner.state.borrow().modifiers
    }

    fn capslock(&self) -> Capslock {
        self.inner.state.borrow().capslock
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.inner.state.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.inner.state.borrow_mut().input_handler.take()
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {
        self.inner.state.borrow_mut().is_active = true;
    }

    fn is_active(&self) -> bool {
        self.inner.state.borrow().is_active
    }

    fn is_hovered(&self) -> bool {
        // Touch has no hover; report active so hover-gated UI still draws.
        self.inner.state.borrow().is_active
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    fn set_title(&mut self, title: &str) {
        self.inner.state.borrow_mut().title = title.to_owned();
    }

    fn set_background_appearance(&self, _background: WindowBackgroundAppearance) {}

    fn minimize(&self) {}

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {}

    fn is_fullscreen(&self) -> bool {
        true
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.inner.callbacks.borrow_mut().request_frame = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.inner.callbacks.borrow_mut().input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner.callbacks.borrow_mut().active_status_change = Some(callback);
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner.callbacks.borrow_mut().hover_status_change = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.inner.callbacks.borrow_mut().resize = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().moved = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.inner.callbacks.borrow_mut().should_close = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.inner.callbacks.borrow_mut().close = Some(callback);
    }

    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
        self.inner.callbacks.borrow_mut().hit_test_window_control = Some(callback);
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().appearance_changed = Some(callback);
    }

    fn draw(&self, scene: &Scene) {
        self.inner.state.borrow_mut().renderer.draw(scene);
    }

    fn completed_frame(&self) {
        // wgpu presents on surface.present() inside draw; nothing extra needed.
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.inner.state.borrow().renderer.sprite_atlas().clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        self.inner
            .state
            .borrow()
            .renderer
            .supports_dual_source_blending()
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        Some(self.inner.state.borrow().renderer.gpu_specs())
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        self.inner.state.borrow_mut().ime_bounds = Some(bounds);
    }

    fn window_decorations(&self) -> Decorations {
        Decorations::Server
    }

    fn window_controls(&self) -> WindowControls {
        WindowControls {
            fullscreen: false,
            maximize: false,
            minimize: false,
            window_menu: false,
        }
    }
}
