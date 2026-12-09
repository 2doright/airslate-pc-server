use std::{
    ffi::c_void,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{ERROR_NOT_READY, ERROR_NOT_SUPPORTED, HANDLE, HWND, POINT},
        Graphics::Gdi::{
            GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        },
        UI::{
            Controls::{
                CreateSyntheticPointerDevice, DestroySyntheticPointerDevice,
                HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT, POINTER_FEEDBACK_MODE,
                POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
            },
            Input::Pointer::{
                InjectSyntheticPointerInput, POINTER_BUTTON_CHANGE_TYPE,
                POINTER_CHANGE_FIRSTBUTTON_DOWN, POINTER_CHANGE_FIRSTBUTTON_UP,
                POINTER_CHANGE_NONE, POINTER_FLAG_CANCELED, POINTER_FLAG_CONFIDENCE,
                POINTER_FLAG_DOWN, POINTER_FLAG_FIRSTBUTTON, POINTER_FLAG_INCONTACT,
                POINTER_FLAG_INRANGE, POINTER_FLAG_NEW, POINTER_FLAG_PRIMARY, POINTER_FLAG_UP,
                POINTER_FLAG_UPDATE, POINTER_FLAGS, POINTER_INFO, POINTER_PEN_INFO,
            },
            WindowsAndMessaging::{
                GetSystemMetrics, PEN_FLAG_NONE, PEN_MASK_PRESSURE, PEN_MASK_TILT_X,
                PEN_MASK_TILT_Y, POINTER_INPUT_TYPE, PT_PEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
            },
        },
    },
    core::{Error as WindowsError, s, w},
};

use crate::{
    error::AppError,
    input_pipeline::{PenInjectionCommand, PenInjectionCommandKind, PenInjector},
    workspace::MonitorBounds,
};

const POINTER_ID: u32 = 1;
/// Injection timestamps fall into 0.1 ms windows; a frame stamped inside the window of the
/// previous frame, or before it, is rejected with `ERROR_INVALID_PARAMETER` or `ERROR_NOT_READY`.
const TIMESTAMP_WINDOWS_PER_SECOND: u64 = 10_000;
/// Bounded retries when Windows reports `ERROR_NOT_READY` for back-to-back synthetic frames.
const MAX_NOT_READY_RETRIES: u8 = 2;
/// `SYNTHETIC_DEVICE_CREATION_OPTIONS::SDCO_PHYSICAL_SIZE` (`winuser.h`, Windows 11+).
const SDCO_PHYSICAL_SIZE: u32 = 0x1;
/// 16 HIMETRIC units per screen pixel (1/16 px sub-pixel resolution with isotropic 1:1 aspect).
const HIMETRIC_UNITS_PER_PIXEL: u32 = 16;

#[repr(C)]
struct SyntheticDeviceCreationParams {
    pointer_type: POINTER_INPUT_TYPE,
    max_count: u32,
    feedback_mode: POINTER_FEEDBACK_MODE,
    h_monitor: HMONITOR,
    device_width: u32,
    device_height: u32,
    options: u32,
}

type RawFarProc = unsafe extern "system" fn() -> isize;

type CreateSyntheticPointerDevice2Fn = unsafe extern "system" fn(
    params: *const SyntheticDeviceCreationParams,
) -> HSYNTHETICPOINTERDEVICE;

/// RAII wrapper around `HSYNTHETICPOINTERDEVICE` ensuring destruction occurs exactly once.
struct OwnedSyntheticDevice(usize);

impl OwnedSyntheticDevice {
    fn new(handle: HSYNTHETICPOINTERDEVICE) -> Self {
        Self(handle.0 as usize)
    }

    fn handle(&self) -> HSYNTHETICPOINTERDEVICE {
        HSYNTHETICPOINTERDEVICE(self.0 as *mut c_void)
    }
}

impl Drop for OwnedSyntheticDevice {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful device creation call and is destroyed once.
        unsafe {
            DestroySyntheticPointerDevice(self.handle());
        }
    }
}

struct V2Device {
    device: OwnedSyntheticDevice,
    monitor: MonitorBounds,
    device_width: u32,
    device_height: u32,
    last_himetric: POINT,
}

enum V2CreateError {
    NotSupported,
    Other(AppError),
}

enum PenDevice {
    V1(OwnedSyntheticDevice),
    V2 {
        create_fn: CreateSyntheticPointerDevice2Fn,
        active: Option<V2Device>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PointerCoordinates {
    Pixel(POINT),
    Himetric(POINT),
}

/// Tracks the synthetic pointer's real Windows lifecycle so `POINTER_FLAG_NEW`, button changes,
/// and idle no-op guards follow the Win32 pointer contract without dropping timed stroke updates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PenLifecycleState {
    in_range: bool,
    is_contact: bool,
}

impl PenLifecycleState {
    fn is_active(&self) -> bool {
        self.in_range || self.is_contact
    }

