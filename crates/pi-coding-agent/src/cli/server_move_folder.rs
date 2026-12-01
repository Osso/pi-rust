//! Folder planning and preparation for a session move.

use std::path::Path;
use std::process::Stdio;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::node_fs_error;
use tokio::process::Command;

use crate::utils::paths::{node_basename, node_dirname, node_join};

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
    Worktree {
        origin: JsString,
        branch: JsString,
        repo_path: JsString,
        worktree_path: JsString,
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

async fn unpublished_work(repo: &JsString, branch: &JsString) -> Result<Vec<JsString>, MoveError> {
    let status_args = [
        JsString::from("-C"),
        repo.clone(),
        "status".into(),
        "--porcelain".into(),
    ];
    let status = git(&status_args).await;
    if !status.ok {
        return Err(MoveError::new(
            "git_failed",
            js_format!("git status failed in {}: {}", repo, status.stderr),
        ));
    }
    let mut problems = Vec::new();
    if !status.stdout.is_empty() {
        let lines = status.stdout.split('\n').collect::<Vec<_>>();
        problems.push(listed(
            &js_format!("Uncommitted changes in {}:", repo).to_utf8_lossy(),
            &lines,
        ));
    }
    let remote_branch = js_format!("refs/remotes/origin/{}", branch);
    let pushed_args = [
        JsString::from("-C"),
        repo.clone(),
        "rev-parse".into(),
        "--verify".into(),
        "-q".into(),
        remote_branch.clone(),
    ];
    if !git(&pushed_args).await.ok {
        problems.push(js_format!("Branch {} is not pushed to origin.", branch));
        return Ok(problems);
    }
    let range = js_format!("{}..HEAD", remote_branch);
    let ahead_args = [
        JsString::from("-C"),
        repo.clone(),
        "log".into(),
        "--format=%h %s".into(),
        range,
    ];
    let ahead = git(&ahead_args).await;
    if !ahead.ok {
        return Err(MoveError::new(
            "git_failed",
            js_format!("git log failed in {}: {}", repo, ahead.stderr),
        ));
    }
    if !ahead.stdout.is_empty() {
        let lines = ahead.stdout.split('\n').collect::<Vec<_>>();
        problems.push(listed(
            &js_format!("Commits not on origin/{}:", branch).to_utf8_lossy(),
            &lines,
        ));
    }
    Ok(problems)
}

/// Plans the target folder, refusing git work that is not present on the source branch's origin.
pub async fn plan_missing_folder(cwd: &JsString) -> Result<FolderPlan, MoveError> {
    if !is_directory(cwd) {
        return Ok(FolderPlan::Create);
    }
    let top_args = [
        JsString::from("-C"),
        cwd.clone(),
        "rev-parse".into(),
        "--show-toplevel".into(),
    ];
    let top = git(&top_args).await;
    if !top.ok {
        return Ok(FolderPlan::Create);
    }
    let repo_top = top.stdout;
    let origin_args = [
        JsString::from("-C"),
        repo_top.clone(),
        "remote".into(),
        "get-url".into(),
        "origin".into(),
    ];
    let origin = git(&origin_args).await;
    if !origin.ok {
        return Err(MoveError::new(
            "no_origin",
            js_format!(
                "{} is a git repository without an origin remote, so the target cannot clone it.",
                repo_top
            ),
        ));
    }
    let branch_args = [
        JsString::from("-C"),
        repo_top.clone(),
        "symbolic-ref".into(),
        "--short".into(),
        "-q".into(),
        "HEAD".into(),
    ];
    let branch = git(&branch_args).await.stdout;
    if branch.is_empty() {
        return Err(MoveError::new(
            "detached_head",
            js_format!("{} has a detached HEAD: check out a branch first.", repo_top),
        ));
    }
    let problems = unpublished_work(&repo_top, &branch).await?;
    if !problems.is_empty() {
        let mut paragraphs = vec![js_format!(
            "The target must clone {}, which has work that is not on origin.",
            repo_top
        )];
        paragraphs.extend(problems);
        return Err(MoveError::new("unpublished_changes", JsString::join(&paragraphs, "\n")));
    }
    let git_dir = git(&[
        "-C".into(),
        repo_top.clone(),
        "rev-parse".into(),
        "--absolute-git-dir".into(),
    ])
    .await;
    let common_dir = git(&[
        "-C".into(),
        repo_top.clone(),
        "rev-parse".into(),
        "--path-format=absolute".into(),
        "--git-common-dir".into(),
    ])
    .await;
    if !git_dir.ok || !common_dir.ok {
        return Err(MoveError::new(
            "git_failed",
            js_format!("Cannot read the git directory of {}", repo_top),
        ));
    }
    if git_dir.stdout == common_dir.stdout {
        return Ok(FolderPlan::Clone {
            origin: origin.stdout,
            branch,
            repo_path: repo_top,
        });
    }
    if node_basename(&common_dir.stdout) != ".git" {
        return Err(MoveError::new(
            "bare_repository",
            js_format!("The worktree {} belongs to a bare repository.", repo_top),
        ));
    }
    Ok(FolderPlan::Worktree {
        origin: origin.stdout,
        branch,
        repo_path: node_dirname(&common_dir.stdout),
        worktree_path: repo_top,
    })
}

pub(crate) fn target_folder(path: &JsString) -> JsString {
    pi_js_compat::process_env::get("PI_SERVER_MOVE_TARGET_ROOT")
        .filter(|root| !root.is_empty())
        .map(|root| node_join(root, path))
        .unwrap_or_else(|| path.clone())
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

/// Carries out a folder plan on the target and returns the user-facing summary.
pub async fn prepare_folder(cwd: &JsString, plan: &FolderPlan) -> Result<JsString, MoveError> {
    let folder = target_folder(cwd);
    match plan {
        FolderPlan::Existing => Ok(js_format!("Uses the existing folder {}.", cwd)),
        FolderPlan::Create => {
            create_directory(&folder)?;
            Ok(js_format!("Created {}; the folder is empty.", cwd))
        }
        FolderPlan::Clone {
            origin,
            branch,
            repo_path,
        } => {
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
            if !is_directory(&folder) {
                return Err(MoveError::new(
                    "folder_failed",
                    js_format!("{} is not in the clone.", cwd),
                ));
            }
            Ok(js_format!("Cloned {} to {} on branch {}.", origin, repo_path, branch))
        }
        FolderPlan::Worktree {
            origin,
            branch,
            repo_path,
            worktree_path,
        } => {
            let repo = target_folder(repo_path);
            if Path::new(&encode_node_utf8(&repo)).exists() {
                run_git(&["-C".into(), repo.clone(), "fetch".into(), "origin".into()]).await?;
            } else {
                create_directory(&node_dirname(&repo))?;
                run_git(&["clone".into(), "--".into(), origin.clone(), repo.clone()]).await?;
            }
            let worktree = target_folder(worktree_path);
            create_directory(&node_dirname(&worktree))?;
            run_git(&[
                "-C".into(),
                repo.clone(),
                "worktree".into(),
                "add".into(),
                worktree,
                branch.clone(),
            ])
            .await?;
            if !is_directory(&folder) {
                return Err(MoveError::new(
                    "folder_failed",
                    js_format!("{} is not in the worktree.", cwd),
                ));
            }
            Ok(js_format!(
                "Added the worktree {} on branch {} to {}.",
                worktree_path,
                branch,
                repo_path
            ))
        }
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
        FolderPlan::Worktree {
            origin,
            branch,
            repo_path,
            worktree_path,
        } => {
            object.insert("action".into(), JsValue::String("worktree".into()));
            object.insert("origin".into(), JsValue::String(origin.clone()));
            object.insert("branch".into(), JsValue::String(branch.clone()));
            object.insert("repoPath".into(), JsValue::String(repo_path.clone()));
            object.insert("worktreePath".into(), JsValue::String(worktree_path.clone()));
        }
    }
    JsValue::Object(object)
}

pub fn folder_plan_from_frame(value: Option<&JsValue>) -> Option<FolderPlan> {
    let object = value?.as_object()?;
    let action = object.get("action")?.as_string()?;
    let text = |key: &str| {
        object
            .get(key)
            .and_then(JsValue::as_string)
            .filter(|value| !value.starts_with("-"))
            .cloned()
    };
    match action.to_utf8_lossy().as_str() {
        "existing" => Some(FolderPlan::Existing),
        "create" => Some(FolderPlan::Create),
        "clone" => Some(FolderPlan::Clone {
            origin: text("origin")?,
            branch: text("branch")?,
            repo_path: text("repoPath")?,
        }),
        "worktree" => Some(FolderPlan::Worktree {
            origin: text("origin")?,
            branch: text("branch")?,
            repo_path: text("repoPath")?,
            worktree_path: text("worktreePath")?,
        }),
        _ => None,
    }
}
