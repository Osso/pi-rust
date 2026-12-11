//! `PI_COMPUTER_USE` in real tool processes: `1` only while the session's computer use flag is
//! on, absent otherwise even when the test process itself has the variable, with and without a
//! bwrap sandbox. The flag is read at each spawn, so a toggle changes the next call.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use pi_coding_agent::bundled_extensions::bwrap::index::{BwrapExtensionOptions, install_bwrap_extension};
use pi_coding_agent::bundled_extensions::pyrun::index::{PyrunExtensionOptions, install_pyrun_extension};
use pi_coding_agent::core::extensions::types::ToolDefinition;
use pi_coding_agent::core::extensions::{ExtensionApi, create_extension_runtime};
use pi_coding_agent::core::session_control_db::write_session_computer_use;
use pi_coding_agent::core::session_manager::{SessionManager, SharedSessionManager};
use pi_coding_agent::core::settings_manager::Settings;
use pi_js_compat::js_json::JsString;
use std::sync::{Arc, Mutex};

const PROFILES: [&str; 2] = ["full-access", "workspace-write"];

struct FlaggedSession {
    _root: tempfile::TempDir,
    workspace: String,
    control_db: JsString,
    session_manager: SharedSessionManager,
}

impl FlaggedSession {
    /// A persisted session with its metadata in a fresh control DB, computer use off.
    fn new() -> Self {
        // An inherited value must never reach a tool process.
        pi_js_compat::process_env::set("PI_COMPUTER_USE", "1");
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace = workspace.to_str().unwrap().to_owned();
        let sessions: JsString = root.path().join("sessions").to_str().unwrap().into();
        let control_db: JsString = root.path().join("control.sqlite").to_str().unwrap().into();
        let mut manager = SessionManager::create(&workspace.as_str().into(), Some(&sessions), None).unwrap();
        manager
            .set_metadata_control_db_path(Some(&control_db), Default::default())
            .unwrap();
        Self {
            _root: root,
            workspace,
            control_db,
            session_manager: Arc::new(Mutex::new(manager)),
        }
    }

    fn set_computer_use(&self, enabled: bool) {
        let manager = self.session_manager.lock().unwrap();
        let session_file = manager.get_session_file().unwrap().clone();
        write_session_computer_use(
            &self.control_db,
            session_file,
            manager.get_session_id().clone(),
            enabled,
        )
        .unwrap();
    }

    async fn harness(
        &self,
        profile: &str,
        install: impl FnOnce(&ExtensionApi) + Send + 'static,
    ) -> (ToolDefinition, bundled::Harness) {
        let runtime = create_extension_runtime();
        let extension = support::extension(&runtime, &self.workspace, "<computer-use-test>", install).await;
        let tool_name = {
            let extension = extension.read();
            ["bash", "pyrun_eval"]
                .into_iter()
                .find(|name| extension.tools.contains_key(*name))
                .expect("a tool under test")
        };
        let tool = extension.read().tools[tool_name].definition.clone();
        let mut options = bundled::HarnessOptions::new(&self.workspace);
        options.session_manager = Arc::clone(&self.session_manager);
        options.settings =
            Some(serde_json::from_value::<Settings>(serde_json::json!({"sandboxProfile": profile})).unwrap());
        (tool, bundled::Harness::new(vec![extension], runtime, options).await)
    }
}

/// The last line of the tool's text output (Pyrun output starts with the evaluated code).
async fn run_tool(tool: &ToolDefinition, harness: &bundled::Harness, params: serde_json::Value) -> String {
    let result = (tool.execute)("call".into(), params.into(), None, None, Some(harness.context()))
        .await
        .unwrap();
    let content = serde_json::to_value(&result.content).unwrap();
    let text = content[0]["text"].as_str().unwrap();
    text.trim_end().lines().last().unwrap_or_default().to_owned()
}

#[tokio::test]
async fn bash_tool_gets_computer_use_only_while_the_session_flag_is_on() {
    for profile in PROFILES {
        let session = FlaggedSession::new();
        let (tool, harness) = session
            .harness(profile, |api| {
                install_bwrap_extension(api, BwrapExtensionOptions::default()).unwrap();
            })
            .await;
        let probe = serde_json::json!({"command": "printf '%s' \"${PI_COMPUTER_USE-absent}\""});
        assert_eq!(
            run_tool(&tool, &harness, probe.clone()).await,
            "absent",
            "{profile}: off"
        );
        session.set_computer_use(true);
        assert_eq!(run_tool(&tool, &harness, probe.clone()).await, "1", "{profile}: on");
        session.set_computer_use(false);
        assert_eq!(run_tool(&tool, &harness, probe).await, "absent", "{profile}: off again");
    }
}

#[tokio::test]
async fn pyrun_gets_computer_use_only_while_the_session_flag_is_on() {
    for profile in PROFILES {
        let session = FlaggedSession::new();
        let (tool, harness) = session
            .harness(profile, |api| {
                install_pyrun_extension(api, PyrunExtensionOptions::default()).unwrap();
            })
            .await;
        // A named session: a toggle must not reuse the Python started with the old environment.
        let probe = serde_json::json!({
            "code": "import os\nprint(os.environ.get('PI_COMPUTER_USE', 'absent'), ctx.get('runner', 'new'))\nctx['runner'] = 'reused'",
            "session_id": "probe",
        });
        let first = run_tool(&tool, &harness, probe.clone()).await;
        assert_eq!(first, "absent new", "{profile}: off");
        session.set_computer_use(true);
        let enabled = run_tool(&tool, &harness, probe.clone()).await;
        assert_eq!(enabled, "1 new", "{profile}: on, in a new runner");
        session.set_computer_use(false);
        let disabled = run_tool(&tool, &harness, probe).await;
        assert_eq!(
            disabled, "absent reused",
            "{profile}: off again, back in the first runner"
        );
    }
}
