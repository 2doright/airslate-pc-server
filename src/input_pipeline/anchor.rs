use std::{collections::VecDeque, ops::RangeInclusive, time::Duration};

use tracing::info;

use crate::protocol::{StylusEventType, StylusFrame};

use super::LOGICAL_COORD_MAX;

// An aimed landing has two phases: the user holds the hover cursor on the target (dwell), then
// lowers the pen onto the screen (descent). Hover reported during the descent already drifts
// towards the contact position, so it is not part of what the user aimed at.
/// Shortest hold inside the dwell box that counts as deliberately aiming the cursor.
const AIM_DWELL_MIN: Duration = Duration::from_millis(150);
/// Longest descent between the end of the dwell and Down.
const AIM_DESCENT_MAX: Duration = Duration::from_millis(200);
/// Hover history that covers a minimal dwell ending at the earliest accepted descent start.
const AIM_HISTORY: Duration = Duration::from_millis(350);
/// Side, in logical tablet units, of the box a held hover cursor stays inside (about 1.5 mm).
const AIM_DWELL_EXTENT: u16 = 192;
/// Largest per-axis hover-to-contact displacement, in logical tablet units, that is a landing
/// jump (about 4 mm); a larger one means the pen was moved after aiming.
const LANDING_JUMP_MAX: i32 = 512;

/// A position in the tablet's logical coordinate space (`0..=LOGICAL_COORD_MAX` per axis).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TabletPoint {
    pub(super) x: u16,
    pub(super) y: u16,
}