    fn should_skip(&self, command: &PenInjectionCommand) -> bool {
        match command.kind {
            PenInjectionCommandKind::Cancel => !self.is_active(),
            PenInjectionCommandKind::Update => {
                !self.is_active() && !command.in_range && !command.is_contact
            }
            PenInjectionCommandKind::Down | PenInjectionCommandKind::Up => false,
        }
    }

    fn pointer_flags(&self, command: &PenInjectionCommand) -> POINTER_FLAGS {
        let mut bits = POINTER_FLAG_PRIMARY.0;

        if !self.in_range && matches!(command.kind, PenInjectionCommandKind::Down) {
            bits |= POINTER_FLAG_NEW.0;
        }

        if !matches!(command.kind, PenInjectionCommandKind::Cancel)
            && (command.in_range || command.is_contact)
        {
            bits |= POINTER_FLAG_CONFIDENCE.0;
        }

        if command.in_range || command.is_contact {
            bits |= POINTER_FLAG_INRANGE.0;
        }

        if command.is_contact {
            bits |= POINTER_FLAG_INCONTACT.0 | POINTER_FLAG_FIRSTBUTTON.0;
        }

        bits |= match command.kind {
            PenInjectionCommandKind::Down => POINTER_FLAG_DOWN.0,
            PenInjectionCommandKind::Update => POINTER_FLAG_UPDATE.0,
            PenInjectionCommandKind::Up => POINTER_FLAG_UP.0,
            PenInjectionCommandKind::Cancel => POINTER_FLAG_CANCELED.0 | POINTER_FLAG_UP.0,
        };

        POINTER_FLAGS(bits)
    }

    fn button_change(&self, command: &PenInjectionCommand) -> POINTER_BUTTON_CHANGE_TYPE {
        match command.kind {
            PenInjectionCommandKind::Down => POINTER_CHANGE_FIRSTBUTTON_DOWN,
            PenInjectionCommandKind::Up => POINTER_CHANGE_FIRSTBUTTON_UP,
            PenInjectionCommandKind::Cancel if self.is_contact => POINTER_CHANGE_FIRSTBUTTON_UP,
            PenInjectionCommandKind::Update if !self.is_contact && command.is_contact => {
                POINTER_CHANGE_FIRSTBUTTON_DOWN
            }
            PenInjectionCommandKind::Update if self.is_contact && !command.is_contact => {
                POINTER_CHANGE_FIRSTBUTTON_UP
            }
            _ => POINTER_CHANGE_NONE,
        }
    }

    fn commit(&mut self, command: &PenInjectionCommand) {
        if matches!(command.kind, PenInjectionCommandKind::Cancel)
            || (!command.in_range && !command.is_contact)
        {
            *self = Self::default();
            return;
        }

        self.in_range = command.in_range || command.is_contact;
        self.is_contact = command.is_contact
            && !matches!(
                command.kind,
                PenInjectionCommandKind::Up | PenInjectionCommandKind::Cancel
            );
    }
}

struct WindowsPenState {
    device: PenDevice,
    /// `PerformanceCount` of the last frame Windows accepted on the active device.
    last_timestamp: u64,
    lifecycle: PenLifecycleState,
}

pub(super) struct WindowsPenInjector {
    frame_id: AtomicU32,
    clock: PerformanceClock,
    subpixel_supported: AtomicBool,
    state: Mutex<WindowsPenState>,
}

impl WindowsPenInjector {
    pub(super) fn new(initial_monitor: Option<MonitorBounds>) -> Result<Self, AppError> {
        let clock = PerformanceClock::new()?;
        let device = match load_create_synthetic_pointer_device2() {
            Some(create_fn) => match initial_monitor {
                Some(monitor) => match create_v2_device(create_fn, monitor) {
                    Ok(v2) => {
                        tracing::info!(
                            backend = "synthetic_device_v2_himetric",
                            pixel_width = monitor.pixel_width,
                            pixel_height = monitor.pixel_height,
                            device_width = v2.device_width,
                            device_height = v2.device_height,
                            "initialized Windows synthetic pen device"
                        );
                        PenDevice::V2 {
                            create_fn,
                            active: Some(v2),
                        }
                    }
                    Err(V2CreateError::NotSupported) => {
                        let v1 = create_v1_device()?;
                        tracing::info!(
                            backend = "synthetic_device_v1_pixel",
                            reason = "v2_not_supported",
                            "initialized Windows synthetic pen device"
                        );
                        PenDevice::V1(v1)
                    }
                    Err(V2CreateError::Other(error)) => return Err(error),
                },
                None => {
                    tracing::info!(
                        backend = "synthetic_device_v2_himetric",
                        "deferred Windows synthetic pen device creation until first monitor frame"
                    );
                    PenDevice::V2 {
                        create_fn,
                        active: None,
                    }
                }
            },
            None => {
                let v1 = create_v1_device()?;
                tracing::info!(
                    backend = "synthetic_device_v1_pixel",
                    reason = "v2_unavailable",
                    "initialized Windows synthetic pen device"
                );
                PenDevice::V1(v1)
            }
        };

        let subpixel_supported = matches!(device, PenDevice::V2 { .. });

        Ok(Self {
            frame_id: AtomicU32::new(0),
            clock,
            subpixel_supported: AtomicBool::new(subpixel_supported),
            state: Mutex::new(WindowsPenState {
                device,
                last_timestamp: 0,
                lifecycle: PenLifecycleState::default(),
            }),
        })
    }

