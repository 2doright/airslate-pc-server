use std::sync::Arc;

use crate::{
    app::state::SharedInputProcessingSettings, error::AppError, input_pipeline::PenInjector,
    shortcut::ShortcutExecutor, workspace::WorkspaceService,
};

use super::{
    mouse::MouseInjector,
    pointer::{PointerBackendFactory, PointerOutputInjector},
};

mod core_graphics;
mod mouse;
mod pen;
mod shortcut;

pub(super) fn create_pen_injector(
    _workspace: &WorkspaceService,
    input_processing_settings: SharedInputProcessingSettings,
) -> Result<Arc<dyn PenInjector>, AppError> {
    let factory = MacosPointerBackendFactory;
    let injector = PointerOutputInjector::new(input_processing_settings, factory)?;
    Ok(Arc::new(injector))
}

pub(super) fn create_shortcut_executor(_workspace: &WorkspaceService) -> Arc<dyn ShortcutExecutor> {
    Arc::new(shortcut::MacosShortcutExecutor::new())
}

pub(super) fn has_input_permission() -> bool {
    core_graphics::has_post_event_access()
}

pub(super) fn request_input_permission() -> bool {
    core_graphics::request_post_event_access()
}

struct MacosPointerBackendFactory;

impl PointerBackendFactory for MacosPointerBackendFactory {
    type Pen = pen::MacosPenInjector;
    type Mouse = MouseInjector<mouse::CoreGraphicsMouseBackend>;

    fn create_pen(&self) -> Result<Self::Pen, AppError> {
        pen::MacosPenInjector::new()
    }

    fn create_mouse(&self) -> Result<Self::Mouse, AppError> {
        Ok(MouseInjector::new(mouse::CoreGraphicsMouseBackend::new()?))
    }
}
