use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_coding_agent::core::tool_detach_registry::{DEFAULT_AUTO_DETACH_AFTER_MS, ToolDetachHandle, ToolDetachRegistry};

struct RecordingHandle {
    name: &'static str,
    detached: AtomicBool,
    succeed: bool,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl RecordingHandle {
    fn new(name: &'static str, succeed: bool, log: &Arc<Mutex<Vec<&'static str>>>) -> Arc<Self> {
        Arc::new(Self {
            name,
            detached: AtomicBool::new(false),
            succeed,
            log: Arc::clone(log),
        })
    }
}

impl ToolDetachHandle for RecordingHandle {
    fn detach(&self) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
        self.detached.store(true, Ordering::SeqCst);
        self.log.lock().unwrap().push(self.name);
        Ok(self.succeed)
    }
}

// Frozen tool-detach-registry.ts:35-37: snapshot all, preserve insertion order,
// and never stop after a failed or successful detach result.
#[test]
fn detaches_every_handle_in_order_without_unregistering_it() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let log = Arc::new(Mutex::new(Vec::new()));
    let subscriptions: Vec<_> = [("first", false), ("second", true), ("third", true)]
        .into_iter()
        .map(|(name, succeed)| registry.register(RecordingHandle::new(name, succeed, &log)))
        .collect();
    registry.detach_all().expect("fixture detach callback");
    assert_eq!(*log.lock().unwrap(), vec!["first", "second", "third"]);
    assert!(registry.has_running());
    drop(subscriptions);
    registry.detach_all().expect("fixture detach callback");
    assert_eq!(*log.lock().unwrap(), vec!["first", "second", "third"]);
}

#[test]
fn default_auto_detach_matches_the_source() {
    assert_eq!(DEFAULT_AUTO_DETACH_AFTER_MS, 600_000);
}

#[test]
fn reports_running_handles_and_unregisters_them() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let log = Arc::new(Mutex::new(Vec::new()));
    let handle = RecordingHandle::new("a", true, &log);

    assert!(!registry.has_running());
    let subscription = registry.register(handle.clone());
    assert!(registry.has_running());

    drop(subscription);
    assert!(!registry.has_running());
    assert!(!handle.detached.load(Ordering::SeqCst));
}

#[test]
fn detaches_the_most_recently_registered_running_handle() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = RecordingHandle::new("first", false, &log);
    let second = RecordingHandle::new("second", true, &log);
    let third = RecordingHandle::new("third", true, &log);
    let _first = registry.register(first.clone());
    let _second = registry.register(second.clone());
    let _third = registry.register(third.clone());

    assert!(registry.detach_running().expect("fixture detach callback"));

    assert_eq!(*log.lock().unwrap(), vec!["third"]);
    assert!(!first.detached.load(Ordering::SeqCst));
    assert!(!second.detached.load(Ordering::SeqCst));
    assert!(third.detached.load(Ordering::SeqCst));
}

#[test]
fn detach_running_reports_when_no_handle_accepts_detachment() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let log = Arc::new(Mutex::new(Vec::new()));
    let _first = registry.register(RecordingHandle::new("first", false, &log));
    let _second = registry.register(RecordingHandle::new("second", false, &log));

    assert!(!registry.detach_running().expect("fixture detach callback"));
    assert_eq!(*log.lock().unwrap(), vec!["second", "first"]);
}

#[test]
fn detach_running_without_handles_is_false() {
    let registry = Arc::new(ToolDetachRegistry::new());
    assert!(!registry.detach_running().expect("fixture detach callback"));
}

#[tokio::test]
async fn auto_detaches_still_registered_handles_after_the_timeout() {
    let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(20.0));
    let log = Arc::new(Mutex::new(Vec::new()));
    let handle = RecordingHandle::new("timed", true, &log);
    let _subscription = registry.register(handle.clone());

    tokio::time::sleep(Duration::from_millis(80)).await;

    assert!(handle.detached.load(Ordering::SeqCst));
    assert_eq!(*log.lock().unwrap(), vec!["timed"]);
}

#[tokio::test]
async fn auto_detach_skips_handles_unregistered_before_the_timeout() {
    let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(20.0));
    let log = Arc::new(Mutex::new(Vec::new()));
    let handle = RecordingHandle::new("released", true, &log);
    let subscription = registry.register(handle.clone());

    drop(subscription);
    tokio::time::sleep(Duration::from_millis(80)).await;

    assert!(!handle.detached.load(Ordering::SeqCst));
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn every_registration_gets_its_own_timer() {
    let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(20.0));
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = RecordingHandle::new("first", true, &log);
    let second = RecordingHandle::new("second", true, &log);
    let _first = registry.register(first.clone());
    let _second = registry.register(second.clone());

    tokio::time::sleep(Duration::from_millis(80)).await;

    assert!(first.detached.load(Ordering::SeqCst));
    assert!(second.detached.load(Ordering::SeqCst));
}

use pi_coding_agent::core::tool_detach_registry::DetachSubscription;
use pi_js_compat::{
    abort::AbortReason,
    callback_error::CallbackError,
    js_json as json,
    js_json::JsString,
    node_error::{NativeErrorClass, NativeNodeError},
};

struct ActionHandle(Box<dyn Fn() -> Result<bool, CallbackError> + Send + Sync>);
impl ToolDetachHandle for ActionHandle {
    fn detach(&self) -> Result<bool, CallbackError> {
        (self.0)()
    }
}

fn branded_error() -> CallbackError {
    NativeNodeError::from_constructor(NativeErrorClass::TypeError, JsString::from_utf16(vec![0xd800]))
        .with_property("code", json!("E_DETACH"))
        .into()
}

