//! Test-only executable owns the extension call and its real detached runner.
use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use pi_ai::request::BoxFuture;
use pi_coding_agent::bundled_extensions::bwrap::index::{BwrapExtensionOptions, install_bwrap_extension};
use pi_coding_agent::core::detached_bash_runner::{read_detached_bash_payload_env, run_detached_bash_runner};
use pi_coding_agent::core::detached_job_runner::{
    DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
};
use pi_coding_agent::core::extensions::{create_extension_runtime, types::ExtensionContextActions};
use pi_coding_agent::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, MultiAgentStore, MultiAgentStoreOptions, is_active_lifecycle,
};
use pi_coding_agent::core::runtime_process::read_process_identity;
use pi_coding_agent::core::tool_detach_registry::ToolDetachRegistry;
use pi_coding_agent::internal_runner::{DetachedRunnerHost, run_internal_detached_runner};
use pi_js_compat::{js_json, js_json::JsString};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

struct RunnerHost;
impl DetachedRunnerHost for RunnerHost {
    fn run_bash<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move {
            let env = read_detached_bash_payload_env(std::io::stdin()).map_err(|error| error.message().clone())?;
            run_detached_bash_runner(path, &env, None)
                .await
                .map(|_| ())
                .map_err(|error| error.message().clone())
        })
    }
    fn run_pyrun<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async { Err("unexpected pyrun in bwrap bash fixture".into()) })
    }
}

#[path = "../support/custom_harness.rs"]
mod custom_harness;

fn main() {
    if custom_harness::answer_list_request("bwrap_detached_lifecycle") {
        return;
    }
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Some(outcome) = runtime
        .block_on(run_internal_detached_runner(&args, &RunnerHost))
        .unwrap()
    {
        std::process::exit(outcome.exit_code.unwrap_or(0));
    }
    runtime.block_on(full_access_bash_forwards_detached_lifecycle_and_registry());
    runtime.block_on(runner_owned_bash_gets_computer_use_only_while_the_session_flag_is_on());
    runtime.block_on(sandboxed_bash_detaches_and_keeps_its_profile());
}

fn create_controller(root: &Path, store: Arc<MultiAgentStore>) -> Arc<DetachedJobLifecycleController> {
    let control_db_path: JsString = root.join("control.sqlite").to_str().unwrap().into();
    let session_path: JsString = root.join("session.jsonl").to_str().unwrap().into();
    create_session_controller(root, store, control_db_path, session_path)
}

fn create_session_controller(
    root: &Path,
    store: Arc<MultiAgentStore>,
    control_db_path: JsString,
    session_path: JsString,
) -> Arc<DetachedJobLifecycleController> {
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db_path.clone(),
        session_path: session_path.clone(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now: Arc::new(|| "2026-10-25T00:00:00.000Z".into()),
        process_identity: read_process_identity(std::process::id()).unwrap(),
    }));
    Arc::new(DetachedJobLifecycleController::new(
        DetachedJobLifecycleControllerOptions {
            artifact_root: root.to_str().unwrap().into(),
            control_db_path,
            session_path,
            coordinator,
            store,
            owner_session_id: "main".into(),
            owner_agent_id: None,
            write_bash_launch_manifest: None,
        },
    ))
}