    pub(super) fn probe_subpixel_support(initial_monitor: Option<MonitorBounds>) -> bool {
        let Some(create_fn) = load_create_synthetic_pointer_device2() else {
            return false;
        };
        let Some(monitor) = initial_monitor else {
            return true;
        };
        create_v2_device(create_fn, monitor).is_ok()
    }

    fn resolve_timestamp(&self, sampled_at: Instant, last: u64) -> Result<u64, AppError> {
        let sampled = self.clock.count_at(sampled_at);
        let now = performance_count()?;
        let target = next_timestamp(sampled, last, now, self.clock.window_ticks);
        wait_for_timestamp(target)
    }

    fn submit_with_retry(
        &self,
        handle: HSYNTHETICPOINTERDEVICE,
        initial_timestamp: u64,
        coordinates: PointerCoordinates,
        pointer_flags: POINTER_FLAGS,
        button_change: POINTER_BUTTON_CHANGE_TYPE,
        command: &PenInjectionCommand,
    ) -> Result<u64, AppError> {
        let mut timestamp = initial_timestamp;
        let mut attempt = 0;

        loop {
            let frame_id = self
                .frame_id
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            let pointer_info = build_pointer_type_info(
                frame_id,
                timestamp,
                coordinates,
                pointer_flags,
                button_change,
                command,
            );
            // SAFETY: `handle` is owned by the locked `WindowsPenState` and the slice holds one
            // initialized `PT_PEN` entry matching the device's configured pointer type and count.
            match unsafe { InjectSyntheticPointerInput(handle, &[pointer_info]) } {
                Ok(()) => return Ok(timestamp),
                Err(error)
                    if error.code() == ERROR_NOT_READY.to_hresult()
                        && attempt < MAX_NOT_READY_RETRIES =>
                {
                    attempt += 1;
                    let next = timestamp.saturating_add(self.clock.window_ticks);
                    timestamp = wait_for_timestamp(next)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl PenInjector for WindowsPenInjector {
    fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| AppError::StatePoisoned("windows_pen_state"))?;
        let state = &mut *guard;

        let mut use_v1_device = false;
        if let PenDevice::V2 { create_fn, active } = &mut state.device {
            if let Some(current) = active.as_ref()
                && current.monitor != command.monitor
            {
                if state.lifecycle.is_active() {
                    let cancel = cancel_command_for(current.monitor);
                    let cancel_flags = state.lifecycle.pointer_flags(&cancel);
                    let cancel_button = state.lifecycle.button_change(&cancel);
                    if let Ok(ts) = self.resolve_timestamp(cancel.sampled_at, state.last_timestamp)
                        && let Err(error) = self.submit_with_retry(
                            current.device.handle(),
                            ts,
                            PointerCoordinates::Himetric(current.last_himetric),
                            cancel_flags,
                            cancel_button,
                            &cancel,
                        )
                    {
                        tracing::warn!(
                            error = %error,
                            "failed to cancel Windows pen before switching target monitor"
                        );
                    }
                }
                *active = None;
                state.lifecycle = PenLifecycleState::default();
                state.last_timestamp = 0;
            }

            if state.lifecycle.should_skip(&command) {
                return Ok(());
            }

            if active.is_none() {
                match create_v2_device(*create_fn, command.monitor) {
                    Ok(created) => {
                        tracing::info!(
                            backend = "synthetic_device_v2_himetric",
                            pixel_width = command.monitor.pixel_width,
                            pixel_height = command.monitor.pixel_height,
                            device_width = created.device_width,
                            device_height = created.device_height,
                            "bound Windows synthetic pen device to monitor"
                        );
                        *active = Some(created);
                    }
                    Err(V2CreateError::NotSupported) => {
                        use_v1_device = true;
                    }
                    Err(V2CreateError::Other(error)) => return Err(error),
                }
            }
        } else if state.lifecycle.should_skip(&command) {
            return Ok(());
        }

        if use_v1_device {
            let v1 = create_v1_device()?;
            tracing::info!(
                backend = "synthetic_device_v1_pixel",
                reason = "v2_not_supported",
                "initialized Windows synthetic pen device"
            );
            state.device = PenDevice::V1(v1);
            self.subpixel_supported.store(false, Ordering::Release);
        }

        let pointer_flags = state.lifecycle.pointer_flags(&command);
        let button_change = state.lifecycle.button_change(&command);
        let timestamp = self.resolve_timestamp(command.sampled_at, state.last_timestamp)?;

        let (handle, coordinates) = match &state.device {
            PenDevice::V1(device) => (
                device.handle(),
                PointerCoordinates::Pixel(virtual_screen_pixel_location(&command)),
            ),
            PenDevice::V2 { active, .. } => {
                let current = active
                    .as_ref()
                    .expect("v2 device was created for the command monitor");
                let himetric = monitor_himetric_location(
                    command.x,
                    command.y,
                    current.monitor,
                    current.device_width,
                    current.device_height,
                );
                (
                    current.device.handle(),
                    PointerCoordinates::Himetric(himetric),
                )
            }
        };

        let accepted_timestamp = self.submit_with_retry(
            handle,
            timestamp,
            coordinates,
            pointer_flags,
            button_change,
            &command,
        )?;
        state.last_timestamp = accepted_timestamp;
        state.lifecycle.commit(&command);
        if let (
            PenDevice::V2 {
                active: Some(current),
                ..
            },
            PointerCoordinates::Himetric(himetric),
        ) = (&mut state.device, coordinates)
        {
            current.last_himetric = himetric;
        }
        Ok(())
    }

    fn supports_subpixel(&self) -> bool {
        self.subpixel_supported.load(Ordering::Acquire)
    }
}

fn load_create_synthetic_pointer_device2() -> Option<CreateSyntheticPointerDevice2Fn> {
    // SAFETY: `user32.dll` is already loaded in this process because synthetic pointer APIs link
    // against it, and both lookup strings are NUL-terminated static literals.
    let module = unsafe { GetModuleHandleW(w!("user32.dll")) }.ok()?;
    let proc = unsafe { GetProcAddress(module, s!("CreateSyntheticPointerDevice2")) }?;
    // SAFETY: `user32.dll!CreateSyntheticPointerDevice2` has the exact Win32 ABI
    // `HSYNTHETICPOINTERDEVICE WINAPI (*)(const SYNTHETIC_DEVICE_CREATION_PARAMS *)`.
    Some(unsafe { std::mem::transmute::<RawFarProc, CreateSyntheticPointerDevice2Fn>(proc) })
}

fn create_v1_device() -> Result<OwnedSyntheticDevice, AppError> {
    // SAFETY: `PT_PEN` with a maximum count of one and default feedback mode are valid API values.
    let handle = unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) }?;
    Ok(OwnedSyntheticDevice::new(handle))
}

fn create_v2_device(
    create_fn: CreateSyntheticPointerDevice2Fn,
    monitor: MonitorBounds,
) -> Result<V2Device, V2CreateError> {
    let (device_width, device_height) = himetric_device_extent(monitor);
    let h_monitor = monitor_handle_for_bounds(monitor).map_err(V2CreateError::Other)?;
    let params = SyntheticDeviceCreationParams {
        pointer_type: PT_PEN,
        max_count: 1,
        feedback_mode: POINTER_FEEDBACK_DEFAULT,
        h_monitor,
        device_width,
        device_height,
        options: SDCO_PHYSICAL_SIZE,
    };

    // SAFETY: `create_fn` is `user32.dll!CreateSyntheticPointerDevice2` and `params` points to an
    // initialized `SYNTHETIC_DEVICE_CREATION_PARAMS` valid for the call duration.
    let handle = unsafe { create_fn(&params) };
    if handle.0.is_null() {
        let error = WindowsError::from_thread();
        if error.code() == ERROR_NOT_SUPPORTED.to_hresult() {
            return Err(V2CreateError::NotSupported);
        }
        return Err(V2CreateError::Other(error.into()));
    }

    Ok(V2Device {
        device: OwnedSyntheticDevice::new(handle),
        monitor,
        device_width,
        device_height,
        last_himetric: POINT::default(),
    })
}

fn monitor_handle_for_bounds(monitor: MonitorBounds) -> Result<HMONITOR, AppError> {
    let center = POINT {
        x: monitor
            .virtual_left
            .saturating_add(i32::try_from(monitor.pixel_width / 2).unwrap_or(0)),
        y: monitor
            .virtual_top
            .saturating_add(i32::try_from(monitor.pixel_height / 2).unwrap_or(0)),
    };
    // SAFETY: `MonitorFromPoint` reads system monitor geometry for a plain `POINT` value.
    let handle = unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONULL) };
    if handle.0.is_null() {
        return Err(AppError::Workspace(
            "selected Windows monitor is no longer available".to_string(),
        ));
    }

    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>())
            .expect("MONITORINFO size fits in u32"),
        ..Default::default()
    };
    // SAFETY: `info` has `cbSize` initialized and remains valid for the call duration.
    if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
        return Err(AppError::Workspace(
            "failed to inspect selected Windows monitor".to_string(),
        ));
    }

    let rect = info.rcMonitor;
    let expected_right = monitor
        .virtual_left
        .saturating_add(i32::try_from(monitor.pixel_width).unwrap_or(i32::MAX));
    let expected_bottom = monitor
        .virtual_top
        .saturating_add(i32::try_from(monitor.pixel_height).unwrap_or(i32::MAX));
    if rect.left != monitor.virtual_left
        || rect.top != monitor.virtual_top
        || rect.right != expected_right
        || rect.bottom != expected_bottom
    {
        return Err(AppError::Workspace(
            "selected Windows monitor bounds no longer match live display geometry".to_string(),
        ));
    }

    Ok(handle)
}

