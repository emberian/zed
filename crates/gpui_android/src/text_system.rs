use std::borrow::Cow;
use std::sync::Arc;

use gpui::PlatformTextSystem;

/// The android text system bundles the same fonts gpui_web does and uses the
/// pure-Rust `CosmicTextSystem` (no font-kit / no system font enumeration —
/// android has no portable system-font API gpui can lean on, and the bundled
/// set is what the deos cockpit ships anyway).
static BUNDLED_FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Italic.ttf"),
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBoldItalic.ttf"),
    include_bytes!("../../../assets/fonts/lilex/Lilex-Regular.ttf"),
    include_bytes!("../../../assets/fonts/lilex/Lilex-Bold.ttf"),
    include_bytes!("../../../assets/fonts/lilex/Lilex-Italic.ttf"),
    include_bytes!("../../../assets/fonts/lilex/Lilex-BoldItalic.ttf"),
];

pub(crate) fn new_text_system() -> Arc<dyn PlatformTextSystem> {
    let text_system =
        Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts("IBM Plex Sans"));
    let fonts = BUNDLED_FONTS
        .iter()
        .map(|bytes| Cow::Borrowed(*bytes))
        .collect();
    if let Err(error) = text_system.add_fonts(fonts) {
        log::error!("gpui_android: failed to load bundled fonts: {error:#}");
    }
    text_system
}
