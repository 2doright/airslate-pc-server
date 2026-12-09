use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use crate::{
    app::state::SharedInputProcessingSettings,
    config::PointerOutput,
    error::AppError,
    input_pipeline::{PenInjectionCommand, PenInjectionCommandKind, PenInjector},
    shortcut::ShortcutExecutor,
    workspace::{MonitorBounds, WorkspaceService},
};

mod mouse;
mod pen;
mod shortcut;

pub(super) fn create_pen_injector(
    workspace: &WorkspaceService,
    input_processing_settings: SharedInputProcessingSettings,
) -> Result<Arc<dyn PenInjector>, AppError> {
    let injector = WindowsPointerInjector::new(workspace.clone(), input_processing_settings)?;
    Ok(Arc::new(injector))
}

pub(super) fn create_shortcut_executor(_workspace: &WorkspaceService) -> Arc<dyn ShortcutExecutor> {
    Arc::new(shortcut::WindowsShortcutExecutor::new())
}

/// The desktop pixel containing the command's position: synthetic pen and mouse input on
/// Windows address whole pixels only.
fn desktop_pixel(command: &PenInjectionCommand) -> (i32, i32) {
    // Desktop coordinates are bounded by the virtual screen, far inside the i32 range.
    (command.x.round() as i32, command.y.round() as i32)
}

trait MousePointerBackend: PenInjector {
    fn cancel_active(&self);
}

impl<B: mouse::MouseBackend> MousePointerBackend for mouse::WindowsMouseInjector<B> {
    fn cancel_active(&self) {
        mouse::WindowsMouseInjector::cancel_active(self);
    }
}

trait PointerBackendFactory: Send + Sync {
    type Pen: PenInjector;
    type Mouse: MousePointerBackend;

    fn create_pen(&self) -> Result<Self::Pen, AppError>;
    fn create_mouse(&self) -> Self::Mouse;

    fn probe_pen_subpixel(&self) -> bool {
        true
    }
}

struct Win32PointerBackendFactory {
    workspace: WorkspaceService,
}

impl PointerBackendFactory for Win32PointerBackendFactory {
    type Pen = pen::WindowsPenInjector;
    type Mouse = mouse::WindowsMouseInjector;

    fn create_pen(&self) -> Result<Self::Pen, AppError> {
        pen::WindowsPenInjector::new(self.workspace.current_monitor_bounds().ok())
    }

    fn create_mouse(&self) -> Self::Mouse {
        mouse::WindowsMouseInjector::new()
    }

    fn probe_pen_subpixel(&self) -> bool {
        pen::WindowsPenInjector::probe_subpixel_support(
            self.workspace.current_monitor_bounds().ok(),
        )
    }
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

struct WindowsPointerInjector<F: PointerBackendFactory = Win32PointerBackendFactory> {
    settings: SharedInputProcessingSettings,
    factory: F,
    pen_subpixel_supported: AtomicBool,
    backend: Mutex<ActivePointerBackend<F::Pen, F::Mouse>>,
}

impl WindowsPointerInjector {
    fn new(
        workspace: WorkspaceService,
        settings: SharedInputProcessingSettings,
    ) -> Result<Self, AppError> {
        Self::with_factory(settings, Win32PointerBackendFactory { workspace })
    }
}

impl<F: PointerBackendFactory> WindowsPointerInjector<F> {
    fn with_factory(
        input_processing_settings: SharedInputProcessingSettings,
        factory: F,
    ) -> Result<Self, AppError> {
        let (initial, pen_subpixel_supported) = match input_processing_settings.pointer_output() {
            PointerOutput::Pen => {
                let injector = factory.create_pen()?;
                let subpixel = injector.supports_subpixel();
                (
                    ActivePointerBackend::Pen {
                        injector,
                        active: None,
                    },
                    subpixel,
                )
            }
            PointerOutput::Mouse => (
                ActivePointerBackend::Mouse(factory.create_mouse()),
                factory.probe_pen_subpixel(),
            ),
        };
        input_processing_settings.set_stroke_smoothing_supported(!pen_subpixel_supported);

        Ok(Self {
            settings: input_processing_settings,
            factory,
            pen_subpixel_supported: AtomicBool::new(pen_subpixel_supported),
            backend: Mutex::new(initial),
        })
    }
}

impl<F: PointerBackendFactory> Drop for WindowsPointerInjector<F> {
    fn drop(&mut self) {
        let backend = self
            .backend
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if let ActivePointerBackend::Pen { injector, active } = backend
            && let Some(ctx) = active.take()
            && let Err(error) = injector.inject(ctx.into_cancel_command())
        {
            tracing::warn!(error = %error, "failed to cancel active Windows pen on drop");
        }
    }
}

impl<F: PointerBackendFactory> PenInjector for WindowsPointerInjector<F> {
    fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
        let desired = self.settings.pointer_output();
        let mut backend = self
            .backend
            .lock()
            .map_err(|_| AppError::StatePoisoned("windows_pointer_injector"))?;

