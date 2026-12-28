use std::time::{Duration, Instant};
/// Use a 10 ms tick while the stream geometry is unavailable.
pub fn block_period(frames: usize, hz: u32) -> Duration {
    if hz == 0 || frames == 0 {
        return Duration::from_millis(10);
    }
    let ns = frames as u128 * 1_000_000_000 / u128::from(hz);
    Duration::from_nanos(ns.clamp(1, u128::from(u64::MAX)) as u64)
}

/// Utilization is wall time divided by the block budget, including preemption.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timing {
    pub blocks: u64,
    pub skipped: u64,
    pub overruns: u64,
    pub late_by: Duration,
    pub max_late_by: Duration,
    pub processing: Duration,
    pub max_processing: Duration,
    pub utilization: f64,
}

/// Absolute schedule. Skip elapsed ticks after a stall to avoid replaying stale work.
pub struct Cadence {
    period: Duration,
    due: Instant,
    timing: Timing,
}
impl Cadence {
    pub fn new(start: Instant, period: Duration) -> Self {
        let period = period.clamp(Duration::from_nanos(1), Duration::from_secs(86400));
        Self {
            period,
            due: start + period,
            timing: Timing::default(),
        }
    }
    pub fn wait(&self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }
    pub fn complete(&mut self, started: Instant, elapsed: Duration) {
        let delay = started.saturating_duration_since(self.due);
        let t = &mut self.timing;
        t.blocks = t.blocks.saturating_add(1);
        t.late_by = delay;
        t.max_late_by = t.max_late_by.max(delay);
        t.processing = elapsed;
        t.max_processing = t.max_processing.max(elapsed);
        t.utilization = elapsed.as_secs_f64() / self.period.as_secs_f64();
        if elapsed > self.period {
            t.overruns = t.overruns.saturating_add(1);
        }
        let late = delay.saturating_add(elapsed);
        if late >= self.period {
            let skipped = late.as_nanos() / self.period.as_nanos();
            t.skipped = t
                .skipped
                .saturating_add(u64::try_from(skipped).unwrap_or(u64::MAX));
            let remainder = (late.as_nanos() % self.period.as_nanos()) as u64;
            self.due = started + elapsed + (self.period - Duration::from_nanos(remainder));
        } else {
            self.due += self.period;
        }
    }
    pub fn timing(&self) -> Timing {
        self.timing
    }
}
