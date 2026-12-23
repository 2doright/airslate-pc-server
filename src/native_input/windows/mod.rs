use std::sync::Arc;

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

pub(super) fn create_pen_injector(
    workspace: &WorkspaceService,
    input_processing_settings: SharedInputProcessingSettings,
) -> Result<Arc<dyn PenInjector>, AppError> {
    let factory = Win32PointerBackendFactory {
        workspace: workspace.clone(),
    };
    let injector = PointerOutputInjector::new(input_processing_settings, factory)?;
    Ok(Arc::new(injector))
}

pub(super) fn create_shortcut_executor(_workspace: &WorkspaceService) -> Arc<dyn ShortcutExecutor> {
    Arc::new(shortcut::WindowsShortcutExecutor::new())
}

/// The desktop pixel containing a desktop position: synthetic pen and mouse input on Windows
/// address whole pixels only.
fn desktop_pixel(x: f64, y: f64) -> (i32, i32) {
    // Desktop coordinates are bounded by the virtual screen, far inside the i32 range.
    (x.round() as i32, y.round() as i32)
}

struct Win32PointerBackendFactory {
    workspace: WorkspaceService,
}

impl PointerBackendFactory for Win32PointerBackendFactory {
    type Pen = pen::WindowsPenInjector;
    type Mouse = MouseInjector<mouse::Win32MouseBackend>;

    fn create_pen(&self) -> Result<Self::Pen, AppError> {
        pen::WindowsPenInjector::new(self.workspace.current_monitor_bounds().ok())
    }

    fn create_mouse(&self) -> Result<Self::Mouse, AppError> {
        Ok(MouseInjector::new(mouse::Win32MouseBackend))
    }
}
