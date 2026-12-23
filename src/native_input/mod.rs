use std::sync::Arc;

use crate::{
    app::state::SharedInputProcessingSettings, error::AppError, input_pipeline::PenInjector,
    shortcut::ShortcutExecutor, workspace::WorkspaceService,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod mouse;
mod pointer;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

/// Creates the pen injector, which emits pen or mouse output as the pointer output setting
/// selects at the time of each command.
pub fn create_pen_injector(
    workspace: &WorkspaceService,
    input_processing_settings: SharedInputProcessingSettings,
) -> Result<Arc<dyn PenInjector>, AppError> {
    platform::create_pen_injector(workspace, input_processing_settings)
}

pub fn create_shortcut_executor(workspace: &WorkspaceService) -> Arc<dyn ShortcutExecutor> {
    platform::create_shortcut_executor(workspace)
}

#[cfg(target_os = "macos")]
pub fn has_input_permission() -> bool {
    macos::has_input_permission()
}

#[cfg(target_os = "macos")]
pub fn request_input_permission() -> bool {
    macos::request_input_permission()
}