#[test]
fn callback_errors_preserve_rejections_and_stop_both_iterations() {
    for reason in [
        branded_error(),
        CallbackError::from_rejection(AbortReason::Value(json!(null))),
        CallbackError::from_rejection(AbortReason::Value(json!({"message": "failed", "retry": false}))),
    ] {
        let registry = Arc::new(ToolDetachRegistry::new());
        let log = Arc::new(Mutex::new(Vec::new()));
        let _first = registry.register(RecordingHandle::new("first", false, &log));
        let failure_log = log.clone();
        let failure = reason.clone();
        let _failure = registry.register(Arc::new(ActionHandle(Box::new(move || {
            failure_log.lock().unwrap().push("failure");
            Err(failure.clone())
        }))));
        let _last = registry.register(RecordingHandle::new("last", false, &log));
        assert_eq!(registry.detach_all().unwrap_err(), reason);
        assert_eq!(*log.lock().unwrap(), ["first", "failure"]);
        log.lock().unwrap().clear();
        assert_eq!(registry.detach_running().unwrap_err(), reason);
        assert_eq!(*log.lock().unwrap(), ["last", "failure"]);
        assert!(registry.has_running());
    }
}

#[test]
fn duplicate_handle_has_one_membership_and_either_subscription_removes_it() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let log = Arc::new(Mutex::new(Vec::new()));
    let same = RecordingHandle::new("same", false, &log);
    let first = registry.register(same.clone());
    let second = registry.register(same);
    registry.detach_all().unwrap();
    assert_eq!(*log.lock().unwrap(), ["same"]);
    second.unregister();
    assert!(!registry.has_running());
    first.unregister();
    assert!(!registry.detach_running().unwrap());
    assert_eq!(*log.lock().unwrap(), ["same"]);
}

fn timer_handle() -> (Arc<ActionHandle>, std::sync::mpsc::Receiver<&'static str>) {
    let (send, receive) = std::sync::mpsc::channel();
    (
        Arc::new(ActionHandle(Box::new(move || {
            send.send("detached").unwrap();
            Ok(true)
        }))),
        receive,
    )
}

#[test]
fn subscription_keeps_registry_alive_after_original_owner_drops() {
    let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(20.0));
    let (handle, receive) = timer_handle();
    let subscription = registry.register(handle);
    drop(registry);
    assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), "detached");
    drop(subscription);
}

#[test]
fn registry_accepts_binary64_timer_delays() {
    for delay in [
        -3.0,
        0.0,
        0.25,
        1.75,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        2_147_483_648.0,
    ] {
        let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(delay));
        let (handle, receive) = timer_handle();
        let _subscription = registry.register(handle);
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(2)).unwrap(),
            "detached",
            "delay {delay}"
        );
    }
}

#[test]
fn callbacks_mutate_membership_without_changing_current_snapshot() {
    for newest_first in [false, true] {
        let registry = Arc::new(ToolDetachRegistry::new());
        let log = Arc::new(Mutex::new(Vec::new()));
        let peer = RecordingHandle::new("peer", false, &log);
        let subscriptions = Arc::new(Mutex::new(Vec::<DetachSubscription>::new()));
        let weak_subscriptions = Arc::downgrade(&subscriptions);
        let weak_registry = Arc::downgrade(&registry);
        let mutation_log = log.clone();
        let mutation = Arc::new(ActionHandle(Box::new(move || {
            mutation_log.lock().unwrap().push("mutation");
            let subscriptions = weak_subscriptions.upgrade().unwrap();
            let mut subscriptions = subscriptions.lock().unwrap();
            subscriptions[0].unregister();
            subscriptions.push(weak_registry.upgrade().unwrap().register(RecordingHandle::new(
                "new",
                false,
                &mutation_log,
            )));
            Ok(false)
        })));
        let mutation_subscription = if newest_first {
            subscriptions.lock().unwrap().push(registry.register(peer));
            registry.register(mutation)
        } else {
            let subscription = registry.register(mutation);
            subscriptions.lock().unwrap().push(registry.register(peer));
            subscription
        };
        if newest_first {
            assert!(!registry.detach_running().unwrap());
        } else {
            registry.detach_all().unwrap();
        }
        assert_eq!(*log.lock().unwrap(), ["mutation", "peer"]);
        mutation_subscription.unregister();
        registry.detach_all().unwrap();
        assert_eq!(*log.lock().unwrap(), ["mutation", "peer", "new"]);
    }
}

fn detach_process_probe(name: &str) -> std::process::Output {
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("tool_detach_registry::{name}"),
            "--ignored",
            "--nocapture",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{name} did not exit");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn default_active_timer_does_not_prevent_process_exit() {
    let output = detach_process_probe("active_detach_timer_probe");
    assert_eq!(output.status.code(), Some(0));
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("active timer retained")
    );
}

#[test]
#[ignore = "private process probe"]
fn active_detach_timer_probe() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let (handle, _receive) = timer_handle();
    let subscription = registry.register(handle);
    assert!(registry.has_running());
    std::mem::forget(subscription);
    println!("active timer retained");
}

#[test]
fn timer_callback_rejection_exits_with_original_throw() {
    let output = detach_process_probe("timer_rejection_probe");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("original rejection retained")
    );
}

#[test]
#[ignore = "private process probe"]
fn timer_rejection_probe() {
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    pi_coding_agent::utils::uncaught::set_process_crash_handler(Some(Arc::new(|payload| {
        if payload.downcast_ref::<CallbackError>() == Some(&branded_error()) {
            println!("original rejection retained");
        }
    })));
    let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(1.0));
    let _subscription = registry.register(Arc::new(ActionHandle(Box::new(|| Err(branded_error())))));
    std::thread::sleep(Duration::from_secs(5));
    panic!("timer callback did not throw");
}
