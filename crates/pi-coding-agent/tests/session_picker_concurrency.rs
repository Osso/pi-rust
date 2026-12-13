use pi_coding_agent::{
    cli::session_picker::{
        SelectSessionOptions, SelectSessionOutcome, SessionListFuture, SessionListProgress, SessionLoader,
        select_session,
    },
    core::{
        session_manager::SessionInfo,
        settings_manager::{SettingsManager, SettingsManagerCreateOptions},
    },
};
use pi_js_compat::js_json::{JsObject, JsString};
use pi_tui::terminal::{Terminal, TerminalEvent};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
#[derive(Default)]
struct State {
    started: bool,
    stopped: bool,
    keys: usize,
    writes: Vec<JsString>,
}
struct KeyBatch {
    after: Option<&'static str>,
    keys: &'static [&'static str],
}

struct ScriptedTerminal {
    state: Arc<Mutex<State>>,
    batches: VecDeque<KeyBatch>,
}

impl ScriptedTerminal {
    fn new(state: Arc<Mutex<State>>, batches: Vec<KeyBatch>) -> Self {
        Self {
            state,
            batches: batches.into(),
        }
    }
}
impl Terminal for ScriptedTerminal {
    fn start(&mut self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.state.lock().unwrap().started = true;
        Ok(())
    }
    fn stop(&mut self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.state.lock().unwrap().stopped = true;
        Ok(())
    }
    fn drain_input(&mut self, _max_ms: u64, _idle_ms: u64) {}
    fn write(&mut self, text: &JsString) {
        self.state.lock().unwrap().writes.push(text.clone());
    }
    fn columns(&self) -> usize {
        90
    }
    fn rows(&self) -> usize {
        24
    }
    fn kitty_protocol_active(&self) -> bool {
        false
    }
    fn move_by(&mut self, _lines: isize) {}
    fn hide_cursor(&mut self) {}
    fn show_cursor(&mut self) {}
    fn clear_line(&mut self) {}
    fn clear_from_cursor(&mut self) {}
    fn clear_screen(&mut self) {}
    fn set_title(&mut self, _title: &JsString) {}
    fn set_progress(&mut self, _active: bool) {}
    fn poll_events(&mut self) -> Vec<TerminalEvent> {
        let mut state = self.state.lock().unwrap();
        let Some(batch) = self.batches.front() else {
            return Vec::new();
        };
        if let Some(marker) = batch.after
            && !state.writes.iter().any(|text| text.contains(marker))
        {
            return Vec::new();
        }
        let batch = self.batches.pop_front().unwrap();
        state.keys += batch.keys.len();
        batch
            .keys
            .iter()
            .map(|key| TerminalEvent::Input((*key).into()))
            .collect()
    }
}
struct PendingLoader(Arc<AtomicUsize>);
impl SessionLoader for PendingLoader {
    fn load<'a>(
        &'a self,
        progress: Option<SessionListProgress<'a>>,
    ) -> SessionListFuture<'a, Result<Vec<SessionInfo>, JsString>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            if let Some(progress) = progress {
                progress(1, 9);
            }
            std::future::pending().await
        })
    }
}
fn run_picker_probe(scenario: &str) -> std::process::Output {
    let temp = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "picker_probe", "--nocapture"])
        .env("PI_PICKER_PROBE", scenario)
        .env("HOME", temp.path())
        .env("PI_CODING_AGENT_DIR", temp.path().join("agent"))
        .env(
            "PI_PACKAGE_DIR",
            std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"),
        )
        .current_dir(temp.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "picker blocked in {scenario} probe: {}",
                String::from_utf8(output.stderr).unwrap()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    output
}

#[test]
fn pending_current_and_all_loads_do_not_block_picker_escape() {
    let output = run_picker_probe("pending");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("PICKER_CANCELLED_WITH_TWO_PENDING_LOADS")
    );
}

