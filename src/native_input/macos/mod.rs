use std::sync::Arc;

use crate::{
    error::AppError, input_pipeline::PenInjector, shortcut::ShortcutExecutor,
    workspace::WorkspaceService,
};

mod core_graphics;
mod pen;
mod shortcut;

pub(super) fn create_pen_injector(
    _workspace: &WorkspaceService,
) -> Result<Arc<dyn PenInjector>, AppError> {
    Ok(Arc::new(pen::MacosPenInjector::new()?))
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