        let mut switched_to_pen = false;
        match (&mut *backend, desired) {
            (ActivePointerBackend::Pen { injector, active }, PointerOutput::Mouse) => {
                if let Some(ctx) = active.take()
                    && let Err(error) = injector.inject(ctx.into_cancel_command())
                {
                    tracing::warn!(
                        error = %error,
                        "failed to cancel active Windows pen before switching to mouse mode"
                    );
                }
                *backend = ActivePointerBackend::Mouse(self.factory.create_mouse());
            }
            (ActivePointerBackend::Mouse(mouse), PointerOutput::Pen) => {
                mouse.cancel_active();
                let pen = self.factory.create_pen()?;
                let subpixel = pen.supports_subpixel();
                self.pen_subpixel_supported
                    .store(subpixel, Ordering::Release);
                self.settings.set_stroke_smoothing_supported(!subpixel);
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
                let result = injector.inject(command);
                let subpixel = injector.supports_subpixel();
                if self.pen_subpixel_supported.load(Ordering::Relaxed) != subpixel {
                    self.pen_subpixel_supported
                        .store(subpixel, Ordering::Release);
                    self.settings.set_stroke_smoothing_supported(!subpixel);
                }
                result?;
                *active = next_active;
                Ok(())
            }
            ActivePointerBackend::Mouse(mouse) => mouse.inject(command),
        }
    }

    fn supports_subpixel(&self) -> bool {
        self.pen_subpixel_supported.load(Ordering::Acquire)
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
    use std::sync::atomic::AtomicUsize;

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
    }

    struct FakePen {
        id: usize,
        events: Arc<Mutex<Vec<TraceEvent>>>,
    }

    impl PenInjector for FakePen {
        fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
            let (x, y) = desktop_pixel(&command);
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
    }

    impl PenInjector for FakeMouse {
        fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
            let (x, y) = desktop_pixel(&command);
            let event = TraceEvent::MouseInject(self.id, command.kind, x, y);
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(event);
            Ok(())
        }
    }

    impl MousePointerBackend for FakeMouse {
        fn cancel_active(&self) {
            self.events
                .lock()
                .expect("events lock should succeed")
                .push(TraceEvent::MouseCancelActive(self.id));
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
                let error = std::io::Error::other("simulated pen device creation failure");
                return Err(AppError::Io(error));
            }
            let id = self.next_pen_id.fetch_add(1, Ordering::Relaxed) + 1;
            self.push(TraceEvent::PenCreated(id));
            Ok(FakePen {
                id,
                events: self.events.clone(),
            })
        }

        fn create_mouse(&self) -> Self::Mouse {
            let id = self.next_mouse_id.fetch_add(1, Ordering::Relaxed) + 1;
            self.push(TraceEvent::MouseCreated(id));
            FakeMouse {
                id,
                events: self.events.clone(),
            }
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
        let injector =
            WindowsPointerInjector::with_factory(settings.clone(), factory.clone()).expect("init");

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
    fn switching_pen_to_mouse_mid_stroke_cancels_and_drops_pen_device() {
        let settings = Arc::new(InputProcessingSettings::default());
        let factory = TestFactory::default();
        let injector =
            WindowsPointerInjector::with_factory(settings.clone(), factory.clone()).expect("init");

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
        let injector =
            WindowsPointerInjector::with_factory(settings.clone(), factory.clone()).expect("init");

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
    fn switching_mouse_to_pen_on_cancel_does_not_inject_spurious_pen_cancel() {
        let settings = Arc::new(InputProcessingSettings::default());
        settings.set_pointer_output(PointerOutput::Mouse);
        let factory = TestFactory::default();
        let injector =
            WindowsPointerInjector::with_factory(settings.clone(), factory.clone()).expect("init");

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
        let injector =
            WindowsPointerInjector::with_factory(settings.clone(), factory.clone()).expect("init");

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
            let injector =
                WindowsPointerInjector::with_factory(settings, factory.clone()).expect("init");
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
