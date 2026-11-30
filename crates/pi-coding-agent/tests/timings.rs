#[path = "support/env_probe.rs"]
mod env_probe;

use std::ffi::OsString;

use pi_coding_agent::core::timings::{TimingLabel, print_timings, reset_timings, time};
use regex::Regex;

fn probe_stderr(timing: Option<&str>) -> String {
    let env: Vec<(&str, OsString)> = timing
        .map(|value| vec![("PI_TIMING", OsString::from(value))])
        .unwrap_or_default();
    let output = env_probe::run_probe("timings_probe_child", &env);
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn prints_each_namespace_in_first_use_order_with_totals_when_enabled() {
    let stderr = probe_stderr(Some("1"));
    let pattern = Regex::new(concat!(
        r"^\n--- Startup Timings: extensions ---\n  ext-load: (\d+)ms\n  TOTAL: (\d+)ms\n-{35}\n\n",
        r"\n--- Startup Timings: main ---\n  first: (\d+)ms\n  second: (\d+)ms\n  TOTAL: (\d+)ms\n-{29}\n\n$",
    ))
    .unwrap();
    let captures = pattern
        .captures(&stderr)
        .unwrap_or_else(|| panic!("unexpected timing output: {stderr:?}"));
    let value = |index: usize| captures[index].parse::<i64>().unwrap();
    assert_eq!(value(1), value(2));
    assert!(value(4) >= 20, "second label measures the sleep since the first");
    assert_eq!(value(3) + value(4), value(5));
}

#[test]
fn prints_nothing_unless_pi_timing_is_exactly_1() {
    assert_eq!(probe_stderr(None), "");
    assert_eq!(probe_stderr(Some("true")), "");
}

#[test]
#[ignore = "child process probe"]
fn timings_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    // An explicit reset keeps `ext-load` non-negative: implicit first use reads the
    // clock twice (like frozen `time`), and a millisecond tick between the reads
    // yields -1, which the printer drops.
    reset_timings(TimingLabel::Extensions);
    time(&"ext-load".into(), TimingLabel::Extensions);
    reset_timings(TimingLabel::Main);
    time(&"first".into(), TimingLabel::Main);
    std::thread::sleep(std::time::Duration::from_millis(25));
    time(&"second".into(), TimingLabel::Main);
    print_timings();
}

/// Frozen sdk.ts records `resourceLoader.reload` after building the default resource loader.
#[test]
fn sdk_default_resource_loader_reload_is_timed() {
    let directory = tempfile::tempdir().unwrap();
    let env = [
        ("PI_TIMING", OsString::from("1")),
        ("HOME", directory.path().as_os_str().to_owned()),
        ("PI_OFFLINE", OsString::from("1")),
    ];
    let output = env_probe::run_probe("sdk_timing_probe_child", &env);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        Regex::new(r"\n  resourceLoader\.reload: \d+ms\n")
            .unwrap()
            .is_match(&stderr),
        "{stderr:?}"
    );
}

#[test]
#[ignore = "child process probe"]
fn sdk_timing_probe_child() {
    use pi_coding_agent::core::auth_storage::AuthStorage;
    use pi_coding_agent::core::model_registry::ModelRegistry;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json::JsString;
    if !env_probe::in_probe() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let result = create_agent_session(CreateAgentSessionOptions {
            cwd: Some(cwd.clone()),
            agent_dir: Some(cwd.clone()),
            model_registry: Some(ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap()),
            session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
            ..Default::default()
        })
        .await
        .expect("session");
        result.session.dispose();
    });
    print_timings();
}