impl TabletPoint {
    pub(super) fn of(frame: &StylusFrame) -> Self {
        Self {
            x: frame.x,
            y: frame.y,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HoverObservation {
    /// Tablet clock time at which the position was sampled.
    sampled_at: Duration,
    point: TabletPoint,
}

/// Hover positions in sample order, timed on the tablet clock. Each position stays on screen
/// until the next one is sampled, so a stationary pen that stops reporting keeps dwelling at its
/// last position.
#[derive(Debug, Clone, Default)]
struct HoverTrail {
    observations: VecDeque<HoverObservation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AimDwell {
    anchor: TabletPoint,
    dwell: Duration,
    descent: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Landing {
    /// No hover dwell ended shortly before Down: the stroke was not aimed with the cursor.
    Unaimed,
    /// The contact is farther from the aim than a landing jump reaches: the pen was moved.
    Repositioned { offset: StrokeOffset },
    /// The stroke starts where the hover cursor was held.
    Aimed { aim: AimDwell, offset: StrokeOffset },
}

impl Landing {
    fn stroke_offset(self) -> Option<StrokeOffset> {
        match self {
            Self::Aimed { offset, .. } => Some(offset),
            Self::Unaimed | Self::Repositioned { .. } => None,
        }
    }

    fn log(self, seq: u32) {
        match self {
            Self::Unaimed => {
                info!(seq, "smart pen-down correction skipped: no hover aim");
            }
            Self::Repositioned { offset } => {
                info!(
                    seq,
                    offset_x = offset.x,
                    offset_y = offset.y,
                    "smart pen-down correction skipped: contact moved beyond a landing jump"
                );
            }
            Self::Aimed { aim, offset } => {
                info!(
                    seq,
                    dwell = ?aim.dwell,
                    descent = ?aim.descent,
                    offset_x = offset.x,
                    offset_y = offset.y,
                    "smart pen-down correction applied"
                );
            }
        }
    }
}

impl HoverTrail {
    fn observe(&mut self, sampled_at: Duration, point: TabletPoint) {
        self.observations
            .push_back(HoverObservation { sampled_at, point });

        while self
            .observations
            .get(1)
            .is_some_and(|next| sampled_at.saturating_sub(next.sampled_at) >= AIM_HISTORY)
        {
            self.observations.pop_front();
        }
    }

    fn clear(&mut self) {
        self.observations.clear();
    }

    /// Reports whether the tablet clock restarted since the last hover observation.
    fn is_clock_restarted(&self, now: Duration) -> bool {
        self.observations
            .back()
            .is_some_and(|last| last.sampled_at > now)
    }

    fn landing(&self, down_at: Duration, contact: TabletPoint) -> Landing {
        let Some(aim) = self.latest_dwell(down_at) else {
            return Landing::Unaimed;
        };
        let offset = StrokeOffset::between(contact, aim.anchor);
        if offset.x.abs() > LANDING_JUMP_MAX || offset.y.abs() > LANDING_JUMP_MAX {
            return Landing::Repositioned { offset };
        }

        Landing::Aimed { aim, offset }
    }

    /// The most recent hold of at least `AIM_DWELL_MIN` inside the dwell box that ended no more
    /// than `AIM_DESCENT_MAX` before Down. Hover that leaves the box during the descent ends the
    /// dwell instead of disqualifying it.
    fn latest_dwell(&self, down_at: Duration) -> Option<AimDwell> {
        for end in (0..self.observations.len()).rev() {
            let dwell_end = self.shown_until(end, down_at);
            let descent = down_at.saturating_sub(dwell_end);
            if descent > AIM_DESCENT_MAX {
                return None;
            }

            let start = self.dwell_start(end);
            let dwell = dwell_end.saturating_sub(self.observations[start].sampled_at);
            if dwell >= AIM_DWELL_MIN {
                return Some(AimDwell {
                    anchor: self.median_position(start..=end, down_at),
                    dwell,
                    descent,
                });
            }
        }

        None
    }

    fn shown_until(&self, index: usize, down_at: Duration) -> Duration {
        self.observations
            .get(index + 1)
            .map_or(down_at, |next| next.sampled_at)
            .min(down_at)
    }

    fn dwell_start(&self, end: usize) -> usize {
        let mut bounds = TabletBounds::at(self.observations[end].point);
        let mut start = end;
        while start > 0 {
            let extended = bounds.including(self.observations[start - 1].point);
            if !extended.fits_dwell() {
                break;
            }
            bounds = extended;
            start -= 1;
        }
        start
    }

    /// Time-weighted median of the dwell, so descent hover that still fits in the dwell box
    /// cannot pull the anchor away from where the cursor was held.
    fn median_position(&self, dwell: RangeInclusive<usize>, down_at: Duration) -> TabletPoint {
        let held: Vec<(TabletPoint, Duration)> = dwell
            .map(|index| {
                let observation = self.observations[index];
                let shown_for = self
                    .shown_until(index, down_at)
                    .saturating_sub(observation.sampled_at);
                (observation.point, shown_for)
            })
            .collect();

        TabletPoint {
            x: weighted_median(&held, |point| point.x),
            y: weighted_median(&held, |point| point.y),
        }
    }
}

fn weighted_median(held: &[(TabletPoint, Duration)], axis: impl Fn(TabletPoint) -> u16) -> u16 {
    let mut samples: Vec<(u16, Duration)> = held
        .iter()
        .map(|&(point, shown_for)| (axis(point), shown_for))
        .collect();
    samples.sort_unstable_by_key(|&(value, _)| value);
    let total: Duration = samples.iter().map(|&(_, shown_for)| shown_for).sum();
    let mut covered = Duration::ZERO;
    samples
        .into_iter()
        .find_map(|(value, shown_for)| {
            covered += shown_for;
            (covered * 2 >= total).then_some(value)
        })
        .expect("a dwell contains at least one hover position")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TabletBounds {
    min_x: u16,
    max_x: u16,
    min_y: u16,
    max_y: u16,
}

impl TabletBounds {
    fn at(point: TabletPoint) -> Self {
        Self {
            min_x: point.x,
            max_x: point.x,
            min_y: point.y,
            max_y: point.y,
        }
    }

    fn including(self, point: TabletPoint) -> Self {
        Self {
            min_x: self.min_x.min(point.x),
            max_x: self.max_x.max(point.x),
            min_y: self.min_y.min(point.y),
            max_y: self.max_y.max(point.y),
        }
    }

    fn fits_dwell(self) -> bool {
        self.max_x - self.min_x <= AIM_DWELL_EXTENT && self.max_y - self.min_y <= AIM_DWELL_EXTENT
    }
}

/// Displacement, in logical tablet units, from the aimed anchor to the actual contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StrokeOffset {
    x: i32,
    y: i32,
}

impl StrokeOffset {
    fn between(contact: TabletPoint, anchor: TabletPoint) -> Self {
        Self {
            x: i32::from(contact.x) - i32::from(anchor.x),
            y: i32::from(contact.y) - i32::from(anchor.y),
        }
    }

    fn remove_from(self, point: TabletPoint) -> TabletPoint {
        TabletPoint {
            x: shift_axis(point.x, self.x),
            y: shift_axis(point.y, self.y),
        }
    }
}

fn shift_axis(value: u16, offset: i32) -> u16 {
    u16::try_from((i32::from(value) - offset).clamp(0, i32::from(LOGICAL_COORD_MAX)))
        .expect("clamped logical coordinate fits in u16")
}

/// Prepared pen-down correction ready to commit once injection succeeds.
#[derive(Debug, Clone, Copy)]
pub(super) struct PreparedAnchor {
    pub(super) drawn: TabletPoint,
    commit: AnchorCommit,
}

#[derive(Debug, Clone, Copy)]
enum AnchorCommit {
    None,
    ClearHover,
    Reset,
    Hover {
        sampled_at: Duration,
        point: TabletPoint,
        clear_first: bool,
    },
    Down {
        seq: u32,
        landing: Landing,
    },
    Up {
        sampled_at: Duration,
        point: TabletPoint,
        clear_first: bool,
    },
}

/// Moves a stroke that was aimed with the hover cursor so it starts where the cursor was held.
#[derive(Debug, Default)]
pub(super) struct PreciseAnchorCorrector {
    hover_trail: HoverTrail,
    stroke_offset: Option<StrokeOffset>,
}

impl PreciseAnchorCorrector {
    /// Computes where the sample should be drawn without mutating state until injection succeeds.
    /// Dwell and descent are measured on the tablet clock, which transport delays cannot stretch.
    pub(super) fn prepare(&self, frame: &StylusFrame, enabled: bool) -> PreparedAnchor {
        let point = TabletPoint::of(frame);
        let sampled_at = Duration::from_millis(frame.timestamp);
        if !enabled {
            return PreparedAnchor {
                drawn: point,
                commit: AnchorCommit::Reset,
            };
        }
        let clock_restarted = self.hover_trail.is_clock_restarted(sampled_at);

        let in_range = frame.flags.in_range();
        let is_contact = frame.flags.is_contact();
        if frame.event_type == StylusEventType::Move && in_range && !is_contact {
            return PreparedAnchor {
                drawn: point,
                commit: AnchorCommit::Hover {
                    sampled_at,
                    point,
                    clear_first: clock_restarted,
                },
            };
        }

        if frame.event_type == StylusEventType::Down && is_contact {
            let landing = if clock_restarted {
                Landing::Unaimed
            } else {
                self.hover_trail.landing(sampled_at, point)
            };
            let drawn = landing
                .stroke_offset()
                .map_or(point, |offset| offset.remove_from(point));
            return PreparedAnchor {
                drawn,
                commit: AnchorCommit::Down {
                    seq: frame.seq,
                    landing,
                },
            };
        }

        let drawn = match self.stroke_offset {
            Some(offset)
                if is_contact
                    || matches!(
                        frame.event_type,
                        StylusEventType::Down | StylusEventType::Up | StylusEventType::Cancel
                    ) =>
            {
                offset.remove_from(point)
            }
            _ => point,
        };

        let commit = if frame.event_type == StylusEventType::Cancel || (!in_range && !is_contact) {
            AnchorCommit::Reset
        } else if frame.event_type == StylusEventType::Up {
            AnchorCommit::Up {
                sampled_at,
                point,
                clear_first: clock_restarted,
            }
        } else if clock_restarted {
            AnchorCommit::ClearHover
        } else {
            AnchorCommit::None
        };

        PreparedAnchor { drawn, commit }
    }

    pub(super) fn commit(&mut self, prepared: PreparedAnchor) {
        match prepared.commit {
            AnchorCommit::None => {}
            AnchorCommit::ClearHover => self.hover_trail.clear(),
            AnchorCommit::Reset => self.reset(),
            AnchorCommit::Hover {
                sampled_at,
                point,
                clear_first,
            } => {
                if clear_first {
                    self.hover_trail.clear();
                }
                self.stroke_offset = None;
                self.hover_trail.observe(sampled_at, point);
            }
            AnchorCommit::Down { seq, landing } => {
                landing.log(seq);
                self.stroke_offset = landing.stroke_offset();
                self.hover_trail.clear();
            }
            AnchorCommit::Up {
                sampled_at,
                point,
                clear_first,
            } => {
                if clear_first {
                    self.hover_trail.clear();
                }
                self.stroke_offset = None;
                // A lift inside hover range is where the cursor starts hovering again.
                self.hover_trail.observe(sampled_at, point);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn process(&mut self, frame: &StylusFrame, enabled: bool) -> TabletPoint {
        let prepared = self.prepare(frame, enabled);
        self.commit(prepared);
        prepared.drawn
    }

    pub(super) fn reset(&mut self) {
        self.hover_trail.clear();
        self.stroke_offset = None;
    }

    pub(super) fn clear_stroke(&mut self) {
        self.stroke_offset = None;
    }
}

#[cfg(test)]
mod tests {
    use crate::protocol::StylusFlags;

    use super::*;

    fn frame(
        event_type: StylusEventType,
        (in_range, is_contact): (bool, bool),
        (x, y): (u16, u16),
    ) -> StylusFrame {
        StylusFrame {
            seq: 1,
            timestamp: 0,
            x,
            y,
            pressure: 0.5,
            tilt_x: 0,
            tilt_y: 0,
            event_type,
            flags: StylusFlags(u8::from(in_range) | (u8::from(is_contact) << 1)),
            reserved_ext: 0,
        }
    }

    /// Sends one sample and returns where it is drawn.
    fn send_at(
        corrector: &mut PreciseAnchorCorrector,
        timeline_start: u64,
        elapsed_ms: u64,
        event_type: StylusEventType,
        state: (bool, bool),
        tablet: (u16, u16),
    ) -> (u16, u16) {
        let mut frame = frame(event_type, state, tablet);
        frame.timestamp = timeline_start + elapsed_ms;
        let drawn = corrector.process(&frame, true);
        (drawn.x, drawn.y)
    }

    fn hover_at(
        corrector: &mut PreciseAnchorCorrector,
        timeline_start: u64,
        elapsed_ms: u64,
        tablet: (u16, u16),
    ) {
        let drawn = send_at(
            corrector,
            timeline_start,
            elapsed_ms,
            StylusEventType::Move,
            (true, false),
            tablet,
        );
        assert_eq!(drawn, tablet, "hover is never corrected");
    }

    fn down_at(
        corrector: &mut PreciseAnchorCorrector,
        timeline_start: u64,
        elapsed_ms: u64,
        tablet: (u16, u16),
    ) -> (u16, u16) {
        send_at(
            corrector,
            timeline_start,
            elapsed_ms,
            StylusEventType::Down,
            (true, true),
            tablet,
        )
    }

    fn dwell_at_aim(corrector: &mut PreciseAnchorCorrector, timeline_start: u64) {
        for elapsed_ms in (0..=200).step_by(10) {
            hover_at(corrector, timeline_start, elapsed_ms, (10_000, 8_000));
        }
    }

    #[test]
    fn aimed_landing_translates_the_complete_contact_stroke() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        dwell_at_aim(&mut corrector, timeline_start);

        let down = down_at(&mut corrector, timeline_start, 210, (10_300, 8_200));
        assert_eq!(down, (10_000, 8_000));

        let movement = send_at(
            &mut corrector,
            timeline_start,
            220,
            StylusEventType::Move,
            (true, true),
            (10_400, 8_300),
        );
        assert_eq!(movement, (10_100, 8_100));

        let up = send_at(
            &mut corrector,
            timeline_start,
            230,
            StylusEventType::Up,
            (true, false),
            (10_450, 8_350),
        );
        assert_eq!(up, (10_150, 8_150));

        hover_at(&mut corrector, timeline_start, 240, (10_460, 8_360));
    }

    #[test]
    fn hover_drift_while_lowering_the_pen_does_not_move_the_aim() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        dwell_at_aim(&mut corrector, timeline_start);
        for (elapsed_ms, tablet) in [
            (210, (10_031, 8_019)),
            (220, (10_062, 8_037)),
            (230, (10_093, 8_056)),
            (240, (10_125, 8_075)),
            (250, (10_156, 8_094)),
            (260, (10_187, 8_112)),
            (270, (10_218, 8_131)),
            (280, (10_250, 8_150)),
        ] {
            hover_at(&mut corrector, timeline_start, elapsed_ms, tablet);
        }

        let down = down_at(&mut corrector, timeline_start, 290, (10_300, 8_200));
        assert_eq!(down, (10_000, 8_000));
    }

    #[test]
    fn stationary_pen_dwells_without_new_hover_reports() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        hover_at(&mut corrector, timeline_start, 0, (10_000, 8_000));

        let down = down_at(&mut corrector, timeline_start, 160, (10_100, 8_050));
        assert_eq!(down, (10_000, 8_000));
    }

    #[test]
    fn landing_from_moving_hover_is_not_corrected() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        for step in 0..=30_u16 {
            hover_at(
                &mut corrector,
                timeline_start,
                u64::from(step) * 10,
                (10_000 + step * 200, 8_000),
            );
        }

        let down = down_at(&mut corrector, timeline_start, 310, (16_050, 8_000));
        assert_eq!(down, (16_050, 8_000));
    }

    #[test]
    fn brief_hover_pause_is_not_an_aim() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        for step in 0..=10_u16 {
            hover_at(
                &mut corrector,
                timeline_start,
                u64::from(step) * 10,
                (10_000 + step * 200, 8_000),
            );
        }

        let down = down_at(&mut corrector, timeline_start, 240, (12_100, 8_000));
        assert_eq!(down, (12_100, 8_000));
    }

    #[test]
    fn aim_that_ended_before_the_descent_window_is_ignored() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        dwell_at_aim(&mut corrector, timeline_start);
        for (index, elapsed_ms) in (210..=420).step_by(10).enumerate() {
            let x = if index % 2 == 0 { 10_300 } else { 9_700 };
            hover_at(&mut corrector, timeline_start, elapsed_ms, (x, 8_000));
        }

        let down = down_at(&mut corrector, timeline_start, 430, (10_100, 8_000));
        assert_eq!(down, (10_100, 8_000));
    }

    #[test]
    fn landing_far_from_the_aim_is_not_corrected() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        dwell_at_aim(&mut corrector, timeline_start);

        let down = down_at(&mut corrector, timeline_start, 210, (10_600, 8_000));
        assert_eq!(down, (10_600, 8_000));
    }

    #[test]
    fn leaving_hover_range_discards_the_aim() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        dwell_at_aim(&mut corrector, timeline_start);
        send_at(
            &mut corrector,
            timeline_start,
            210,
            StylusEventType::Move,
            (false, false),
            (10_000, 8_000),
        );

        let down = down_at(&mut corrector, timeline_start, 300, (10_100, 8_050));
        assert_eq!(down, (10_100, 8_050));
    }

