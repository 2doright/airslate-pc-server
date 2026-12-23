use crate::{
    error::AppError,
    native_input::mouse::{DesktopPoint, LeftButton, MouseBackend, MouseTransition},
};

use super::core_graphics::{
    CGEventCreateMouseEvent, CGEventSetDoubleValueField, CGEventSetFlags, CGEventSourceFlagsState,
    CGPoint, K_CG_EVENT_FIELD_MOUSE_EVENT_DELTA_X, K_CG_EVENT_FIELD_MOUSE_EVENT_DELTA_Y,
    K_CG_EVENT_FIELD_MOUSE_EVENT_PRESSURE, K_CG_EVENT_LEFT_MOUSE_DOWN,
    K_CG_EVENT_LEFT_MOUSE_DRAGGED, K_CG_EVENT_LEFT_MOUSE_UP, K_CG_EVENT_MOUSE_MOVED,
    K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE, K_CG_MOUSE_BUTTON_LEFT, PrivateEventSource,
    current_mouse_location, ensure_post_event_access, post_event,
};

/// Mouse output as plain CoreGraphics mouse events.
///
/// The events carry no tablet subtype or tablet fields, so applications that only read the
/// mouse receive them like a physical mouse: moves while the button is released, drags while it
/// is held, and left-button presses and releases with the pressure of a mouse button.
pub(super) struct CoreGraphicsMouseBackend {
    source: PrivateEventSource,
    /// Where the previous event put the cursor, so moves report their movement deltas.
    last_point: Option<CGPoint>,
}

impl CoreGraphicsMouseBackend {
    pub(super) fn new() -> Result<Self, AppError> {
        Ok(Self {
            source: PrivateEventSource::new()?,
            last_point: None,
        })
    }

    fn post(&mut self, event: &MouseEvent) -> Result<(), AppError> {
        let point = match event.at {
            Some(point) => CGPoint {
                x: point.x,
                y: point.y,
            },
            None => current_mouse_location()?,
        };
        // SAFETY: The event source stays retained for the lifetime of `self`, `point` is a
        // correctly laid out CGPoint, and `event_type` is one of the left-button mouse event
        // types, for which CoreGraphics ignores the button argument.
        let cg_event = unsafe {
            CGEventCreateMouseEvent(
                self.source.as_ptr(),
                event.event_type,
                point,
                K_CG_MOUSE_BUTTON_LEFT,
            )
        };
        if cg_event.is_null() {
            return Err(AppError::DesktopShell(
                "failed to create macOS mouse event".to_string(),
            ));
        }

        let delta = match self.last_point {
            Some(last) if event.is_move() => (point.x - last.x, point.y - last.y),
            _ => (0.0, 0.0),
        };
        // SAFETY: `cg_event` is a valid event owned here. Pressure and deltas are double fields
        // written with finite values, and the flags come from the HID system state so held
        // modifier keys apply to the mouse event as they do to the pen output.
        unsafe {
            CGEventSetDoubleValueField(
                cg_event,
                K_CG_EVENT_FIELD_MOUSE_EVENT_PRESSURE,
                event.pressure,
            );
            CGEventSetDoubleValueField(cg_event, K_CG_EVENT_FIELD_MOUSE_EVENT_DELTA_X, delta.0);
            CGEventSetDoubleValueField(cg_event, K_CG_EVENT_FIELD_MOUSE_EVENT_DELTA_Y, delta.1);
            CGEventSetFlags(
                cg_event,
                CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE),
            );
        }
        post_event(cg_event)?;
        self.last_point = Some(point);
        Ok(())
    }
}

impl MouseBackend for CoreGraphicsMouseBackend {
    fn emit(&mut self, transition: &MouseTransition) -> Result<(), AppError> {
        ensure_post_event_access()?;
        for event in mouse_events(transition) {
            self.post(&event)?;
        }
        Ok(())
    }
}

/// One CoreGraphics mouse event of a transition.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MouseEvent {
    event_type: u32,
    /// Where the event happens; `None` is wherever the cursor currently is.
    at: Option<DesktopPoint>,
    /// The pressure of a mouse button: 1 while it is held, 0 otherwise.
    pressure: f64,
}

