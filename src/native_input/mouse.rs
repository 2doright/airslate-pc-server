//! Mouse output shared by every platform: absolute cursor moves and the left button.
//!
//! Some applications drive drawing from mouse events only and never observe tablet or pen
//! input. The mouse output follows the pen with the cursor and holds the left button while the
//! pen touches the screen; it reports no pressure. Each platform only renders the transitions
//! computed here into its native events.

use std::sync::{Mutex, PoisonError};

use crate::{
    error::AppError,
    input_pipeline::{PenInjectionCommand, PenInjectionCommandKind, PenInjector},
};

use super::pointer::MousePointerBackend;

/// A desktop position in the coordinate space of [`PenInjectionCommand`], at sub-pixel precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DesktopPoint {
    pub(super) x: f64,
    pub(super) y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LeftButton {
    Press,
    Release,
}

/// One step of the emulated mouse: a cursor move, then a left-button change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MouseTransition {
    /// Where the cursor moves first; `None` leaves the cursor where it is.
    pub(super) move_to: Option<DesktopPoint>,
    /// Whether the left button is held before the transition, and so while the cursor moves.
    pub(super) held: bool,
    /// The left-button change that follows the move.
    pub(super) button: Option<LeftButton>,
}

impl MouseTransition {
    fn for_command(command: &PenInjectionCommand, held: bool) -> Self {
        let target = DesktopPoint {
            x: command.x,
            y: command.y,
        };
        let (move_to, held_after) = match command.kind {
            PenInjectionCommandKind::Down => (Some(target), true),
            PenInjectionCommandKind::Up => (Some(target), false),
            // Each update carries the contact state, so a lost Down or Up still presses or
            // releases the button.
            PenInjectionCommandKind::Update => (Some(target), command.is_contact),
            // A cancelled stroke releases the button where the cursor is, without moving it.
            PenInjectionCommandKind::Cancel => (None, false),
        };
        let button = match (held, held_after) {
            (false, true) => Some(LeftButton::Press),
            (true, false) => Some(LeftButton::Release),
            _ => None,
        };

        Self {
            move_to,
            held,
            button,
        }
    }

    fn release() -> Self {
        Self {
            move_to: None,
            held: true,
            button: Some(LeftButton::Release),
        }
    }

    fn is_empty(&self) -> bool {
        self.move_to.is_none() && self.button.is_none()
    }

    /// Whether the left button is held after the transition.
    pub(super) fn held_after(&self) -> bool {
        match self.button {
            Some(LeftButton::Press) => true,
            Some(LeftButton::Release) => false,
            None => self.held,
        }
    }
}

/// Renders mouse transitions into a platform's native mouse events.
pub(super) trait MouseBackend: Send {
    /// Emits the move and then the button change of `transition`. An error means the button
    /// change did not take effect.
    fn emit(&mut self, transition: &MouseTransition) -> Result<(), AppError>;
}

/// The mouse output, tracking whether its left button is held.
pub(super) struct MouseInjector<B: MouseBackend> {
    state: Mutex<MouseState<B>>,
}

struct MouseState<B> {
    backend: B,
    held: bool,
}

impl<B: MouseBackend> MouseInjector<B> {
    pub(super) fn new(backend: B) -> Self {
        Self {
            state: Mutex::new(MouseState {
                backend,
                held: false,
            }),
        }
    }
}

impl<B: MouseBackend> MouseState<B> {
    /// Emits `transition` and records the button state only once the backend delivered it.
    fn apply(&mut self, transition: MouseTransition) -> Result<(), AppError> {
        if !transition.is_empty() {
            self.backend.emit(&transition)?;
        }
        self.held = transition.held_after();
        Ok(())
    }

    /// Releases a held button. A failed release keeps the button recorded as held, so the next
    /// cancel or the drop retries it.
    fn release_if_held(&mut self) -> Result<(), AppError> {
        if !self.held {
            return Ok(());
        }
        self.apply(MouseTransition::release())
    }
}

impl<B: MouseBackend> PenInjector for MouseInjector<B> {
    fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AppError::StatePoisoned("mouse_injector"))?;
        let transition = MouseTransition::for_command(&command, state.held);
        state.apply(transition)
    }
}

impl<B: MouseBackend> MousePointerBackend for MouseInjector<B> {
    fn cancel_active(&self) -> Result<(), AppError> {
        self.state
            .lock()
            .map_err(|_| AppError::StatePoisoned("mouse_injector"))?
            .release_if_held()
    }
}

impl<B: MouseBackend> Drop for MouseInjector<B> {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = state.release_if_held() {
            tracing::warn!(error = %error, "failed to release the emulated left mouse button");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Instant,
    };

    use crate::workspace::MonitorBounds;

    use super::*;

    #[derive(Clone, Default)]
    struct FakeBackend {
        transitions: Arc<Mutex<Vec<MouseTransition>>>,
        fail_next: Arc<AtomicBool>,
    }

    impl FakeBackend {
        fn transitions(&self) -> Vec<MouseTransition> {
            self.transitions
                .lock()
                .expect("transitions lock should succeed")
                .clone()
        }

        fn set_fail_next(&self, fail: bool) {
            self.fail_next.store(fail, Ordering::Release);
        }
    }

