mod anchor;
mod sample_clock;
mod smoother;

use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::app::state::{PRESSURE_LUT_SIZE, SharedInputProcessingSettings, SharedPressureSettings};
use crate::config::HoverMovePolicy;

use tracing::{info, warn};

use crate::{
    error::AppError,
    protocol::{GestureFrame, StylusEventType, StylusFlags, StylusFrame},
    shortcut::{
        ScreenPoint, SharedRadialMenuOverlay, SharedShortcutProfile, ShortcutExecutor,
        ShortcutRuntime,
    },
    udp_ingest::{IncomingEvent, IncomingEventSink},
    workspace::{MonitorBounds, WorkspaceService},
};

use anchor::{PreciseAnchorCorrector, TabletPoint};
use sample_clock::SampleClock;
use smoother::{NormalizedPoint, StrokeSmoother};

const LOGICAL_COORD_MAX: u16 = 32_767;
const WINDOWS_PRESSURE_MAX: u32 = 1_024;
const WINDOWS_TILT_MIN: i32 = -90;
const WINDOWS_TILT_MAX: i32 = 90;

pub trait PenInjector: Send + Sync {
    fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError>;

    /// Reports whether the active pen backend preserves sub-pixel coordinates.
    fn supports_subpixel(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenInjectionCommandKind {
    Down,
    Update,
    Up,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenInjectionCommand {
    /// Desktop position in physical pixels, kept at sub-pixel precision.
    pub x: f64,
    pub y: f64,
    pub tablet_x: u16,
    pub tablet_y: u16,
    /// Target monitor bounds that `x` and `y` were mapped onto.
    pub monitor: MonitorBounds,
    /// When the tablet sampled this position, on the PC's monotonic clock.
    pub sampled_at: Instant,
    pub kind: PenInjectionCommandKind,
    pub in_range: bool,
    pub is_contact: bool,
    pub pressure: u32,
    pub tilt_x: i32,
    pub tilt_y: i32,
}

fn round_to_pixel(value: f64) -> i32 {
    // Desktop coordinates are bounded by the virtual screen, far inside the i32 range.
    value.round() as i32
}

#[derive(Debug, Clone, PartialEq)]
struct ActivePenState {
    session_id: String,
    x: f64,
    y: f64,
    tablet_x: u16,
    tablet_y: u16,
    monitor: MonitorBounds,
    in_range: bool,
    is_contact: bool,
}

impl ActivePenState {
    /// Cancels the pen where it was last drawn, at the moment of cancelling.
    fn cancel_command(&self) -> PenInjectionCommand {
        PenInjectionCommand {
            x: self.x,
            y: self.y,
            tablet_x: self.tablet_x,
            tablet_y: self.tablet_y,
            monitor: self.monitor,
            sampled_at: Instant::now(),
            kind: PenInjectionCommandKind::Cancel,
            in_range: false,
            is_contact: false,
            pressure: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }
}

/// Per-session receive state: the tablet clock mapping and the newest sequence number.
struct StylusStream {
    session_id: String,
    clock: SampleClock,
    last_seq: u32,
}

impl StylusStream {
    fn new(session_id: String, frame: &StylusFrame, accepted_at: Instant) -> Self {
        Self {
            session_id,
            clock: SampleClock::new(frame.timestamp, accepted_at),
            last_seq: frame.seq.wrapping_sub(1),
        }
    }

    /// A frame whose sequence number is not newer than the last one was overtaken in transit:
    /// its position is already in the past of the stroke.
    fn is_overtaken(&self, seq: u32) -> bool {
        sequence_delta(self.last_seq, seq) <= 0
    }
}

/// Signed distance from `from` to `to` in wrapping sequence space.
fn sequence_delta(from: u32, to: u32) -> i32 {
    i32::from_ne_bytes(to.wrapping_sub(from).to_ne_bytes())
}

enum StylusWorkerEvent {
    Stylus {
        session_id: String,
        sample: StylusSample,
    },
    SessionEnded {
        session_id: String,
    },
    Stop,
}

struct StylusSample {
    frame: StylusFrame,
    /// The target monitor when the frame arrived; queued frames stay on it.
    monitor: MonitorBounds,
    queued_at: Option<Instant>,
    accepted_at: Instant,
    preempt_previous: bool,
}

struct InputPipelineMetrics {
    enabled: bool,
    accepted_samples: AtomicU64,
    sequence_gaps: AtomicU64,
    sequence_reorders: AtomicU64,
    last_sequence: AtomicU64,
    injected_samples: AtomicU64,
    injection_errors: AtomicU64,
    max_queue_depth: AtomicUsize,
    queue_wait_samples: AtomicU64,
    queue_wait_total_us: AtomicU64,
    queue_wait_max_us: AtomicU64,
    injection_attempts: AtomicU64,
    injection_total_us: AtomicU64,
    injection_max_us: AtomicU64,
    contact_move_samples: AtomicU64,
    distinct_contact_coords: AtomicU64,
    same_ms_contact_samples: AtomicU64,
    tablet_dt_max_ms: AtomicU64,
    contact_step_max_px_x10: AtomicU64,
    last_contact_sample: Mutex<Option<(u16, u16, u64)>>,
}

impl InputPipelineMetrics {
    fn new() -> Self {
        Self {
            enabled: std::env::var_os("AIRSLATE_INPUT_METRICS").is_some(),
            accepted_samples: AtomicU64::new(0),
            sequence_gaps: AtomicU64::new(0),
            sequence_reorders: AtomicU64::new(0),
            last_sequence: AtomicU64::new(0),
            injected_samples: AtomicU64::new(0),
            injection_errors: AtomicU64::new(0),
            max_queue_depth: AtomicUsize::new(0),
            queue_wait_samples: AtomicU64::new(0),
            queue_wait_total_us: AtomicU64::new(0),
            queue_wait_max_us: AtomicU64::new(0),
            injection_attempts: AtomicU64::new(0),
            injection_total_us: AtomicU64::new(0),
            injection_max_us: AtomicU64::new(0),
            contact_move_samples: AtomicU64::new(0),
            distinct_contact_coords: AtomicU64::new(0),
            same_ms_contact_samples: AtomicU64::new(0),
            tablet_dt_max_ms: AtomicU64::new(0),
            contact_step_max_px_x10: AtomicU64::new(0),
            last_contact_sample: Mutex::new(None),
        }
    }

    fn queued_at(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    fn record_accepted(&self) {
        if self.enabled {
            self.accepted_samples.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn record_sequence(&self, sequence: u32) {
        if !self.enabled {
            return;
        }

        let previous = self
            .last_sequence
            .swap(u64::from(sequence) + 1, Ordering::Relaxed);
        if previous == 0 {
            return;
        }

        let previous = (previous - 1) as u32;
        let delta = sequence.wrapping_sub(previous);
        if delta == 1 {
            return;
        }

        if delta > 1 && delta < 0x8000_0000 {
            self.sequence_gaps
                .fetch_add(u64::from(delta - 1), Ordering::Relaxed);
        } else {
            self.sequence_reorders.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn reset_sequence(&self) {
        if self.enabled {
            self.last_sequence.store(0, Ordering::Relaxed);
            self.reset_contact_tracking();
        }
    }

    fn reset_contact_tracking(&self) {
        if self.enabled
            && let Ok(mut last) = self.last_contact_sample.lock()
        {
            *last = None;
        }
    }

    fn record_contact_kinematics(&self, monitor: MonitorBounds, frame: &StylusFrame) {
        if !self.enabled {
            return;
        }
        let Ok(mut last) = self.last_contact_sample.lock() else {
            return;
        };
        if !frame.flags.is_contact()
            || matches!(
                frame.event_type,
                StylusEventType::Up | StylusEventType::Cancel
            )
        {
            *last = None;
            return;
        }
        if frame.event_type == StylusEventType::Down {
            *last = Some((frame.x, frame.y, frame.timestamp));
            return;
        }

        self.contact_move_samples.fetch_add(1, Ordering::Relaxed);
        if let Some((prev_x, prev_y, prev_ts)) = *last {
            if frame.timestamp == prev_ts {
                self.same_ms_contact_samples.fetch_add(1, Ordering::Relaxed);
            } else if frame.timestamp > prev_ts {
                update_max_u64(&self.tablet_dt_max_ms, frame.timestamp - prev_ts);
            }
            if frame.x != prev_x || frame.y != prev_y {
                self.distinct_contact_coords.fetch_add(1, Ordering::Relaxed);
                let (px0, py0) = map_position(
                    monitor,
                    TabletPoint {
                        x: prev_x,
                        y: prev_y,
                    },
                );
                let (px1, py1) = map_position(monitor, TabletPoint::of(frame));
                let step_px_x10 = ((px1 - px0).hypot(py1 - py0) * 10.0).round() as u64;
                update_max_u64(&self.contact_step_max_px_x10, step_px_x10);
            }
        }
        *last = Some((frame.x, frame.y, frame.timestamp));
    }

    fn record_queue_depth(&self, depth: usize) {
        if self.enabled {
            update_max_usize(&self.max_queue_depth, depth);
        }
    }

    fn record_queue_wait(&self, queued_at: Option<Instant>) {
        let Some(queued_at) = queued_at else {
            return;
        };
        let elapsed_us = duration_to_micros(queued_at.elapsed());
        self.queue_wait_samples.fetch_add(1, Ordering::Relaxed);
        self.queue_wait_total_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
        update_max_u64(&self.queue_wait_max_us, elapsed_us);
    }

    fn injection_started(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    fn record_injection(&self, started_at: Option<Instant>, succeeded: bool) {
        let Some(started_at) = started_at else {
            return;
        };
        let elapsed_us = duration_to_micros(started_at.elapsed());
        self.injection_attempts.fetch_add(1, Ordering::Relaxed);
        self.injection_total_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
        update_max_u64(&self.injection_max_us, elapsed_us);
        if succeeded {
            self.injected_samples.fetch_add(1, Ordering::Relaxed);
        } else {
            self.injection_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn report(&self, reason: &'static str) {
        if !self.enabled {
            return;
        }

        let accepted = self.accepted_samples.load(Ordering::Relaxed);
        let injected = self.injected_samples.load(Ordering::Relaxed);
        let queue_wait_samples = self.queue_wait_samples.load(Ordering::Relaxed);
        let queue_wait_total_us = self.queue_wait_total_us.load(Ordering::Relaxed);
        let injection_attempts = self.injection_attempts.load(Ordering::Relaxed);
        let injection_total_us = self.injection_total_us.load(Ordering::Relaxed);
        let contact_step_max_px =
            self.contact_step_max_px_x10.load(Ordering::Relaxed) as f64 / 10.0;
        info!(
            reason,
            accepted_samples = accepted,
            sequence_gaps = self.sequence_gaps.load(Ordering::Relaxed),
            sequence_reorders = self.sequence_reorders.load(Ordering::Relaxed),
            injected_samples = injected,
            injection_errors = self.injection_errors.load(Ordering::Relaxed),
            max_queue_depth = self.max_queue_depth.load(Ordering::Relaxed),
            queue_wait_avg_us = average_micros(queue_wait_total_us, queue_wait_samples),
            queue_wait_max_us = self.queue_wait_max_us.load(Ordering::Relaxed),
            injection_avg_us = average_micros(injection_total_us, injection_attempts),
            injection_max_us = self.injection_max_us.load(Ordering::Relaxed),
            contact_move_samples = self.contact_move_samples.load(Ordering::Relaxed),
            distinct_contact_coords = self.distinct_contact_coords.load(Ordering::Relaxed),
            same_ms_contact_samples = self.same_ms_contact_samples.load(Ordering::Relaxed),
            tablet_dt_max_ms = self.tablet_dt_max_ms.load(Ordering::Relaxed),
            contact_step_max_px,
            "stylus input pipeline metrics"
        );
    }
}

fn update_max_u64(target: &AtomicU64, value: u64) {
    let mut current = target.load(Ordering::Relaxed);
    while value > current {
        match target.compare_exchange_weak(current, value, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(next) => current = next,
        }
    }
}

fn update_max_usize(target: &AtomicUsize, value: usize) {
    let mut current = target.load(Ordering::Relaxed);
    while value > current {
        match target.compare_exchange_weak(current, value, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(next) => current = next,
        }
    }
}

fn duration_to_micros(duration: Duration) -> u64 {
    duration.as_micros() as u64
}

fn average_micros(total: u64, count: u64) -> u64 {
    total / count.max(1)
}

enum ShortcutWorkerEvent {
    PointerContextUpdated {
        session_id: String,
        point: ScreenPoint,
        in_range: bool,
        is_contact: bool,
    },
    StylusFlags {
        session_id: String,
        seq: u32,
        flags: StylusFlags,
    },
    Gesture {
        session_id: String,
        frame: GestureFrame,
    },
    SessionEnded {
        session_id: String,
    },
    Stop,
}

struct RealtimeQueue<T> {
    state: Mutex<RealtimeQueueState<T>>,
    ready: Condvar,
}

struct RealtimeQueueState<T> {
    events: VecDeque<T>,
    closed: bool,
}

impl<T> RealtimeQueue<T> {
    fn new() -> Self {
        Self {
            state: Mutex::new(RealtimeQueueState {
                events: VecDeque::new(),
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn push(&self, event: T) -> Result<usize, ()> {
        self.push_with(event, |_, _| false)
    }

    fn push_with(&self, event: T, replace_tail: impl FnOnce(&T, &T) -> bool) -> Result<usize, ()> {
        let mut state = self.state.lock().map_err(|_| ())?;
        if state.closed {
            return Err(());
        }

        if state
            .events
            .back()
            .is_some_and(|queued| replace_tail(queued, &event))
        {
            *state.events.back_mut().expect("queue tail exists") = event;
        } else {
            state.events.push_back(event);
        }
        self.ready.notify_one();
        Ok(state.events.len())
    }

    /// Lets `mutate` reshape the queue for the incoming event, which is queued only when
    /// `mutate` keeps it.
    fn push_mutating(
        &self,
        event: T,
        mutate: impl FnOnce(&mut VecDeque<T>, &T) -> bool,
    ) -> Result<usize, ()> {
        let mut state = self.state.lock().map_err(|_| ())?;
        if state.closed {
            return Err(());
        }
        if mutate(&mut state.events, &event) {
            state.events.push_back(event);
            self.ready.notify_one();
        }
        Ok(state.events.len())
    }

    fn recv(&self) -> Option<T> {
        let mut state = self.state.lock().ok()?;
        loop {
            if let Some(event) = state.events.pop_front() {
                return Some(event);
            }
            if state.closed {
                return None;
            }
            state = self.ready.wait(state).ok()?;
        }
    }

    fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.ready.notify_all();
        }
    }
}

pub struct StylusInputPipeline {
    stylus_queue: Arc<RealtimeQueue<StylusWorkerEvent>>,
    shortcut_queue: Arc<RealtimeQueue<ShortcutWorkerEvent>>,
    metrics: Arc<InputPipelineMetrics>,
    stylus_worker: Mutex<Option<JoinHandle<()>>>,
    shortcut_worker: Mutex<Option<JoinHandle<()>>>,
    workspace: WorkspaceService,
    input_processing_settings: SharedInputProcessingSettings,
}

impl StylusInputPipeline {
    #[cfg(test)]
    pub fn new(
        workspace: WorkspaceService,
        injector: Arc<dyn PenInjector>,
        shortcut_executor: Arc<dyn ShortcutExecutor>,
        pressure_settings: SharedPressureSettings,
        shortcut_profile: SharedShortcutProfile,
        radial_overlay: SharedRadialMenuOverlay,
    ) -> Self {
        Self::new_with_settings(
            workspace,
            injector,
            shortcut_executor,
            pressure_settings,
            shortcut_profile,
            radial_overlay,
            Arc::default(),
        )
    }

    pub fn new_with_settings(
        workspace: WorkspaceService,
        injector: Arc<dyn PenInjector>,
        shortcut_executor: Arc<dyn ShortcutExecutor>,
        pressure_settings: SharedPressureSettings,
        shortcut_profile: SharedShortcutProfile,
        radial_overlay: SharedRadialMenuOverlay,
        input_processing_settings: SharedInputProcessingSettings,
    ) -> Self {
        let stylus_queue = Arc::new(RealtimeQueue::new());
        let shortcut_queue = Arc::new(RealtimeQueue::new());
        let metrics = Arc::new(InputPipelineMetrics::new());

        let stylus_worker_queue = stylus_queue.clone();
        let stylus_worker_metrics = metrics.clone();
        let stylus_input_processing_settings = input_processing_settings.clone();
        let stylus_worker = thread::spawn(move || {
            StylusWorker::new(
                injector,
                pressure_settings,
                stylus_worker_metrics,
                stylus_input_processing_settings,
            )
            .run(stylus_worker_queue);
        });
        let shortcut_workspace = workspace.clone();
        let shortcut_worker_queue = shortcut_queue.clone();
        let shortcut_worker = thread::spawn(move || {
            ShortcutWorker::new(
                shortcut_executor,
                shortcut_profile,
                radial_overlay,
                shortcut_workspace,
            )
            .run(shortcut_worker_queue);
        });

        Self {
            stylus_queue,
            shortcut_queue,
            metrics,
            stylus_worker: Mutex::new(Some(stylus_worker)),
            shortcut_worker: Mutex::new(Some(shortcut_worker)),
            workspace,
            input_processing_settings,
        }
    }

    fn send_stylus(&self, event: StylusWorkerEvent) {
        let latest_only = self
            .input_processing_settings
            .latest_contact_move_only
            .load(Ordering::Acquire);
        let preempt = self
            .input_processing_settings
            .preempt_previous_stroke
            .load(Ordering::Acquire);
        let tolerance_ms = self
            .input_processing_settings
            .latest_contact_move_tolerance_ms
            .load(Ordering::Acquire);
        let hover_policy = HoverMovePolicy::try_from(
            self.input_processing_settings
                .hover_move_policy
                .load(Ordering::Acquire),
        )
        .expect("runtime hover move policy should be a valid level");
        let result = if latest_only || preempt || hover_policy != HoverMovePolicy::PreserveAll {
            self.stylus_queue.push_mutating(event, |events, incoming| {
                compact_stylus_queue(
                    events,
                    incoming,
                    latest_only,
                    tolerance_ms,
                    hover_policy,
                    preempt,
                )
            })
        } else {
            self.stylus_queue.push(event)
        };
        match result {
            Ok(depth) => self.metrics.record_queue_depth(depth),
            Err(()) => warn!("stylus worker queue is unavailable"),
        }
    }

    fn send_shortcut(&self, event: ShortcutWorkerEvent) {
        let result = self.shortcut_queue.push_with(event, can_coalesce_shortcut);
        if result.is_err() {
            warn!("shortcut worker queue is unavailable");
        }
    }

    fn current_monitor(&self) -> Result<MonitorBounds, AppError> {
        self.workspace.current_monitor_bounds()
    }
}

fn compact_stylus_queue(
    events: &mut VecDeque<StylusWorkerEvent>,
    incoming: &StylusWorkerEvent,
    latest_only: bool,
    tolerance_ms: u64,
    hover_policy: HoverMovePolicy,
    preempt: bool,
) -> bool {
    let StylusWorkerEvent::Stylus { session_id, sample } = incoming else {
        return true;
    };
    // The worker drops a frame overtaken in transit, so it is neither queued nor displaces anything.
    if overtaken_in_queue(events, session_id, sample) {
        return false;
    }
    if preempt && sample.frame.event_type == StylusEventType::Down {
        events.retain(|event| !matches!(event, StylusWorkerEvent::Stylus { session_id: queued, .. } if queued == session_id));
        return true;
    }
    if latest_only
        && sample.frame.event_type == StylusEventType::Move
        && sample.frame.flags.is_contact()
    {
        let stroke_start = replaceable_moves_start(events, session_id);
        for index in (stroke_start..events.len()).rev() {
            if matches!(&events[index],
                StylusWorkerEvent::Stylus { session_id: queued, sample: queued_sample }
                if queued == session_id && queued_sample.frame.event_type == StylusEventType::Move && queued_sample.frame.flags.is_contact()
                    && (tolerance_ms == 0 || sample.accepted_at.saturating_duration_since(queued_sample.accepted_at) > Duration::from_millis(tolerance_ms))
            ) {
                events.remove(index);
            }
        }
    }
    if sample.frame.event_type != StylusEventType::Move
        || sample.frame.flags.is_contact()
        || hover_policy == HoverMovePolicy::PreserveAll
    {
        return true;
    }

    for index in (0..events.len()).rev() {
        let is_consecutive_hover_move = matches!(
            &events[index],
            StylusWorkerEvent::Stylus {
                session_id: queued_session,
                sample: queued_sample,
            } if queued_session == session_id
                && queued_sample.frame.event_type == StylusEventType::Move
                && !queued_sample.frame.flags.is_contact()
        );
        if !is_consecutive_hover_move {
            break;
        }

        let should_remove = matches!(hover_policy, HoverMovePolicy::Latest)
            || hover_policy.interval_ms().is_some_and(|interval_ms| {
                let StylusWorkerEvent::Stylus {
                    sample: queued_sample,
                    ..
                } = &events[index]
                else {
                    unreachable!("matching hover event should be stylus data");
                };
                sample
                    .accepted_at
                    .saturating_duration_since(queued_sample.accepted_at)
                    < Duration::from_millis(interval_ms)
            });
        if should_remove {
            events.remove(index);
        }
    }
    true
}

/// Whether a frame of the session that is already queued is newer than `incoming`.
fn overtaken_in_queue(
    events: &VecDeque<StylusWorkerEvent>,
    session_id: &str,
    incoming: &StylusSample,
) -> bool {
    events.iter().any(|event| match event {
        StylusWorkerEvent::Stylus {
            session_id: queued,
            sample,
        } => queued == session_id && sequence_delta(sample.frame.seq, incoming.frame.seq) <= 0,
        _ => false,
    })
}

/// Index from which queued contact moves of the session's current stroke may be replaced by a
/// newer one. The frame that touches the pen down stays: a Down, or the first contact frame
/// after hover, a lift or a cancel.
fn replaceable_moves_start(events: &VecDeque<StylusWorkerEvent>, session_id: &str) -> usize {
    let boundary = events.iter().rposition(|event| match event {
        StylusWorkerEvent::Stylus {
            session_id: queued,
            sample,
        } => queued == session_id && !is_contact_move(&sample.frame),
        _ => false,
    });
    match boundary {
        None => 0,
        Some(index) if is_down(&events[index]) => index + 1,
        Some(index) => index + 2,
    }
}

fn is_contact_move(frame: &StylusFrame) -> bool {
    frame.event_type == StylusEventType::Move && frame.flags.is_contact()
}

fn is_down(event: &StylusWorkerEvent) -> bool {
    matches!(event, StylusWorkerEvent::Stylus { sample, .. } if sample.frame.event_type == StylusEventType::Down)
}

fn can_coalesce_shortcut(queued: &ShortcutWorkerEvent, incoming: &ShortcutWorkerEvent) -> bool {
    matches!(
        (queued, incoming),
        (
            ShortcutWorkerEvent::PointerContextUpdated {
                session_id: queued_session,
                ..
            },
            ShortcutWorkerEvent::PointerContextUpdated {
                session_id: incoming_session,
                ..
            },
        ) if queued_session == incoming_session
    )
}

impl IncomingEventSink for StylusInputPipeline {
    fn emit(&self, event: IncomingEvent) {
        match event {
            IncomingEvent::Stylus {
                session_id, frame, ..
            }
            | IncomingEvent::UsbStylus { session_id, frame } => {
                self.metrics.record_sequence(frame.seq);
                self.metrics.record_accepted();
                let seq = frame.seq;
                let flags = frame.flags;
                let has_pulse = has_shortcut_pulse(flags);
                let queued_at = self.metrics.queued_at();
                let accepted_at = Instant::now();
                let preempt_previous = self
                    .input_processing_settings
                    .preempt_previous_stroke
                    .load(Ordering::Acquire)
                    && frame.event_type == StylusEventType::Down;

                match self.current_monitor() {
                    Ok(monitor) => {
                        if !flags.is_contact() || has_pulse {
                            let (x, y) = map_position(monitor, TabletPoint::of(&frame));
                            self.send_shortcut(ShortcutWorkerEvent::PointerContextUpdated {
                                session_id: session_id.clone(),
                                point: ScreenPoint {
                                    x: round_to_pixel(x),
                                    y: round_to_pixel(y),
                                },
                                in_range: flags.in_range(),
                                is_contact: flags.is_contact(),
                            });
                        }

                        if has_pulse {
                            self.send_shortcut(ShortcutWorkerEvent::StylusFlags {
                                session_id: session_id.clone(),
                                seq,
                                flags,
                            });
                        }

                        self.send_stylus(StylusWorkerEvent::Stylus {
                            session_id,
                            sample: StylusSample {
                                frame,
                                monitor,
                                queued_at,
                                accepted_at,
                                preempt_previous,
                            },
                        });
                    }
                    Err(error) => {
                        warn!(session_id = %session_id, seq, error = %error, "failed to resolve active workspace for stylus frame");
                        if has_pulse {
                            self.send_shortcut(ShortcutWorkerEvent::StylusFlags {
                                session_id,
                                seq,
                                flags,
                            });
                        }
                    }
                }
            }
            IncomingEvent::Gesture {
                session_id,
                source_ip,
                frame,
            } => {
                self.metrics.record_sequence(frame.seq);
                info!(
                    session_id = %session_id,
                    source_ip = %source_ip,
                    seq = frame.seq,
                    "stage 7 gesture frame received"
                );
                self.send_shortcut(ShortcutWorkerEvent::Gesture { session_id, frame });
            }
            IncomingEvent::UsbGesture { session_id, frame } => {
                self.metrics.record_sequence(frame.seq);
                info!(session_id = %session_id, seq = frame.seq, "stage 7 USB gesture frame received");
                self.send_shortcut(ShortcutWorkerEvent::Gesture { session_id, frame });
            }
            IncomingEvent::SessionEnded { session_id, .. }
            | IncomingEvent::UsbSessionEnded { session_id } => {
                self.metrics.reset_sequence();
                self.send_stylus(StylusWorkerEvent::SessionEnded {
                    session_id: session_id.clone(),
                });
                self.send_shortcut(ShortcutWorkerEvent::SessionEnded { session_id });
            }
        }
    }
}

impl Drop for StylusInputPipeline {
    fn drop(&mut self) {
        let _ = self.stylus_queue.push(StylusWorkerEvent::Stop);
        let _ = self.shortcut_queue.push(ShortcutWorkerEvent::Stop);
        self.stylus_queue.close();
        self.shortcut_queue.close();

        join_worker(&self.stylus_worker, "stylus queue worker");
        join_worker(&self.shortcut_worker, "shortcut queue worker");
        self.metrics.report("pipeline_drop");
    }
}

struct StylusWorker {
    injector: Arc<dyn PenInjector>,
    pressure_settings: SharedPressureSettings,
    metrics: Arc<InputPipelineMetrics>,
    input_processing_settings: SharedInputProcessingSettings,
    state: Option<ActivePenState>,
    stream: Option<StylusStream>,
    ended_sessions: HashSet<String>,
    precise_anchor_corrector: PreciseAnchorCorrector,
    smoother: StrokeSmoother,
}

impl StylusWorker {
    fn new(
        injector: Arc<dyn PenInjector>,
        pressure_settings: SharedPressureSettings,
        metrics: Arc<InputPipelineMetrics>,
        input_processing_settings: SharedInputProcessingSettings,
    ) -> Self {
        Self {
            injector,
            pressure_settings,
            metrics,
            input_processing_settings,
            state: None,
            stream: None,
            ended_sessions: HashSet::new(),
            precise_anchor_corrector: PreciseAnchorCorrector::default(),
            smoother: StrokeSmoother::default(),
        }
    }

    fn run(mut self, queue: Arc<RealtimeQueue<StylusWorkerEvent>>) {
        crate::app::elevate_realtime_thread_priority();
        while let Some(event) = queue.recv() {
            match event {
                StylusWorkerEvent::Stylus { session_id, sample } => {
                    self.handle_stylus(session_id, sample)
                }
                StylusWorkerEvent::SessionEnded { session_id } => {
                    self.handle_session_end(session_id);
                    self.metrics.report("session_end");
                }
                StylusWorkerEvent::Stop => break,
            }
        }
    }

    fn handle_stylus(&mut self, session_id: String, sample: StylusSample) {
        self.metrics.record_queue_wait(sample.queued_at);

        if self.ended_sessions.contains(&session_id) {
            info!(
                session_id = %session_id,
                seq = sample.frame.seq,
                "ignored stale stylus frame after session end"
            );
            return;
        }

        let Some(sampled_at) = self.receive(&session_id, &sample) else {
            info!(
                session_id = %session_id,
                seq = sample.frame.seq,
                "ignored stylus frame overtaken by a newer one"
            );
            return;
        };

        if sample.preempt_previous {
            self.cancel_active_contact(&session_id);
        }

        let was_in_contact = self
            .state
            .as_ref()
            .is_some_and(|active| active.session_id == session_id && active.is_contact);
        let mut frame = sample.frame;
        frame.event_type =
            contact_transition(frame.event_type, was_in_contact, frame.flags.is_contact());
        self.metrics
            .record_contact_kinematics(sample.monitor, &frame);
        if self
            .state
            .as_ref()
            .is_some_and(|active| active.session_id != session_id)
        {
            self.precise_anchor_corrector.reset();
            self.smoother.reset();
        }
        let correction_enabled = self
            .input_processing_settings
            .precise_anchor_correction_enabled
            .load(Ordering::Acquire);
        let prepared_anchor = self
            .precise_anchor_corrector
            .prepare(&frame, correction_enabled);
        let drawn = prepared_anchor.drawn;
        let smoothing_enabled = !self.injector.supports_subpixel()
            && self
                .input_processing_settings
                .stroke_smoothing_enabled
                .load(Ordering::Acquire);
        let tablet_time = Duration::from_millis(frame.timestamp);
        let mut next_smoother = self.smoother;
        let smoothed = if !smoothing_enabled {
            next_smoother.reset();
            NormalizedPoint::from_tablet(drawn)
        } else {
            match frame.event_type {
                StylusEventType::Down => next_smoother.anchor(drawn, tablet_time),
                StylusEventType::Move if frame.flags.is_contact() => {
                    next_smoother.filter(drawn, tablet_time)
                }
                StylusEventType::Up => {
                    let point = next_smoother.filter(drawn, tablet_time);
                    next_smoother.reset();
                    point
                }
                StylusEventType::Move | StylusEventType::Cancel => {
                    next_smoother.reset();
                    NormalizedPoint::from_tablet(drawn)
                }
            }
        };
        let pressure = self
            .pressure_settings
            .read()
            .map(|settings| settings.map_pressure(frame.pressure))
            .unwrap_or_else(|_| default_pressure(frame.pressure));
        let command = pen_command(sample.monitor, &frame, smoothed, pressure, sampled_at);

        let injection_started = self.metrics.injection_started();
        let result = self.injector.inject(command);
        self.metrics
            .record_injection(injection_started, result.is_ok());

        match result {
            Ok(()) => {
                self.precise_anchor_corrector.commit(prepared_anchor);
                self.smoother = next_smoother;
                self.record_command_state(&session_id, &command);
            }
            Err(error) => {
                warn!(
                    session_id = %session_id,
                    seq = frame.seq,
                    error = %error,
                    "failed to inject stylus frame"
                );
            }
        }
    }

    /// Accepts the frame into its session stream and returns when the tablet sampled it, or
    /// `None` when a newer frame of the session was already handled.
    fn receive(&mut self, session_id: &str, sample: &StylusSample) -> Option<Instant> {
        if self
            .stream
            .as_ref()
            .is_none_or(|stream| stream.session_id != session_id)
        {
            self.stream = Some(StylusStream::new(
                session_id.to_owned(),
                &sample.frame,
                sample.accepted_at,
            ));
        }
        let stream = self
            .stream
            .as_mut()
            .expect("the stream is bound to this session");
        if stream.is_overtaken(sample.frame.seq) {
            return None;
        }
        stream.last_seq = sample.frame.seq;
        Some(
            stream
                .clock
                .sampled_at(sample.frame.timestamp, sample.accepted_at),
        )
    }

    fn cancel_active_contact(&mut self, incoming_session_id: &str) {
        let Some(active) = self.state.take() else {
            return;
        };
        if !active.is_contact {
            return;
        }
        self.precise_anchor_corrector.clear_stroke();
        self.smoother.reset();
        self.metrics.reset_contact_tracking();
        let started = self.metrics.injection_started();
        let result = self.injector.inject(active.cancel_command());
        self.metrics.record_injection(started, result.is_ok());
        if let Err(error) = result {
            warn!(session_id = %incoming_session_id, error = %error, "failed to cancel preempted stylus contact");
        }
    }

    fn handle_session_end(&mut self, session_id: String) {
        self.ended_sessions.insert(session_id.clone());
        let ended_stream = self
            .stream
            .as_ref()
            .is_some_and(|stream| stream.session_id == session_id);
        if ended_stream {
            self.stream = None;
        }

        let ended_active = self
            .state
            .as_ref()
            .is_some_and(|active| active.session_id == session_id);
        if ended_stream || ended_active {
            self.precise_anchor_corrector.reset();
            self.smoother.reset();
            self.metrics.reset_contact_tracking();
        }

        let Some(active) = self.state.take() else {
            return;
        };

        if active.session_id != session_id {
            self.state = Some(active);
            return;
        }

        if !active.in_range && !active.is_contact {
            return;
        }

        if let Err(error) = self.injector.inject(active.cancel_command()) {
            warn!(session_id = %session_id, error = %error, "failed to inject session-end cleanup");
            return;
        }

        info!(session_id = %session_id, "stage 6 pen stream cleaned up on session end");
    }

    fn record_command_state(&mut self, session_id: &str, command: &PenInjectionCommand) {
        if matches!(command.kind, PenInjectionCommandKind::Cancel)
            || (!command.in_range && !command.is_contact)
        {
            self.state = None;
            return;
        }

        self.state = Some(ActivePenState {
            session_id: session_id.to_string(),
            x: command.x,
            y: command.y,
            tablet_x: command.tablet_x,
            tablet_y: command.tablet_y,
            monitor: command.monitor,
            in_range: command.in_range,
            is_contact: command.is_contact,
        });
    }
}

struct ShortcutWorker {
    runtime: ShortcutRuntime,
    ended_sessions: HashSet<String>,
}

impl ShortcutWorker {
    fn new(
        executor: Arc<dyn ShortcutExecutor>,
        profile: SharedShortcutProfile,
        overlay: SharedRadialMenuOverlay,
        workspace: WorkspaceService,
    ) -> Self {
        Self {
            runtime: ShortcutRuntime::new(executor, profile, overlay, workspace),
            ended_sessions: HashSet::new(),
        }
    }

    fn run(mut self, queue: Arc<RealtimeQueue<ShortcutWorkerEvent>>) {
        while let Some(event) = queue.recv() {
            match event {
                ShortcutWorkerEvent::PointerContextUpdated {
                    session_id,
                    point,
                    in_range,
                    is_contact,
                } => self.handle_pointer_context(session_id, point, in_range, is_contact),
                ShortcutWorkerEvent::StylusFlags {
                    session_id,
                    seq,
                    flags,
                } => self.handle_stylus_flags(session_id, seq, flags),
                ShortcutWorkerEvent::Gesture { session_id, frame } => {
                    self.handle_gesture(session_id, frame)
                }
                ShortcutWorkerEvent::SessionEnded { session_id } => {
                    self.handle_session_end(session_id)
                }
                ShortcutWorkerEvent::Stop => break,
            }
        }
    }

    fn handle_pointer_context(
        &mut self,
        session_id: String,
        point: ScreenPoint,
        in_range: bool,
        is_contact: bool,
    ) {
        if self.ended_sessions.contains(&session_id) {
            info!(session_id = %session_id, x = point.x, y = point.y, "ignored stale pointer context after session end");
            return;
        }

        self.runtime
            .handle_pointer_context(&session_id, point, in_range, is_contact);
    }

    fn handle_stylus_flags(&mut self, session_id: String, seq: u32, flags: StylusFlags) {
        if self.ended_sessions.contains(&session_id) {
            info!(session_id = %session_id, seq, "ignored stale stylus shortcut pulse after session end");
            return;
        }

        self.runtime.handle_stylus_flags(&session_id, seq, flags);
    }

    fn handle_gesture(&mut self, session_id: String, frame: GestureFrame) {
        if self.ended_sessions.contains(&session_id) {
            info!(session_id = %session_id, seq = frame.seq, "ignored stale gesture frame after session end");
            return;
        }

        self.runtime.handle_gesture_frame(&session_id, &frame);
    }

    fn handle_session_end(&mut self, session_id: String) {
        self.ended_sessions.insert(session_id.clone());
        self.runtime.handle_session_end(&session_id);
    }
}

fn join_worker(worker: &Mutex<Option<JoinHandle<()>>>, name: &'static str) {
    let handle = worker
        .lock()
        .map_err(|_| AppError::StatePoisoned(name))
        .ok()
        .and_then(|mut worker| worker.take());

    if let Some(handle) = handle
        && handle.join().is_err()
    {
        warn!(worker = name, "worker panicked during shutdown");
    }
}

fn has_shortcut_pulse(flags: StylusFlags) -> bool {
    flags.squeeze()
        || flags.double_tap()
        || flags.two_tap()
        || flags.three_tap()
        || flags.four_tap()
}

fn pen_command(
    monitor: MonitorBounds,
    frame: &StylusFrame,
    drawn: NormalizedPoint,
    pressure: u16,
    sampled_at: Instant,
) -> PenInjectionCommand {
    let in_range = frame.flags.in_range();
    let is_contact = frame.flags.is_contact();
    let (x, y) = map_normalized_position(monitor, drawn);
    let tablet = drawn.to_tablet();

    PenInjectionCommand {
        x,
        y,
        tablet_x: tablet.x,
        tablet_y: tablet.y,
        monitor,
        sampled_at,
        kind: map_command_kind(frame.event_type),
        in_range,
        is_contact,
        pressure: map_pressure(pressure, is_contact),
        tilt_x: map_tilt(frame.tilt_x),
        tilt_y: map_tilt(frame.tilt_y),
    }
}

/// Desktop position of a tablet point on the monitor, at sub-pixel precision. The tablet range
/// spans the monitor from its first to its last pixel.
fn map_position(monitor: MonitorBounds, point: TabletPoint) -> (f64, f64) {
    map_normalized_position(monitor, NormalizedPoint::from_tablet(point))
}

fn map_normalized_position(monitor: MonitorBounds, point: NormalizedPoint) -> (f64, f64) {
    (
        map_normalized_axis(point.x, monitor.pixel_width, monitor.virtual_left),
        map_normalized_axis(point.y, monitor.pixel_height, monitor.virtual_top),
    )
}

/// Each frame reports whether the pen touches the screen. When that differs from the drawn state,
/// the frame carries the touch or lift itself, even if the Down or Up frame that announced it was
/// lost or overtaken in transit.
fn contact_transition(
    event_type: StylusEventType,
    was_in_contact: bool,
    is_contact: bool,
) -> StylusEventType {
    match event_type {
        StylusEventType::Move if is_contact && !was_in_contact => StylusEventType::Down,
        StylusEventType::Move if !is_contact && was_in_contact => StylusEventType::Up,
        event_type => event_type,
    }
}

fn map_command_kind(event_type: StylusEventType) -> PenInjectionCommandKind {
    match event_type {
        StylusEventType::Down => PenInjectionCommandKind::Down,
        StylusEventType::Move => PenInjectionCommandKind::Update,
        StylusEventType::Up => PenInjectionCommandKind::Up,
        StylusEventType::Cancel => PenInjectionCommandKind::Cancel,
    }
}

fn map_normalized_axis(normalized: f64, pixel_extent: u32, virtual_origin: i32) -> f64 {
    let span = f64::from(pixel_extent.saturating_sub(1));
    f64::from(virtual_origin) + normalized * span
}

fn map_pressure(value: u16, is_contact: bool) -> u32 {
    let mapped = u32::from(value).min(WINDOWS_PRESSURE_MAX);

    if is_contact { mapped.max(1) } else { mapped }
}

fn default_pressure(value: f32) -> u16 {
    let index = (value.clamp(0.0, 1.0) * (PRESSURE_LUT_SIZE as f32 - 1.0)).round() as usize;
    let normalized = index.min(PRESSURE_LUT_SIZE - 1) as f32 / (PRESSURE_LUT_SIZE as f32 - 1.0);
    (normalized * WINDOWS_PRESSURE_MAX as f32).round() as u16
}

fn map_tilt(value: i8) -> i32 {
    i32::from(value).clamp(WINDOWS_TILT_MIN, WINDOWS_TILT_MAX)
}

#[cfg(test)]
mod tests {
    use std::{
        net::Ipv4Addr,
        sync::{Mutex, atomic::AtomicU32, mpsc},
        thread,
        time::{Duration, Instant},
    };

    use crate::{
        protocol::{GestureFrame, GestureState, GestureType, StylusEventType, StylusFlags},
        shortcut::{KeyCode, MouseButton, ShortcutCommand, ShortcutExecutor},
        udp_ingest::IncomingEvent,
        workspace::{MonitorId, MonitorInfo, WorkspaceSnapshot},
    };

    use super::*;

    struct RecordingInjector {
        commands: Mutex<Vec<PenInjectionCommand>>,
        subpixel: bool,
    }

    impl Default for RecordingInjector {
        fn default() -> Self {
            Self {
                commands: Mutex::new(Vec::new()),
                subpixel: true,
            }
        }
    }

    impl RecordingInjector {
        fn whole_pixel() -> Self {
            Self {
                commands: Mutex::new(Vec::new()),
                subpixel: false,
            }
        }
    }

    #[derive(Default)]
    struct RecordingShortcutExecutor {
        commands: Mutex<Vec<ShortcutCommand>>,
    }

    struct BlockingInjector {
        commands: Mutex<Vec<PenInjectionCommand>>,
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
        should_block: Mutex<bool>,
    }

    impl BlockingInjector {
        fn new(entered: mpsc::Sender<()>, release: mpsc::Receiver<()>) -> Self {
            Self {
                commands: Mutex::new(Vec::new()),
                entered,
                release: Mutex::new(release),
                should_block: Mutex::new(true),
            }
        }
    }

    impl PenInjector for RecordingInjector {
        fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
            self.commands
                .lock()
                .expect("injector should lock")
                .push(command);
            Ok(())
        }

        fn supports_subpixel(&self) -> bool {
            self.subpixel
        }
    }

    impl PenInjector for BlockingInjector {
        fn inject(&self, command: PenInjectionCommand) -> Result<(), AppError> {
            self.commands
                .lock()
                .expect("injector should lock")
                .push(command);

            let mut should_block = self.should_block.lock().expect("block flag should lock");
            if *should_block {
                *should_block = false;
                self.entered.send(()).expect("entered signal should send");
                self.release
                    .lock()
                    .expect("release receiver should lock")
                    .recv_timeout(Duration::from_secs(1))
                    .map_err(|_| AppError::Startup("blocking injector gate timed out"))?;
            }

            Ok(())
        }
    }

    impl ShortcutExecutor for RecordingShortcutExecutor {
        fn execute(&self, command: ShortcutCommand) -> Result<(), AppError> {
            self.commands
                .lock()
                .expect("shortcut executor should lock")
                .push(command);
            Ok(())
        }
    }

    fn test_workspace() -> WorkspaceService {
        WorkspaceService::from_snapshot(WorkspaceSnapshot {
            monitors: vec![MonitorInfo {
                id: MonitorId::new("monitor-1".to_string()),
                device_name: "DISPLAY1".to_string(),
                is_primary: true,
                pixel_width: 1920,
                pixel_height: 1080,
                virtual_left: 100,
                virtual_top: 200,
                virtual_right: 2020,
                virtual_bottom: 1280,
            }],
            active_monitor_id: Some(MonitorId::new("monitor-1".to_string())),
            active_workspace: Some(crate::workspace::ActiveWorkspace {
                monitor: MonitorInfo {
                    id: MonitorId::new("monitor-1".to_string()),
                    device_name: "DISPLAY1".to_string(),
                    is_primary: true,
                    pixel_width: 1920,
                    pixel_height: 1080,
                    virtual_left: 100,
                    virtual_top: 200,
                    virtual_right: 2020,
                    virtual_bottom: 1280,
                },
            }),
        })
    }

    /// Frames built in order carry increasing sequence numbers, as a tablet sends them.
    fn stylus_frame(event_type: StylusEventType, flags: u8, x: u16, y: u16) -> StylusFrame {
        static NEXT_SEQ: AtomicU32 = AtomicU32::new(1);
        StylusFrame {
            seq: NEXT_SEQ.fetch_add(1, Ordering::Relaxed),
            timestamp: 10,
            x,
            y,
            pressure: 0.5,
            tilt_x: 10,
            tilt_y: -15,
            event_type,
            flags: StylusFlags(flags),
            reserved_ext: 0,
        }
    }

    fn test_pressure_settings() -> SharedPressureSettings {
        Arc::new(std::sync::RwLock::new(
            crate::app::state::PressureSettings::from_curve(crate::config::PressureCurve::default()),
        ))
    }

    fn test_shortcut_profile() -> SharedShortcutProfile {
        crate::shortcut::ShortcutProfile::default().shared()
    }

    fn gesture_frame(
        gesture_type: GestureType,
        state: GestureState,
        seq: u32,
        val1: f32,
    ) -> GestureFrame {
        GestureFrame {
            gesture_type,
            state,
            seq,
            timestamp: 10,
            val1,
            val2: 0.0,
            val3: 0.0,
            val4: 0.0,
        }
    }

    fn gesture_frame_xy(
        gesture_type: GestureType,
        state: GestureState,
        seq: u32,
        val1: f32,
        val2: f32,
    ) -> GestureFrame {
        GestureFrame {
            gesture_type,
            state,
            seq,
            timestamp: 10,
            val1,
            val2,
            val3: 0.0,
            val4: 0.0,
        }
    }

    fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }

        assert!(condition(), "condition was not met before timeout");
    }

    fn stylus_worker_event(seq: u32, event_type: StylusEventType) -> StylusWorkerEvent {
        let mut frame = stylus_frame(event_type, 0b0000_0001, seq as u16, seq as u16);
        frame.seq = seq;
        StylusWorkerEvent::Stylus {
            session_id: "session-a".to_string(),
            sample: StylusSample {
                frame,
                monitor: test_workspace()
                    .current_monitor_bounds()
                    .expect("workspace should exist"),
                queued_at: None,
                accepted_at: Instant::now(),
                preempt_previous: false,
            },
        }
    }

    fn contact_move(seq: u32, timestamp: u64, pressure: f32) -> StylusWorkerEvent {
        let mut event = stylus_worker_event(seq, StylusEventType::Move);
        let StylusWorkerEvent::Stylus { sample, .. } = &mut event else {
            unreachable!("helper always creates a stylus event");
        };
        sample.frame.timestamp = timestamp;
        sample.frame.flags = StylusFlags(0b0000_0011);
        sample.frame.pressure = pressure;
        event
    }

    #[test]
    fn latest_priority_removes_only_moves_after_current_stroke_boundary() {
        let mut events = VecDeque::from([
            stylus_worker_event(1, StylusEventType::Down),
            contact_move(2, 2, 0.5),
            stylus_worker_event(3, StylusEventType::Up),
            stylus_worker_event(4, StylusEventType::Down),
            contact_move(5, 5, 0.5),
        ]);
        let incoming = contact_move(6, 6, 0.5);
        let StylusWorkerEvent::Stylus { sample, .. } = &mut events[4] else {
            unreachable!()
        };
        sample.accepted_at = Instant::now() - Duration::from_millis(20);
        compact_stylus_queue(
            &mut events,
            &incoming,
            true,
            10,
            HoverMovePolicy::PreserveAll,
            false,
        );

        assert_eq!(events.len(), 4);
        assert!(events.iter().any(|event| matches!(event, StylusWorkerEvent::Stylus { sample, .. } if sample.frame.seq == 2)));
        assert!(!events.iter().any(|event| matches!(event, StylusWorkerEvent::Stylus { sample, .. } if sample.frame.seq == 5)));
    }

    #[test]
    fn latest_priority_never_evicts_a_newer_queued_move() {
        let mut events = VecDeque::from([
            stylus_worker_event(1, StylusEventType::Down),
            contact_move(3, 3, 0.5),
        ]);
        let overtaken = contact_move(2, 2, 0.5);
        let queued = compact_stylus_queue(
            &mut events,
            &overtaken,
            true,
            0,
            HoverMovePolicy::PreserveAll,
            false,
        );

        assert!(!queued);
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn latest_priority_keeps_the_first_contact_after_hover() {
        let mut events = VecDeque::from([
            stylus_worker_event(1, StylusEventType::Move),
            contact_move(2, 2, 0.5),
            contact_move(3, 3, 0.5),
        ]);
        let incoming = contact_move(4, 4, 0.5);
        compact_stylus_queue(
            &mut events,
            &incoming,
            true,
            0,
            HoverMovePolicy::PreserveAll,
            false,
        );

        assert_eq!(events.len(), 2);
        assert!(events.iter().any(|event| matches!(event, StylusWorkerEvent::Stylus { sample, .. } if sample.frame.seq == 2)));
    }

    #[test]
    fn latest_priority_keeps_moves_inside_tolerance_window() {
        let mut events = VecDeque::from([
            stylus_worker_event(1, StylusEventType::Down),
            contact_move(2, 2, 0.5),
        ]);
        let incoming = contact_move(3, 3, 0.5);
        compact_stylus_queue(
            &mut events,
            &incoming,
            true,
            100,
            HoverMovePolicy::PreserveAll,
            false,
        );

        assert_eq!(events.len(), 2);
        assert!(events.iter().any(|event| matches!(event, StylusWorkerEvent::Stylus { sample, .. } if sample.frame.seq == 2)));
    }

    #[test]
    fn stroke_preemption_discards_only_queued_stylus_events_for_session() {
        let mut events = VecDeque::from([
            contact_move(2, 2, 0.5),
            StylusWorkerEvent::SessionEnded {
                session_id: "other-session".to_string(),
            },
        ]);
        let incoming = stylus_worker_event(3, StylusEventType::Down);
        compact_stylus_queue(
            &mut events,
            &incoming,
            false,
            0,
            HoverMovePolicy::PreserveAll,
            true,
        );

        assert_eq!(events.len(), 1);
        assert!(matches!(
            events.front(),
            Some(StylusWorkerEvent::SessionEnded { .. })
        ));
    }

    #[test]
    fn realtime_queue_preserves_all_hover_moves_by_default() {
        let queue = RealtimeQueue::new();

        queue
            .push(stylus_worker_event(1, StylusEventType::Move))
            .expect("first move should queue");
        queue
            .push(stylus_worker_event(2, StylusEventType::Move))
            .expect("second move should queue");

        assert!(matches!(
            queue.recv(),
            Some(StylusWorkerEvent::Stylus { sample, .. }) if sample.frame.seq == 1
        ));
        assert!(matches!(
            queue.recv(),
            Some(StylusWorkerEvent::Stylus { sample, .. }) if sample.frame.seq == 2
        ));
    }

    #[test]
    fn hover_reduction_policies_use_their_declared_intervals() {
        let now = Instant::now();
        for (policy, age_ms, should_remove) in [
            (HoverMovePolicy::LightReduction, 3, true),
            (HoverMovePolicy::LightReduction, 5, false),
            (HoverMovePolicy::BalancedReduction, 5, true),
            (HoverMovePolicy::BalancedReduction, 9, false),
        ] {
            let mut queued = stylus_worker_event(1, StylusEventType::Move);
            let mut incoming = stylus_worker_event(2, StylusEventType::Move);
            let StylusWorkerEvent::Stylus {
                sample: queued_sample,
                ..
            } = &mut queued
            else {
                unreachable!("helper always creates a stylus event");
            };
            queued_sample.accepted_at = now - Duration::from_millis(age_ms);
            let StylusWorkerEvent::Stylus {
                sample: incoming_sample,
                ..
            } = &mut incoming
            else {
                unreachable!("helper always creates a stylus event");
            };
            incoming_sample.accepted_at = now;

            let mut events = VecDeque::from([queued]);
            compact_stylus_queue(&mut events, &incoming, false, 0, policy, false);

            assert_eq!(events.is_empty(), should_remove);
        }
    }

    #[test]
    fn latest_hover_policy_removes_only_the_current_consecutive_hover_run() {
        let mut events = VecDeque::from([
            stylus_worker_event(1, StylusEventType::Down),
            stylus_worker_event(2, StylusEventType::Move),
            stylus_worker_event(3, StylusEventType::Move),
            stylus_worker_event(4, StylusEventType::Up),
            stylus_worker_event(5, StylusEventType::Move),
        ]);
        let incoming = stylus_worker_event(6, StylusEventType::Move);

        compact_stylus_queue(
            &mut events,
            &incoming,
            false,
            0,
            HoverMovePolicy::Latest,
            false,
        );

        assert_eq!(events.len(), 4);
        assert!(events.iter().any(|event| matches!(
            event,
            StylusWorkerEvent::Stylus { sample, .. } if sample.frame.seq == 2
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            StylusWorkerEvent::Stylus { sample, .. } if sample.frame.seq == 3
        )));
        assert!(!events.iter().any(|event| matches!(
            event,
            StylusWorkerEvent::Stylus { sample, .. } if sample.frame.seq == 5
        )));
    }

    #[test]
    fn realtime_queue_preserves_stylus_events_by_default() {
        let queue = RealtimeQueue::new();
        for (seq, event_type) in [
            (1, StylusEventType::Move),
            (2, StylusEventType::Up),
            (3, StylusEventType::Move),
            (4, StylusEventType::Move),
        ] {
            queue
                .push(stylus_worker_event(seq, event_type))
                .expect("stylus event should queue");
        }

        for (expected_seq, expected_type) in [
            (1, StylusEventType::Move),
            (2, StylusEventType::Up),
            (3, StylusEventType::Move),
            (4, StylusEventType::Move),
        ] {
            assert!(matches!(
                queue.recv(),
                Some(StylusWorkerEvent::Stylus { sample, .. })
                    if sample.frame.seq == expected_seq
                        && sample.frame.event_type == expected_type
            ));
        }
    }

    #[test]
    fn realtime_queue_preserves_every_contact_move_pressure_sample() {
        let queue = RealtimeQueue::new();
        for seq in [1, 2] {
            queue
                .push(contact_move(seq, 10 + u64::from(seq), seq as f32 / 2.0))
                .expect("contact move should queue");
        }

        for (expected_seq, expected_pressure) in [(1, 0.5), (2, 1.0)] {
            assert!(matches!(
                queue.recv(),
            Some(StylusWorkerEvent::Stylus { sample, .. })
                if sample.frame.seq == expected_seq
                    && sample.frame.pressure == expected_pressure
            ));
        }
    }

    #[test]
    fn realtime_queue_preserves_all_contact_moves_under_burst() {
        let queue = RealtimeQueue::new();
        for seq in 1..=9 {
            queue
                .push(contact_move(seq, u64::from(seq), seq as f32 / 9.0))
                .expect("contact move should queue");
        }

        for expected_seq in 1..=9 {
            assert!(matches!(
                queue.recv(),
                Some(StylusWorkerEvent::Stylus { sample, .. })
                    if sample.frame.seq == expected_seq
            ));
        }
    }

    #[test]
    fn realtime_queue_preserves_contact_moves_regardless_of_age() {
        let queue = RealtimeQueue::new();
        for event in [contact_move(1, 100, 0.8), contact_move(2, 117, 0.5)] {
            queue.push(event).expect("contact move should queue");
        }

        assert!(matches!(
            queue.recv(),
            Some(StylusWorkerEvent::Stylus { sample, .. })
                if sample.frame.seq == 1 && sample.frame.pressure == 0.8
        ));
        assert!(matches!(
            queue.recv(),
            Some(StylusWorkerEvent::Stylus { sample, .. })
                if sample.frame.seq == 2 && sample.frame.pressure == 0.5
        ));
    }

    #[test]
    fn realtime_queue_never_compacts_contact_moves_across_pen_up() {
        let queue = RealtimeQueue::new();
        for event in [
            contact_move(1, 100, 0.8),
            stylus_worker_event(2, StylusEventType::Up),
            contact_move(3, 120, 0.5),
        ] {
            queue.push(event).expect("stylus event should queue");
        }

        for expected_seq in [1, 2, 3] {
            assert!(matches!(
                queue.recv(),
                Some(StylusWorkerEvent::Stylus { sample, .. })
                    if sample.frame.seq == expected_seq
            ));
        }
    }

    #[test]
    fn high_frequency_multi_stroke_burst_preserves_every_pen_command() {
        let (entered_sender, entered_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let injector = Arc::new(BlockingInjector::new(entered_sender, release_receiver));
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut,
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        let stroke_count = 8;
        let moves_per_stroke = 16;
        let mut seq = 1;
        let mut emit_frame = |event_type, flags| {
            let mut frame = stylus_frame(event_type, flags, seq as u16, seq as u16);
            frame.seq = seq;
            seq += 1;
            pipeline.emit(IncomingEvent::Stylus {
                session_id: "session-a".to_string(),
                source_ip: Ipv4Addr::new(127, 0, 0, 1),
                frame,
            });
        };

        emit_frame(StylusEventType::Down, 0b0000_0011);
        entered_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("first pen injection should reach the blocking injector");

        for _ in 0..moves_per_stroke {
            emit_frame(StylusEventType::Move, 0b0000_0011);
        }
        emit_frame(StylusEventType::Up, 0);

        for _ in 1..stroke_count {
            emit_frame(StylusEventType::Down, 0b0000_0011);
            for _ in 0..moves_per_stroke {
                emit_frame(StylusEventType::Move, 0b0000_0011);
            }
            emit_frame(StylusEventType::Up, 0);
        }

        release_sender
            .send(())
            .expect("blocking injector should be released");
        let expected_count = stroke_count * (moves_per_stroke + 2);
        wait_until(Duration::from_secs(1), || {
            injector
                .commands
                .lock()
                .expect("injector should lock")
                .len()
                == expected_count
        });

        let commands = injector.commands.lock().expect("injector should lock");
        for stroke in commands.chunks_exact(moves_per_stroke + 2) {
            assert_eq!(stroke[0].kind, PenInjectionCommandKind::Down);
            assert!(
                stroke[1..=moves_per_stroke]
                    .iter()
                    .all(|command| command.kind == PenInjectionCommandKind::Update)
            );
            assert_eq!(
                stroke[moves_per_stroke + 1].kind,
                PenInjectionCommandKind::Up
            );
        }
    }

    #[test]
    fn maps_stylus_coordinates_to_virtual_screen_space() {
        let monitor = test_workspace()
            .current_monitor_bounds()
            .expect("workspace should exist");

        let point = |x, y| TabletPoint { x, y };

        let origin = map_position(monitor, point(0, 0));
        let corner = map_position(monitor, point(32_767, 32_767));
        let center = map_position(monitor, point(16_384, 16_384));

        assert_eq!(origin, (100.0, 200.0));
        assert_eq!(corner, (2_019.0, 1_279.0));
        assert!((center.0 - 1_059.529).abs() < 0.001);
        assert!((center.1 - 739.516).abs() < 0.001);
    }

    #[test]
    fn commands_keep_the_sub_pixel_position() {
        let monitor = test_workspace()
            .current_monitor_bounds()
            .expect("workspace should exist");
        let frame = stylus_frame(StylusEventType::Move, 0b0000_0011, 16_384, 16_384);

        let command = pen_command(
            monitor,
            &frame,
            NormalizedPoint::from_tablet(TabletPoint::of(&frame)),
            512,
            Instant::now(),
        );

        assert!((command.x - 1_059.529).abs() < 0.001);
        assert!((command.y - 739.516).abs() < 0.001);
        assert_eq!((command.tablet_x, command.tablet_y), (16_384, 16_384));
    }

    #[test]
    fn maps_pressure_and_tilt_into_windows_ranges() {
        let monitor = test_workspace()
            .current_monitor_bounds()
            .expect("workspace should exist");
        let mut frame = stylus_frame(StylusEventType::Move, 0b0000_0011, 100, 200);
        frame.pressure = 1.5;
        frame.tilt_x = 120_i8.saturating_sub(0);
        frame.tilt_y = -120_i8.saturating_add(0);

        let command = pen_command(
            monitor,
            &frame,
            NormalizedPoint::from_tablet(TabletPoint::of(&frame)),
            1024,
            Instant::now(),
        );

        assert_eq!(command.pressure, 1024);
        assert_eq!(command.tilt_x, 90);
        assert_eq!(command.tilt_y, -90);
    }

    fn recording_pipeline() -> (StylusInputPipeline, Arc<RecordingInjector>) {
        let injector = Arc::new(RecordingInjector::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            Arc::new(RecordingShortcutExecutor::default()),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );
        (pipeline, injector)
    }

    fn emit_stylus(pipeline: &StylusInputPipeline, frame: StylusFrame) {
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame,
        });
    }

    fn wait_for_commands(injector: &RecordingInjector, count: usize) -> Vec<PenInjectionCommand> {
        wait_until(Duration::from_secs(1), || {
            injector
                .commands
                .lock()
                .expect("injector should lock")
                .len()
                == count
        });
        injector
            .commands
            .lock()
            .expect("injector should lock")
            .clone()
    }

    #[test]
    fn frames_overtaken_in_transit_are_not_drawn() {
        let (pipeline, injector) = recording_pipeline();
        let down = stylus_frame(StylusEventType::Down, 0b0000_0011, 1_000, 1_000);
        let late = stylus_frame(StylusEventType::Move, 0b0000_0011, 1_100, 1_000);
        let newer = stylus_frame(StylusEventType::Move, 0b0000_0011, 1_200, 1_000);
        let up = stylus_frame(StylusEventType::Up, 0b0000_0001, 1_200, 1_000);

        for frame in [down, newer, late, up] {
            emit_stylus(&pipeline, frame);
        }
        drop(pipeline);

        let commands = injector.commands.lock().expect("injector should lock");
        let drawn: Vec<_> = commands
            .iter()
            .map(|command| (command.kind, command.tablet_x))
            .collect();
        assert_eq!(
            drawn,
            vec![
                (PenInjectionCommandKind::Down, 1_000),
                (PenInjectionCommandKind::Update, 1_200),
                (PenInjectionCommandKind::Up, 1_200),
            ]
        );
    }

    #[test]
    fn stroke_smoothing_filters_contact_moves_only_on_whole_pixel_backends_when_enabled() {
        let injector = Arc::new(RecordingInjector::whole_pixel());
        let settings = Arc::new(crate::app::state::InputProcessingSettings::default());
        let pipeline = StylusInputPipeline::new_with_settings(
            test_workspace(),
            injector.clone(),
            Arc::new(RecordingShortcutExecutor::default()),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
            settings.clone(),
        );

        settings
            .stroke_smoothing_enabled
            .store(true, Ordering::Release);

        let mut hover = stylus_frame(StylusEventType::Move, 0b0000_0001, 800, 1_000);
        hover.timestamp = 10;
        let mut down = stylus_frame(StylusEventType::Down, 0b0000_0011, 1_000, 1_000);
        down.timestamp = 12;
        let mut jitter_left = stylus_frame(StylusEventType::Move, 0b0000_0011, 1_020, 1_000);
        jitter_left.timestamp = 14;
        let mut jitter_right = stylus_frame(StylusEventType::Move, 0b0000_0011, 980, 1_000);
        jitter_right.timestamp = 16;
        let mut up = stylus_frame(StylusEventType::Up, 0b0000_0001, 1_000, 1_000);
        up.timestamp = 18;

        for frame in [hover, down, jitter_left, jitter_right, up] {
            emit_stylus(&pipeline, frame);
        }
        let smoothed_commands = wait_for_commands(&injector, 5);
        assert_eq!(smoothed_commands[0].tablet_x, 800);
        assert_eq!(smoothed_commands[1].tablet_x, 1_000);
        assert!(smoothed_commands[2].tablet_x > 1_000 && smoothed_commands[2].tablet_x < 1_020);
        assert!(smoothed_commands[3].tablet_x > 980 && smoothed_commands[3].tablet_x < 1_020);

        settings
            .stroke_smoothing_enabled
            .store(false, Ordering::Release);
        let mut raw_down = stylus_frame(StylusEventType::Down, 0b0000_0011, 2_000, 1_000);
        raw_down.timestamp = 30;
        let mut raw_move = stylus_frame(StylusEventType::Move, 0b0000_0011, 2_050, 1_000);
        raw_move.timestamp = 32;
        emit_stylus(&pipeline, raw_down);
        emit_stylus(&pipeline, raw_move);

        let all_commands = wait_for_commands(&injector, 7);
        assert_eq!(all_commands[5].tablet_x, 2_000);
        assert_eq!(all_commands[6].tablet_x, 2_050);
    }

    #[test]
    fn stroke_smoothing_is_bypassed_when_backend_supports_subpixel() {
        let injector = Arc::new(RecordingInjector::default());
        let settings = Arc::new(crate::app::state::InputProcessingSettings::default());
        settings
            .stroke_smoothing_enabled
            .store(true, Ordering::Release);
        let pipeline = StylusInputPipeline::new_with_settings(
            test_workspace(),
            injector.clone(),
            Arc::new(RecordingShortcutExecutor::default()),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
            settings,
        );

        let mut down = stylus_frame(StylusEventType::Down, 0b0000_0011, 1_000, 1_000);
        down.timestamp = 12;
        let mut movement = stylus_frame(StylusEventType::Move, 0b0000_0011, 1_020, 1_000);
        movement.timestamp = 14;
        emit_stylus(&pipeline, down);
        emit_stylus(&pipeline, movement);

        let commands = wait_for_commands(&injector, 2);
        assert_eq!(commands[0].tablet_x, 1_000);
        assert_eq!(commands[1].tablet_x, 1_020);
    }

    #[test]
    fn hover_that_overtakes_the_lift_still_lifts_the_pen() {
        let (pipeline, injector) = recording_pipeline();
        let down = stylus_frame(StylusEventType::Down, 0b0000_0011, 1_000, 1_000);
        let movement = stylus_frame(StylusEventType::Move, 0b0000_0011, 1_100, 1_000);
        let up = stylus_frame(StylusEventType::Up, 0b0000_0001, 1_100, 1_000);
        let hover = stylus_frame(StylusEventType::Move, 0b0000_0001, 1_150, 1_000);

        for frame in [down, movement, hover, up] {
            emit_stylus(&pipeline, frame);
        }
        drop(pipeline);

        let commands = injector.commands.lock().expect("injector should lock");
        let kinds: Vec<_> = commands.iter().map(|command| command.kind).collect();
        assert_eq!(
            kinds,
            [
                PenInjectionCommandKind::Down,
                PenInjectionCommandKind::Update,
                PenInjectionCommandKind::Up,
            ]
        );
        assert!(!commands[2].is_contact);
    }

    #[test]
    fn contact_changes_carry_their_own_touch_or_lift() {
        use StylusEventType::{Down, Move, Up};

        assert_eq!(contact_transition(Move, false, true), Down);
        assert_eq!(contact_transition(Move, true, false), Up);
        assert_eq!(contact_transition(Move, true, true), Move);
        assert_eq!(contact_transition(Move, false, false), Move);
        assert_eq!(contact_transition(Up, true, false), Up);
        assert_eq!(contact_transition(Down, false, true), Down);
    }

    #[test]
    fn burst_deliveries_keep_the_spacing_the_tablet_sampled() {
        let (pipeline, injector) = recording_pipeline();
        let mut down = stylus_frame(StylusEventType::Down, 0b0000_0011, 1_000, 1_000);
        down.timestamp = 5_000;
        emit_stylus(&pipeline, down);
        wait_for_commands(&injector, 1);
        thread::sleep(Duration::from_millis(30));

        for (timestamp, x) in [(5_004, 1_100), (5_008, 1_200)] {
            let mut movement = stylus_frame(StylusEventType::Move, 0b0000_0011, x, 1_000);
            movement.timestamp = timestamp;
            emit_stylus(&pipeline, movement);
        }

        let commands = wait_for_commands(&injector, 3);
        assert_eq!(
            commands[1].sampled_at - commands[0].sampled_at,
            Duration::from_millis(4)
        );
        assert_eq!(
            commands[2].sampled_at - commands[1].sampled_at,
            Duration::from_millis(4)
        );
    }

    #[test]
    fn cancel_frame_clears_local_stream_state() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut,
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Down, 0b0000_0011, 100, 200),
        });
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Cancel, 0, 100, 200),
        });
        pipeline.emit(IncomingEvent::SessionEnded {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
        });

        wait_until(Duration::from_secs(1), || {
            injector
                .commands
                .lock()
                .expect("injector should lock")
                .len()
                == 2
        });

        let commands = injector.commands.lock().expect("injector should lock");
        assert_eq!(commands[0].kind, PenInjectionCommandKind::Down);
        assert_eq!(commands[1].kind, PenInjectionCommandKind::Cancel);
    }

    #[test]
    fn session_end_injects_cleanup_for_active_pen_stream() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut,
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Down, 0b0000_0011, 100, 200),
        });
        pipeline.emit(IncomingEvent::SessionEnded {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
        });

        wait_until(Duration::from_secs(1), || {
            injector
                .commands
                .lock()
                .expect("injector should lock")
                .len()
                == 2
        });

        let commands = injector.commands.lock().expect("injector should lock");
        assert_eq!(commands[0].kind, PenInjectionCommandKind::Down);
        assert_eq!(commands[1].kind, PenInjectionCommandKind::Cancel);
        assert!(!commands[1].is_contact);
        assert!(!commands[1].in_range);
    }