impl MouseEvent {
    fn is_move(&self) -> bool {
        matches!(
            self.event_type,
            K_CG_EVENT_MOUSE_MOVED | K_CG_EVENT_LEFT_MOUSE_DRAGGED
        )
    }
}

/// The events for `transition`: a move, or a drag while the button is held, then the press or
/// release at the same place. A release without a move happens where the cursor is.
fn mouse_events(transition: &MouseTransition) -> Vec<MouseEvent> {
    let mut events = Vec::with_capacity(2);
    if let Some(point) = transition.move_to {
        let (event_type, pressure) = if transition.held {
            (K_CG_EVENT_LEFT_MOUSE_DRAGGED, 1.0)
        } else {
            (K_CG_EVENT_MOUSE_MOVED, 0.0)
        };
        events.push(MouseEvent {
            event_type,
            at: Some(point),
            pressure,
        });
    }
    let button = match transition.button {
        Some(LeftButton::Press) => Some((K_CG_EVENT_LEFT_MOUSE_DOWN, 1.0)),
        Some(LeftButton::Release) => Some((K_CG_EVENT_LEFT_MOUSE_UP, 0.0)),
        None => None,
    };
    if let Some((event_type, pressure)) = button {
        events.push(MouseEvent {
            event_type,
            at: transition.move_to,
            pressure,
        });
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: DesktopPoint = DesktopPoint { x: 120.5, y: 80.5 };

    fn event(event_type: u32, at: Option<DesktopPoint>, pressure: f64) -> MouseEvent {
        MouseEvent {
            event_type,
            at,
            pressure,
        }
    }

    fn transition(
        move_to: Option<DesktopPoint>,
        held: bool,
        button: Option<LeftButton>,
    ) -> MouseTransition {
        MouseTransition {
            move_to,
            held,
            button,
        }
    }

    #[test]
    fn hover_moves_the_cursor_without_pressure() {
        assert_eq!(
            mouse_events(&transition(Some(AT), false, None)),
            vec![event(K_CG_EVENT_MOUSE_MOVED, Some(AT), 0.0)]
        );
    }

    #[test]
    fn press_moves_then_presses_at_the_sub_pixel_target() {
        assert_eq!(
            mouse_events(&transition(Some(AT), false, Some(LeftButton::Press))),
            vec![
                event(K_CG_EVENT_MOUSE_MOVED, Some(AT), 0.0),
                event(K_CG_EVENT_LEFT_MOUSE_DOWN, Some(AT), 1.0),
            ]
        );
    }

    #[test]
    fn moves_while_held_are_drags() {
        assert_eq!(
            mouse_events(&transition(Some(AT), true, None)),
            vec![event(K_CG_EVENT_LEFT_MOUSE_DRAGGED, Some(AT), 1.0)]
        );
    }

    #[test]
    fn release_drags_to_the_target_then_releases_there() {
        assert_eq!(
            mouse_events(&transition(Some(AT), true, Some(LeftButton::Release))),
            vec![
                event(K_CG_EVENT_LEFT_MOUSE_DRAGGED, Some(AT), 1.0),
                event(K_CG_EVENT_LEFT_MOUSE_UP, Some(AT), 0.0),
            ]
        );
    }

    #[test]
    fn release_in_place_happens_at_the_current_cursor() {
        assert_eq!(
            mouse_events(&transition(None, true, Some(LeftButton::Release))),
            vec![event(K_CG_EVENT_LEFT_MOUSE_UP, None, 0.0)]
        );
    }

    #[test]
    fn only_moves_and_drags_report_movement_deltas() {
        assert!(event(K_CG_EVENT_MOUSE_MOVED, Some(AT), 0.0).is_move());
        assert!(event(K_CG_EVENT_LEFT_MOUSE_DRAGGED, Some(AT), 1.0).is_move());
        assert!(!event(K_CG_EVENT_LEFT_MOUSE_DOWN, Some(AT), 1.0).is_move());
        assert!(!event(K_CG_EVENT_LEFT_MOUSE_UP, None, 0.0).is_move());
    }
}