    impl MouseBackend for FakeBackend {
        fn emit(&mut self, transition: &MouseTransition) -> Result<(), AppError> {
            if self.fail_next.swap(false, Ordering::AcqRel) {
                let error = std::io::Error::other("simulated mouse event failure");
                return Err(AppError::Io(error));
            }
            self.transitions
                .lock()
                .expect("transitions lock should succeed")
                .push(*transition);
            Ok(())
        }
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
            monitor: MonitorBounds {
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

    fn step(x: i32, y: i32, held: bool, button: Option<LeftButton>) -> MouseTransition {
        MouseTransition {
            move_to: Some(DesktopPoint {
                x: f64::from(x),
                y: f64::from(y),
            }),
            held,
            button,
        }
    }

    fn release_in_place() -> MouseTransition {
        MouseTransition {
            move_to: None,
            held: true,
            button: Some(LeftButton::Release),
        }
    }

    #[test]
    fn down_moves_then_presses_left_button_once() {
        let backend = FakeBackend::default();
        let injector = MouseInjector::new(backend.clone());

        injector
            .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
            .expect("first down should succeed");
        injector
            .inject(command(PenInjectionCommandKind::Down, 120, 220, true))
            .expect("duplicate down should succeed");

        assert_eq!(
            backend.transitions(),
            vec![
                step(100, 200, false, Some(LeftButton::Press)),
                step(120, 220, true, None),
            ]
        );
    }

    #[test]
    fn up_moves_then_releases_only_when_held() {
        let backend = FakeBackend::default();
        let injector = MouseInjector::new(backend.clone());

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
            backend.transitions(),
            vec![
                step(50, 60, false, None),
                step(100, 200, false, Some(LeftButton::Press)),
                step(150, 250, true, Some(LeftButton::Release)),
            ]
        );
    }

    #[test]
    fn update_reconciles_button_state_after_lost_down_or_up() {
        let backend = FakeBackend::default();
        let injector = MouseInjector::new(backend.clone());

        let updates = [
            (10, 20, false),
            (30, 40, true),
            (50, 60, true),
            (70, 80, false),
        ];
        for (x, y, is_contact) in updates {
            injector
                .inject(command(PenInjectionCommandKind::Update, x, y, is_contact))
                .expect("update should succeed");
        }

        assert_eq!(
            backend.transitions(),
            vec![
                // Hover while released: move only.
                step(10, 20, false, None),
                // Lost Down: the contact update presses the button.
                step(30, 40, false, Some(LeftButton::Press)),
                // Continuing contact: drag only.
                step(50, 60, true, None),
                // Lost Up: the hover update releases the button.
                step(70, 80, true, Some(LeftButton::Release)),
            ]
        );
    }

    #[test]
    fn cancel_releases_without_moving_and_ignores_hover_cancel() {
        let backend = FakeBackend::default();
        let injector = MouseInjector::new(backend.clone());

        injector
            .inject(command(PenInjectionCommandKind::Cancel, 999, 999, false))
            .expect("hover cancel should succeed");
        assert!(backend.transitions().is_empty());

        injector
            .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
            .expect("down should succeed");
        injector
            .inject(command(PenInjectionCommandKind::Cancel, 999, 999, false))
            .expect("held cancel should succeed");

        assert_eq!(
            backend.transitions(),
            vec![
                step(100, 200, false, Some(LeftButton::Press)),
                release_in_place(),
            ]
        );
    }

    #[test]
    fn failed_emit_does_not_commit_the_button_change() {
        let backend = FakeBackend::default();
        let injector = MouseInjector::new(backend.clone());

        backend.set_fail_next(true);
        let failed_down = command(PenInjectionCommandKind::Down, 10, 20, true);
        assert!(injector.inject(failed_down).is_err());
        injector
            .inject(command(PenInjectionCommandKind::Down, 30, 40, true))
            .expect("retry down should succeed");

        backend.set_fail_next(true);
        let failed_up = command(PenInjectionCommandKind::Up, 50, 60, false);
        assert!(injector.inject(failed_up).is_err());
        injector
            .inject(command(PenInjectionCommandKind::Up, 70, 80, false))
            .expect("retry up should succeed");

        assert_eq!(
            backend.transitions(),
            vec![
                step(30, 40, false, Some(LeftButton::Press)),
                step(70, 80, true, Some(LeftButton::Release)),
            ]
        );
    }

    #[test]
    fn drop_releases_held_button_and_is_noop_when_released() {
        let idle_backend = FakeBackend::default();
        drop(MouseInjector::new(idle_backend.clone()));
        assert!(idle_backend.transitions().is_empty());

        let held_backend = FakeBackend::default();
        {
            let injector = MouseInjector::new(held_backend.clone());
            injector
                .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
                .expect("down should succeed");
        }
        assert_eq!(
            held_backend.transitions(),
            vec![
                step(100, 200, false, Some(LeftButton::Press)),
                release_in_place(),
            ]
        );
    }

    #[test]
    fn cancel_active_releases_once_without_duplicate_on_drop() {
        let backend = FakeBackend::default();
        {
            let injector = MouseInjector::new(backend.clone());
            injector
                .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
                .expect("down should succeed");
            injector.cancel_active().expect("release should succeed");
        }

        assert_eq!(
            backend.transitions(),
            vec![
                step(100, 200, false, Some(LeftButton::Press)),
                release_in_place(),
            ]
        );
    }

    #[test]
    fn failed_release_keeps_the_button_held_until_a_retry_succeeds() {
        let backend = FakeBackend::default();
        {
            let injector = MouseInjector::new(backend.clone());
            injector
                .inject(command(PenInjectionCommandKind::Down, 100, 200, true))
                .expect("down should succeed");
            backend.set_fail_next(true);
            assert!(injector.cancel_active().is_err());
        }

        // The failed cancel left the button held, so the drop released it.
        assert_eq!(
            backend.transitions(),
            vec![
                step(100, 200, false, Some(LeftButton::Press)),
                release_in_place(),
            ]
        );
    }
}
