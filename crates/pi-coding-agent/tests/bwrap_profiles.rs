//! Real bubblewrap profile boundaries for sandboxed bash.
use pi_coding_agent::bundled_extensions::bwrap::backend::{
    BwrapInvocationOptions, BwrapSandboxProfile, build_bwrap_invocation, create_sandboxed_bash_operations,
    resolve_bwrap_sandbox_profile,
};
use pi_coding_agent::core::permissions::presets::SandboxProfileName;
use pi_coding_agent::core::tools::bash::BashExecOptions;
use pi_js_compat::js_json::encode_node_utf8;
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
    // Not under the temp dir: the sandbox's private /tmp is scratch space, and TMPDIR may be /tmp.
    let command = "mkdir -p /pi-bwrap-outside-probe/new && touch /pi-bwrap-outside-probe/new/lost.txt";
    let code = run_sandboxed(SandboxProfileName::WorkspaceWrite, &folders.workspace, command).await;
    assert_ne!(code, Some(0.0), "write outside the mounts must fail");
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

const GIT: &str = "git -c user.name=t -c user.email=t@t -c init.defaultBranch=master";

fn git_repo_with_worktree(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let main = root.join("repo");
    let worktree = root.join("worktrees").join("repo-feat");
    std::fs::create_dir_all(&main).unwrap();
    let script = format!(
        "{GIT} init -q && touch a && {GIT} add a && {GIT} commit -qm init && {GIT} worktree add -q -b feat '{}'",
        worktree.display()
    );
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(&main)
        .status()
        .unwrap();
    assert!(status.success());
    (main, worktree)
}

#[tokio::test]
async fn workspace_write_commits_from_a_git_worktree() {
    let folders = folders();
    let (main, worktree) = git_repo_with_worktree(&folders.outside);
    let command = format!("touch b && {GIT} add b && {GIT} commit -qm feat");
    let code = run_sandboxed(SandboxProfileName::WorkspaceWrite, &worktree, &command).await;
    assert_eq!(code, Some(0.0));
    let log = std::process::Command::new("git")
        .args(["log", "-1", "--format=%s", "feat"])
        .current_dir(&main)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "feat");
}

/// Only the cwd is mounted, so from a subdirectory the rest of the work tree is invisible. git must not
/// see the repository there, or `git add -A` records every file outside the mount as deleted.
#[tokio::test]
async fn git_from_a_subdirectory_never_commits_unmounted_files_as_deleted() {
    let folders = folders();
    let (main, _worktree) = git_repo_with_worktree(&folders.outside);
    let subdirectory = main.join("sub");
    std::fs::create_dir(&subdirectory).unwrap();
    let command = format!("touch b && {GIT} add -A && {GIT} commit -qm sub");
    run_sandboxed(SandboxProfileName::WorkspaceWrite, &subdirectory, &command).await;
    let tree = std::process::Command::new("git")
        .args(["ls-tree", "-r", "--name-only", "HEAD"])
        .current_dir(&main)
        .output()
        .unwrap();
    let files = String::from_utf8_lossy(&tree.stdout);
    assert!(files.lines().any(|file| file == "a"), "HEAD lost a: {files}");
}

#[tokio::test]
async fn read_only_reads_git_status_in_a_worktree_but_cannot_commit() {
    let folders = folders();
    let (_main, worktree) = git_repo_with_worktree(&folders.outside);
    let status = run_sandboxed(SandboxProfileName::ReadOnly, &worktree, "git status --porcelain").await;
    assert_eq!(status, Some(0.0));
    let commit = run_sandboxed(
        SandboxProfileName::ReadOnly,
        &worktree,
        &format!("{GIT} commit -qm x --allow-empty"),
    )
    .await;
    assert_ne!(commit, Some(0.0));
}

#[test]
fn workspace_write_creates_worktrees_under_home_worktrees() {
    let folders = folders();
    let (main, _worktree) = git_repo_with_worktree(&folders.outside);
    let home = folders.outside.join("home");
    let target = home.join(".worktrees").join("repo-new");
    std::fs::create_dir_all(home.join(".worktrees")).unwrap();
    let invocation = build_bwrap_invocation(&BwrapInvocationOptions {
        bwrap_command: "bwrap".into(),
        command: vec![
            "sh".into(),
            "-c".into(),
            format!("{GIT} worktree add -q -b new '{}'", target.display()).into(),
        ],
        cwd: main.to_str().unwrap().into(),
        env: None,
        extra_read_only_paths: None,
        home_dir: Some(home.to_str().unwrap().into()),
        profile: BwrapSandboxProfile(SandboxProfileName::WorkspaceWrite),
    })
    .unwrap();
    let output = std::process::Command::new(encode_node_utf8(&invocation.command))
        .args(invocation.argv.iter().map(encode_node_utf8))
        .env_clear()
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(target.join("a").exists());
}
