use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Result;
use futures::channel::oneshot;
use parking_lot::Mutex;

use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use gpui::{
    Action, AnyWindowHandle, BackgroundExecutor, ClipboardItem, CursorStyle, DummyKeyboardMapper,
    ForegroundExecutor, Keymap, Menu, MenuItem, PathPromptOptions, Platform, PlatformDisplay,
    PlatformKeyboardLayout, PlatformKeyboardMapper, PlatformTextSystem, PlatformWindow, Task,
    ThermalState, WindowAppearance, WindowParams,
};
use gpui_wgpu::GpuContext;

use crate::dispatcher::{AndroidDispatcher, MainWaker};
use crate::display::AndroidDisplay;
use crate::events;
use crate::keyboard::AndroidKeyboardLayout;
use crate::text_system::new_text_system;
use crate::window::AndroidWindow;

/// The `AndroidApp` handed in by `android_main`. The platform is constructed by
/// gpui_platform's `current_platform()` (which has no args), so the embedder
/// must call `set_android_app(app)` from `android_main` BEFORE building the
/// `Application`. Mirrors how a winit app threads `AndroidApp` through.
static ANDROID_APP: OnceLock<AndroidApp> = OnceLock::new();

/// Install the `AndroidApp`. Call once, first thing in `android_main`.
pub fn set_android_app(app: AndroidApp) {
    let _ = ANDROID_APP.set(app);
}

fn android_app() -> AndroidApp {
    ANDROID_APP
        .get()
        .expect("gpui_android: set_android_app() must be called from android_main before Application::run")
        .clone()
}

/// Wraps the android-activity waker so the dispatcher can re-arm the loop.
struct AndroidLoopWaker {
    waker: android_activity::AndroidAppWaker,
}

impl MainWaker for AndroidLoopWaker {
    fn wake(&self) {
        self.waker.wake();
    }
}

#[derive(Default)]
struct AndroidPlatformCallbacks {
    quit: Option<Box<dyn FnMut()>>,
    reopen: Option<Box<dyn FnMut()>>,
    app_menu_action: Option<Box<dyn FnMut(&dyn Action)>>,
    will_open_app_menu: Option<Box<dyn FnMut()>>,
    validate_app_menu_command: Option<Box<dyn FnMut(&dyn Action) -> bool>>,
    keyboard_layout_change: Option<Box<dyn FnMut()>>,
    thermal_state_change: Option<Box<dyn FnMut()>>,
    open_urls: Option<Box<dyn FnMut(Vec<String>)>>,
}

pub struct AndroidPlatform {
    app: AndroidApp,
    dispatcher: Arc<AndroidDispatcher>,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<dyn PlatformTextSystem>,
    active_window: RefCell<Option<AnyWindowHandle>>,
    active_display: Rc<dyn PlatformDisplay>,
    callbacks: RefCell<AndroidPlatformCallbacks>,
    gpu_context: GpuContext,
    /// The live window, recreated on InitWindow / dropped on TerminateWindow.
    /// `AndroidWindow` is a cheap clone over a shared `Rc` inner, so the loop
    /// and gpui's `Box<dyn PlatformWindow>` drive the same surface.
    window: Rc<RefCell<Option<AndroidWindow>>>,
    /// The pending open_window request: gpui calls `open_window` before the
    /// native surface may exist; we stash params and build the real window when
    /// `InitWindow` arrives.
    pending_window: Rc<RefCell<Option<AnyWindowHandle>>>,
}

impl AndroidPlatform {
    pub fn new() -> Self {
        let app = android_app();
        let dispatcher = Arc::new(AndroidDispatcher::new());
        dispatcher.set_waker(Arc::new(AndroidLoopWaker {
            waker: app.create_waker(),
        }));

        let background_executor = BackgroundExecutor::new(dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dispatcher.clone());
        let text_system = new_text_system();
        let active_display: Rc<dyn PlatformDisplay> = Rc::new(AndroidDisplay::with_default_size());

        Self {
            app,
            dispatcher,
            background_executor,
            foreground_executor,
            text_system,
            active_window: RefCell::new(None),
            active_display,
            callbacks: RefCell::new(AndroidPlatformCallbacks::default()),
            gpu_context: Rc::new(RefCell::new(None)),
            window: Rc::new(RefCell::new(None)),
            pending_window: Rc::new(RefCell::new(None)),
        }
    }

