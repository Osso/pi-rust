#[path = "support/env_probe.rs"]
mod env_probe;
#[path = "support/agent_session_fixture.rs"]
mod fixture;

use pi_agent_core::harness::types::ThinkingLevel;

#[test]
fn session_updates_code_index_tools_when_executable_availability_changes() {
    let temp = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/usr/bin/git", temp.path().join("git")).unwrap();
    env_probe::run_probe(
        "session_code_index_reload_probe",
        &[
            ("PATH", temp.path().as_os_str().to_owned()),
            ("HOME", temp.path().as_os_str().to_owned()),
            ("PI_CODING_AGENT_STATE_DIR", temp.path().join("state").into_os_string()),
            ("PI_OFFLINE", "1".into()),
        ],
    );
}

const CODE_INDEX_TOOL_NAMES: [&str; 3] = ["outline", "symbol", "references"];

fn assert_code_index_tool_names(names: &[String], expected: bool, stage: &str) {
    for name in CODE_INDEX_TOOL_NAMES {
        assert_eq!(
            names.iter().any(|registered| registered == name),
            expected,
            "{stage}: {name}"
        );
    }
}

#[tokio::test]
#[ignore = "controlled PATH probe"]
async fn session_code_index_reload_probe() {
    use std::os::unix::fs::PermissionsExt;

    if !env_probe::in_probe() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let session = fixture::fixture(root.path(), ThinkingLevel::Off).await.session;
    let executable = std::path::PathBuf::from(std::env::var_os("PATH").expect("controlled PATH")).join("code-index");

    let initial_tools: Vec<_> = session.get_all_tools().into_iter().map(|tool| tool.name).collect();
    assert_code_index_tool_names(&initial_tools, false, "initial registry");
    assert_code_index_tool_names(&session.get_active_tool_names(), false, "initial active tools");

    std::fs::write(&executable, "unused executable fixture").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    session.reload(None).await.unwrap();

    let available_tools: Vec<_> = session.get_all_tools().into_iter().map(|tool| tool.name).collect();
    let initially_active = session.get_active_tool_names();
    assert_code_index_tool_names(&available_tools, true, "registry after install");
    assert_code_index_tool_names(&initially_active, true, "active tools after install");

    let disabled_tools: Vec<_> = initially_active
        .iter()
        .filter(|name| !CODE_INDEX_TOOL_NAMES.contains(&name.as_str()))
        .cloned()
        .collect();
    session.set_active_tools_by_name(&disabled_tools).unwrap();
    session.reload(None).await.unwrap();
    assert_code_index_tool_names(&session.get_active_tool_names(), false, "disabled tools after reload");

    session.set_active_tools_by_name(&initially_active).unwrap();
    std::fs::remove_file(&executable).unwrap();
    session.reload(None).await.unwrap();
    let unavailable_tools: Vec<_> = session.get_all_tools().into_iter().map(|tool| tool.name).collect();
    assert_code_index_tool_names(&unavailable_tools, false, "registry after removal");
    assert_code_index_tool_names(&session.get_active_tool_names(), false, "active tools after removal");
}

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
