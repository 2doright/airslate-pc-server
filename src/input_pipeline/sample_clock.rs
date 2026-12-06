use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// How long the lowest-latency arrival keeps anchoring the mapping. Clock drift between the
/// tablet and the PC stays far below one sample interval over this span, while it still bridges
/// stretches in which every packet is held back by radio or USB batching.
const LATENCY_FLOOR_WINDOW: Duration = Duration::from_secs(2);

/// Maps tablet sample timestamps onto the PC's monotonic clock.
///
/// The tablet stamps every sample with its own monotonic millisecond clock. Each packet then
/// spends a varying time in transport, and bursty links hand several samples to the PC at once.
/// The smallest recent lag between both clocks is the transport floor: a sample's PC time is its
/// tablet time shifted by that floor. Samples keep the spacing they were drawn with, and none
/// maps later than its own arrival.
#[derive(Debug)]
pub(super) struct SampleClock {
    origin_tablet_ms: u64,
    origin_arrival: Instant,
    /// Lags inside the window, increasing from front to back, so the front is the floor.
    floor_candidates: VecDeque<LagObservation>,
}

#[derive(Debug, Clone, Copy)]
struct LagObservation {
    arrival: Instant,
    /// Arrival time minus tablet time, both relative to the clock origin.
    lag_nanos: i128,
}

impl SampleClock {
    pub(super) fn new(tablet_ms: u64, arrival: Instant) -> Self {
        Self {
            origin_tablet_ms: tablet_ms,
            origin_arrival: arrival,
            floor_candidates: VecDeque::new(),
        }
    }

    /// PC time at which the tablet took the sample stamped `tablet_ms`, which reached the PC at
    /// `arrival`. Arrivals must be passed in receive order.
    pub(super) fn sampled_at(&mut self, tablet_ms: u64, arrival: Instant) -> Instant {
        let tablet_nanos =
            (i128::from(tablet_ms) - i128::from(self.origin_tablet_ms)) * NANOS_PER_MILLI;
        let arrival_nanos = signed_nanos_between(self.origin_arrival, arrival);
        let lag_nanos = arrival_nanos - tablet_nanos;

        while self
            .floor_candidates
            .back()
            .is_some_and(|candidate| candidate.lag_nanos >= lag_nanos)
        {
            self.floor_candidates.pop_back();
        }
        self.floor_candidates
            .push_back(LagObservation { arrival, lag_nanos });
        while self.floor_candidates.front().is_some_and(|candidate| {
            arrival.duration_since(candidate.arrival) > LATENCY_FLOOR_WINDOW
        }) {
            self.floor_candidates.pop_front();
        }

        let floor = self
            .floor_candidates
            .front()
            .expect("the current arrival is always a floor candidate")
            .lag_nanos;
        offset_instant(self.origin_arrival, tablet_nanos + floor)
    }
}

const NANOS_PER_MILLI: i128 = 1_000_000;

fn signed_nanos_between(origin: Instant, instant: Instant) -> i128 {
    match instant.checked_duration_since(origin) {
        Some(after) => i128::try_from(after.as_nanos()).expect("elapsed nanoseconds fit in i128"),
        None => -i128::try_from(origin.duration_since(instant).as_nanos())
            .expect("elapsed nanoseconds fit in i128"),
    }
}

fn offset_instant(origin: Instant, nanos: i128) -> Instant {
    let magnitude = Duration::from_nanos(
        u64::try_from(nanos.unsigned_abs()).expect("sample offset fits in u64 nanoseconds"),
    );
    if nanos >= 0 {
        origin + magnitude
    } else {
        origin - magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn burst_arrivals_keep_the_tablet_spacing() {
        let start = Instant::now();
        let mut clock = SampleClock::new(1_000, start + ms(5));

        assert_eq!(clock.sampled_at(1_000, start + ms(5)), start + ms(5));
        // Three samples drawn 4 ms apart arrive together 20 ms later.
        assert_eq!(clock.sampled_at(1_004, start + ms(25)), start + ms(9));
        assert_eq!(clock.sampled_at(1_008, start + ms(25)), start + ms(13));
        assert_eq!(clock.sampled_at(1_012, start + ms(25)), start + ms(17));
    }

    #[test]
    fn a_faster_arrival_lowers_the_floor() {
        let start = Instant::now();
        let mut clock = SampleClock::new(0, start + ms(30));

        assert_eq!(clock.sampled_at(0, start + ms(30)), start + ms(30));
        // This packet travelled 10 ms faster than the first one.
        assert_eq!(clock.sampled_at(10, start + ms(30)), start + ms(30));
        assert_eq!(clock.sampled_at(14, start + ms(45)), start + ms(34));
    }

    #[test]
    fn samples_never_map_after_their_arrival() {
        let start = Instant::now();
        let mut clock = SampleClock::new(500, start);
        let arrivals = [
            (500, 0),
            (504, 9),
            (508, 9),
            (512, 13),
            (516, 30),
            (520, 30),
        ];

        for (tablet_ms, arrived_ms) in arrivals {
            let arrival = start + ms(arrived_ms);
            assert!(clock.sampled_at(tablet_ms, arrival) <= arrival);
        }
    }

    #[test]
    fn the_floor_expires_after_the_window() {
        let start = Instant::now();
        let mut clock = SampleClock::new(0, start);

        assert_eq!(clock.sampled_at(0, start), start);
        // Every later packet is 8 ms late, e.g. after the link changed its power mode.
        let late = start + LATENCY_FLOOR_WINDOW + ms(100);
        let tablet_ms = u64::try_from((LATENCY_FLOOR_WINDOW + ms(92)).as_millis())
            .expect("window fits in u64 milliseconds");
        assert_eq!(clock.sampled_at(tablet_ms, late), late);
    }
}