#[test]
fn queued_picker_keys_cannot_act_on_the_previous_scope() {
    let output = run_picker_probe("queued-scope");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("PICKER_SCOPE_KEY_ORDER:ok")
    );
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "private bounded process probe"]
async fn picker_probe() {
    let Ok(scenario) = std::env::var("PI_PICKER_PROBE") else {
        return;
    };
    if scenario == "queued-scope" {
        assert_queued_scope_key_order().await;
        return;
    }
    let settings = SettingsManager::in_memory(
        JsObject::new(),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    );
    let state = Arc::new(Mutex::new(State::default()));
    let terminal = Rc::new(RefCell::new(ScriptedTerminal::new(
        state.clone(),
        vec![
            KeyBatch {
                after: None,
                keys: &["\t"],
            },
            KeyBatch {
                after: Some("Loading 1/9"),
                keys: &["\u{1b}"],
            },
        ],
    )));
    let calls = Arc::new(AtomicUsize::new(0));
    let loader = Arc::new(PendingLoader(calls.clone()));
    let result = select_session(
        loader.clone(),
        loader,
        SelectSessionOptions {
            settings_manager: &settings,
            terminal,
            env: &BTreeMap::new(),
            control_db_path: None,
            archived_sessions_loader: None,
            validate_selection: Arc::new(|path| Ok(path.clone())),
        },
    )
    .await
    .unwrap();
    assert_eq!(result, SelectSessionOutcome::Cancelled);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let state = state.lock().unwrap();
    assert!(state.started && state.stopped);
    assert_eq!(state.keys, 2);
    assert!(
        state.writes.iter().any(|text| text.contains("Loading 1/9")),
        "progress must render while both futures remain pending"
    );
    println!("PICKER_CANCELLED_WITH_TWO_PENDING_LOADS");
}

struct CurrentScopeLoader;
impl SessionLoader for CurrentScopeLoader {
    fn load<'a>(
        &'a self,
        _: Option<SessionListProgress<'a>>,
    ) -> SessionListFuture<'a, Result<Vec<SessionInfo>, JsString>> {
        Box::pin(async {
            Ok(vec![SessionInfo {
                path: "/sessions/current.jsonl".into(),
                id: "current".into(),
                cwd: "/work".into(),
                name: Some("Current scope fixture".into()),
                is_archived: Some(false),
                parent_session_path: None,
                created: 0.0,
                modified: 0.0,
                message_count: 1,
                first_message: "message".into(),
            }])
        })
    }
}

async fn assert_queued_scope_key_order() {
    let mut settings = SettingsManager::in_memory(
        JsObject::new(),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    );
    settings.set_theme(&JsString::from("dark"));
    for (keys, expected, expected_loads) in [
        (&["\t", "\r"][..], SelectSessionOutcome::Cancelled, 1),
        (
            &["\t", "\t", "\t", "\r"][..],
            SelectSessionOutcome::Selected("/sessions/current.jsonl".into()),
            2,
        ),
    ] {
        let state = Arc::new(Mutex::new(State::default()));
        let terminal = Rc::new(RefCell::new(ScriptedTerminal::new(
            state.clone(),
            vec![
                KeyBatch {
                    after: Some("Current scope fixture"),
                    keys,
                },
                KeyBatch {
                    after: None,
                    keys: &["\u{1b}"],
                },
            ],
        )));
        let calls = Arc::new(AtomicUsize::new(0));
        let pending = Arc::new(PendingLoader(calls.clone()));
        let outcome = select_session(
            Arc::new(CurrentScopeLoader),
            pending.clone(),
            SelectSessionOptions {
                settings_manager: &settings,
                terminal,
                env: &BTreeMap::new(),
                control_db_path: None,
                archived_sessions_loader: Some(pending),
                validate_selection: Arc::new(|path| Ok(path.clone())),
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome, expected, "queued keys: {keys:?}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            expected_loads,
            "each queued Tab must switch scope"
        );
    }
    println!("PICKER_SCOPE_KEY_ORDER:ok");
}