fn himetric_device_extent(monitor: MonitorBounds) -> (u32, u32) {
    let width = monitor
        .pixel_width
        .max(1)
        .saturating_mul(HIMETRIC_UNITS_PER_PIXEL)
        .min(i32::MAX as u32);
    let height = monitor
        .pixel_height
        .max(1)
        .saturating_mul(HIMETRIC_UNITS_PER_PIXEL)
        .min(i32::MAX as u32);
    (width, height)
}

fn monitor_himetric_location(
    desktop_x: f64,
    desktop_y: f64,
    monitor: MonitorBounds,
    device_width: u32,
    device_height: u32,
) -> POINT {
    POINT {
        x: himetric_axis(
            desktop_x,
            monitor.virtual_left,
            monitor.pixel_width,
            device_width,
        ),
        y: himetric_axis(
            desktop_y,
            monitor.virtual_top,
            monitor.pixel_height,
            device_height,
        ),
    }
}

fn himetric_axis(
    desktop_coord: f64,
    virtual_origin: i32,
    pixel_extent: u32,
    device_extent: u32,
) -> i32 {
    let pixel_span = f64::from(pixel_extent.saturating_sub(1).max(1));
    let normalized = ((desktop_coord - f64::from(virtual_origin)) / pixel_span).clamp(0.0, 1.0);
    let max_coord = i32::try_from(device_extent.saturating_sub(1)).unwrap_or(i32::MAX);
    (normalized * f64::from(max_coord)).round() as i32
}

