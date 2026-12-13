//! Folder planning and preparation for a session move.

use std::path::Path;
use std::process::Stdio;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::node_fs_error;
use tokio::process::Command;

use crate::utils::paths::{node_dirname, node_join};

const LISTED_ITEMS: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderPlan {
    Existing,
    Create,
    Clone {
        origin: JsString,
        branch: JsString,
        repo_path: JsString,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveError {
    pub code: JsString,
    pub message: JsString,
}

impl MoveError {
    pub fn new(code: impl Into<JsString>, message: impl Into<JsString>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

struct GitResult {
    ok: bool,
    stdout: JsString,
    stderr: JsString,
}

async fn git(args: &[JsString]) -> GitResult {
    let output = Command::from(pi_js_compat::node_child_process::node_command("git"))
        .args(args.iter().map(encode_node_utf8))
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .await;
    match output {
        Ok(output) => GitResult {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).trim().into(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().into(),
        },
        Err(error) => GitResult {
            ok: false,
            stdout: JsString::default(),
            stderr: crate::utils::child_process::node_spawn_error_message("spawn", &"git".into(), &error),
        },
    }
}

pub(crate) fn is_directory(path: &JsString) -> bool {
    Path::new(&encode_node_utf8(path)).is_dir()
}

fn listed(title: &str, lines: &[JsString]) -> JsString {
    let mut shown = lines
        .iter()
        .take(LISTED_ITEMS)
        .map(|line| JsString::from("  ") + line)
        .collect::<Vec<_>>();
    if lines.len() > LISTED_ITEMS {
        shown.push(js_format!("  ... and {} more", lines.len() - LISTED_ITEMS));
    }
    js_format!("{}\n{}", title, JsString::join(&shown, "\n"))
}

/// `git -C <dir>` followed by `args`.
fn in_repo(dir: &JsString, args: &[&str]) -> Vec<JsString> {
    let mut argv = vec![JsString::from("-C"), dir.clone()];
    argv.extend(args.iter().map(|arg| JsString::from(*arg)));
    argv
}

fn listed_output(title: JsString, output: &JsString) -> JsString {
    let lines = output.split('\n').collect::<Vec<_>>();
    listed(&title.to_utf8_lossy(), &lines)
}

async fn uncommitted_changes(repo: &JsString) -> Result<Option<JsString>, MoveError> {
    let status = git(&in_repo(repo, &["status", "--porcelain"])).await;
    if !status.ok {
        return Err(MoveError::new(
            "git_failed",
            js_format!("git status failed in {}: {}", repo, status.stderr),
        ));
    }
    Ok((!status.stdout.is_empty())
        .then(|| listed_output(js_format!("Uncommitted changes in {}:", repo), &status.stdout)))
}

async fn unpushed_commits(repo: &JsString, branch: &JsString) -> Result<Option<JsString>, MoveError> {
    let remote_branch = js_format!("refs/remotes/origin/{}", branch);
    let mut pushed_args = in_repo(repo, &["rev-parse", "--verify", "-q"]);
    pushed_args.push(remote_branch.clone());
    if !git(&pushed_args).await.ok {
        return Ok(Some(js_format!("Branch {} is not pushed to origin.", branch)));
    }
    let mut ahead_args = in_repo(repo, &["log", "--format=%h %s"]);
    ahead_args.push(js_format!("{}..HEAD", remote_branch));
    let ahead = git(&ahead_args).await;
    if !ahead.ok {
        return Err(MoveError::new(
            "git_failed",
            js_format!("git log failed in {}: {}", repo, ahead.stderr),
        ));
    }
    Ok((!ahead.stdout.is_empty())
        .then(|| listed_output(js_format!("Commits not on origin/{}:", branch), &ahead.stdout)))
}

/// Refuses a repository whose checkout has changes or commits that are not on origin.
async fn ensure_published(repo_top: &JsString, branch: &JsString) -> Result<(), MoveError> {
    let mut problems = Vec::new();
    problems.extend(uncommitted_changes(repo_top).await?);
    problems.extend(unpushed_commits(repo_top, branch).await?);
    if problems.is_empty() {
        return Ok(());
    }
    let mut paragraphs = vec![js_format!(
        "The target must clone {}, which has work that is not on origin.",
        repo_top
    )];
    paragraphs.extend(problems);
    Err(MoveError::new("unpublished_changes", JsString::join(&paragraphs, "\n")))
}

async fn repo_origin(repo_top: &JsString) -> Result<JsString, MoveError> {
    let origin = git(&in_repo(repo_top, &["remote", "get-url", "origin"])).await;
    if !origin.ok {
        return Err(MoveError::new(
            "no_origin",
            js_format!(
                "{} is a git repository without an origin remote, so the target cannot clone it.",
                repo_top
            ),
        ));
    }
    Ok(origin.stdout)
}

async fn repo_branch(repo_top: &JsString) -> Result<JsString, MoveError> {
    let branch = git(&in_repo(repo_top, &["symbolic-ref", "--short", "-q", "HEAD"]))
        .await
        .stdout;
    if branch.is_empty() {
        return Err(MoveError::new(
            "detached_head",
            js_format!("{} has a detached HEAD: check out a branch first.", repo_top),
        ));
    }
    Ok(branch)
}

/// Plans the target folder, refusing git work that is not present on the source branch's origin.
pub async fn plan_missing_folder(cwd: &JsString) -> Result<FolderPlan, MoveError> {
    if !is_directory(cwd) {
        return Ok(FolderPlan::Create);
    }
    let top = git(&in_repo(cwd, &["rev-parse", "--show-toplevel"])).await;
    if !top.ok {
        return Ok(FolderPlan::Create);
    }
    let repo_top = top.stdout;
    let origin = repo_origin(&repo_top).await?;
    let branch = repo_branch(&repo_top).await?;
    ensure_published(&repo_top, &branch).await?;
    plan_repo_folder(repo_top, origin, branch).await
}

fn unsupported_worktree() -> MoveError {
    MoveError::new(
        "unsupported_worktree",
        "Automatic worktree creation is no longer supported.",
    )
}

async fn plan_repo_folder(repo_top: JsString, origin: JsString, branch: JsString) -> Result<FolderPlan, MoveError> {
    let git_dir = git(&in_repo(&repo_top, &["rev-parse", "--absolute-git-dir"])).await;
    let common_dir = git(&in_repo(
        &repo_top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ))
    .await;
    if !git_dir.ok || !common_dir.ok {
        return Err(MoveError::new(
            "git_failed",
            js_format!("Cannot read the git directory of {}", repo_top),
        ));
    }
    if git_dir.stdout != common_dir.stdout {
        return Err(unsupported_worktree());
    }
    Ok(FolderPlan::Clone {
        origin,
        branch,
        repo_path: repo_top,
    })
}

pub(crate) fn target_folder(path: &JsString) -> JsString {
    pi_js_compat::process_env::get("PI_SERVER_MOVE_TARGET_ROOT")
        .filter(|root| !root.is_empty())
        .map_or_else(|| path.clone(), |root| node_join(root, path))
}

async fn run_git(args: &[JsString]) -> Result<(), MoveError> {
    let result = git(args).await;
    if !result.ok {
        return Err(MoveError::new(
            "folder_failed",
            js_format!("git {} failed: {}", JsString::join(args, " "), result.stderr),
        ));
    }
    Ok(())
}

fn create_directory(path: &JsString) -> Result<(), MoveError> {
    std::fs::create_dir_all(encode_node_utf8(path))
        .map_err(|error| MoveError::new("server_error", node_fs_error(&error, "mkdir", path)))
}

async fn clone_target(
    cwd: &JsString,
    origin: &JsString,
    branch: &JsString,
    repo_path: &JsString,
) -> Result<JsString, MoveError> {
    let repo = target_folder(repo_path);
    create_directory(&node_dirname(&repo))?;
    run_git(&[
        "clone".into(),
        "--branch".into(),
        branch.clone(),
        "--".into(),
        origin.clone(),
        repo,
    ])
    .await?;
    if !is_directory(&target_folder(cwd)) {
        return Err(MoveError::new(
            "folder_failed",
            js_format!("{} is not in the clone.", cwd),
        ));
    }
    Ok(js_format!("Cloned {} to {} on branch {}.", origin, repo_path, branch))
}

/// Carries out a folder plan on the target and returns the user-facing summary.
pub async fn prepare_folder(cwd: &JsString, plan: &FolderPlan) -> Result<JsString, MoveError> {
    match plan {
        FolderPlan::Existing => Ok(js_format!("Uses the existing folder {}.", cwd)),
        FolderPlan::Create => {
            create_directory(&target_folder(cwd))?;
            Ok(js_format!("Created {}; the folder is empty.", cwd))
        }
        FolderPlan::Clone {
            origin,
            branch,
            repo_path,
        } => clone_target(cwd, origin, branch, repo_path).await,
    }
}

pub fn folder_plan_to_frame(plan: &FolderPlan) -> JsValue {
    let mut object = pi_js_compat::js_json::JsObject::new();
    match plan {
        FolderPlan::Existing => {
            object.insert("action".into(), JsValue::String("existing".into()));
        }
        FolderPlan::Create => {
            object.insert("action".into(), JsValue::String("create".into()));
        }
        FolderPlan::Clone {
            origin,
            branch,
            repo_path,
        } => {
            object.insert("action".into(), JsValue::String("clone".into()));
            object.insert("origin".into(), JsValue::String(origin.clone()));
            object.insert("branch".into(), JsValue::String(branch.clone()));
            object.insert("repoPath".into(), JsValue::String(repo_path.clone()));
        }
    }
    JsValue::Object(object)
}

pub fn folder_plan_from_frame(value: Option<&JsValue>) -> Result<FolderPlan, MoveError> {
    let invalid = || MoveError::new("invalid_request", "cwd and a folder plan are required");
    let object = value.and_then(JsValue::as_object).ok_or_else(invalid)?;
    let action = object.get("action").and_then(JsValue::as_string).ok_or_else(invalid)?;
    let text = |key: &str| {
        object
            .get(key)
            .and_then(JsValue::as_string)
            .filter(|value| !value.starts_with("-"))
            .cloned()
            .ok_or_else(invalid)
    };
    match action.to_utf8_lossy().as_str() {
        "existing" => Ok(FolderPlan::Existing),
        "create" => Ok(FolderPlan::Create),
        "clone" => Ok(FolderPlan::Clone {
            origin: text("origin")?,
            branch: text("branch")?,
            repo_path: text("repoPath")?,
        }),
        "worktree" => Err(unsupported_worktree()),
        _ => Err(invalid()),
    }
}
