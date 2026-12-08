#![allow(dead_code)]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod model;
mod service;
#[cfg(windows)]
mod windows;

#[allow(unused_imports)]
pub use self::{
    model::{ActiveWorkspace, MonitorBounds, MonitorId, MonitorInfo, WorkspaceSnapshot},
    service::WorkspaceService,
};
