use std::{
    ffi::c_void,
    sync::{
        Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{ERROR_NOT_READY, HANDLE, HWND, POINT},
    System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    UI::{
        Controls::{
            CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
            POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
        },
        Input::Pointer::{
            InjectSyntheticPointerInput, POINTER_BUTTON_CHANGE_TYPE,
            POINTER_CHANGE_FIRSTBUTTON_DOWN, POINTER_CHANGE_FIRSTBUTTON_UP, POINTER_CHANGE_NONE,
            POINTER_FLAG_CANCELED, POINTER_FLAG_CONFIDENCE, POINTER_FLAG_DOWN,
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
/// previous frame, or before it, is rejected with `ERROR_INVALID_PARAMETER` or `ERROR_NOT_READY`.
const TIMESTAMP_WINDOWS_PER_SECOND: u64 = 10_000;
/// Bounded retries when Windows reports `ERROR_NOT_READY` for back-to-back synthetic frames.
const MAX_NOT_READY_RETRIES: u8 = 2;

/// Tracks the synthetic pointer's real Windows lifecycle so `POINTER_FLAG_NEW`, button changes,
/// and idle no-op guards follow the Win32 pointer contract without dropping timed stroke updates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PenLifecycleState {
    in_range: bool,
    is_contact: bool,
}

impl PenLifecycleState {
    fn should_skip(&self, command: &PenInjectionCommand) -> bool {
        match command.kind {
            PenInjectionCommandKind::Cancel => !self.in_range && !self.is_contact,
            PenInjectionCommandKind::Update => {
                !self.in_range && !self.is_contact && !command.in_range && !command.is_contact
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

pub(super) struct WindowsPenInjector {
    device: usize,
    frame_id: AtomicU32,
    clock: PerformanceClock,
    /// `PerformanceCount` of the last frame Windows accepted.
    last_timestamp: AtomicU64,
    lifecycle: Mutex<PenLifecycleState>,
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
            lifecycle: Mutex::new(PenLifecycleState::default()),
        })
    }

    fn device_handle(&self) -> HSYNTHETICPOINTERDEVICE {
        HSYNTHETICPOINTERDEVICE(self.device as *mut c_void)
    }

    fn resolve_timestamp(&self, sampled_at: Instant) -> Result<u64, AppError> {
        let sampled = self.clock.count_at(sampled_at);
        let last = self.last_timestamp.load(Ordering::Relaxed);
        let now = performance_count()?;
        let target = next_timestamp(sampled, last, now, self.clock.window_ticks);
        wait_for_timestamp(target)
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
        let mut lifecycle = self
            .lifecycle
            .lock()
            .map_err(|_| AppError::StatePoisoned("windows_pen_lifecycle"))?;
        let pixel = super::desktop_pixel(&command);
        if lifecycle.should_skip(&command) {
            return Ok(());
        }

        let pointer_flags = lifecycle.pointer_flags(&command);
        let button_change = lifecycle.button_change(&command);
        let mut timestamp = self.resolve_timestamp(command.sampled_at)?;
        let mut attempt = 0;

        loop {
            let frame_id = self
                .frame_id
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            let pointer_info = build_pointer_type_info(
                frame_id,
                timestamp,
                pixel,
                pointer_flags,
                button_change,
                &command,
            );
            // SAFETY: the device handle is valid for `self` and the slice contains one initialized
            // PT_PEN value, matching the device's configured pointer type and count.
            match unsafe { InjectSyntheticPointerInput(self.device_handle(), &[pointer_info]) } {
                Ok(()) => {
                    self.last_timestamp.store(timestamp, Ordering::Relaxed);
                    lifecycle.commit(&command);
                    return Ok(());
                }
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

fn build_pointer_type_info(
    frame_id: u32,
    timestamp: u64,
    pixel: (i32, i32),
    pointer_flags: POINTER_FLAGS,
    button_change: POINTER_BUTTON_CHANGE_TYPE,
    command: &PenInjectionCommand,
) -> POINTER_TYPE_INFO {
    // InjectSyntheticPointerInput uses coordinates relative to the virtual screen's top-left,
    // while the input pipeline uses desktop coordinates returned by GetMonitorInfoW.
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let virtual_left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    // SAFETY: GetSystemMetrics only reads process-wide system metrics and receives valid constants.
    let virtual_top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let point = synthetic_pointer_location(pixel.0, pixel.1, virtual_left, virtual_top);

    let pointer_info = POINTER_INFO {
        pointerType: PT_PEN,
        pointerId: POINTER_ID,
        frameId: frame_id,
        pointerFlags: pointer_flags,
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
    use super::*;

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
    fn pointer_info_reports_one_input_history_entry() {
        let state = PenLifecycleState::default();
        let down = command(PenInjectionCommandKind::Down, true, true);
        let info = build_pointer_type_info(
            1,
            42,
            (100, 200),
            state.pointer_flags(&down),
            state.button_change(&down),
            &down,
        );

        // SAFETY: `info` was built as a PT_PEN value, so reading its active penInfo union
        // variant is valid.
        unsafe {
            assert_eq!(info.Anonymous.penInfo.pointerInfo.historyCount, 1);
            assert_eq!(info.Anonymous.penInfo.pointerInfo.PerformanceCount, 42);
            assert_eq!(info.Anonymous.penInfo.pointerInfo.dwTime, 0);
            assert_eq!(
                info.Anonymous.penInfo.pointerInfo.ButtonChangeType,
                POINTER_CHANGE_FIRSTBUTTON_DOWN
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
