use std::sync::{Mutex, PoisonError};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK,
};

use crate::{
    error::AppError,
    input_pipeline::{PenInjectionCommand, PenInjectionCommandKind, PenInjector},
};

use super::shortcut::{absolute_mouse_coords, mouse_input, send_inputs};

pub(super) trait MouseBackend: Send + Sync {
    fn absolute_coords(&self, x: i32, y: i32) -> (i32, i32);
    fn send_inputs(&self, inputs: &[INPUT]) -> Result<(), AppError>;
}

pub(super) struct Win32MouseBackend;

impl MouseBackend for Win32MouseBackend {
    fn absolute_coords(&self, x: i32, y: i32) -> (i32, i32) {
        absolute_mouse_coords(x, y)
    }

    fn send_inputs(&self, inputs: &[INPUT]) -> Result<(), AppError> {
        send_inputs(inputs)
    }
}

/// Mouse fallback for applications that only consume mouse input.
///
/// Some applications expose a Pen device but drive their drawing surface exclusively
/// from mouse events. A synthetic Windows Ink pen never reaches that code path, so
/// this injector emits atomic absolute mouse move and left-button batches via `SendInput`.
pub(super) struct WindowsMouseInjector<B: MouseBackend = Win32MouseBackend> {
    state: Mutex<MouseState>,
    backend: B,
}

#[derive(Default)]
struct MouseState {
    pressed: bool,
}

impl WindowsMouseInjector {
    pub(super) fn new() -> Self {
        Self::with_backend(Win32MouseBackend)
    }
}

impl<B: MouseBackend> WindowsMouseInjector<B> {
    fn with_backend(backend: B) -> Self {
        Self {
            state: Mutex::new(MouseState::default()),
            backend,
        }
    }

    /// Releases the left mouse button best-effort when pressed, without moving the cursor.
    pub(super) fn cancel_active(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.release_if_pressed(&self.backend);
    }
}

impl<B: MouseBackend> Drop for WindowsMouseInjector<B> {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        state.release_if_pressed(&self.backend);
    }
}

impl<B: MouseBackend> PenInjector for WindowsMouseInjector<B> {
    fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AppError::StatePoisoned("windows_mouse_injector"))?;
        state.inject(&command, &self.backend)
    }
}

impl MouseState {
    fn inject(
        &mut self,
        command: &PenInjectionCommand,
        backend: &impl MouseBackend,
    ) -> Result<(), AppError> {
        let (inputs, next_pressed) = build_inputs(command, self.pressed, backend);
        if !inputs.is_empty() {
            backend.send_inputs(&inputs)?;
        }
        self.pressed = next_pressed;
        Ok(())
    }

    fn release_if_pressed(&mut self, backend: &impl MouseBackend) {
        if self.pressed {
            let inputs = [left_up_input()];
            if let Err(error) = backend.send_inputs(&inputs) {
                tracing::warn!(error = %error, "failed to release Windows mouse button");
            }
            self.pressed = false;
        }
    }
}

fn build_inputs(
    command: &PenInjectionCommand,
    pressed: bool,
    backend: &impl MouseBackend,
) -> (Vec<INPUT>, bool) {
    match command.kind {
        PenInjectionCommandKind::Down => {
            let (x, y) = super::desktop_pixel(command);
            let (dx, dy) = backend.absolute_coords(x, y);
            let mut inputs = vec![absolute_move_input(dx, dy)];
            if !pressed {
                inputs.push(left_down_input());
            }
            (inputs, true)
        }
        PenInjectionCommandKind::Up => {
            let (x, y) = super::desktop_pixel(command);
            let (dx, dy) = backend.absolute_coords(x, y);
            let mut inputs = vec![absolute_move_input(dx, dy)];
            if pressed {
                inputs.push(left_up_input());
            }
            (inputs, false)
        }
        PenInjectionCommandKind::Update => {
            let (x, y) = super::desktop_pixel(command);
            let (dx, dy) = backend.absolute_coords(x, y);
            let mut inputs = vec![absolute_move_input(dx, dy)];
            if command.is_contact && !pressed {
                inputs.push(left_down_input());
                (inputs, true)
            } else if !command.is_contact && pressed {
                inputs.push(left_up_input());
                (inputs, false)
            } else {
                (inputs, pressed)
            }
        }
        PenInjectionCommandKind::Cancel => {
            if pressed {
                (vec![left_up_input()], false)
            } else {
                (Vec::new(), false)
            }
        }
    }
}