fn cancel_command_for(monitor: MonitorBounds) -> PenInjectionCommand {
    PenInjectionCommand {
        x: f64::from(monitor.virtual_left),
        y: f64::from(monitor.virtual_top),
        tablet_x: 0,
        tablet_y: 0,
        monitor,
        sampled_at: Instant::now(),
        kind: PenInjectionCommandKind::Cancel,
        in_range: false,
        is_contact: false,
        pressure: 0,
        tilt_x: 0,
        tilt_y: 0,
    }
}

/// Converts monotonic `Instant`s into `QueryPerformanceCounter` ticks.
///
/// `Instant` reads the same performance counter on Windows, so one calibration taken at creation
/// holds for the lifetime of the process.
struct PerformanceClock {
    ticks_per_second: u64,
    /// Ticks in one injection timestamp window.
    window_ticks: u64,
    origin_count: u64,
    origin: Instant,
}

impl PerformanceClock {
    fn new() -> Result<Self, AppError> {
        let mut frequency = 0_i64;
        // SAFETY: `frequency` is a valid, writable i64 for the duration of the call.
        unsafe { QueryPerformanceFrequency(&mut frequency) }?;
        let (origin_count, origin) = calibrate()?;
        let ticks_per_second =
            u64::try_from(frequency).expect("the performance counter frequency is positive");
        Ok(Self {
            ticks_per_second,
            window_ticks: ticks_per_second.div_ceil(TIMESTAMP_WINDOWS_PER_SECOND),
            origin_count,
            origin,
        })
    }

