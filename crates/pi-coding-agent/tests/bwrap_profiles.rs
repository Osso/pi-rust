//! Real bubblewrap profile boundaries for sandboxed bash.
use pi_coding_agent::bundled_extensions::bwrap::backend::{
    create_sandboxed_bash_operations, resolve_bwrap_sandbox_profile,
};
use pi_coding_agent::core::permissions::presets::SandboxProfileName;
use pi_coding_agent::core::tools::bash::BashExecOptions;
use std::path::Path;
use std::sync::Arc;

struct Folders {
    _root: tempfile::TempDir,
    workspace: std::path::PathBuf,
    outside: std::path::PathBuf,
}

fn folders() -> Folders {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    Folders {
        _root: root,
        workspace,
        outside,
    }
}

async fn run_sandboxed(profile: SandboxProfileName, cwd: &Path, command: &str) -> Option<f64> {
    let operations = create_sandboxed_bash_operations("bwrap".into(), resolve_bwrap_sandbox_profile(profile), None);
    operations
        .exec(
            &command.into(),
            &cwd.to_str().unwrap().into(),
            BashExecOptions {
                on_data: Arc::new(|_| Ok(())),
                signal: None,
                timeout: None,
                env: None,
                detach: None,
            },
        )
        .await
        .unwrap()
        .exit_code
}

#[tokio::test]
async fn read_only_profile_blocks_workspace_writes() {
    let folders = folders();
    let code = run_sandboxed(SandboxProfileName::ReadOnly, &folders.workspace, "touch inside.txt").await;
    assert_ne!(code, Some(0.0));
    assert!(!folders.workspace.join("inside.txt").exists());
}

#[tokio::test]
async fn workspace_write_profile_writes_only_inside_the_workspace() {
    let folders = folders();
    let inside = run_sandboxed(
        SandboxProfileName::WorkspaceWrite,
        &folders.workspace,
        "touch inside.txt",
    )
    .await;
    assert_eq!(inside, Some(0.0));
    assert!(folders.workspace.join("inside.txt").exists());

    let target = folders.outside.join("outside.txt");
    let command = format!("touch '{}'", target.display());
    let outside = run_sandboxed(SandboxProfileName::WorkspaceWrite, &folders.workspace, &command).await;
    assert_ne!(outside, Some(0.0));
    assert!(!target.exists());
}

#[tokio::test]
async fn writes_outside_the_mounts_fail_instead_of_vanishing() {
    let folders = folders();
    let target = folders.outside.join("new").join("lost.txt");
    let command = format!(
        "mkdir -p '{0}' && touch '{1}'",
        target.parent().unwrap().display(),
        target.display()
    );
    let code = run_sandboxed(SandboxProfileName::WorkspaceWrite, &folders.workspace, &command).await;
    assert_ne!(code, Some(0.0), "write outside the mounts must fail");
    assert!(!target.exists());
}

#[tokio::test]
async fn sandbox_home_and_tmp_stay_writable() {
    let folders = folders();
    let command = "touch \"$HOME/probe\" && mkdir -p \"$HOME/.cache/x\" && touch /tmp/probe";
    for profile in [SandboxProfileName::ReadOnly, SandboxProfileName::WorkspaceWrite] {
        let code = run_sandboxed(profile, &folders.workspace, command).await;
        assert_eq!(code, Some(0.0), "{profile:?}");
    }
}
