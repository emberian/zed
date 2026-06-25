//! Translate android input (touch / scroll) into gpui `PlatformInput`.
//!
//! Touch is mapped onto gpui's mouse model: a finger-down is a left
//! `MouseDown`, a drag is a `MouseMove` with the left button held, a lift is a
//! `MouseUp`. This is exactly what the deos cockpit's click/scroll affordances
//! expect (the HIG touch mapping — tap = primary affordance — rides this).
//! Multi-touch beyond the primary pointer is dropped for this first frame
//! (pinch / long-press-as-reflection is named remaining work). Key + IME text
//! events are surfaced separately by the platform (see `translate_text`).

use android_activity::input::{InputEvent, MotionAction, MotionEvent};
use gpui::{
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, ScrollDelta, ScrollWheelEvent, TouchPhase, px,
};

/// Convert physical (surface) pixels reported by android into gpui logical
/// `Pixels` by dividing out the scale factor.
fn to_logical(physical_x: f32, physical_y: f32, scale_factor: f32) -> Point<Pixels> {
    let s = if scale_factor <= 0.0 { 1.0 } else { scale_factor };
    Point {
        x: px(physical_x / s),
        y: px(physical_y / s),
    }
}

/// The result of translating one android input event: zero or more gpui inputs,
/// plus the new pointer position so the window can track `mouse_position`.
#[derive(Default)]
pub(crate) struct Translated {
    pub inputs: smallvec::SmallVec<[PlatformInput; 2]>,
    pub new_position: Option<Point<Pixels>>,
}

/// Translate a single android `InputEvent`. `scale_factor` converts physical →
/// logical; touch events arrive in physical surface coordinates.
pub(crate) fn translate(event: &InputEvent, scale_factor: f32) -> Translated {
    let mut out = Translated::default();

    match event {
        InputEvent::MotionEvent(motion) => {
            translate_motion(motion, scale_factor, &mut out);
        }
        // Key events: hardware/physical keys. Full keycode → gpui `Keystroke`
        // mapping (so the cockpit's keyboard shortcuts fire) is named remaining
        // work; text entry arrives via TextEvent below.
        InputEvent::KeyEvent(_key) => {}
        // IME-committed text + composition state. Routing this into gpui's
        // PlatformInputHandler (set via set_input_handler) is named remaining
        // work — the soft keyboard shows; commit-to-document is the next rung.
        InputEvent::TextEvent(_state) => {}
        InputEvent::TextAction(_action) => {}
        _ => {}
    }

    out
}

fn translate_motion(motion: &MotionEvent, scale_factor: f32, out: &mut Translated) {
    // The primary pointer drives the (single) gpui cursor.
    let pointer = match motion.pointers().next() {
        Some(p) => p,
        None => return,
    };
    let position = to_logical(pointer.x(), pointer.y(), scale_factor);
    out.new_position = Some(position);
    let modifiers = Modifiers::default();

    match motion.action() {
        MotionAction::Down | MotionAction::PointerDown => {
            out.inputs.push(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: true,
            }));
        }
        MotionAction::Up | MotionAction::PointerUp | MotionAction::Cancel => {
            out.inputs.push(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }));
        }
        MotionAction::Move => {
            out.inputs.push(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers,
            }));
        }
        MotionAction::HoverMove => {
            out.inputs.push(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }));
        }
        MotionAction::Scroll => {
            out.inputs.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                position,
                delta: ScrollDelta::Lines(Point { x: 0.0, y: 0.0 }),
                modifiers,
                touch_phase: TouchPhase::Moved,
            }));
        }
        _ => {}
    }
}