    #[test]
    fn long_dwell_keeps_a_bounded_hover_history() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        for elapsed_ms in (0..=2_000).step_by(10) {
            hover_at(&mut corrector, timeline_start, elapsed_ms, (10_000, 8_000));
        }
        assert!(corrector.hover_trail.observations.len() <= 37);

        let down = down_at(&mut corrector, timeline_start, 2_010, (10_200, 8_100));
        assert_eq!(down, (10_000, 8_000));
    }

    #[test]
    fn a_lift_in_hover_range_starts_the_next_aim() {
        let mut corrector = PreciseAnchorCorrector::default();
        send_at(
            &mut corrector,
            0,
            0,
            StylusEventType::Down,
            (true, true),
            (5_000, 5_000),
        );
        send_at(
            &mut corrector,
            0,
            10,
            StylusEventType::Up,
            (true, false),
            (10_000, 8_000),
        );

        let down = down_at(&mut corrector, 0, 170, (10_100, 8_050));
        assert_eq!(down, (10_000, 8_000));
    }

    #[test]
    fn hover_from_before_a_tablet_clock_restart_is_forgotten() {
        let mut corrector = PreciseAnchorCorrector::default();
        hover_at(&mut corrector, 90_000, 0, (10_000, 8_000));
        hover_at(&mut corrector, 12, 0, (10_000, 8_000));

        let down = down_at(&mut corrector, 12, 160, (10_100, 8_050));
        assert_eq!(down, (10_000, 8_000));
    }

    #[test]
    fn disabled_correction_draws_every_sample_where_it_was_sampled() {
        let mut corrector = PreciseAnchorCorrector::default();
        let timeline_start = 90_000;
        dwell_at_aim(&mut corrector, timeline_start);

        let drawn = corrector.process(
            &frame(StylusEventType::Down, (true, true), (10_300, 8_200)),
            false,
        );
        assert_eq!((drawn.x, drawn.y), (10_300, 8_200));
    }

    #[test]
    fn dwell_anchor_is_the_time_weighted_median() {
        let timeline_start = Duration::from_secs(90);
        let point = |x: u16| TabletPoint { x, y: 8_000 };
        let mut trail = HoverTrail::default();
        for (elapsed_ms, x) in [(0, 1_000), (100, 1_000), (160, 1_100), (170, 1_150)] {
            trail.observe(timeline_start + Duration::from_millis(elapsed_ms), point(x));
        }

        assert_eq!(
            trail.latest_dwell(timeline_start + Duration::from_millis(180)),
            Some(AimDwell {
                anchor: point(1_000),
                dwell: Duration::from_millis(180),
                descent: Duration::ZERO,
            })
        );
    }
}
