//! Pen or mouse output, chosen at runtime by the pointer output setting.

use std::{
    sync::{Mutex, PoisonError},
    time::Instant,
};

use crate::{
    app::state::SharedInputProcessingSettings,
    config::PointerOutput,
    error::AppError,
    input_pipeline::{PenInjectionCommand, PenInjectionCommandKind, PenInjector},
    workspace::MonitorBounds,
};

/// The mouse output of a platform.
pub(super) trait MousePointerBackend: PenInjector {
    /// Releases the left button if it is held, without moving the cursor. An error means the
    /// button is still held.
    fn cancel_active(&self) -> Result<(), AppError>;
}

/// Creates the pen and mouse outputs of a platform.
pub(super) trait PointerBackendFactory: Send + Sync {
    type Pen: PenInjector;
    type Mouse: MousePointerBackend;

    fn create_pen(&self) -> Result<Self::Pen, AppError>;
    fn create_mouse(&self) -> Result<Self::Mouse, AppError>;
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActivePenContext {
    x: f64,
    y: f64,
    tablet_x: u16,
    tablet_y: u16,
    monitor: MonitorBounds,
}

impl ActivePenContext {
    fn into_cancel_command(self) -> PenInjectionCommand {
        PenInjectionCommand {
            x: self.x,
            y: self.y,
            tablet_x: self.tablet_x,
            tablet_y: self.tablet_y,
            monitor: self.monitor,
            sampled_at: Instant::now(),
            kind: PenInjectionCommandKind::Cancel,
            in_range: false,
            is_contact: false,
            pressure: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }
}

enum ActivePointerBackend<P, M> {
    Pen {
        injector: P,
        active: Option<ActivePenContext>,
    },
    Mouse(M),
}

/// Routes pen commands to the pen or the mouse output selected by the pointer output setting.
///
/// Only the selected output exists. A switch takes effect on the next command: the previous
/// output first lifts the pen or releases the left button, then the new output replaces it. A
/// failed lift or release fails the command and keeps the previous output, so the next command
/// retries it instead of leaving the pen or the button held.
pub(super) struct PointerOutputInjector<F: PointerBackendFactory> {
    settings: SharedInputProcessingSettings,
    factory: F,
    backend: Mutex<ActivePointerBackend<F::Pen, F::Mouse>>,
}

impl<F: PointerBackendFactory> PointerOutputInjector<F> {
    pub(super) fn new(
        input_processing_settings: SharedInputProcessingSettings,
        factory: F,
    ) -> Result<Self, AppError> {
        let initial = match input_processing_settings.pointer_output() {
            PointerOutput::Pen => ActivePointerBackend::Pen {
                injector: factory.create_pen()?,
                active: None,
            },
            PointerOutput::Mouse => ActivePointerBackend::Mouse(factory.create_mouse()?),
        };

        Ok(Self {
            settings: input_processing_settings,
            factory,
            backend: Mutex::new(initial),
        })
    }
}

impl<F: PointerBackendFactory> Drop for PointerOutputInjector<F> {
    fn drop(&mut self) {
        let backend = self
            .backend
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if let ActivePointerBackend::Pen { injector, active } = backend
            && let Some(ctx) = active.take()
            && let Err(error) = injector.inject(ctx.into_cancel_command())
        {
            tracing::warn!(error = %error, "failed to cancel the active pen on drop");
        }
    }
}

impl<F: PointerBackendFactory> PenInjector for PointerOutputInjector<F> {
    fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
        let desired = self.settings.pointer_output();
        let mut backend = self
            .backend
            .lock()
            .map_err(|_| AppError::StatePoisoned("pointer_output_injector"))?;

        let mut switched_to_pen = false;
        match (&mut *backend, desired) {
            (ActivePointerBackend::Pen { injector, active }, PointerOutput::Mouse) => {
                if let Some(ctx) = *active {
                    injector.inject(ctx.into_cancel_command())?;
                    *active = None;
                }
                let mouse = self.factory.create_mouse()?;
                *backend = ActivePointerBackend::Mouse(mouse);
            }
            (ActivePointerBackend::Mouse(mouse), PointerOutput::Pen) => {
                mouse.cancel_active()?;
                let pen = self.factory.create_pen()?;
                *backend = ActivePointerBackend::Pen {
                    injector: pen,
                    active: None,
                };
                switched_to_pen = true;
            }
            (ActivePointerBackend::Pen { .. }, PointerOutput::Pen)
            | (ActivePointerBackend::Mouse(_), PointerOutput::Mouse) => {}
        }