async fn full_access_bash_forwards_detached_lifecycle_and_registry() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let lifecycle = create_controller(root.path(), store.clone());
    let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(30.0));
    let runtime = create_extension_runtime();
    let cwd = root.path().to_str().unwrap();
    let extension = support::extension(&runtime, cwd, "<bwrap>", |api| {
        install_bwrap_extension(
            api,
            BwrapExtensionOptions {
                bwrap_command: Some("must-not-run-bwrap".into()),
            },
        )
        .unwrap();
    })
    .await;
    let tool = extension.read().tools["bash"].definition.clone();
    let mut harness = bundled::Harness::new(vec![extension], runtime, bundled::HarnessOptions::new(cwd)).await;
    let detached_registry = registry.clone();
    harness
        .runner
        .bind_core(
            support::actions(),
            ExtensionContextActions {
                get_multi_agent_store: Some(Arc::new(move || Some(store.clone()))),
                get_tool_detach_registry: Some(Arc::new(move || Some(detached_registry.clone()))),
                ..support::context_actions()
            },
            None,
        )
        .unwrap();
    let detached_lifecycle = lifecycle.clone();
    harness
        .runner
        .bind_detached_job_lifecycle(Arc::new(move || Some(detached_lifecycle.clone())));
    let result = (tool.execute)(
        "bwrap-call".into(),
        js_json!({"command":"printf ready; sleep .2; printf done"}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .unwrap();
    let details = result.details.as_ref().expect("detached details");
    let job = details["backgroundJobId"]
        .as_string()
        .expect("full-access override must retain background detachment");
    assert_eq!(read_settled_job_output(root.path(), &lifecycle, job).await, "readydone");
    assert!(!registry.has_running());
    println!("PASS: bwrap full-access detaches, completes, and preserves output without invoking bwrap");
}

/// Waits for detached job `job` to complete and returns its output.
async fn read_settled_job_output(root: &Path, lifecycle: &DetachedJobLifecycleController, job: &JsString) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(agent) = lifecycle.observe(job).unwrap()
            && !is_active_lifecycle(agent.lifecycle)
        {
            assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
            break;
        }
        assert!(Instant::now() < deadline, "detached runner did not settle");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let output_path = root
        .join("detached-jobs/session")
        .join(job.to_utf8().unwrap())
        .join("output.log");
    std::fs::read_to_string(output_path).unwrap()
}

/// QA r138 F1: under `read-only` and `workspace-write` a bash call auto-detaches, and its detached
/// runner runs the payload inside real bwrap with the call's profile: the write outside the
/// workspace fails under both, the workspace write succeeds only under `workspace-write`.
async fn sandboxed_bash_detaches_and_keeps_its_profile() {
    use pi_coding_agent::core::settings_manager::Settings;
    for (profile, expected) in [
        ("read-only", "readyblocked-outsidedone"),
        ("workspace-write", "readyblocked-outsidewrote-insidedone"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let outside = root.path().join("outside.txt");
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        let lifecycle = create_controller(root.path(), store.clone());
        let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(30.0));
        let runtime = create_extension_runtime();
        let cwd = workspace.to_str().unwrap();
        let extension = support::extension(&runtime, cwd, "<bwrap>", |api| {
            install_bwrap_extension(api, BwrapExtensionOptions::default()).unwrap();
        })
        .await;
        let tool = extension.read().tools["bash"].definition.clone();
        let mut options = bundled::HarnessOptions::new(cwd);
        options.settings =
            Some(serde_json::from_value::<Settings>(serde_json::json!({"sandboxProfile": profile})).unwrap());
        let mut harness = bundled::Harness::new(vec![extension], runtime, options).await;
        let detached_registry = registry.clone();
        harness
            .runner
            .bind_core(
                support::actions(),
                ExtensionContextActions {
                    get_multi_agent_store: Some(Arc::new(move || Some(store.clone()))),
                    get_tool_detach_registry: Some(Arc::new(move || Some(detached_registry.clone()))),
                    ..support::context_actions()
                },
                None,
            )
            .unwrap();
        let detached_lifecycle = lifecycle.clone();
        harness
            .runner
            .bind_detached_job_lifecycle(Arc::new(move || Some(detached_lifecycle.clone())));
        // `outside` is in the private `/tmp` of the sandbox: that write must not reach the host.
        let command = format!(
            "printf ready; sleep .3; touch '{}' 2>/dev/null; touch /outside.txt 2>/dev/null || printf blocked-outside; touch inside.txt 2>/dev/null && printf wrote-inside; printf done",
            outside.display()
        );
        let result = (tool.execute)(
            "bwrap-sandboxed-call".into(),
            js_json!({"command": command}),
            None,
            None,
            Some(harness.context()),
        )
        .await
        .unwrap();
        let details = result.details.as_ref().expect("detached details");
        let job = details["backgroundJobId"]
            .as_string()
            .unwrap_or_else(|| panic!("{profile} bash must move to the background: {details:?}"));
        assert_eq!(
            read_settled_job_output(root.path(), &lifecycle, job).await,
            expected,
            "{profile}"
        );
        assert!(!outside.exists(), "{profile} payload wrote outside the workspace");
        assert!(!registry.has_running());
    }
    println!("PASS: read-only and workspace-write bash detach and run the background payload under their profile");
}

