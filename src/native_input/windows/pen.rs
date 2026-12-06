use std::{
    ffi::c_void,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HANDLE, HWND, POINT},
    System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    UI::{
        Controls::{
            CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
            POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
        },
        Input::Pointer::{
            InjectSyntheticPointerInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
            POINTER_FLAG_FIRSTBUTTON, POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE,
            POINTER_FLAG_NEW, POINTER_FLAG_PRIMARY, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
            POINTER_FLAGS, POINTER_INFO, POINTER_PEN_INFO,
        },
        WindowsAndMessaging::{
            GetSystemMetrics, PEN_FLAG_NONE, PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y,
            PT_PEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        },
    },
};

use crate::{
    error::AppError,
    input_pipeline::{PenInjectionCommand, PenInjectionCommandKind, PenInjector},
};

const POINTER_ID: u32 = 1;
/// Injection timestamps fall into 0.1 ms windows; a frame stamped inside the window of the
/// previous frame, or before it, is rejected with `ERROR_INVALID_PARAMETER`.
const TIMESTAMP_WINDOWS_PER_SECOND: u64 = 10_000;

pub(super) struct WindowsPenInjector {
    device: usize,
    frame_id: AtomicU32,
    clock: PerformanceClock,
    /// `PerformanceCount` of the last frame Windows accepted.
    last_timestamp: AtomicU64,
}

impl WindowsPenInjector {
    pub(super) fn new() -> Result<Self, AppError> {
        // SAFETY: PT_PEN with a maximum count of one and the feedback mode are valid API values.
        let device = unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) }?;

        Ok(Self {
            device: device.0 as usize,
            frame_id: AtomicU32::new(0),
            clock: PerformanceClock::new()?,
            last_timestamp: AtomicU64::new(0),
        })
    }

    fn device_handle(&self) -> HSYNTHETICPOINTERDEVICE {
        HSYNTHETICPOINTERDEVICE(self.device as *mut c_void)
    }
}

impl Drop for WindowsPenInjector {
    fn drop(&mut self) {
        // SAFETY: `device` came from a successful creation call and is destroyed exactly once.
        unsafe {
            DestroySyntheticPointerDevice(self.device_handle());
        }
    }
}

impl PenInjector for WindowsPenInjector {
    fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
        let frame_id = self
            .frame_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);

        let timestamp = next_timestamp(
            self.clock.count_at(command.sampled_at),
            self.last_timestamp.load(Ordering::Relaxed),
            self.clock.window_ticks,
        );
        let pointer_info = build_pointer_type_info(frame_id, timestamp, &command);
        // SAFETY: the device handle is valid for `self` and the slice contains one initialized
        // PT_PEN value, matching the device's configured pointer type and count.
        unsafe { InjectSyntheticPointerInput(self.device_handle(), &[pointer_info]) }?;
        self.last_timestamp.store(timestamp, Ordering::Relaxed);
        Ok(())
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

/// The frame's sample time, moved just past the previous frame's timestamp window when samples
/// were taken closer together than Windows can stamp them.
fn next_timestamp(sampled: u64, last: u64, window_ticks: u64) -> u64 {
    sampled.max(last + window_ticks)
}