    #[test]
    fn gesture_events_dispatch_shortcut_commands_without_pen_injection() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame(GestureType::OneSwipe, GestureState::Begin, 1, 0.0),
        });

        wait_until(Duration::from_secs(1), || {
            shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock")
                .len()
                == 1
        });

        assert!(
            injector
                .commands
                .lock()
                .expect("injector should lock")
                .is_empty()
        );
        assert_eq!(
            *shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock"),
            vec![ShortcutCommand::PressChord(vec![KeyCode::E])]
        );
    }

    #[test]
    fn session_end_releases_active_shortcut_holds() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector,
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame(GestureType::OneLongPress, GestureState::Begin, 1, 0.0),
        });
        pipeline.emit(IncomingEvent::SessionEnded {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
        });

        wait_until(Duration::from_secs(1), || {
            shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock")
                .len()
                == 2
        });

        assert_eq!(
            *shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock"),
            vec![
                ShortcutCommand::KeyDown(KeyCode::Alt),
                ShortcutCommand::KeyUp(KeyCode::Alt),
            ]
        );
    }

    #[test]
    fn double_tap_uses_hover_then_last_in_range_pointer_context() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector,
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        let mut hover_frame = stylus_frame(StylusEventType::Move, 0b0000_0001, 2000, 4000);
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: hover_frame,
        });

        let mut hover_double_tap = stylus_frame(StylusEventType::Move, 0b0000_1001, 2000, 4000);
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: hover_double_tap,
        });

        let mut contact_frame = stylus_frame(StylusEventType::Move, 0b0000_0011, 3000, 5000);
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: contact_frame,
        });

        let mut contact_double_tap = stylus_frame(StylusEventType::Move, 0b0000_1011, 3000, 5000);
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: contact_double_tap,
        });

        wait_until(Duration::from_secs(1), || {
            shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock")
                .len()
                == 2
        });

        let commands = shortcut
            .commands
            .lock()
            .expect("shortcut executor should lock");
        assert_eq!(
            *commands,
            vec![
                ShortcutCommand::ClickAt {
                    button: crate::shortcut::MouseButton::Right,
                    x: 217,
                    y: 332
                },
                ShortcutCommand::ClickAt {
                    button: crate::shortcut::MouseButton::Right,
                    x: 276,
                    y: 365
                },
            ]
        );
    }

    #[test]
    fn three_pan_emits_drag_commands_in_pipeline() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector,
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame_xy(GestureType::ThreePan, GestureState::Begin, 1, 0.0, 0.0),
        });
        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame_xy(GestureType::ThreePan, GestureState::Update, 2, 10.0, -6.0),
        });
        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame_xy(GestureType::ThreePan, GestureState::End, 3, 0.0, 0.0),
        });

        wait_until(Duration::from_secs(1), || {
            shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock")
                .len()
                == 5
        });

        assert_eq!(
            *shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock"),
            vec![
                ShortcutCommand::KeyDown(KeyCode::Alt),
                ShortcutCommand::MouseButtonDown(MouseButton::Right),
                ShortcutCommand::MouseMoveRelative { dx: 10, dy: -6 },
                ShortcutCommand::MouseButtonUp(MouseButton::Right),
                ShortcutCommand::KeyUp(KeyCode::Alt),
            ]
        );
    }

    #[test]
    fn gesture_shortcuts_execute_while_stylus_worker_is_blocked() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let injector = Arc::new(BlockingInjector::new(entered_tx, release_rx));
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Down, 0b0000_0011, 100, 200),
        });
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("stylus worker should block in injector");

        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame(GestureType::OneSwipe, GestureState::Begin, 1, 0.0),
        });

        wait_until(Duration::from_secs(1), || {
            shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock")
                .len()
                == 1
        });

        assert_eq!(
            *shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock"),
            vec![ShortcutCommand::PressChord(vec![KeyCode::E])]
        );

        release_tx.send(()).expect("release signal should send");
        wait_until(Duration::from_secs(1), || {
            !injector
                .commands
                .lock()
                .expect("injector should lock")
                .is_empty()
        });
    }

    #[test]
    fn stylus_flag_shortcuts_execute_while_stylus_worker_is_blocked() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let injector = Arc::new(BlockingInjector::new(entered_tx, release_rx));
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Down, 0b0000_0011, 100, 200),
        });
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("stylus worker should block in injector");

        let mut flagged_frame = stylus_frame(StylusEventType::Move, 0b0001_0001, 120, 220);
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: flagged_frame,
        });

        wait_until(Duration::from_secs(1), || {
            shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock")
                .len()
                == 1
        });

        assert_eq!(
            *shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock"),
            vec![ShortcutCommand::PressChord(vec![
                KeyCode::Control,
                KeyCode::Z
            ])]
        );

        release_tx.send(()).expect("release signal should send");
        wait_until(Duration::from_secs(1), || {
            !injector
                .commands
                .lock()
                .expect("injector should lock")
                .is_empty()
        });
    }

    #[test]
    fn session_end_fans_out_to_pen_and_shortcut_workers() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Down, 0b0000_0011, 100, 200),
        });
        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame(GestureType::OneLongPress, GestureState::Begin, 1, 0.0),
        });
        pipeline.emit(IncomingEvent::SessionEnded {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
        });

        wait_until(Duration::from_secs(1), || {
            injector
                .commands
                .lock()
                .expect("injector should lock")
                .len()
                == 2
                && shortcut
                    .commands
                    .lock()
                    .expect("shortcut executor should lock")
                    .len()
                    == 2
        });

        let injector_commands = injector.commands.lock().expect("injector should lock");
        let shortcut_commands = shortcut
            .commands
            .lock()
            .expect("shortcut executor should lock");
        assert_eq!(injector_commands[0].kind, PenInjectionCommandKind::Down);
        assert_eq!(injector_commands[1].kind, PenInjectionCommandKind::Cancel);
        assert_eq!(
            *shortcut_commands,
            vec![
                ShortcutCommand::KeyDown(KeyCode::Alt),
                ShortcutCommand::KeyUp(KeyCode::Alt),
            ]
        );
    }

    #[test]
    fn stale_events_after_session_end_do_not_reactivate_pen_or_shortcuts() {
        let injector = Arc::new(RecordingInjector::default());
        let shortcut = Arc::new(RecordingShortcutExecutor::default());
        let pipeline = StylusInputPipeline::new(
            test_workspace(),
            injector.clone(),
            shortcut.clone(),
            test_pressure_settings(),
            test_shortcut_profile(),
            crate::shortcut::null_radial_menu_overlay(),
        );

        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Down, 0b0000_0011, 100, 200),
        });
        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame(GestureType::OneLongPress, GestureState::Begin, 1, 0.0),
        });
        pipeline.emit(IncomingEvent::SessionEnded {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
        });
        pipeline.emit(IncomingEvent::Stylus {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: stylus_frame(StylusEventType::Down, 0b0000_0011, 150, 250),
        });
        pipeline.emit(IncomingEvent::Gesture {
            session_id: "session-a".to_string(),
            source_ip: Ipv4Addr::new(127, 0, 0, 1),
            frame: gesture_frame(GestureType::OneLongPress, GestureState::Begin, 2, 0.0),
        });

        wait_until(Duration::from_secs(1), || {
            injector
                .commands
                .lock()
                .expect("injector should lock")
                .len()
                == 2
                && shortcut
                    .commands
                    .lock()
                    .expect("shortcut executor should lock")
                    .len()
                    == 2
        });
        thread::sleep(Duration::from_millis(50));

        let commands = injector.commands.lock().expect("injector should lock");
        assert_eq!(commands.len(), 2);
        let (down, cancel) = (&commands[0], &commands[1]);
        assert_eq!(down.kind, PenInjectionCommandKind::Down);
        assert_eq!(cancel.kind, PenInjectionCommandKind::Cancel);
        for command in [down, cancel] {
            assert_eq!(round_to_pixel(command.x), 106);
            assert_eq!(round_to_pixel(command.y), 207);
            assert_eq!((command.tablet_x, command.tablet_y), (100, 200));
        }
        assert!(down.in_range && down.is_contact);
        assert_eq!(down.pressure, 512);
        assert_eq!((down.tilt_x, down.tilt_y), (10, -15));
        assert!(!cancel.in_range && !cancel.is_contact);
        assert_eq!(cancel.pressure, 0);
        assert_eq!(
            *shortcut
                .commands
                .lock()
                .expect("shortcut executor should lock"),
            vec![
                ShortcutCommand::KeyDown(KeyCode::Alt),
                ShortcutCommand::KeyUp(KeyCode::Alt),
            ]
        );
    }
}