/// A runner-owned bash command (the path detachable jobs take) reports `PI_COMPUTER_USE` of its
/// payload, then of its runner (the payload's parent): `1` in both while the session flag is on,
/// absent in both otherwise, even though this process has the variable.
async fn runner_owned_bash_gets_computer_use_only_while_the_session_flag_is_on() {
    use pi_coding_agent::core::session_control_db::write_session_computer_use;
    use pi_coding_agent::core::session_manager::SessionManager;
    pi_js_compat::process_env::set("PI_COMPUTER_USE", "1");
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().to_str().unwrap();
    let control_db_path: JsString = root.path().join("control.sqlite").to_str().unwrap().into();
    let mut manager = SessionManager::create(&cwd.into(), Some(&cwd.into()), None).unwrap();
    manager
        .set_metadata_control_db_path(Some(&control_db_path), Default::default())
        .unwrap();
    let session_path = manager.get_session_file().unwrap().clone();
    let session_id = manager.get_session_id().clone();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let lifecycle = create_session_controller(
        root.path(),
        store.clone(),
        control_db_path.clone(),
        session_path.clone(),
    );
    let runtime = create_extension_runtime();
    let extension = support::extension(&runtime, cwd, "<bwrap>", |api| {
        install_bwrap_extension(
            api,
            BwrapExtensionOptions {
                bwrap_command: Some("must-not-run-bwrap".into()),
            },
        )
        .unwrap();
    })
    .await;
    let tool = extension.read().tools["bash"].definition.clone();
    let mut options = bundled::HarnessOptions::new(cwd);
    options.session_manager = Arc::new(std::sync::Mutex::new(manager));
    let mut harness = bundled::Harness::new(vec![extension], runtime, options).await;
    // A registry makes the call runner-owned; it never auto-detaches within this test.
    let registry = Arc::new(ToolDetachRegistry::with_auto_detach_after_ms(600_000.0));
    harness
        .runner
        .bind_core(
            support::actions(),
            ExtensionContextActions {
                get_multi_agent_store: Some(Arc::new(move || Some(store.clone()))),
                get_tool_detach_registry: Some(Arc::new(move || Some(registry.clone()))),
                ..support::context_actions()
            },
            None,
        )
        .unwrap();
    harness
        .runner
        .bind_detached_job_lifecycle(Arc::new(move || Some(lifecycle.clone())));
    let command = r#"printf '%s:' "${PI_COMPUTER_USE-absent}"; tr '\0' '\n' < /proc/$PPID/environ | grep -c '^PI_COMPUTER_USE=1$'; grep -c internal-detached-bash-runner /proc/$PPID/cmdline"#;
    let mut outputs = Vec::new();
    for enabled in [false, true, false] {
        write_session_computer_use(&control_db_path, session_path.clone(), session_id.clone(), enabled).unwrap();
        let result = (tool.execute)(
            "computer-use-call".into(),
            js_json!({"command": command}),
            None,
            None,
            Some(harness.context()),
        )
        .await
        .unwrap();
        let content = serde_json::to_value(&result.content).unwrap();
        outputs.push(content[0]["text"].as_str().unwrap().trim_end().to_owned());
    }
    // The last line proves the payload's parent is the detached bash runner.
    assert_eq!(outputs, ["absent:0\n1", "1:1\n1", "absent:0\n1"]);
    println!("PASS: runner-owned bash payload and runner get PI_COMPUTER_USE only while the session flag is on");
}

// Shared support is compiled once per integration target.
#[path = "../support/bundled.rs"]
pub mod shared_bundled;
#[path = "../support/extensions.rs"]
pub mod shared_extensions;
