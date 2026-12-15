//! Session-start behavior of the bundled `mcp-servers` extension.

use crate::shared_bundled::{Harness, HarnessOptions, StubFetch};
use crate::shared_extensions as support;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use pi_coding_agent::core::extensions::create_extension_runtime;
use pi_coding_agent::core::extensions::types::{ExtensionEvent, NotifyType, SessionStartEvent, SessionStartReason};

const TOOLS_PAGE: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"af_get_run","description":"Lookup run","inputSchema":{"type":"object","properties":{"run":{"type":"integer"}}}}]}}"#;

struct Session {
    harness: Harness,
    fetch: Arc<StubFetch>,
    _token_dir: tempfile::TempDir,
}

async fn start_session(network_disabled: bool, child: bool) -> Session {
    let token_dir = tempfile::tempdir().unwrap();
    let token_file = token_dir.path().join("atlas.token");
    std::fs::write(&token_file, "synthetic-pat\n").unwrap();
    std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let fetch = Arc::new(StubFetch::new(vec![(200, "OK", TOOLS_PAGE)]));
    let runtime = create_extension_runtime();
    let extension_fetch: Arc<dyn pi_ai::request::Fetch> = fetch.clone();
    let extension = support::extension(&runtime, "/repo", "<first-party:mcp-servers>", move |pi| {
        pi_coding_agent::bundled_extensions::mcp_servers::mcp_servers_extension(pi, Some(extension_fetch))
            .expect("mcp-servers extension")
    })
    .await;
    let settings = serde_json::json!({"mcpServers": {"atlas": {
        "url": "https://gateway.invalid/mcp/",
        "tokenFile": token_file.to_str().unwrap()
    }}});
    let mut options = HarnessOptions::new("/repo");
    options.settings = Some(serde_json::from_value(settings).unwrap());
    if child {
        options.multi_agent_agent_id = Some("agent_1".into());
    }
    let harness = Harness::new(vec![extension], runtime, options).await;
    if network_disabled {
        let settings = harness.context().settings_manager().unwrap().expect("settings manager");
        settings.lock().unwrap().disable_session_network();
    }
    harness
        .runner
        .emit(&mut ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        }))
        .await;
    Session {
        harness,
        fetch,
        _token_dir: token_dir,
    }
}

/// Lets the background discovery task finish.
async fn settle(session: &Session) {
    for _ in 0..200 {
        if !session.harness.ui.notifications().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn ordinary_session_registers_each_remote_tool_with_its_schema() {
    let session = start_session(false, false).await;
    settle(&session).await;
    let tool = session
        .harness
        .runner
        .get_tool_definition("mcp__atlas__af_get_run")
        .expect("registered MCP tool");
    assert_eq!(tool.parameters["properties"]["run"]["type"], "integer");
    let request = &session.fetch.requests.lock().unwrap()[0];
    assert!(
        request
            .headers
            .contains(&("authorization".to_owned(), "Bearer synthetic-pat".to_owned()))
    );
    let (message, kind) = session.harness.ui.last_notification().unwrap();
    assert_eq!(message.to_utf8().unwrap(), "MCP server atlas: 1 tools");
    assert_eq!(kind, Some(NotifyType::Info));
}

#[tokio::test]
async fn network_disabled_and_child_sessions_do_not_contact_servers() {
    for (network_disabled, child) in [(true, false), (false, true)] {
        let session = start_session(network_disabled, child).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(session.fetch.requests.lock().unwrap().is_empty());
        assert!(
            session
                .harness
                .runner
                .get_tool_definition("mcp__atlas__af_get_run")
                .is_none()
        );
    }
}
