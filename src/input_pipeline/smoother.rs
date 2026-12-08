use std::{f64::consts::TAU, time::Duration};

use super::{LOGICAL_COORD_MAX, anchor::TabletPoint};

/// Cutoff frequency at zero speed (Hz). Suppresses high-frequency sensor noise and slow diagonal
/// wobble while keeping the stationary time constant around 10 ms.
const MIN_CUTOFF_HZ: f64 = 16.0;
/// Scales cutoff frequency linearly with isotropic 2D speed (full-surface units per second),
/// raising cutoff above 200 Hz during fast hatching so fast strokes track with sub-millisecond lag.
const SPEED_COEFFICIENT: f64 = 220.0;
/// Derivative low-pass cutoff (Hz). Fast enough to follow rapid hatching reversals without
/// blunting tips, while cancelling alternating high-frequency jitter.
const DERIVATIVE_CUTOFF_HZ: f64 = 24.0;
/// Samples separated by more than this gap start a fresh filter state instead of pulling across
/// an idle interval.
const MAX_SAMPLE_GAP: Duration = Duration::from_millis(50);
/// Floor for `dt` when consecutive frames share the same millisecond tablet timestamp.
const MIN_DT_SECS: f64 = 0.001;

/// Sub-pixel tablet position normalized into `[0.0, 1.0]` per axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NormalizedPoint {
    pub(super) x: f64,
    pub(super) y: f64,
}

impl NormalizedPoint {
    pub(super) fn from_tablet(point: TabletPoint) -> Self {
        let max = f64::from(LOGICAL_COORD_MAX);
        Self {
            x: f64::from(point.x) / max,
            y: f64::from(point.y) / max,
        }
    }

