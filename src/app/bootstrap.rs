use crate::error::AppError;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
compile_error!("airslate-pc-server supports only Windows, macOS, and Linux");

pub fn validate() -> Result<(), AppError> {
    if !matches!(std::env::consts::OS, "windows" | "macos" | "linux") {
        return Err(AppError::Startup(
            "expected to run on Windows, macOS, or Linux",
        ));
    }

    Ok(())
}

#[cfg(windows)]
pub fn elevate_realtime_thread_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };

    // SAFETY: `GetCurrentThread` returns a valid pseudo-handle for the calling thread,
    // and `THREAD_PRIORITY_HIGHEST` is a valid Win32 priority constant.
    let result = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    if let Err(error) = result {
        tracing::warn!(error = %error, "failed to raise realtime input thread priority");
    }
}

#[cfg(not(windows))]
pub fn elevate_realtime_thread_priority() {}
