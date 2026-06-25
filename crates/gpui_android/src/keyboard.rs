use gpui::PlatformKeyboardLayout;

/// Android exposes the soft-keyboard / physical-keyboard layout through the IME;
/// gpui only needs an id/name pair. We report a generic US layout (mirrors the
/// web backend), which is correct for key *event* interpretation — actual text
/// composition arrives via the IME commit path in `events`, not the layout.
pub struct AndroidKeyboardLayout;

impl AndroidKeyboardLayout {
    pub fn new() -> Self {
        AndroidKeyboardLayout
    }
}

impl Default for AndroidKeyboardLayout {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformKeyboardLayout for AndroidKeyboardLayout {
    fn id(&self) -> &str {
        "us"
    }

    fn name(&self) -> &str {
        "US"
    }
}
