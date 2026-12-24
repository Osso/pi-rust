//! Names the work that keeps the server thread from answering other clients.
//!
//! The daemon runs every client, timer and worker request on one thread, so one long poll delays them all.

use std::fmt::Display;
use std::future::Future;
use std::time::{Duration, Instant};

const STALL: Duration = Duration::from_millis(200);

/// Runs `future` and logs each of its polls that holds the thread for longer than [`STALL`].
pub(super) async fn watch_polls<F: Future>(work: impl Display, future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| watch_call(&work, || future.as_mut().poll(context))).await
}

/// Runs `call` and logs it when it holds the thread for longer than [`STALL`].
pub(super) fn watch_call<T>(work: impl Display, call: impl FnOnce() -> T) -> T {
    let usage = ThreadUsage::read();
    let started = Instant::now();
    let result = call();
    if let Some(report) = report_stall(work, started.elapsed(), usage) {
        eprintln!("pi server: {report}");
    }
    result
}

fn report_stall(work: impl Display, held: Duration, before: Option<ThreadUsage>) -> Option<String> {
    (held > STALL).then(|| {
        let usage = describe_usage(before, ThreadUsage::read());
        format!("{work} held the server thread for {} ms{usage}", held.as_millis())
    })
}

/// CPU time tells computation from waiting; major page faults tell swap from a lock.
struct ThreadUsage {
    cpu: Duration,
    major_faults: i64,
}

impl ThreadUsage {
    #[cfg(target_os = "linux")]
    fn read() -> Option<Self> {
        use nix::sys::resource::{UsageWho, getrusage};
        use nix::sys::time::TimeValLike;
        let usage = getrusage(UsageWho::RUSAGE_THREAD).ok()?;
        let cpu = usage.user_time() + usage.system_time();
        Some(Self {
            cpu: Duration::from_micros(cpu.num_microseconds().unsigned_abs()),
            major_faults: usage.major_page_faults(),
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn read() -> Option<Self> {
        None
    }
}

fn describe_usage(before: Option<ThreadUsage>, after: Option<ThreadUsage>) -> String {
    let (Some(before), Some(after)) = (before, after) else {
        return String::new();
    };
    format!(
        " (CPU {} ms, {} major page faults)",
        after.cpu.saturating_sub(before.cpu).as_millis(),
        after.major_faults - before.major_faults
    )
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn reports_only_long_work_and_tells_waiting_from_computation() {
        let before = ThreadUsage::read();
        assert_eq!(report_stall("hello", STALL, before), None);

        let before = ThreadUsage::read();
        std::thread::sleep(Duration::from_millis(50));
        let report = report_stall("list_sessions", Duration::from_millis(472), before).unwrap();
        let (work, usage) = report.split_once(" (CPU ").unwrap();
        assert_eq!(work, "list_sessions held the server thread for 472 ms");
        let cpu: u64 = usage.split_once(" ms, ").unwrap().0.parse().unwrap();
        assert!(cpu < 50, "sleeping used no CPU: {report}");
    }
}