    /// Performance counter value at `instant`.
    fn count_at(&self, instant: Instant) -> u64 {
        match instant.checked_duration_since(self.origin) {
            Some(after) => self.origin_count + self.ticks(after),
            None => self.origin_count - self.ticks(self.origin.duration_since(instant)),
        }
    }

    fn ticks(&self, duration: Duration) -> u64 {
        let ticks = duration.as_nanos() * u128::from(self.ticks_per_second) / NANOS_PER_SECOND;
        u64::try_from(ticks).expect("a process-lifetime duration fits in u64 counter ticks")
    }
}

const NANOS_PER_SECOND: u128 = 1_000_000_000;
const CALIBRATION_ROUNDS: usize = 8;

/// Pairs an `Instant` with the performance counter. The counter is read on both sides of the
/// `Instant` and the tightest of a few brackets is kept, so a thread switch between the reads
/// cannot skew the pairing.
fn calibrate() -> Result<(u64, Instant), AppError> {
    let mut tightest: Option<(u64, u64, Instant)> = None;
    for _ in 0..CALIBRATION_ROUNDS {
        let before = performance_count()?;
        let instant = Instant::now();
        let spread = performance_count()? - before;
        if tightest.is_none_or(|(tightest_spread, ..)| spread < tightest_spread) {
            tightest = Some((spread, before + spread / 2, instant));
        }
    }
    let (_, count, instant) = tightest.expect("calibration reads at least one bracket");
    Ok((count, instant))
}

fn performance_count() -> Result<u64, AppError> {
    let mut count = 0_i64;
    // SAFETY: `count` is a valid, writable i64 for the duration of the call.
    unsafe { QueryPerformanceCounter(&mut count) }?;
    Ok(u64::try_from(count).expect("the performance counter is positive"))
}

/// Waits until QPC reaches `target` (at most one 0.1 ms injection window) so Windows never
/// receives a future `PerformanceCount`.
fn wait_for_timestamp(target: u64) -> Result<u64, AppError> {
    let mut now = performance_count()?;
    while now < target {
        std::hint::spin_loop();
        now = performance_count()?;
    }
    Ok(target)
}

/// The frame's sample time clamped to `now`, moved just past the previous frame's 0.1 ms window
/// when samples arrive closer together than Windows can stamp them.
fn next_timestamp(sampled: u64, last: u64, now: u64, window_ticks: u64) -> u64 {
    let min_next = if last == 0 {
        0
    } else {
        last.saturating_add(window_ticks)
    };
    sampled.min(now).max(min_next)
}

fn virtual_screen_pixel_location(command: &PenInjectionCommand) -> POINT {
    let pixel = super::desktop_pixel(command);
    // InjectSyntheticPointerInput uses coordinates relative to the virtual screen's top-left,
    // while the input pipeline uses desktop coordinates returned by GetMonitorInfoW.
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let virtual_left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let virtual_top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    synthetic_pointer_location(pixel.0, pixel.1, virtual_left, virtual_top)
}

fn build_pointer_type_info(
    frame_id: u32,
    timestamp: u64,
    coordinates: PointerCoordinates,
    pointer_flags: POINTER_FLAGS,
    button_change: POINTER_BUTTON_CHANGE_TYPE,
    command: &PenInjectionCommand,
) -> POINTER_TYPE_INFO {
    let (pt_pixel, pt_himetric) = match coordinates {
        PointerCoordinates::Pixel(point) => (point, POINT::default()),
        PointerCoordinates::Himetric(point) => (POINT::default(), point),
    };

    let pointer_info = POINTER_INFO {
        pointerType: PT_PEN,
        pointerId: POINTER_ID,
        frameId: frame_id,
        pointerFlags: pointer_flags,
        sourceDevice: HANDLE::default(),
        hwndTarget: HWND::default(),
        ptPixelLocation: pt_pixel,
        ptHimetricLocation: pt_himetric,
        ptPixelLocationRaw: pt_pixel,
        ptHimetricLocationRaw: pt_himetric,
        dwTime: 0,
        historyCount: 1,
        InputData: 0,
        dwKeyStates: 0,
        PerformanceCount: timestamp,
        ButtonChangeType: button_change,
    };

    let pen_info = POINTER_PEN_INFO {
        pointerInfo: pointer_info,
        penFlags: PEN_FLAG_NONE,
        penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
        pressure: command.pressure,
        rotation: 0,
        tiltX: command.tilt_x,
        tiltY: command.tilt_y,
    };

    POINTER_TYPE_INFO {
        r#type: PT_PEN,
        Anonymous: POINTER_TYPE_INFO_0 { penInfo: pen_info },
    }
}