fn build_pointer_type_info(
    frame_id: u32,
    timestamp: u64,
    command: &PenInjectionCommand,
) -> POINTER_TYPE_INFO {
    // InjectSyntheticPointerInput uses coordinates relative to the virtual screen's top-left,
    // while the input pipeline uses desktop coordinates returned by GetMonitorInfoW.
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let virtual_left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let virtual_top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    // Synthetic pen input addresses whole pixels only.
    let (x, y) = super::desktop_pixel(command);
    let point = synthetic_pointer_location(x, y, virtual_left, virtual_top);

    let pointer_info = POINTER_INFO {
        pointerType: PT_PEN,
        pointerId: POINTER_ID,
        frameId: frame_id,
        pointerFlags: build_pointer_flags(command),
        sourceDevice: HANDLE::default(),
        hwndTarget: HWND::default(),
        ptPixelLocation: point,
        ptHimetricLocation: POINT::default(),
        ptPixelLocationRaw: point,
        ptHimetricLocationRaw: POINT::default(),
        dwTime: 0,
        historyCount: 1,
        InputData: 0,
        dwKeyStates: 0,
        PerformanceCount: timestamp,
        ButtonChangeType: Default::default(),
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

fn build_pointer_flags(command: &PenInjectionCommand) -> POINTER_FLAGS {
    let mut bits = POINTER_FLAG_PRIMARY.0;

    if command.in_range {
        bits |= POINTER_FLAG_INRANGE.0;
    }

    if command.is_contact {
        bits |= POINTER_FLAG_INCONTACT.0 | POINTER_FLAG_FIRSTBUTTON.0;
    }

    bits |= match command.kind {
        PenInjectionCommandKind::Down => POINTER_FLAG_NEW.0 | POINTER_FLAG_DOWN.0,
        PenInjectionCommandKind::Update => POINTER_FLAG_UPDATE.0,
        PenInjectionCommandKind::Up => POINTER_FLAG_UP.0,
        PenInjectionCommandKind::Cancel => POINTER_FLAG_CANCELED.0 | POINTER_FLAG_UP.0,
    };

    POINTER_FLAGS(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn down_command_sets_expected_pointer_flags() {
        let flags = build_pointer_flags(&PenInjectionCommand {
            x: 100.0,
            y: 200.0,
            tablet_x: 100,
            tablet_y: 200,
            sampled_at: Instant::now(),
            kind: PenInjectionCommandKind::Down,
            in_range: true,
            is_contact: true,
            pressure: 512,
            tilt_x: 0,
            tilt_y: 0,
        });

        assert_eq!(
            flags.0,
            POINTER_FLAG_PRIMARY.0
                | POINTER_FLAG_INRANGE.0
                | POINTER_FLAG_INCONTACT.0
                | POINTER_FLAG_FIRSTBUTTON.0
                | POINTER_FLAG_NEW.0
                | POINTER_FLAG_DOWN.0
        );
    }

    #[test]
    fn pointer_info_reports_one_input_history_entry() {
        let info = build_pointer_type_info(
            1,
            42,
            &PenInjectionCommand {
                x: 100.0,
                y: 200.0,
                tablet_x: 100,
                tablet_y: 200,
                sampled_at: Instant::now(),
                kind: PenInjectionCommandKind::Down,
                in_range: true,
                is_contact: true,
                pressure: 512,
                tilt_x: 0,
                tilt_y: 0,
            },
        );

        // SAFETY: `info` was built as a PT_PEN value, so reading its active penInfo union
        // variant is valid.
        unsafe {
            assert_eq!(info.Anonymous.penInfo.pointerInfo.historyCount, 1);
            assert_eq!(info.Anonymous.penInfo.pointerInfo.PerformanceCount, 42);
            assert_eq!(info.Anonymous.penInfo.pointerInfo.dwTime, 0);
        }
    }

    #[test]
    fn sample_times_pass_through_when_windows_can_stamp_them() {
        assert_eq!(next_timestamp(50_000, 40_000, 1_000), 50_000);
    }

    #[test]
    fn samples_closer_than_a_timestamp_window_move_to_the_next_window() {
        assert_eq!(next_timestamp(40_500, 40_000, 1_000), 41_000);
        assert_eq!(next_timestamp(39_000, 40_000, 1_000), 41_000);
    }

    #[test]
    fn synthetic_pointer_location_is_relative_to_negative_virtual_screen_origin() {
        let point = synthetic_pointer_location(0, 0, -2560, -360);

        assert_eq!((point.x, point.y), (2560, 360));
    }

    #[test]
    fn cancel_command_sets_cancel_and_up_flags() {
        let flags = build_pointer_flags(&PenInjectionCommand {
            x: 100.0,
            y: 200.0,
            tablet_x: 100,
            tablet_y: 200,
            sampled_at: Instant::now(),
            kind: PenInjectionCommandKind::Cancel,
            in_range: false,
            is_contact: false,
            pressure: 0,
            tilt_x: 0,
            tilt_y: 0,
        });

        assert_eq!(
            flags.0,
            POINTER_FLAG_PRIMARY.0 | POINTER_FLAG_CANCELED.0 | POINTER_FLAG_UP.0
        );
    }
}
