use std::{fs::File, sync::Arc};

use input_linux::{
    AbsoluteAxis, AbsoluteInfo, AbsoluteInfoSetup, EventKind, Key, SynchronizeKind, sys,
    uinput::UInputHandle,
};

use crate::{
    app::state::SharedInputProcessingSettings, error::AppError, input_pipeline::PenInjector,
    shortcut::ShortcutExecutor, workspace::WorkspaceService,
};

use super::{
    mouse::MouseInjector,
    pointer::{PointerBackendFactory, PointerOutputInjector},
};

mod mouse;
mod pen;
mod shortcut;

pub fn create_pen_injector(
    workspace: &WorkspaceService,
    input_processing_settings: SharedInputProcessingSettings,
) -> Result<Arc<dyn PenInjector>, AppError> {
    // A new uinput device only receives events once udev, libinput and the display server have
    // opened it. Both devices therefore live as long as the injector and a switch only reroutes
    // the commands; creating a device on switch would drop the first stroke after it.
    let factory = LinuxPointerBackendFactory {
        workspace: workspace.clone(),
        tablet: Arc::new(pen::create_tablet()?),
        mouse: Arc::new(mouse::create_mouse()?),
    };
    let injector = PointerOutputInjector::new(input_processing_settings, factory)?;
    Ok(Arc::new(injector))
}

pub fn create_shortcut_executor(workspace: &WorkspaceService) -> Arc<dyn ShortcutExecutor> {
    Arc::new(shortcut::LinuxShortcutExecutor::new(workspace.clone()))
}

struct LinuxPointerBackendFactory {
    workspace: WorkspaceService,
    tablet: Arc<UinputDevice>,
    mouse: Arc<UinputDevice>,
}

impl PointerBackendFactory for LinuxPointerBackendFactory {
    type Pen = pen::LinuxPenInjector;
    type Mouse = MouseInjector<mouse::UinputMouseBackend>;

    fn create_pen(&self) -> Result<Self::Pen, AppError> {
        let pen = pen::LinuxPenInjector::new(self.workspace.clone(), self.tablet.clone());
        Ok(pen)
    }

    fn create_mouse(&self) -> Result<Self::Mouse, AppError> {
        let backend = mouse::UinputMouseBackend::new(self.workspace.clone(), self.mouse.clone());
        Ok(MouseInjector::new(backend))
    }
}

/// A created uinput device, destroyed when dropped.
pub(super) struct UinputDevice(UInputHandle<File>);

impl UinputDevice {
    pub(super) fn new(device: UInputHandle<File>) -> Self {
        Self(device)
    }

    /// Writes one frame of events and fails unless the device accepted all of them.
    pub(super) fn write(&self, events: &[sys::input_event], context: &str) -> Result<(), AppError> {
        write_events(&self.0, events, context)
    }
}

impl Drop for UinputDevice {
    fn drop(&mut self) {
        // The kernel keeps the virtual device registered until UI_DEV_DESTROY; closing the fd
        // alone only releases the handle.
        let _ = self.0.dev_destroy();
    }
}

/// Highest absolute-axis value reported by every virtual device. libinput and the
/// compositors normalize absolute axes to `[0, 1]` against this range and map the
/// result onto the monitor union, so proportional coordinates track monitor changes.
pub(super) const AXIS_MAX: i32 = 32_767;

/// Opens the uinput node that every virtual device is created through.
pub(super) fn open_uinput() -> Result<UInputHandle<File>, AppError> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/uinput")
        .map_err(|error| io_error("failed to open /dev/uinput", error))?;
    Ok(UInputHandle::new(file))
}

/// Setup of one absolute axis for `UInputHandle::create`.
pub(super) fn abs_setup(
    axis: AbsoluteAxis,
    minimum: i32,
    maximum: i32,
    resolution: i32,
) -> AbsoluteInfoSetup {
    AbsoluteInfoSetup {
        axis,
        info: AbsoluteInfo {
            value: 0,
            minimum,
            maximum,
            fuzz: 0,
            flat: 0,
            resolution,
        },
    }
}

/// Wraps an io error with the operation that failed, keeping the original kind.
pub(super) fn io_error(context: &str, error: std::io::Error) -> AppError {
    AppError::Io(std::io::Error::new(
        error.kind(),
        format!("{context}: {error}"),
    ))
}

/// Union of every monitor in the current workspace snapshot, in desktop pixels.
pub(super) struct ScreenGeometry {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

impl ScreenGeometry {
    /// Samples the live workspace so pen and shortcut injection follow monitor changes.
    pub(super) fn from_workspace(workspace: &WorkspaceService) -> Result<Self, AppError> {
        let snapshot = workspace.snapshot()?;
        let monitors = snapshot.monitors.as_slice();
        let first = monitors.first().ok_or_else(|| {
            AppError::Workspace("workspace snapshot contains no monitors".to_string())
        })?;
        let mut left = first.virtual_left;
        let mut top = first.virtual_top;
        let mut right = first.virtual_right;
        let mut bottom = first.virtual_bottom;
        for monitor in &monitors[1..] {
            left = left.min(monitor.virtual_left);
            top = top.min(monitor.virtual_top);
            right = right.max(monitor.virtual_right);
            bottom = bottom.max(monitor.virtual_bottom);
        }
        Ok(Self {
            left,
            top,
            width: (right - left).max(1),
            height: (bottom - top).max(1),
        })
    }

    pub(super) fn axis_x(&self, desktop_x: f64) -> i32 {
        map_axis(desktop_x, self.left, self.width)
    }

    pub(super) fn axis_y(&self, desktop_y: f64) -> i32 {
        map_axis(desktop_y, self.top, self.height)
    }
}

/// Maps a desktop coordinate, which may lie between pixels, onto the uinput axis range,
/// clamped to it.
fn map_axis(desktop: f64, origin: i32, extent: i32) -> i32 {
    let span = f64::from((extent - 1).max(1));
    let scaled = (desktop - f64::from(origin)) * f64::from(AXIS_MAX) / span;
    // Clamped to the axis range, which fits in i32.
    scaled.round().clamp(0.0, f64::from(AXIS_MAX)) as i32
}

pub(super) fn event(kind: EventKind, code: u16, value: i32) -> sys::input_event {
    sys::input_event {
        // The kernel ignores the timestamp on uinput writes and stamps events itself.
        time: sys::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        type_: kind.code(),
        code,
        value,
    }
}

pub(super) fn key_event(key: Key, value: i32) -> sys::input_event {
    event(EventKind::Key, key.code(), value)
}

pub(super) fn abs_event(axis: AbsoluteAxis, value: i32) -> sys::input_event {
    event(EventKind::Absolute, axis.code(), value)
}

pub(super) fn syn_event() -> sys::input_event {
    event(EventKind::Synchronize, SynchronizeKind::Report.code(), 0)
}

/// Writes one frame of events and fails unless the device accepted all of them.
pub(super) fn write_events(
    device: &UInputHandle<File>,
    events: &[sys::input_event],
    context: &str,
) -> Result<(), AppError> {
    let written = device
        .write(events)
        .map_err(|error| io_error(context, error))?;
    if written != events.len() {
        return Err(AppError::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            format!("{context}: accepted {written} of {} events", events.len()),
        )));
    }
    Ok(())
}
