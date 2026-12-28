//! Names the work that keeps the server thread from answering other clients.
//!
//! The daemon runs every client, timer and worker request on one thread, so one long poll delays them all.

use crate::core::session_control_db::take_longest_connection_wait;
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
    take_longest_connection_wait();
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
        let connection_wait = describe_connection_wait();
        format!(
            "{work} held the server thread for {} ms{usage}{connection_wait}",
            held.as_millis()
        )
    })
}

/// Another thread of this process can hold the shared control database connection.
fn describe_connection_wait() -> String {
    let Some(wait) = take_longest_connection_wait() else {
        return String::new();
    };
    let holder = wait
        .holder
        .map_or_else(|| "an unknown caller".to_owned(), ToString::to_string);
    format!(
        ", waited {} ms for the control database connection held by {holder}",
        wait.waited.as_millis()
    )
}

/// CPU time tells computation from waiting. The other values tell what the thread waited for:
/// a free CPU, swap (major page faults) or disk. For any other wait, the number of sleeps tells more:
/// SQLite sleeps again and again (about 37 times in 2.7 s) while another connection holds the write
/// lock; a mutex or a disk flush of data that another thread wrote takes only a few sleeps.
struct ThreadUsage {
    cpu: Duration,
    cpu_wait: Option<Duration>,
    sleeps: i64,
    blocks_read: i64,
    blocks_written: i64,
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
            cpu_wait: read_cpu_wait(),
            sleeps: usage.voluntary_context_switches(),
            blocks_read: usage.block_reads(),
            blocks_written: usage.block_writes(),
            major_faults: usage.major_page_faults(),
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn read() -> Option<Self> {
        None
    }
}

/// Total time this thread was ready to run but had no CPU. A kernel without scheduler statistics has no such file.
#[cfg(target_os = "linux")]
fn read_cpu_wait() -> Option<Duration> {
    let schedstat = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    let nanos = schedstat.split_whitespace().nth(1)?.parse().ok()?;
    Some(Duration::from_nanos(nanos))
}

fn describe_usage(before: Option<ThreadUsage>, after: Option<ThreadUsage>) -> String {
    let (Some(before), Some(after)) = (before, after) else {
        return String::new();
    };
    let cpu_wait = match (before.cpu_wait, after.cpu_wait) {
        (Some(before), Some(after)) => format!("{} ms", after.saturating_sub(before).as_millis()),
        _ => "unknown".to_owned(),
    };
    format!(
        " (CPU {} ms, waited for a free CPU {cpu_wait}, {} sleeps, {} major page faults, {} disk blocks read, {} written)",
        after.cpu.saturating_sub(before.cpu).as_millis(),
        after.sleeps - before.sleeps,
        after.major_faults - before.major_faults,
        after.blocks_read - before.blocks_read,
        after.blocks_written - before.blocks_written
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

    #[test]
    fn tells_a_wait_for_a_cpu_and_for_disk_from_a_lock() {
        let before = ThreadUsage {
            cpu: Duration::from_millis(10),
            cpu_wait: Some(Duration::from_millis(100)),
            sleeps: 3,
            blocks_read: 8,
            blocks_written: 100,
            major_faults: 1,
        };
        let after = ThreadUsage {
            cpu: Duration::from_millis(15),
            cpu_wait: Some(Duration::from_millis(350)),
            sleeps: 40,
            blocks_read: 24,
            blocks_written: 148,
            major_faults: 1,
        };
        assert_eq!(
            describe_usage(Some(before), Some(after)),
            " (CPU 5 ms, waited for a free CPU 250 ms, 37 sleeps, 0 major page faults, 16 disk blocks read, 48 written)"
        );
    }

    #[test]
    fn a_thread_that_shares_its_cpu_reports_the_wait() {
        use nix::sched::{CpuSet, sched_getaffinity, sched_setaffinity};
        use nix::unistd::Pid;
        let allowed = sched_getaffinity(Pid::from_raw(0)).unwrap();
        let cpu = (0..CpuSet::count()).find(|cpu| allowed.is_set(*cpu).unwrap()).unwrap();
        let mut one_cpu = CpuSet::new();
        one_cpu.set(cpu).unwrap();
        let spin = move || {
            sched_setaffinity(Pid::from_raw(0), &one_cpu).unwrap();
            let before = read_cpu_wait().unwrap();
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(300) {}
            read_cpu_wait().unwrap() - before
        };
        let other = std::thread::spawn(spin);
        let waited = std::thread::spawn(spin).join().unwrap() + other.join().unwrap();
        assert!(waited > Duration::from_millis(50), "waited {waited:?}");
    }
}
