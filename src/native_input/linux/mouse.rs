use std::sync::Arc;

use input_linux::{AbsoluteAxis, AbsoluteInfoSetup, EventKind, InputId, Key, sys};

use super::{
    AXIS_MAX, ScreenGeometry, UinputDevice, abs_event, abs_setup, io_error, key_event, open_uinput,
    syn_event,
};
use crate::{
    error::AppError,
    native_input::mouse::{LeftButton, MouseBackend, MouseTransition},
    workspace::WorkspaceService,
};

/// The virtual keyboard's generic USB vendor, under its own product id. Absolute axes with a
/// mouse button and without BTN_TOUCH or BTN_TOOL_PEN make udev tag the device
/// `ID_INPUT_MOUSE=1` as an absolute pointer, so libinput reports absolute pointer motion that
/// the compositor maps onto the monitor union, like the virtual tablet's axes.
const MOUSE_VENDOR: u16 = 0x1234;
const MOUSE_PRODUCT: u16 = 0x5679;
const MOUSE_VERSION: u16 = 1;
const MOUSE_NAME: &str = "AirSlate Virtual Mouse";

/// Mouse output through a virtual absolute pointer.
///
/// Each transition is one frame: the absolute position, then the left button, which libinput
/// and the X server process in that order within a frame.
pub(super) struct UinputMouseBackend {
    workspace: WorkspaceService,
    device: Arc<UinputDevice>,
}

impl UinputMouseBackend {
    pub(super) fn new(workspace: WorkspaceService, device: Arc<UinputDevice>) -> Self {
        Self { workspace, device }
    }
}

impl MouseBackend for UinputMouseBackend {
    fn emit(&mut self, transition: &MouseTransition) -> Result<(), AppError> {
        // Sampled per move so the axes follow monitor changes, as for the virtual tablet.
        let axes = match transition.move_to {
            Some(point) => {
                let geometry = ScreenGeometry::from_workspace(&self.workspace)?;
                Some((geometry.axis_x(point.x), geometry.axis_y(point.y)))
            }
            None => None,
        };
        let events = mouse_frame(axes, transition.button);
        self.device
            .write(&events, "failed to write virtual mouse events")
    }
}

/// One frame moving the pointer to `axes`, when given, then changing the left button.
fn mouse_frame(axes: Option<(i32, i32)>, button: Option<LeftButton>) -> Vec<sys::input_event> {
    let mut events = Vec::with_capacity(4);
    if let Some((x, y)) = axes {
        events.push(abs_event(AbsoluteAxis::X, x));
        events.push(abs_event(AbsoluteAxis::Y, y));
    }
    if let Some(button) = button {
        let pressed = button == LeftButton::Press;
        events.push(key_event(Key::ButtonLeft, i32::from(pressed)));
    }
    events.push(syn_event());
    events
}

pub(super) fn create_mouse() -> Result<UinputDevice, AppError> {
    let device = open_uinput()?;

    device
        .set_evbit(EventKind::Key)
        .map_err(|error| io_error("failed to enable EV_KEY on the virtual mouse", error))?;
    device
        .set_keybit(Key::ButtonLeft)
        .map_err(|error| io_error("failed to declare the virtual mouse button", error))?;

    device
        .set_evbit(EventKind::Absolute)
        .map_err(|error| io_error("failed to enable EV_ABS on the virtual mouse", error))?;
    for axis in [AbsoluteAxis::X, AbsoluteAxis::Y] {
        device
            .set_absbit(axis)
            .map_err(|error| io_error("failed to declare a virtual mouse axis", error))?;
    }

    let id = InputId {
        bustype: sys::BUS_USB,
        vendor: MOUSE_VENDOR,
        product: MOUSE_PRODUCT,
        version: MOUSE_VERSION,
    };
    device
        .create(&id, MOUSE_NAME.as_bytes(), 0, &mouse_axes())
        .map_err(|error| io_error("failed to create the virtual mouse device", error))?;

    Ok(UinputDevice::new(device))
}

/// Both position axes span the uinput axis range, which compositors normalize onto the
/// monitor union. libinput rejects devices whose position axes disagree on having a resolution;
/// both report none, like the virtual keyboard's axes.
fn mouse_axes() -> [AbsoluteInfoSetup; 2] {
    [
        abs_setup(AbsoluteAxis::X, 0, AXIS_MAX, 0),
        abs_setup(AbsoluteAxis::Y, 0, AXIS_MAX, 0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(events: &[sys::input_event]) -> Vec<(u16, u16, i32)> {
        events
            .iter()
            .map(|event| (event.type_, event.code, event.value))
            .collect()
    }

    fn abs(axis: AbsoluteAxis, value: i32) -> (u16, u16, i32) {
        (EventKind::Absolute.code(), axis.code(), value)
    }

    fn left(value: i32) -> (u16, u16, i32) {
        (EventKind::Key.code(), Key::ButtonLeft.code(), value)
    }

    fn syn() -> (u16, u16, i32) {
        let event = syn_event();
        (event.type_, event.code, event.value)
    }

    #[test]
    fn press_moves_then_presses_within_one_frame() {
        let events = mouse_frame(Some((16_000, 8_000)), Some(LeftButton::Press));
        assert_eq!(
            summary(&events),
            vec![
                abs(AbsoluteAxis::X, 16_000),
                abs(AbsoluteAxis::Y, 8_000),
                left(1),
                syn(),
            ]
        );
    }

    #[test]
    fn release_after_a_move_lifts_the_button_at_the_target() {
        let events = mouse_frame(Some((100, 200)), Some(LeftButton::Release));
        assert_eq!(
            summary(&events),
            vec![
                abs(AbsoluteAxis::X, 100),
                abs(AbsoluteAxis::Y, 200),
                left(0),
                syn(),
            ]
        );
    }

    #[test]
    fn move_without_button_change_reports_only_the_position() {
        let events = mouse_frame(Some((1, 2)), None);
        assert_eq!(
            summary(&events),
            vec![abs(AbsoluteAxis::X, 1), abs(AbsoluteAxis::Y, 2), syn()]
        );
    }

    #[test]
    fn release_in_place_leaves_the_position_untouched() {
        let events = mouse_frame(None, Some(LeftButton::Release));
        assert_eq!(summary(&events), vec![left(0), syn()]);
    }

    #[test]
    fn position_axes_span_the_shared_axis_range_with_one_resolution() {
        let axes = mouse_axes();
        for setup in &axes {
            assert_eq!(setup.info.minimum, 0);
            assert_eq!(setup.info.maximum, AXIS_MAX);
        }
        assert_eq!(axes[0].info.resolution, axes[1].info.resolution);
        assert_eq!(axes[0].axis.code(), AbsoluteAxis::X.code());
        assert_eq!(axes[1].axis.code(), AbsoluteAxis::Y.code());
    }
}