    fn scale_factor(&self) -> f32 {
        // density_dpi / 160 is the android scale factor; the config carries it.
        let dpi = self.app.config().density().unwrap_or(160);
        (dpi as f32 / 160.0).max(1.0)
    }

    /// Build the real window now that a native surface exists. Wires the GPU
    /// context on first creation. The stashed `AnyWindowHandle` (from
    /// open_window) is consumed.
    fn create_window(&self) {
        // open_window (called from on_finish_launching during InitWindow) may
        // have already built the window over the live surface; don't rebuild.
        if self.window.borrow().is_some() {
            if let Some(w) = self.window.borrow().as_ref() {
                w.request_frame();
            }
            return;
        }
        let Some(native_window) = self.app.native_window() else {
            log::warn!("gpui_android: InitWindow but native_window() is None");
            return;
        };
        let handle = match *self.pending_window.borrow() {
            Some(h) => h,
            None => {
                // gpui hasn't asked to open a window yet; nothing to build.
                return;
            }
        };

        match AndroidWindow::new(
            handle,
            native_window,
            self.scale_factor(),
            Rc::clone(&self.gpu_context),
        ) {
            Ok(window) => {
                log::info!("gpui_android: window + wgpu surface created");
                *self.window.borrow_mut() = Some(window);
                *self.active_window.borrow_mut() = Some(handle);
                // Paint the first frame.
                if let Some(w) = self.window.borrow().as_ref() {
                    w.request_frame();
                }
            }
            Err(err) => {
                log::error!("gpui_android: failed to create window: {err:#}");
            }
        }
    }

    fn drain_input(&self) {
        let Some(window) = self.window.borrow().as_ref().cloned() else {
            return;
        };
        let scale_factor = window.scale_factor();
        match self.app.input_events_iter() {
            Ok(mut iter) => loop {
                let read = iter.next(|event| {
                    let translated = events::translate(event, scale_factor);
                    if let Some(pos) = translated.new_position {
                        window.set_mouse_position(pos);
                    }
                    for input in translated.inputs {
                        window.dispatch_input(input);
                    }
                    InputStatus::Handled
                });
                if !read {
                    break;
                }
            },
            Err(err) => log::error!("gpui_android: input iter error: {err:?}"),
        }
    }
}