    pub(super) fn to_tablet(self) -> TabletPoint {
        let max = f64::from(LOGICAL_COORD_MAX);
        TabletPoint {
            x: (self.x.clamp(0.0, 1.0) * max).round() as u16,
            y: (self.y.clamp(0.0, 1.0) * max).round() as u16,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FilterState {
    last_sampled_at: Duration,
    raw_x: f64,
    raw_y: f64,
    filtered_x: f64,
    filtered_y: f64,
    filtered_vx: f64,
    filtered_vy: f64,
    has_velocity: bool,
}

/// Isotropic 2D One Euro Filter operating on normalized tablet coordinates and the tablet clock.
///
/// Driving intervals from tablet timestamps keeps stroke geometry independent of USB or Wi-Fi
/// burst arrival timing, while a single Euclidean speed magnitude prevents oblique-line shear.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct StrokeSmoother {
    state: Option<FilterState>,
}

impl StrokeSmoother {
    pub(super) fn reset(&mut self) {
        self.state = None;
    }

    /// Starts or resets the filter directly at `point` with zero landing offset.
    pub(super) fn anchor(&mut self, point: TabletPoint, sampled_at: Duration) -> NormalizedPoint {
        let normalized = NormalizedPoint::from_tablet(point);
        self.state = Some(FilterState {
            last_sampled_at: sampled_at,
            raw_x: normalized.x,
            raw_y: normalized.y,
            filtered_x: normalized.x,
            filtered_y: normalized.y,
            filtered_vx: 0.0,
            filtered_vy: 0.0,
            has_velocity: false,
        });
        normalized
    }

    /// Filters a continuation sample using elapsed tablet sample time.
    pub(super) fn filter(&mut self, point: TabletPoint, sampled_at: Duration) -> NormalizedPoint {
        let Some(mut state) = self.state else {
            return self.anchor(point, sampled_at);
        };

        let Some(gap) = sampled_at.checked_sub(state.last_sampled_at) else {
            return self.anchor(point, sampled_at);
        };
        if gap > MAX_SAMPLE_GAP {
            return self.anchor(point, sampled_at);
        }

        let dt = gap.as_secs_f64().max(MIN_DT_SECS);
        let raw = NormalizedPoint::from_tablet(point);
        let raw_vx = (raw.x - state.raw_x) / dt;
        let raw_vy = (raw.y - state.raw_y) / dt;

        if state.has_velocity {
            let alpha_d = smoothing_factor(dt, DERIVATIVE_CUTOFF_HZ);
            state.filtered_vx = lerp(state.filtered_vx, raw_vx, alpha_d);
            state.filtered_vy = lerp(state.filtered_vy, raw_vy, alpha_d);
        } else {
            state.filtered_vx = raw_vx;
            state.filtered_vy = raw_vy;
            state.has_velocity = true;
        }

        let speed = state.filtered_vx.hypot(state.filtered_vy);
        let cutoff = MIN_CUTOFF_HZ + SPEED_COEFFICIENT * speed;
        let alpha = smoothing_factor(dt, cutoff);

        state.filtered_x = lerp(state.filtered_x, raw.x, alpha).clamp(0.0, 1.0);
        state.filtered_y = lerp(state.filtered_y, raw.y, alpha).clamp(0.0, 1.0);
        state.raw_x = raw.x;
        state.raw_y = raw.y;
        state.last_sampled_at = sampled_at;
        self.state = Some(state);

        NormalizedPoint {
            x: state.filtered_x,
            y: state.filtered_y,
        }
    }
}

fn smoothing_factor(dt: f64, cutoff_hz: f64) -> f64 {
    let r = TAU * cutoff_hz * dt;
    r / (r + 1.0)
}

fn lerp(previous: f64, current: f64, alpha: f64) -> f64 {
    previous + alpha * (current - previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: u16, y: u16) -> TabletPoint {
        TabletPoint { x, y }
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn anchor_lands_on_the_exact_sampled_position() {
        let mut smoother = StrokeSmoother::default();
        let anchored = smoother.anchor(pt(12_345, 23_456), ms(100));

        assert_eq!(anchored.to_tablet(), pt(12_345, 23_456));
    }

    #[test]
    fn suppresses_high_frequency_micro_jitter_at_low_speed() {
        let mut smoother = StrokeSmoother::default();
        smoother.anchor(pt(16_000, 16_000), ms(0));

        let mut max_excursion = 0.0_f64;
        let center = 16_000.0 / f64::from(LOGICAL_COORD_MAX);
        for step in 1_u64..=100 {
            let offset: i32 = if step.is_multiple_of(2) { 16 } else { -16 };
            let raw = pt((16_000 + offset) as u16, 16_000);
            let out = smoother.filter(raw, ms(step * 2));
            if step >= 20 {
                max_excursion = max_excursion.max((out.x - center).abs());
            }
        }

        let input_excursion = 16.0 / f64::from(LOGICAL_COORD_MAX);
        assert!(max_excursion < input_excursion * 0.35);
    }

    #[test]
    fn fast_stroke_tracks_with_sub_millisecond_lag() {
        let mut smoother = StrokeSmoother::default();
        smoother.anchor(pt(2_000, 16_000), ms(0));

        // ~1.0 full-surface/sec at 500 Hz (65 logical units every 2 ms).
        let mut last_out = NormalizedPoint::from_tablet(pt(2_000, 16_000));
        let mut last_raw = pt(2_000, 16_000);
        for step in 1_u64..=80 {
            last_raw = pt(2_000 + (step as u16) * 65, 16_000);
            last_out = smoother.filter(last_raw, ms(step * 2));
        }

        let raw_norm = NormalizedPoint::from_tablet(last_raw);
        let lag_units = (raw_norm.x - last_out.x).abs() * f64::from(LOGICAL_COORD_MAX);
        // At 65 units / 2 ms, < 32 units corresponds to < 1.0 ms of phase lag.
        assert!(lag_units < 32.0);
    }

    #[test]
    fn oblique_line_stays_strictly_collinear_without_axis_shear() {
        let mut smoother = StrokeSmoother::default();
        smoother.anchor(pt(1_000, 2_000), ms(0));

        for step in 1_u64..=40 {
            let dx = (step as u16) * 60;
            let dy = (step as u16) * 30;
            let out = smoother.filter(pt(1_000 + dx, 2_000 + dy), ms(step * 2));
            let origin = NormalizedPoint::from_tablet(pt(1_000, 2_000));
            let err = ((out.x - origin.x) * 0.5 - (out.y - origin.y)).abs();
            assert!(err < 1e-12);
        }
    }

    #[test]
    fn long_pause_reanchors_without_pulling_from_previous_stroke() {
        let mut smoother = StrokeSmoother::default();
        smoother.anchor(pt(1_000, 1_000), ms(0));

        let after_pause = smoother.filter(pt(25_000, 20_000), ms(80));
        assert_eq!(after_pause.to_tablet(), pt(25_000, 20_000));
    }

    #[test]
    fn restarted_tablet_clock_reanchors_cleanly() {
        let mut smoother = StrokeSmoother::default();
        smoother.anchor(pt(1_000, 1_000), ms(5_000));

        let restarted = smoother.filter(pt(12_000, 9_000), ms(10));
        assert_eq!(restarted.to_tablet(), pt(12_000, 9_000));
    }

    #[test]
    fn zero_dt_remains_finite_and_bounded() {
        let mut smoother = StrokeSmoother::default();
        smoother.anchor(pt(1_000, 1_000), ms(100));

        let out = smoother.filter(pt(1_200, 1_000), ms(100));
        assert!(out.x.is_finite() && out.y.is_finite());
        let tablet = out.to_tablet();
        assert!(tablet.x > 1_000 && tablet.x <= 1_200);
    }
}