        match &mut *backend {
            ActivePointerBackend::Pen { injector, active } => {
                if switched_to_pen && matches!(command.kind, PenInjectionCommandKind::Cancel) {
                    return Ok(());
                }
                let next_active = next_active_pen_context(&command);
                injector.inject(command)?;
                *active = next_active;
                Ok(())
            }
            ActivePointerBackend::Mouse(mouse) => mouse.inject(command),
        }
    }
}

fn next_active_pen_context(command: &PenInjectionCommand) -> Option<ActivePenContext> {
    if matches!(command.kind, PenInjectionCommandKind::Cancel)
        || (!command.in_range && !command.is_contact)
    {
        return None;
    }

    Some(ActivePenContext {
        x: command.x,
        y: command.y,
        tablet_x: command.tablet_x,
        tablet_y: command.tablet_y,
        monitor: command.monitor,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use crate::app::state::InputProcessingSettings;

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum TraceEvent {
        PenCreated(usize),
        PenInject(usize, PenInjectionCommandKind, i32, i32),
        PenDropped(usize),
        MouseCreated(usize),
        MouseInject(usize, PenInjectionCommandKind, i32, i32),
        MouseCancelActive(usize),
        MouseDropped(usize),
    }

    #[derive(Clone, Default)]
    struct TestFactory {
        events: Arc<Mutex<Vec<TraceEvent>>>,
        next_pen_id: Arc<AtomicUsize>,
        next_mouse_id: Arc<AtomicUsize>,
        fail_pen_creation: Arc<AtomicBool>,
        fail_mouse_creation: Arc<AtomicBool>,
        fail_next_pen_inject: Arc<AtomicBool>,
        fail_next_mouse_cancel: Arc<AtomicBool>,
    }

    impl TestFactory {
        fn push(&self, event: TraceEvent) {
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(event);
        }

        fn events(&self) -> Vec<TraceEvent> {
            self.events
                .lock()
                .expect("events lock should succeed")
                .clone()
        }

        fn set_fail_pen_creation(&self, fail: bool) {
            self.fail_pen_creation.store(fail, Ordering::Release);
        }

        fn set_fail_mouse_creation(&self, fail: bool) {
            self.fail_mouse_creation.store(fail, Ordering::Release);
        }

        fn set_fail_next_pen_inject(&self, fail: bool) {
            self.fail_next_pen_inject.store(fail, Ordering::Release);
        }

        fn set_fail_next_mouse_cancel(&self, fail: bool) {
            self.fail_next_mouse_cancel.store(fail, Ordering::Release);
        }
    }

    fn pixel(command: &PenInjectionCommand) -> (i32, i32) {
        (command.x.round() as i32, command.y.round() as i32)
    }

    fn simulated_failure(what: &str) -> AppError {
        let message = format!("simulated {what} failure");
        AppError::Io(std::io::Error::other(message))
    }

    fn new_injector(
        settings: &Arc<InputProcessingSettings>,
        factory: &TestFactory,
    ) -> PointerOutputInjector<TestFactory> {
        PointerOutputInjector::new(settings.clone(), factory.clone()).expect("init")
    }

    struct FakePen {
        id: usize,
        events: Arc<Mutex<Vec<TraceEvent>>>,
        fail_next_inject: Arc<AtomicBool>,
    }

    impl PenInjector for FakePen {
        fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
            if self.fail_next_inject.swap(false, Ordering::AcqRel) {
                return Err(simulated_failure("pen injection"));
            }
            let (x, y) = pixel(&command);
            let event = TraceEvent::PenInject(self.id, command.kind, x, y);
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(event);
            Ok(())
        }
    }

    impl Drop for FakePen {
        fn drop(&mut self) {
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(TraceEvent::PenDropped(self.id));
        }
    }

    struct FakeMouse {
        id: usize,
        events: Arc<Mutex<Vec<TraceEvent>>>,
        fail_next_cancel: Arc<AtomicBool>,
    }

    impl PenInjector for FakeMouse {
        fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
            let (x, y) = pixel(&command);
            let event = TraceEvent::MouseInject(self.id, command.kind, x, y);
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(event);
            Ok(())
        }
    }

    impl MousePointerBackend for FakeMouse {
        fn cancel_active(&self) -> Result<(), AppError> {
            if self.fail_next_cancel.swap(false, Ordering::AcqRel) {
                return Err(simulated_failure("mouse release"));
            }
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(TraceEvent::MouseCancelActive(self.id));
            Ok(())
        }
    }

    impl Drop for FakeMouse {
        fn drop(&mut self) {
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(TraceEvent::MouseDropped(self.id));
        }
    }

    impl PointerBackendFactory for TestFactory {
        type Pen = FakePen;
        type Mouse = FakeMouse;

        fn create_pen(&self) -> Result<Self::Pen, AppError> {
            if self.fail_pen_creation.swap(false, Ordering::AcqRel) {
                return Err(simulated_failure("pen device creation"));
            }
            let id = self.next_pen_id.fetch_add(1, Ordering::Relaxed) + 1;
            self.push(TraceEvent::PenCreated(id));
            Ok(FakePen {
                id,
                events: self.events.clone(),
                fail_next_inject: self.fail_next_pen_inject.clone(),
            })
        }

        fn create_mouse(&self) -> Result<Self::Mouse, AppError> {
            if self.fail_mouse_creation.swap(false, Ordering::AcqRel) {
                return Err(simulated_failure("mouse device creation"));
            }
            let id = self.next_mouse_id.fetch_add(1, Ordering::Relaxed) + 1;
            self.push(TraceEvent::MouseCreated(id));
            Ok(FakeMouse {
                id,
                events: self.events.clone(),
                fail_next_cancel: self.fail_next_mouse_cancel.clone(),
            })
        }
    }

    fn command(
        kind: PenInjectionCommandKind,
        x: i32,
        y: i32,
        in_range: bool,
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
            in_range,
            is_contact,
            pressure: if is_contact { 512 } else { 0 },
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    #[test]
    fn starting_in_mouse_mode_defers_pen_creation_until_hot_switch() {
        let settings = Arc::new(InputProcessingSettings::default());
        settings.set_pointer_output(PointerOutput::Mouse);
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        injector
            .inject(command(PenInjectionCommandKind::Down, 10, 20, true, true))
            .expect("mouse inject");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::MouseCreated(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Down, 10, 20),
            ]
        );

        settings.set_pointer_output(PointerOutput::Pen);
        injector
            .inject(command(PenInjectionCommandKind::Update, 30, 40, true, true))
            .expect("pen inject after switch");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::MouseCreated(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Down, 10, 20),
                TraceEvent::MouseCancelActive(1),
                TraceEvent::PenCreated(1),
                TraceEvent::MouseDropped(1),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Update, 30, 40),
            ]
        );
    }

    #[test]
    fn starting_in_mouse_mode_fails_when_the_mouse_cannot_be_created() {
        let settings = Arc::new(InputProcessingSettings::default());
        settings.set_pointer_output(PointerOutput::Mouse);
        let factory = TestFactory::default();
        factory.set_fail_mouse_creation(true);

        assert!(PointerOutputInjector::new(settings, factory.clone()).is_err());
        assert!(factory.events().is_empty());
    }

    #[test]
    fn switching_pen_to_mouse_mid_stroke_cancels_and_drops_pen_device() {
        let settings = Arc::new(InputProcessingSettings::default());
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        injector
            .inject(command(PenInjectionCommandKind::Down, 100, 200, true, true))
            .expect("pen down");

        settings.set_pointer_output(PointerOutput::Mouse);
        injector
            .inject(command(
                PenInjectionCommandKind::Update,
                110,
                210,
                true,
                true,
            ))
            .expect("mouse update after switch");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::PenCreated(1),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Down, 100, 200),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Cancel, 100, 200),
                TraceEvent::MouseCreated(1),
                TraceEvent::PenDropped(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Update, 110, 210),
            ]
        );
    }

    #[test]
    fn switching_pen_to_mouse_while_idle_drops_pen_without_spurious_cancel() {
        let settings = Arc::new(InputProcessingSettings::default());
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        settings.set_pointer_output(PointerOutput::Mouse);
        injector
            .inject(command(
                PenInjectionCommandKind::Update,
                50,
                60,
                true,
                false,
            ))
            .expect("mouse hover after idle switch");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::PenCreated(1),
                TraceEvent::MouseCreated(1),
                TraceEvent::PenDropped(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Update, 50, 60),
            ]
        );
    }

    #[test]
    fn failed_mouse_creation_keeps_the_cancelled_pen_and_allows_retry() {
        let settings = Arc::new(InputProcessingSettings::default());
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        injector
            .inject(command(PenInjectionCommandKind::Down, 10, 20, true, true))
            .expect("pen down");

        settings.set_pointer_output(PointerOutput::Mouse);
        factory.set_fail_mouse_creation(true);
        let failed = command(PenInjectionCommandKind::Update, 20, 30, true, true);
        assert!(injector.inject(failed).is_err());

        injector
            .inject(command(PenInjectionCommandKind::Update, 30, 40, true, true))
            .expect("retry switch to mouse should succeed");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::PenCreated(1),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Down, 10, 20),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Cancel, 10, 20),
                TraceEvent::MouseCreated(1),
                TraceEvent::PenDropped(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Update, 30, 40),
            ]
        );
    }

    #[test]
    fn failed_pen_cancel_keeps_the_pen_until_the_cancel_succeeds() {
        let settings = Arc::new(InputProcessingSettings::default());
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        injector
            .inject(command(PenInjectionCommandKind::Down, 10, 20, true, true))
            .expect("pen down");

        settings.set_pointer_output(PointerOutput::Mouse);
        factory.set_fail_next_pen_inject(true);
        let failed = command(PenInjectionCommandKind::Update, 20, 30, true, true);
        assert!(injector.inject(failed).is_err());

        injector
            .inject(command(PenInjectionCommandKind::Update, 30, 40, true, true))
            .expect("retried cancel then mouse update");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::PenCreated(1),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Down, 10, 20),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Cancel, 10, 20),
                TraceEvent::MouseCreated(1),
                TraceEvent::PenDropped(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Update, 30, 40),
            ]
        );
    }

    #[test]
    fn failed_mouse_release_keeps_the_mouse_until_the_release_succeeds() {
        let settings = Arc::new(InputProcessingSettings::default());
        settings.set_pointer_output(PointerOutput::Mouse);
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        injector
            .inject(command(PenInjectionCommandKind::Down, 10, 20, true, true))
            .expect("mouse down");

        settings.set_pointer_output(PointerOutput::Pen);
        factory.set_fail_next_mouse_cancel(true);
        let failed = command(PenInjectionCommandKind::Update, 20, 30, true, true);
        assert!(injector.inject(failed).is_err());

        injector
            .inject(command(PenInjectionCommandKind::Down, 30, 40, true, true))
            .expect("retried release then pen down");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::MouseCreated(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Down, 10, 20),
                TraceEvent::MouseCancelActive(1),
                TraceEvent::PenCreated(1),
                TraceEvent::MouseDropped(1),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Down, 30, 40),
            ]
        );
    }

    #[test]
    fn switching_mouse_to_pen_on_cancel_does_not_inject_spurious_pen_cancel() {
        let settings = Arc::new(InputProcessingSettings::default());
        settings.set_pointer_output(PointerOutput::Mouse);
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        injector
            .inject(command(PenInjectionCommandKind::Down, 10, 20, true, true))
            .expect("mouse down");

        settings.set_pointer_output(PointerOutput::Pen);
        injector
            .inject(command(
                PenInjectionCommandKind::Cancel,
                10,
                20,
                false,
                false,
            ))
            .expect("cancel during mouse-to-pen switch");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::MouseCreated(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Down, 10, 20),
                TraceEvent::MouseCancelActive(1),
                TraceEvent::PenCreated(1),
                TraceEvent::MouseDropped(1),
            ]
        );
    }

    #[test]
    fn failed_pen_creation_releases_mouse_and_allows_retry() {
        let settings = Arc::new(InputProcessingSettings::default());
        settings.set_pointer_output(PointerOutput::Mouse);
        let factory = TestFactory::default();
        let injector = new_injector(&settings, &factory);

        injector
            .inject(command(PenInjectionCommandKind::Down, 10, 20, true, true))
            .expect("mouse down");

        settings.set_pointer_output(PointerOutput::Pen);
        factory.set_fail_pen_creation(true);
        let failed = command(PenInjectionCommandKind::Down, 20, 30, true, true);
        assert!(injector.inject(failed).is_err());

        injector
            .inject(command(PenInjectionCommandKind::Down, 30, 40, true, true))
            .expect("retry switch to pen should succeed");

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::MouseCreated(1),
                TraceEvent::MouseInject(1, PenInjectionCommandKind::Down, 10, 20),
                TraceEvent::MouseCancelActive(1),
                TraceEvent::MouseCancelActive(1),
                TraceEvent::PenCreated(1),
                TraceEvent::MouseDropped(1),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Down, 30, 40),
            ]
        );
    }

    #[test]
    fn dropping_injector_cancels_active_pen_before_destroying_device() {
        let settings = Arc::new(InputProcessingSettings::default());
        let factory = TestFactory::default();
        {
            let injector = PointerOutputInjector::new(settings, factory.clone()).expect("init");
            injector
                .inject(command(PenInjectionCommandKind::Down, 77, 88, true, true))
                .expect("pen down");
        }

        assert_eq!(
            factory.events(),
            vec![
                TraceEvent::PenCreated(1),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Down, 77, 88),
                TraceEvent::PenInject(1, PenInjectionCommandKind::Cancel, 77, 88),
                TraceEvent::PenDropped(1),
            ]
        );
    }
}
