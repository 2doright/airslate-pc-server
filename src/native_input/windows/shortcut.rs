use std::mem::size_of;

use windows::Win32::UI::{
    Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
        MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY,
    },
    WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    },
};

use crate::{
    error::AppError,
    shortcut::{KeyCode, MouseButton, ShortcutCommand, ShortcutExecutor},
};

const ABSOLUTE_MOUSE_COORD_MAX: i64 = 65_535;

pub(super) struct WindowsShortcutExecutor;

impl WindowsShortcutExecutor {
    pub(super) fn new() -> Self {
        Self
    }
}

impl ShortcutExecutor for WindowsShortcutExecutor {
    fn execute(&self, command: ShortcutCommand) -> Result<(), AppError> {
        let inputs = match command {
            ShortcutCommand::KeyDown(key) => vec![keyboard_input(key, false)],
            ShortcutCommand::KeyUp(key) => vec![keyboard_input(key, true)],
            ShortcutCommand::PressChord(keys) => build_chord_inputs(&keys),
            ShortcutCommand::MouseMoveRelative { dx, dy } => {
                vec![mouse_move_relative_input(dx, dy)]
            }
            ShortcutCommand::MouseWheel { delta } => vec![mouse_wheel_input(delta)],
            ShortcutCommand::MouseButtonDown(button) => vec![mouse_button_input(button, true)],
            ShortcutCommand::MouseButtonUp(button) => vec![mouse_button_input(button, false)],
            ShortcutCommand::ClickAt { button, x, y } => build_click_at_inputs(button, x, y),
        };

        send_inputs(&inputs)
    }
}

pub(super) fn send_inputs(inputs: &[INPUT]) -> Result<(), AppError> {
    if inputs.is_empty() {
        return Ok(());
    }

    // SAFETY: `inputs` is an initialized contiguous slice and the element size matches INPUT.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err(AppError::Io(std::io::Error::last_os_error()));
    }

    Ok(())
}

fn build_chord_inputs(keys: &[KeyCode]) -> Vec<INPUT> {
    let mut inputs = Vec::with_capacity(keys.len() * 2);
    for &key in keys {
        inputs.push(keyboard_input(key, false));
    }
    for &key in keys.iter().rev() {
        inputs.push(keyboard_input(key, true));
    }
    inputs
}

fn keyboard_input(key: KeyCode, key_up: bool) -> INPUT {
    let mut flags = Default::default();
    if key.is_extended() {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }

    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: virtual_key(key),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_move_relative_input(dx: i32, dy: i32) -> INPUT {
    mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE)
}

fn mouse_wheel_input(delta: i32) -> INPUT {
    mouse_input(0, 0, delta, MOUSEEVENTF_WHEEL)
}

fn mouse_button_input(button: MouseButton, down: bool) -> INPUT {
    let flags = match (button, down) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
    };
    mouse_input(0, 0, 0, flags)
}

fn build_click_at_inputs(button: MouseButton, x: i32, y: i32) -> Vec<INPUT> {
    let (dx, dy) = absolute_mouse_coords(x, y);
    vec![
        mouse_input(
            dx,
            dy,
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        ),
        mouse_button_input(button, true),
        mouse_button_input(button, false),
    ]
}

pub(super) fn mouse_input(
    dx: i32,
    dy: i32,
    mouse_data: i32,
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub(super) fn absolute_mouse_coords(x: i32, y: i32) -> (i32, i32) {
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);

    normalize_absolute_mouse_coords(x, y, left, top, width, height)
}

