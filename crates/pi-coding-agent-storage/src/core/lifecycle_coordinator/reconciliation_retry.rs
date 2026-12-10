use super::*;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
const DEAD_DETACHED_RECONCILIATION_RETRY_DELAY_MS: u64 = 250;

type RetryTimers = HashMap<JsString, Arc<()>>;

fn retry_timers() -> &'static Mutex<RetryTimers> {
    static TIMERS: OnceLock<Mutex<RetryTimers>> = OnceLock::new();
    TIMERS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn schedule_dead_detached_reconciliation_retry(
    control_db_path: &JsString,
    artifact_root: Option<&JsString>,
) {
    let mut timers = retry_timers().lock().expect("retry timers mutex");
    if timers.contains_key(control_db_path) {
        return;
    }
    let timer = Arc::new(());
    timers.insert(control_db_path.clone(), timer.clone());
    drop(timers);
    let path = control_db_path.clone();
    let artifact_root = artifact_root.cloned();
    let retry = move || run_dead_detached_reconciliation_retry(path, artifact_root, timer);
    #[cfg(not(test))]
    std::thread::spawn(retry);
    #[cfg(test)]
    tests::spawn_retry(retry);
}

fn run_dead_detached_reconciliation_retry(path: JsString, artifact_root: Option<JsString>, timer: Arc<()>) {
    std::thread::sleep(Duration::from_millis(DEAD_DETACHED_RECONCILIATION_RETRY_DELAY_MS));
    let mut timers = retry_timers().lock().expect("retry timers mutex");
    let is_pending = timers.get(&path).is_some_and(|pending| Arc::ptr_eq(pending, &timer));
    if !is_pending {
        return;
    }
    timers.remove(&path);
    drop(timers);
    if let Err(error) = LifecycleCoordinator::reconcile_dead_detached_runtimes(
        &path,
        &iso_time::now_iso_string(),
        artifact_root.as_ref(),
    ) {
        if let Some(native) = error.native_error() {
            crate::utils::uncaught::throw_native_uncaught(native.clone());
        }
        crate::utils::uncaught::throw_uncaught("Error", error.message().clone());
    }
}

pub(super) fn clear_dead_detached_reconciliation_retry(control_db_path: &JsString) {
    retry_timers()
        .lock()
        .expect("retry timers mutex")
        .remove(control_db_path);
}
