use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK,
};

use crate::{
    error::AppError,
    native_input::mouse::{LeftButton, MouseBackend, MouseTransition},
};

use super::shortcut::{absolute_mouse_coords, mouse_input, send_inputs};

/// Mouse output through `SendInput`.
///
/// Some applications expose a pen device but drive their drawing surface exclusively from
/// mouse events, which a synthetic Windows Ink pen never reaches. Each transition becomes one
/// atomic batch: an absolute move over the virtual desktop, then the left-button event.
pub(super) struct Win32MouseBackend;

impl MouseBackend for Win32MouseBackend {
    fn emit(&mut self, transition: &MouseTransition) -> Result<(), AppError> {
        send_inputs(&mouse_inputs(transition, absolute_mouse_coords))
    }
}

/// The `SendInput` batch for `transition`; `absolute_coords` normalizes a desktop pixel onto
/// the virtual desktop's absolute mouse range.
fn mouse_inputs(
    transition: &MouseTransition,
    absolute_coords: impl Fn(i32, i32) -> (i32, i32),
) -> Vec<INPUT> {
    let mut inputs = Vec::with_capacity(2);
    if let Some(point) = transition.move_to {
        let (x, y) = super::desktop_pixel(point.x, point.y);
        let (dx, dy) = absolute_coords(x, y);
        let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        inputs.push(mouse_input(dx, dy, 0, flags));
    }
    match transition.button {
        Some(LeftButton::Press) => inputs.push(mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN)),
        Some(LeftButton::Release) => inputs.push(mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP)),
        None => {}
    }
    inputs
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT_MOUSE, MOUSE_EVENT_FLAGS};

    use crate::native_input::mouse::DesktopPoint;

    use super::*;

    fn recorded(inputs: &[INPUT]) -> Vec<(i32, i32, MOUSE_EVENT_FLAGS)> {
        inputs
            .iter()
            .map(|input| {
                assert_eq!(input.r#type, INPUT_MOUSE);
                // SAFETY: asserted `input.r#type == INPUT_MOUSE` above.
                let mi = unsafe { input.Anonymous.mi };
                (mi.dx, mi.dy, mi.dwFlags)
            })
            .collect()
    }

    fn render(transition: MouseTransition) -> Vec<(i32, i32, MOUSE_EVENT_FLAGS)> {
        recorded(&mouse_inputs(&transition, |x, y| (x, y)))
    }

    fn abs_move_flags() -> MOUSE_EVENT_FLAGS {
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK
    }

    fn moving_to(x: f64, y: f64, held: bool, button: Option<LeftButton>) -> MouseTransition {
        MouseTransition {
            move_to: Some(DesktopPoint { x, y }),
            held,
            button,
        }
    }

    #[test]
    fn press_moves_to_the_rounded_pixel_before_the_left_button_goes_down() {
        assert_eq!(
            render(moving_to(100.4, 199.6, false, Some(LeftButton::Press))),
            vec![(100, 200, abs_move_flags()), (0, 0, MOUSEEVENTF_LEFTDOWN)]
        );
    }

    #[test]
    fn release_after_a_move_lifts_the_left_button_at_the_target() {
        assert_eq!(
            render(moving_to(150.0, 250.0, true, Some(LeftButton::Release))),
            vec![(150, 250, abs_move_flags()), (0, 0, MOUSEEVENTF_LEFTUP)]
        );
    }

    #[test]
    fn move_without_button_change_emits_only_the_absolute_move() {
        assert_eq!(
            render(moving_to(10.0, 20.0, true, None)),
            vec![(10, 20, abs_move_flags())]
        );
    }

    #[test]
    fn release_in_place_does_not_move_the_cursor() {
        let transition = MouseTransition {
            move_to: None,
            held: true,
            button: Some(LeftButton::Release),
        };
        assert_eq!(render(transition), vec![(0, 0, MOUSEEVENTF_LEFTUP)]);
    }
}
