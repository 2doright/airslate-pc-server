use std::sync::Arc;

use crate::{
    app::state::SharedInputProcessingSettings, error::AppError, input_pipeline::PenInjector,
    shortcut::ShortcutExecutor, workspace::WorkspaceService,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

pub fn create_pen_injector(
    workspace: &WorkspaceService,
    input_processing_settings: SharedInputProcessingSettings,
) -> Result<Arc<dyn PenInjector>, AppError> {
    #[cfg(windows)]
    {
        windows::create_pen_injector(workspace, input_processing_settings)
    }

    #[cfg(not(windows))]
    {
        let _ = input_processing_settings;
        platform::create_pen_injector(workspace)
    }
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