impl Default for AndroidPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl Platform for AndroidPlatform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        // gpui's `on_finish_launching` builds the app's windows (it calls
        // `open_window`), so we must run it once, up front, before the loop —
        // `open_window` just stashes the handle; the surface is wired when
        // InitWindow fires.
        let on_finish_launching = Mutex::new(Some(on_finish_launching));
        let launched = std::cell::Cell::new(false);

        let app = self.app.clone();
        let should_exit = std::cell::Cell::new(false);
        loop {
            let next_timer = self.dispatcher.drain_main();
            // Bound the poll on the next timer (or block until woken).
            let timeout = next_timer.or(Some(Duration::from_millis(250)));

            app.poll_events(timeout, |event| match event {
                PollEvent::Wake => {}
                PollEvent::Timeout => {}
                PollEvent::Main(main_event) => match main_event {
                    MainEvent::InitWindow { .. } => {
                        // Launch gpui once: it opens the window (stashing the
                        // handle), then we build the real surface.
                        if !launched.replace(true) {
                            if let Some(cb) = on_finish_launching.lock().take() {
                                cb();
                            }
                        }
                        self.create_window();
                    }
                    MainEvent::TerminateWindow { .. } => {
                        log::info!("gpui_android: TerminateWindow (surface gone)");
                        *self.window.borrow_mut() = None;
                    }
                    MainEvent::WindowResized { .. } | MainEvent::ContentRectChanged { .. } => {
                        if let (Some(window), Some(nw)) =
                            (self.window.borrow().as_ref().cloned(), self.app.native_window())
                        {
                            window.handle_resize(nw.width(), nw.height());
                            window.request_frame();
                        }
                    }
                    MainEvent::RedrawNeeded { .. } => {
                        if let Some(window) = self.window.borrow().as_ref() {
                            window.request_frame();
                        }
                    }
                    MainEvent::InputAvailable => {
                        self.drain_input();
                    }
                    MainEvent::GainedFocus | MainEvent::Resume { .. } => {
                        if let Some(window) = self.window.borrow().as_ref() {
                            window.set_active(true);
                            window.request_frame();
                        }
                    }
                    MainEvent::LostFocus | MainEvent::Pause => {
                        if let Some(window) = self.window.borrow().as_ref() {
                            window.set_active(false);
                        }
                    }
                    MainEvent::Destroy => {
                        log::info!("gpui_android: Destroy");
                        should_exit.set(true);
                    }
                    _ => {}
                },
                _ => {}
            });

            if should_exit.get() {
                break;
            }
        }
    }

    fn quit(&self) {
        if let Some(cb) = self.callbacks.borrow_mut().quit.as_mut() {
            cb();
        }
    }

    fn restart(&self, _binary_path: Option<std::path::PathBuf>) {}

    fn activate(&self, _ignoring_other_apps: bool) {}

    fn hide(&self) {}

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![self.active_display.clone()]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.active_display.clone())
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        *self.active_window.borrow()
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        _params: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        // The native surface may not exist yet (it arrives via InitWindow).
        // Stash the handle; the real AndroidWindow is built in `create_window`.
        // gpui requires a PlatformWindow back NOW, so if the surface already
        // exists we build it eagerly, otherwise we build a placeholder over the
        // current (or default) surface.
        *self.pending_window.borrow_mut() = Some(handle);

        if let Some(native_window) = self.app.native_window() {
            log::info!(
                "gpui_android: open_window: building surface ({}x{} @ {}x)",
                native_window.width(),
                native_window.height(),
                self.scale_factor()
            );
            let window = AndroidWindow::new(
                handle,
                native_window,
                self.scale_factor(),
                Rc::clone(&self.gpu_context),
            )?;
            log::info!("gpui_android: open_window: surface + renderer ready");
            *self.window.borrow_mut() = Some(window.clone());
            *self.active_window.borrow_mut() = Some(handle);
            return Ok(Box::new(window));
        }

        anyhow::bail!(
            "gpui_android: open_window called before the native surface exists; \
             window will be created on InitWindow"
        )
    }

    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Dark
    }

    fn open_url(&self, _url: &str) {}

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        self.callbacks.borrow_mut().open_urls = Some(callback);
    }

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt_for_paths(
        &self,
        _options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<std::path::PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        tx.send(Err(anyhow::anyhow!("file pickers not yet wired on android")))
            .ok();
        rx
    }

    fn prompt_for_new_path(
        &self,
        _directory: &std::path::Path,
        _suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<std::path::PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        tx.send(Err(anyhow::anyhow!("file pickers not yet wired on android")))
            .ok();
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, _path: &std::path::Path) {}

    fn open_with_system(&self, _path: &std::path::Path) {}

    fn on_quit(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.borrow_mut().quit = Some(callback);
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.borrow_mut().reopen = Some(callback);
    }

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {}

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        self.callbacks.borrow_mut().app_menu_action = Some(callback);
    }

    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.borrow_mut().will_open_app_menu = Some(callback);
    }

    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        self.callbacks.borrow_mut().validate_app_menu_command = Some(callback);
    }

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.borrow_mut().thermal_state_change = Some(callback);
    }

    fn compositor_name(&self) -> &'static str {
        "Android"
    }

    fn app_path(&self) -> Result<std::path::PathBuf> {
        Err(anyhow::anyhow!("app_path is not available on android"))
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<std::path::PathBuf> {
        Err(anyhow::anyhow!(
            "path_for_auxiliary_executable is not available on android"
        ))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}

    fn hide_cursor_until_mouse_moves(&self) {}

    fn is_cursor_visible(&self) -> bool {
        false
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        None
    }

    fn write_to_clipboard(&self, _item: ClipboardItem) {}

    fn write_credentials(
        &self,
        _url: &str,
        _username: &str,
        _password: &[u8],
    ) -> Task<Result<()>> {
        Task::ready(Err(anyhow::anyhow!(
            "credential storage not yet wired on android"
        )))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow::anyhow!(
            "credential storage not yet wired on android"
        )))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(AndroidKeyboardLayout::new())
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.borrow_mut().keyboard_layout_change = Some(callback);
    }
}