fn normalize_absolute_mouse_coords(
    x: i32,
    y: i32,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> (i32, i32) {
    let width_span = i64::from(width.max(1) - 1).max(1);
    let height_span = i64::from(height.max(1) - 1).max(1);
    let normalized_x = ((i64::from(x) - i64::from(left)) * ABSOLUTE_MOUSE_COORD_MAX / width_span)
        .clamp(0, ABSOLUTE_MOUSE_COORD_MAX) as i32;
    let normalized_y = ((i64::from(y) - i64::from(top)) * ABSOLUTE_MOUSE_COORD_MAX / height_span)
        .clamp(0, ABSOLUTE_MOUSE_COORD_MAX) as i32;
    (normalized_x, normalized_y)
}

fn virtual_key(key: KeyCode) -> VIRTUAL_KEY {
    VIRTUAL_KEY(key.virtual_key())
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    };

    use super::*;

    #[test]
    fn mouse_move_input_uses_move_flag() {
        let input = mouse_move_relative_input(12, -6);
        // SAFETY: `input` was constructed with the mouse union variant by this module.
        unsafe {
            assert_eq!(input.Anonymous.mi.dwFlags, MOUSEEVENTF_MOVE);
            assert_eq!(input.Anonymous.mi.dx, 12);
            assert_eq!(input.Anonymous.mi.dy, -6);
        }
    }

    #[test]
    fn mouse_wheel_input_uses_wheel_flag() {
        let input = mouse_wheel_input(120);
        // SAFETY: `input` was constructed with the mouse union variant by this module.
        unsafe {
            assert_eq!(input.Anonymous.mi.dwFlags, MOUSEEVENTF_WHEEL);
            assert_eq!(input.Anonymous.mi.mouseData, 120);
        }
    }

    #[test]
    fn mouse_button_inputs_use_right_button_flags() {
        let down = mouse_button_input(MouseButton::Right, true);
        let up = mouse_button_input(MouseButton::Right, false);
        // SAFETY: both values were constructed with the mouse union variant by this module.
        unsafe {
            assert_eq!(down.Anonymous.mi.dwFlags, MOUSEEVENTF_RIGHTDOWN);
            assert_eq!(up.Anonymous.mi.dwFlags, MOUSEEVENTF_RIGHTUP);
        }
    }

    #[test]
    fn mouse_button_inputs_use_left_button_flags() {
        let down = mouse_button_input(MouseButton::Left, true);
        let up = mouse_button_input(MouseButton::Left, false);
        // SAFETY: both values were constructed with the mouse union variant by this module.
        unsafe {
            assert_eq!(down.Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTDOWN);
            assert_eq!(up.Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTUP);
        }
    }

    #[test]
    fn right_click_at_builds_move_down_up_sequence() {
        let inputs = build_click_at_inputs(MouseButton::Right, 300, 400);
        assert_eq!(inputs.len(), 3);
        // SAFETY: all values were constructed with the mouse union variant by this module.
        unsafe {
            assert!(inputs[0].Anonymous.mi.dwFlags.contains(MOUSEEVENTF_MOVE));
            assert_eq!(inputs[1].Anonymous.mi.dwFlags, MOUSEEVENTF_RIGHTDOWN);
            assert_eq!(inputs[2].Anonymous.mi.dwFlags, MOUSEEVENTF_RIGHTUP);
        }
    }

    #[test]
    fn absolute_mouse_coords_clamps_out_of_bounds_values() {
        let map = |x, y| normalize_absolute_mouse_coords(x, y, 0, 0, 1920, 1080);

        assert_eq!(map(0, 0), (0, 0));
        assert_eq!(map(1919, 1079), (65_535, 65_535));
        assert_eq!(map(-120, -45), (0, 0));
        assert_eq!(map(2500, 1400), (65_535, 65_535));
    }

    #[test]
    fn absolute_mouse_coords_handles_negative_virtual_screen_origin() {
        let left = -2560;
        let top = -360;
        let width = 4480;
        let height = 1440;
        let map = |x, y| normalize_absolute_mouse_coords(x, y, left, top, width, height);
        let expected_x = (2560_i64 * 65_535 / 4479) as i32;
        let expected_y = (360_i64 * 65_535 / 1439) as i32;

        assert_eq!(map(left, top), (0, 0));
        assert_eq!(map(1919, 1079), (65_535, 65_535));
        assert_eq!(map(0, 0), (expected_x, expected_y));
        assert_eq!(map(-3000, -500), (0, 0));
        assert_eq!(map(3000, 2000), (65_535, 65_535));
    }

    #[test]
    fn absolute_mouse_coords_handles_degenerate_extent() {
        let map = |x, y| normalize_absolute_mouse_coords(x, y, 0, 0, 1, 1);

        assert_eq!(map(0, 0), (0, 0));
        assert_eq!(map(1, 1), (65_535, 65_535));
        assert_eq!(map(-5, -5), (0, 0));
    }
}
