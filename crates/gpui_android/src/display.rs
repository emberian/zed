use anyhow::Result;
use gpui::{Bounds, DisplayId, Pixels, PlatformDisplay, Point, Size, px};

/// The single android display. Bounds are the surface size reported by the
/// `android-activity` runtime (a phone has one logical display); the scale
/// factor lives on the window, not here.
#[derive(Debug)]
pub struct AndroidDisplay {
    id: DisplayId,
    uuid: uuid::Uuid,
    size: Size<Pixels>,
}

impl AndroidDisplay {
    pub fn new(size: Size<Pixels>) -> Self {
        AndroidDisplay {
            id: DisplayId::new(1),
            uuid: uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, b"gpui-android-display-0"),
            size,
        }
    }

    pub fn with_default_size() -> Self {
        // A sane fallback before the surface reports its real extent.
        Self::new(Size {
            width: px(1080.),
            height: px(2400.),
        })
    }
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        self.id
    }

    fn uuid(&self) -> Result<uuid::Uuid> {
        Ok(self.uuid)
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds {
            origin: Point::default(),
            size: self.size,
        }
    }

    fn default_bounds(&self) -> Bounds<Pixels> {
        // A phone app is full-screen: the window fills the display.
        self.bounds()
    }
}