fn synthetic_pointer_location(
    desktop_x: i32,
    desktop_y: i32,
    virtual_left: i32,
    virtual_top: i32,
) -> POINT {
    POINT {
        x: desktop_x - virtual_left,
        y: desktop_y - virtual_top,
    }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    fn test_monitor() -> MonitorBounds {
        MonitorBounds {
            pixel_width: 2560,
            pixel_height: 1600,
            virtual_left: 0,
            virtual_top: 0,
        }
    }

    fn command(
        kind: PenInjectionCommandKind,
        in_range: bool,
        is_contact: bool,
    ) -> PenInjectionCommand {
        PenInjectionCommand {
            x: 100.0,
            y: 200.0,
            tablet_x: 100,
            tablet_y: 200,
            monitor: test_monitor(),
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
    fn v2_creation_params_match_win32_abi_layout() {
        assert_eq!(offset_of!(SyntheticDeviceCreationParams, pointer_type), 0);
        assert_eq!(offset_of!(SyntheticDeviceCreationParams, max_count), 4);
        assert_eq!(offset_of!(SyntheticDeviceCreationParams, feedback_mode), 8);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, h_monitor), 16);
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, device_width), 24);
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, device_height), 28);
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, options), 32);
            assert_eq!(size_of::<SyntheticDeviceCreationParams>(), 40);
        }
        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, h_monitor), 12);
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, device_width), 16);
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, device_height), 20);
            assert_eq!(offset_of!(SyntheticDeviceCreationParams, options), 24);
            assert_eq!(size_of::<SyntheticDeviceCreationParams>(), 28);
        }
    }

    #[test]
    fn himetric_mapping_preserves_subpixel_resolution_and_monitor_bounds() {
        let monitor = MonitorBounds {
            pixel_width: 2560,
            pixel_height: 1600,
            virtual_left: -2560,
            virtual_top: 100,
        };
        let (width, height) = himetric_device_extent(monitor);
        assert_eq!((width, height), (40_960, 25_600));

        let origin = monitor_himetric_location(-2560.0, 100.0, monitor, width, height);
        assert_eq!((origin.x, origin.y), (0, 0));

        let corner = monitor_himetric_location(-1.0, 1699.0, monitor, width, height);
        assert_eq!((corner.x, corner.y), (40_959, 25_599));

        let base = monitor_himetric_location(-2460.0, 300.0, monitor, width, height);
        let subpixel = monitor_himetric_location(-2459.9375, 300.0625, monitor, width, height);
        assert_eq!(subpixel.x, base.x + 1);
        assert_eq!(subpixel.y, base.y + 1);
    }

    #[test]
    fn down_from_idle_sets_new_confidence_and_first_button_change() {
        let state = PenLifecycleState::default();
        let down = command(PenInjectionCommandKind::Down, true, true);

        assert_eq!(
            state.pointer_flags(&down).0,
            POINTER_FLAG_PRIMARY.0
                | POINTER_FLAG_NEW.0
                | POINTER_FLAG_CONFIDENCE.0
                | POINTER_FLAG_INRANGE.0
                | POINTER_FLAG_INCONTACT.0
                | POINTER_FLAG_FIRSTBUTTON.0
                | POINTER_FLAG_DOWN.0
        );
        assert_eq!(state.button_change(&down), POINTER_CHANGE_FIRSTBUTTON_DOWN);
    }

    #[test]
    fn hover_entry_and_subsequent_hatching_downs_omit_new() {
        let mut state = PenLifecycleState::default();
        let hover_enter = command(PenInjectionCommandKind::Update, true, false);
        assert_eq!(state.pointer_flags(&hover_enter).0 & POINTER_FLAG_NEW.0, 0);
        assert_ne!(
            state.pointer_flags(&hover_enter).0 & POINTER_FLAG_INRANGE.0,
            0
        );
        state.commit(&hover_enter);

        let down = command(PenInjectionCommandKind::Down, true, true);
        assert_eq!(state.pointer_flags(&down).0 & POINTER_FLAG_NEW.0, 0);
        assert_ne!(state.pointer_flags(&down).0 & POINTER_FLAG_DOWN.0, 0);
        assert_eq!(state.button_change(&down), POINTER_CHANGE_FIRSTBUTTON_DOWN);
        state.commit(&down);

        let up_in_range = command(PenInjectionCommandKind::Up, true, false);
        assert_eq!(
            state.button_change(&up_in_range),
            POINTER_CHANGE_FIRSTBUTTON_UP
        );
        assert_ne!(
            state.pointer_flags(&up_in_range).0 & POINTER_FLAG_INRANGE.0,
            0
        );
        state.commit(&up_in_range);

        let second_down = command(PenInjectionCommandKind::Down, true, true);
        assert_eq!(state.pointer_flags(&second_down).0 & POINTER_FLAG_NEW.0, 0);
        assert_eq!(
            state.button_change(&second_down),
            POINTER_CHANGE_FIRSTBUTTON_DOWN
        );
    }

    #[test]
    fn same_pixel_contact_and_hover_updates_are_preserved_while_idle_no_ops_skip() {
        let mut state = PenLifecycleState::default();
        let idle_out_of_range = command(PenInjectionCommandKind::Update, false, false);
        assert!(state.should_skip(&idle_out_of_range));

        let down = command(PenInjectionCommandKind::Down, true, true);
        state.commit(&down);

        let same_contact = command(PenInjectionCommandKind::Update, true, true);
        assert!(!state.should_skip(&same_contact));

        let up_in_range = command(PenInjectionCommandKind::Up, true, false);
        state.commit(&up_in_range);

        let same_hover = command(PenInjectionCommandKind::Update, true, false);
        assert!(!state.should_skip(&same_hover));

        let leave_range = command(PenInjectionCommandKind::Update, false, false);
        assert!(!state.should_skip(&leave_range));
        state.commit(&leave_range);
        assert!(state.should_skip(&leave_range));
    }

    #[test]
    fn pointer_info_populates_pixel_or_himetric_coordinates_by_backend() {
        let state = PenLifecycleState::default();
        let down = command(PenInjectionCommandKind::Down, true, true);

        let pixel_info = build_pointer_type_info(
            1,
            42,
            PointerCoordinates::Pixel(POINT { x: 100, y: 200 }),
            state.pointer_flags(&down),
            state.button_change(&down),
            &down,
        );
        let himetric_info = build_pointer_type_info(
            2,
            84,
            PointerCoordinates::Himetric(POINT { x: 1601, y: 3202 }),
            state.pointer_flags(&down),
            state.button_change(&down),
            &down,
        );

        // SAFETY: both values were built as `PT_PEN`, so reading `penInfo` is valid.
        unsafe {
            let p1 = pixel_info.Anonymous.penInfo.pointerInfo;
            assert_eq!(p1.historyCount, 1);
            assert_eq!(p1.PerformanceCount, 42);
            assert_eq!(p1.dwTime, 0);
            assert_eq!((p1.ptPixelLocation.x, p1.ptPixelLocation.y), (100, 200));
            assert_eq!((p1.ptHimetricLocation.x, p1.ptHimetricLocation.y), (0, 0));
            assert_eq!(p1.ButtonChangeType, POINTER_CHANGE_FIRSTBUTTON_DOWN);

            let p2 = himetric_info.Anonymous.penInfo.pointerInfo;
            assert_eq!(p2.historyCount, 1);
            assert_eq!(p2.PerformanceCount, 84);
            assert_eq!((p2.ptPixelLocation.x, p2.ptPixelLocation.y), (0, 0));
            assert_eq!(
                (p2.ptHimetricLocation.x, p2.ptHimetricLocation.y),
                (1601, 3202)
            );
            assert_eq!(
                (p2.ptHimetricLocationRaw.x, p2.ptHimetricLocationRaw.y),
                (1601, 3202)
            );
        }
    }

    #[test]
    fn sample_times_pass_through_when_windows_can_stamp_them() {
        assert_eq!(next_timestamp(50_000, 40_000, 60_000, 1_000), 50_000);
    }

    #[test]
    fn samples_ahead_of_now_clamp_to_now_unless_window_requires_waiting() {
        assert_eq!(next_timestamp(65_000, 40_000, 60_000, 1_000), 60_000);
        assert_eq!(next_timestamp(40_500, 40_000, 40_500, 1_000), 41_000);
        assert_eq!(next_timestamp(39_000, 40_000, 40_500, 1_000), 41_000);
    }

    #[test]
    fn synthetic_pointer_location_is_relative_to_negative_virtual_screen_origin() {
        let point = synthetic_pointer_location(0, 0, -2560, -360);

        assert_eq!((point.x, point.y), (2560, 360));
    }

    #[test]
    fn cancel_command_sets_cancel_and_up_flags() {
        let mut state = PenLifecycleState::default();
        let down = command(PenInjectionCommandKind::Down, true, true);
        state.commit(&down);

        let cancel = command(PenInjectionCommandKind::Cancel, false, false);
        assert_eq!(
            state.pointer_flags(&cancel).0,
            POINTER_FLAG_PRIMARY.0 | POINTER_FLAG_CANCELED.0 | POINTER_FLAG_UP.0
        );
        assert_eq!(state.button_change(&cancel), POINTER_CHANGE_FIRSTBUTTON_UP);
        assert!(!state.should_skip(&cancel));

        state.commit(&cancel);
        assert!(state.should_skip(&cancel));
    }
}