fn absolute_move_input(dx: i32, dy: i32) -> INPUT {
    mouse_input(
        dx,
        dy,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

fn left_down_input() -> INPUT {
    mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN)
}

fn left_up_input() -> INPUT {
    mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Instant;

    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT_MOUSE, MOUSE_EVENT_FLAGS};

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedMouseInput {
        dx: i32,
        dy: i32,
        flags: MOUSE_EVENT_FLAGS,
    }

    #[derive(Clone, Default)]
    struct FakeMouseBackend {
        batches: Arc<Mutex<Vec<Vec<RecordedMouseInput>>>>,
        fail_next: Arc<AtomicBool>,
    }

    impl FakeMouseBackend {
        fn recorded_batches(&self) -> Vec<Vec<RecordedMouseInput>> {
            self.batches
                .lock()
                .expect("batches lock should succeed")
                .clone()
        }

        fn set_fail_next(&self, fail: bool) {
            self.fail_next.store(fail, Ordering::Release);
        }
    }

    impl MouseBackend for FakeMouseBackend {
        fn absolute_coords(&self, x: i32, y: i32) -> (i32, i32) {
            (x, y)
        }

        fn send_inputs(&self, inputs: &[INPUT]) -> Result<(), AppError> {
            if self.fail_next.swap(false, Ordering::AcqRel) {
                let error = std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated SendInput failure",
                );
                return Err(AppError::Io(error));
            }

            let recorded = inputs
                .iter()
                .map(|input| {
                    assert_eq!(input.r#type, INPUT_MOUSE);
                    // SAFETY: asserted `input.r#type == INPUT_MOUSE` above.
                    let mi = unsafe { input.Anonymous.mi };
                    RecordedMouseInput {
                        dx: mi.dx,
                        dy: mi.dy,
                        flags: mi.dwFlags,
                    }
                })
                .collect();

            self.batches
                .lock()
                .expect("batches lock should succeed")
                .push(recorded);
            Ok(())
        }
    }

    fn abs_move_flags() -> MOUSE_EVENT_FLAGS {
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK
    }

    fn command(
        kind: PenInjectionCommandKind,
        x: i32,
        y: i32,
        is_contact: bool,
    ) -> PenInjectionCommand {
        PenInjectionCommand {
            x: f64::from(x),
            y: f64::from(y),
            tablet_x: 16_000,
            tablet_y: 10_000,
            monitor: crate::workspace::MonitorBounds {
                pixel_width: 1920,
                pixel_height: 1080,
                virtual_left: 0,
                virtual_top: 0,
            },
            sampled_at: Instant::now(),
            kind,
            in_range: !matches!(kind, PenInjectionCommandKind::Cancel),
            is_contact,
            pressure: if is_contact { 512 } else { 0 },
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    #[test]
    fn down_moves_then_presses_left_button_once() {
        let backend = FakeMouseBackend::default();
        let injector = WindowsMouseInjector::with_backend(backend.clone());

        injector
            .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
            .expect("first down should succeed");
        injector
            .inject(command(PenInjectionCommandKind::Down, 120, 220, true))
            .expect("duplicate down should succeed");

        assert_eq!(
            backend.recorded_batches(),
            vec![
                vec![
                    RecordedMouseInput {
                        dx: 100,
                        dy: 200,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTDOWN,
                    },
                ],
                vec![RecordedMouseInput {
                    dx: 120,
                    dy: 220,
                    flags: abs_move_flags(),
                }],
            ]
        );
    }

    #[test]
    fn up_moves_then_releases_only_when_pressed() {
        let backend = FakeMouseBackend::default();
        let injector = WindowsMouseInjector::with_backend(backend.clone());

        injector
            .inject(command(PenInjectionCommandKind::Up, 50, 60, false))
            .expect("stray up should succeed");
        injector
            .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
            .expect("down should succeed");
        injector
            .inject(command(PenInjectionCommandKind::Up, 150, 250, false))
            .expect("up after down should succeed");

        assert_eq!(
            backend.recorded_batches(),
            vec![
                vec![RecordedMouseInput {
                    dx: 50,
                    dy: 60,
                    flags: abs_move_flags(),
                }],
                vec![
                    RecordedMouseInput {
                        dx: 100,
                        dy: 200,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTDOWN,
                    },
                ],
                vec![
                    RecordedMouseInput {
                        dx: 150,
                        dy: 250,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTUP,
                    },
                ],
            ]
        );
    }

    #[test]
    fn update_reconciles_button_state_after_lost_down_or_up() {
        let backend = FakeMouseBackend::default();
        let injector = WindowsMouseInjector::with_backend(backend.clone());

        // Hover while not pressed -> move only.
        injector
            .inject(command(PenInjectionCommandKind::Update, 10, 20, false))
            .expect("hover update should succeed");
        // Lost Down packet -> contact Update presses left button.
        injector
            .inject(command(PenInjectionCommandKind::Update, 30, 40, true))
            .expect("contact update after lost down should succeed");
        // Continuing contact -> move only.
        injector
            .inject(command(PenInjectionCommandKind::Update, 50, 60, true))
            .expect("continuing contact update should succeed");
        // Lost Up packet -> hover Update releases left button.
        injector
            .inject(command(PenInjectionCommandKind::Update, 70, 80, false))
            .expect("hover update after lost up should succeed");

        assert_eq!(
            backend.recorded_batches(),
            vec![
                vec![RecordedMouseInput {
                    dx: 10,
                    dy: 20,
                    flags: abs_move_flags(),
                }],
                vec![
                    RecordedMouseInput {
                        dx: 30,
                        dy: 40,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTDOWN,
                    },
                ],
                vec![RecordedMouseInput {
                    dx: 50,
                    dy: 60,
                    flags: abs_move_flags(),
                }],
                vec![
                    RecordedMouseInput {
                        dx: 70,
                        dy: 80,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTUP,
                    },
                ],
            ]
        );
    }

    #[test]
    fn cancel_releases_only_left_button_without_moving_and_ignores_hover_cancel() {
        let backend = FakeMouseBackend::default();
        let injector = WindowsMouseInjector::with_backend(backend.clone());

        // Cancel while hovering emits nothing at all.
        injector
            .inject(command(PenInjectionCommandKind::Cancel, 999, 999, false))
            .expect("hover cancel should succeed");
        assert!(backend.recorded_batches().is_empty());

        // Cancel while pressed emits LeftUp only (no cursor jump).
        injector
            .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
            .expect("down should succeed");
        injector
            .inject(command(PenInjectionCommandKind::Cancel, 999, 999, false))
            .expect("pressed cancel should succeed");

        assert_eq!(
            backend.recorded_batches(),
            vec![
                vec![
                    RecordedMouseInput {
                        dx: 100,
                        dy: 200,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTDOWN,
                    },
                ],
                vec![RecordedMouseInput {
                    dx: 0,
                    dy: 0,
                    flags: MOUSEEVENTF_LEFTUP,
                }],
            ]
        );
    }

    #[test]
    fn failed_injection_does_not_commit_state_transition() {
        let backend = FakeMouseBackend::default();
        let injector = WindowsMouseInjector::with_backend(backend.clone());

        // Down fails -> pressed remains false, so next Down still sends LeftDown.
        backend.set_fail_next(true);
        let failed_down = command(PenInjectionCommandKind::Down, 10, 20, true);
        assert!(injector.inject(failed_down).is_err());
        injector
            .inject(command(PenInjectionCommandKind::Down, 30, 40, true))
            .expect("retry down should succeed");

        // Up fails -> pressed remains true, so next Up still sends LeftUp.
        backend.set_fail_next(true);
        let failed_up = command(PenInjectionCommandKind::Up, 50, 60, false);
        assert!(injector.inject(failed_up).is_err());
        injector
            .inject(command(PenInjectionCommandKind::Up, 70, 80, false))
            .expect("retry up should succeed");

        assert_eq!(
            backend.recorded_batches(),
            vec![
                vec![
                    RecordedMouseInput {
                        dx: 30,
                        dy: 40,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTDOWN,
                    },
                ],
                vec![
                    RecordedMouseInput {
                        dx: 70,
                        dy: 80,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTUP,
                    },
                ],
            ]
        );
    }

    #[test]
    fn drop_releases_pressed_button_best_effort_and_is_noop_when_idle() {
        let idle_backend = FakeMouseBackend::default();
        {
            let _injector = WindowsMouseInjector::with_backend(idle_backend.clone());
        }
        assert!(idle_backend.recorded_batches().is_empty());

        let pressed_backend = FakeMouseBackend::default();
        {
            let injector = WindowsMouseInjector::with_backend(pressed_backend.clone());
            injector
                .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
                .expect("down should succeed");
        }
        assert_eq!(
            pressed_backend.recorded_batches(),
            vec![
                vec![
                    RecordedMouseInput {
                        dx: 100,
                        dy: 200,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTDOWN,
                    },
                ],
                vec![RecordedMouseInput {
                    dx: 0,
                    dy: 0,
                    flags: MOUSEEVENTF_LEFTUP,
                }],
            ]
        );
    }

    #[test]
    fn cancel_active_releases_once_without_duplicate_on_drop() {
        let backend = FakeMouseBackend::default();
        {
            let injector = WindowsMouseInjector::with_backend(backend.clone());
            injector
                .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
                .expect("down should succeed");
            injector.cancel_active();
        }

        assert_eq!(
            backend.recorded_batches(),
            vec![
                vec![
                    RecordedMouseInput {
                        dx: 100,
                        dy: 200,
                        flags: abs_move_flags(),
                    },
                    RecordedMouseInput {
                        dx: 0,
                        dy: 0,
                        flags: MOUSEEVENTF_LEFTDOWN,
                    },
                ],
                vec![RecordedMouseInput {
                    dx: 0,
                    dy: 0,
                    flags: MOUSEEVENTF_LEFTUP,
                }],
            ]
        );
    }
}
