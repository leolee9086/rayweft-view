//! Frame intervals measured at presentation submission, including swapchain pacing.
use std::time::{Duration, Instant};
#[derive(Default)]
pub struct OrbitRun {
    start: Option<Instant>,
    last: Option<Instant>,
    intervals: Vec<Duration>,
}
impl OrbitRun {
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let start = *self.start.get_or_insert(now);
        if let Some(last) = self.last.replace(now) {
            self.intervals.push(now - last);
        }
        let elapsed = now - start;
        if elapsed < Duration::from_secs(30) {
            return false;
        }
        self.intervals.sort_unstable();
        let n = self.intervals.len();
        let ms = |p: usize| self.intervals[(n * p).div_ceil(100) - 1].as_secs_f64() * 1000.;
        println!(
            "orbit_seconds={:.3} frames={n} fps={:.2} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
            elapsed.as_secs_f64(),
            n as f64 / elapsed.as_secs_f64(),
            ms(50),
            ms(95),
            ms(99)
        );
        true
    }
}
