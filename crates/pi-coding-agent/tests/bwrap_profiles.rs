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
    let operations =
        create_sandboxed_bash_operations("bwrap".into(), resolve_bwrap_sandbox_profile(profile, false), None);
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

/// G1 (user decision 2026-12-11): git later runs hooks and config commands outside the sandbox, so
/// workspace-write cannot change `.git/hooks` or `.git/config`, from the repository root or from a
/// worktree (whose hooks and config are in the common dir). Normal files and commits still work.
#[tokio::test]
async fn workspace_write_keeps_git_hooks_and_config_read_only() {
    let folders = folders();
    let (main, worktree) = git_repo_with_worktree(&folders.outside);
    std::fs::create_dir_all(main.join(".git/hooks")).unwrap();
    let config = std::fs::read_to_string(main.join(".git/config")).unwrap();
    for cwd in [&main, &worktree] {
        for command in [
            format!("echo 'exit 0' > '{}'", main.join(".git/hooks/pre-commit").display()),
            format!("echo '[core]' >> '{}'", main.join(".git/config").display()),
        ] {
            let code = run_sandboxed(SandboxProfileName::WorkspaceWrite, cwd, &command).await;
            assert_ne!(code, Some(0.0), "{command} from {}", cwd.display());
        }
        let commit = format!("echo x > b && {GIT} add b && {GIT} commit -qm b");
        let code = run_sandboxed(SandboxProfileName::WorkspaceWrite, cwd, &commit).await;
        assert_eq!(code, Some(0.0), "commit from {}", cwd.display());
    }
    assert!(!main.join(".git/hooks/pre-commit").exists());
    assert_eq!(std::fs::read_to_string(main.join(".git/config")).unwrap(), config);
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
        profile: BwrapSandboxProfile {
            filesystem: SandboxProfileName::WorkspaceWrite,
            network_disabled: false,
        },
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

/// Prints the routing table, then the result of a TCP connect to a listener in this test process's
/// network namespace (`ok` or the errno name) and to a TEST-NET-1 address. The listener makes the
/// probe independent of whether the host itself has a network.
fn network_probe(listener_port: u16) -> String {
    format!(
        "cat /proc/net/route; python3 -c \"import socket, errno\nfor address in [('127.0.0.1', {listener_port}), ('192.0.2.1', 53)]:\n    try:\n        socket.create_connection(address, 1).close()\n        print('connect', address[1], 'ok')\n    except OSError as error:\n        print('connect', address[1], errno.errorcode.get(error.errno, error.errno))\""
    )
}

/// Runs the network probe through the bash tool the bwrap extension registers, in a session with
/// `profile` and, when `network_disabled`, the `networkAccess: "disabled"` restriction.
async fn run_bash_tool_probe(profile: &str, network_disabled: bool, cwd: &Path, listener_port: u16) -> String {
    use crate::shared_bundled as bundled;
    use crate::shared_extensions as support;
    use pi_coding_agent::bundled_extensions::bwrap::index::{BwrapExtensionOptions, install_bwrap_extension};
    use pi_coding_agent::core::{extensions::create_extension_runtime, settings_manager::Settings};
    let cwd = cwd.to_str().unwrap();
    let runtime = create_extension_runtime();
    let extension = support::extension(&runtime, cwd, "<bwrap-test>", |api| {
        install_bwrap_extension(api, BwrapExtensionOptions::default()).unwrap()
    })
    .await;
    let mut options = bundled::HarnessOptions::new(cwd);
    options.settings =
        Some(serde_json::from_value::<Settings>(serde_json::json!({"sandboxProfile": profile})).unwrap());
    let tool = extension.read().tools["bash"].definition.clone();
    let harness = bundled::Harness::new(vec![extension], runtime, options).await;
    let context = harness.context();
    if network_disabled {
        let settings = context.settings_manager().unwrap().unwrap();
        settings.lock().unwrap().disable_session_network();
    }
    let result = (tool.execute)(
        "call".into(),
        serde_json::json!({"command": network_probe(listener_port)}).into(),
        None,
        None,
        Some(context),
    )
    .await
    .unwrap();
    serde_json::to_value(&result.content).unwrap()[0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A real process started by the bash tool of a network-disabled session has no routes, cannot
/// reach a listener in the Pi process's network namespace, and its connect to an outside address
/// fails with ENETUNREACH, under both a full-access session (sandboxed with workspace-write rules)
/// and a restricted profile. Without the restriction the same tool reaches the listener.
#[tokio::test]
async fn network_disabled_session_bash_tool_runs_without_network() {
    let folders = folders();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    for profile in ["full-access", "workspace-write"] {
        let output = run_bash_tool_probe(profile, true, &folders.workspace, port).await;
        let routes: Vec<&str> = output.lines().take_while(|line| !line.starts_with("connect")).collect();
        assert_eq!(routes.len(), 1, "{profile}: only the header remains: {output}");
        assert!(routes[0].starts_with("Iface"), "{profile}: {output}");
        assert!(
            output.contains(&format!("connect {port} ECONNREFUSED")),
            "{profile}: {output}"
        );
        assert!(output.contains("connect 53 ENETUNREACH"), "{profile}: {output}");
    }
    for profile in ["full-access", "workspace-write"] {
        let output = run_bash_tool_probe(profile, false, &folders.workspace, port).await;
        assert!(output.contains(&format!("connect {port} ok")), "{profile}: {output}");
    }
}

/// Evaluates `code` in the named Pyrun session `probe` through the registered `pyrun_eval` tool.
async fn evaluate_pyrun(
    tool: &pi_coding_agent::core::extensions::types::ToolDefinition,
    context: pi_coding_agent::core::extensions::ExtensionContext,
    code: &str,
) -> String {
    let result = (tool.execute)(
        "call".into(),
        serde_json::json!({"code": code, "session_id": "probe"}).into(),
        None,
        None,
        Some(context),
    )
    .await
    .unwrap();
    serde_json::to_string(&result.content).unwrap()
}

/// A full-access session that turns network access off gets a different Pyrun runner: the named
/// context from the networked runner is gone, the Pi bridge is off and a listener in the Pi
/// process's network namespace is unreachable.
#[tokio::test]
async fn network_disabled_session_pyrun_runs_sandboxed_without_bridge_or_network() {
    use crate::shared_bundled as bundled;
    use crate::shared_extensions as support;
    use pi_coding_agent::bundled_extensions::pyrun::index::{PyrunExtensionOptions, install_pyrun_extension};
    use pi_coding_agent::core::{extensions::create_extension_runtime, settings_manager::Settings};
    let folders = folders();
    let cwd = folders.workspace.to_str().unwrap();
    let runtime = create_extension_runtime();
    let extension = support::extension(&runtime, cwd, "<pyrun-test>", |api| {
        install_pyrun_extension(api, PyrunExtensionOptions::default()).unwrap()
    })
    .await;
    let mut options = bundled::HarnessOptions::new(cwd);
    options.settings = Some(Settings::default());
    let tool = extension.read().tools["pyrun_eval"].definition.clone();
    let harness = bundled::Harness::new(vec![extension], runtime, options).await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let probe = format!(
        "print('marker', ctx.get('marker'))\nprint('bridge', globals().get('pi') is not None)\nimport socket, errno\ntry:\n    socket.create_connection(('127.0.0.1', {port}), 1).close()\n    print('listener ok')\nexcept OSError as error:\n    print('listener', errno.errorcode.get(error.errno, error.errno))"
    );

    let enabled = evaluate_pyrun(
        &tool,
        harness.context(),
        &format!("ctx['marker'] = 'networked'\n{probe}"),
    )
    .await;
    assert!(enabled.contains("marker networked"), "{enabled}");
    assert!(enabled.contains("bridge True"), "{enabled}");
    assert!(enabled.contains("listener ok"), "{enabled}");

    let context = harness.context();
    context
        .settings_manager()
        .unwrap()
        .unwrap()
        .lock()
        .unwrap()
        .disable_session_network();
    let disabled = evaluate_pyrun(&tool, context, &probe).await;
    assert!(disabled.contains("marker None"), "networked runner reused: {disabled}");
    assert!(disabled.contains("bridge False"), "{disabled}");
    assert!(disabled.contains("listener ECONNREFUSED"), "{disabled}");
}
