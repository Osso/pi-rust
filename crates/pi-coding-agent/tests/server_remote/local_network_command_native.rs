//! Local network, browser use and WARP access administration is local only: a client connected through the hub link is refused
//! before any session lookup or control DB write.

use super::grant_command_native::{Fixture, failure};
use super::*;

#[tokio::test]
async fn session_flag_commands_refuse_hub_link_clients() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_state_dir(),
        root.path().display().to_string(),
    )]);
    let fixture = Fixture::new(true, None);
    for request in [
        json!({"type":"set_local_network","sessionId":"s1","enabled":true}),
        json!({"type":"list_local_network"}),
        json!({"type":"set_browser_use","sessionId":"s1","enabled":true}),
        json!({"type":"list_browser_use"}),
        json!({"type":"set_warp_access","sessionId":"s1","enabled":true}),
        json!({"type":"list_warp_access"}),
    ] {
        let command = request["type"].as_str().unwrap().to_owned();
        assert_eq!(
            fixture.request(request).await,
            failure(
                &command,
                "not_allowed",
                &format!("{command} requires a local connection")
            )
        );
    }
    let state_entries = std::fs::read_dir(root.path()).unwrap().count();
    assert_eq!(state_entries, 0, "no control DB access");
}
