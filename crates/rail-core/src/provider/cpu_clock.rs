//! A stopwatch for the budget tests that counts only the CPU time the calling thread used.
//! Time spent waiting for a CPU is not counted, so a limit holds while other tests run
//! beside this one (#253). What is timed must run on the calling thread.

use std::time::Duration;

use rustix::time::{ClockId, clock_gettime};

/// The calling thread's CPU time when the clock was started.
pub(crate) struct CpuClock(Duration);

impl CpuClock {
    pub(crate) fn start() -> Self {
        Self(thread_cpu_time())
    }

    /// The CPU time the calling thread has used since `start`.
    pub(crate) fn elapsed(&self) -> Duration {
        thread_cpu_time().saturating_sub(self.0)
    }
}

fn thread_cpu_time() -> Duration {
    let now = clock_gettime(ClockId::ThreadCPUTime);
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or_default(),
        u32::try_from(now.tv_nsec).unwrap_or_default(),
    )
}

#[test]
fn waiting_is_not_counted_and_work_is() {
    let idle = CpuClock::start();
    std::thread::sleep(Duration::from_millis(200));
    let waited = idle.elapsed();
    assert!(waited < Duration::from_millis(100), "{waited:?}");

    let busy = CpuClock::start();
    let wall = std::time::Instant::now();
    let mut sum = 0u64;
    while wall.elapsed() < Duration::from_millis(50) || busy.elapsed().is_zero() {
        sum = std::hint::black_box(sum.wrapping_add(1));
    }
    assert!(
        !busy.elapsed().is_zero(),
        "{sum} additions used no CPU time"
    );
}
