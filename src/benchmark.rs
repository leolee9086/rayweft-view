//! Frame intervals measured at presentation submission, including swapchain pacing.
pub mod selection;
use std::time::{Duration, Instant};
/// 仅在独立验收模式计量。私有提交量不是物理驻留量，更不代表 GPU 显存。
#[cfg(windows)]
pub fn memory() {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&counters) as u32;
    counters.cb = size;
    // SAFETY: 当前进程伪句柄无需关闭；EX 的前缀与基础结构一致，cb 包含扩展字段。
    if unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            std::ptr::from_mut(&mut counters).cast(),
            size,
        )
    } != 0
    {
        println!(
            "private_bytes={} working_set={} peak_working_set={}",
            counters.PrivateUsage, counters.WorkingSetSize, counters.PeakWorkingSetSize
        );
    }
}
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
