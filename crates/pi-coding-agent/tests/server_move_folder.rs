use std::path::{Path, PathBuf};
use std::process::Stdio;

use pi_coding_agent::cli::server_move_folder::{FolderPlan, plan_missing_folder, prepare_folder};
use pi_js_compat::js_json::JsString;
use tokio::process::Command;

async fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::from(pi_js_compat::node_child_process::node_command("git"))
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Move test")
        .env("GIT_AUTHOR_EMAIL", "move-test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Move test")
        .env("GIT_COMMITTER_EMAIL", "move-test@example.invalid")
        .stdin(Stdio::null())
        .output()
        .await
        .expect("start git fixture");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git fixture output is UTF-8")
        .trim()
        .to_owned()
}

fn text(value: &JsString) -> String {
    value.to_utf8_lossy()
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn js_path(path: &Path) -> JsString {
    path_text(path).into()
}

fn target_path(root: &Path, source: &Path) -> PathBuf {
    let source = source.strip_prefix("/").expect("source path is absolute");
    root.join(source)
}

#[tokio::test]
async fn missing_folder_and_unpublished_git_work_follow_the_move_plan() {
    let root = tempfile::tempdir().expect("git test root");
    let missing = root.path().join("scratch/notes");
    assert_eq!(
        plan_missing_folder(&js_path(&missing))
            .await
            .expect("plan missing folder"),
        FolderPlan::Create
    );

    let bare = root.path().join("origin.git");
    let project = root.path().join("project");
    std::fs::create_dir_all(&project).expect("create source repository");
    git(root.path(), &["init", "--bare", "-b", "main", &path_text(&bare)]).await;
    git(&project, &["init", "-b", "main"]).await;
    std::fs::write(project.join("README.md"), "hello\n").expect("write initial file");
    git(&project, &["add", "README.md"]).await;
    git(&project, &["commit", "-m", "Initial commit"]).await;
    git(&project, &["remote", "add", "origin", &path_text(&bare)]).await;
    git(&project, &["push", "-u", "origin", "main"]).await;

    let plan = plan_missing_folder(&js_path(&project))
        .await
        .expect("plan clean repository");
    assert_eq!(
        plan,
        FolderPlan::Clone {
            origin: js_path(&bare),
            branch: "main".into(),
            repo_path: js_path(&project),
        }
    );

    std::fs::write(project.join("README.md"), "changed\n").expect("modify tracked file");
    std::fs::write(project.join("notes.txt"), "draft\n").expect("write untracked file");
    let dirty = plan_missing_folder(&js_path(&project))
        .await
        .expect_err("dirty tree is refused");
    assert_eq!(dirty.code, "unpublished_changes");
    assert!(text(&dirty.message).contains(" M README.md"));
    assert!(text(&dirty.message).contains("?? notes.txt"));

    git(&project, &["add", "README.md", "notes.txt"]).await;
    git(&project, &["commit", "-m", "Local only change"]).await;
    let ahead = plan_missing_folder(&js_path(&project))
        .await
        .expect_err("unpushed commit is refused");
    assert_eq!(ahead.code, "unpublished_changes");
    assert!(text(&ahead.message).contains("Commits not on origin/main:"));
    assert!(text(&ahead.message).contains("Local only change"));

    git(&project, &["push"]).await;
    assert!(matches!(
        plan_missing_folder(&js_path(&project))
            .await
            .expect("plan published repository"),
        FolderPlan::Clone { .. }
    ));
}

#[tokio::test]
async fn clean_repository_and_worktree_are_cloned_to_the_target_root() {
    let target_root_parent = tempfile::tempdir().expect("target root parent");
    let target_root = target_root_parent.path().join("target");
    pi_js_compat::process_env::set("PI_SERVER_MOVE_TARGET_ROOT", &path_text(&target_root));
    if target_root.exists() {
        std::fs::remove_dir_all(&target_root).expect("clear target root");
    }
    std::fs::create_dir_all(&target_root).expect("create target root");

    let root = tempfile::tempdir().expect("git test root");
    let bare = root.path().join("origin.git");
    let project = root.path().join("project");
    let worktree = root.path().join("project-feature");
    std::fs::create_dir_all(&project).expect("create source repository");
    git(root.path(), &["init", "--bare", "-b", "main", &path_text(&bare)]).await;
    git(&project, &["init", "-b", "main"]).await;
    std::fs::write(project.join("README.md"), "main\n").expect("write main file");
    git(&project, &["add", "README.md"]).await;
    git(&project, &["commit", "-m", "Initial commit"]).await;
    git(&project, &["remote", "add", "origin", &path_text(&bare)]).await;
    git(&project, &["push", "-u", "origin", "main"]).await;

    let clone_plan = plan_missing_folder(&js_path(&project)).await.expect("plan main clone");
    assert_eq!(
        prepare_folder(&js_path(&project), &clone_plan)
            .await
            .expect("clone main branch"),
        format!("Cloned {} to {} on branch main.", bare.display(), project.display())
    );
    let target_project = target_path(&target_root, &project);
    assert_eq!(
        git(&target_project, &["rev-parse", "--abbrev-ref", "HEAD"]).await,
        "main"
    );
    assert_eq!(
        std::fs::read_to_string(target_project.join("README.md")).expect("read cloned file"),
        "main\n"
    );

    git(&project, &["worktree", "add", "-b", "feature", &path_text(&worktree)]).await;
    std::fs::write(worktree.join("feature.txt"), "feature\n").expect("write feature file");
    git(&worktree, &["add", "feature.txt"]).await;
    git(&worktree, &["commit", "-m", "Feature branch"]).await;
    git(&worktree, &["push", "-u", "origin", "feature"]).await;
    let worktree_plan = plan_missing_folder(&js_path(&worktree)).await.expect("plan worktree");
    assert_eq!(
        worktree_plan,
        FolderPlan::Worktree {
            origin: js_path(&bare),
            branch: "feature".into(),
            repo_path: js_path(&project),
            worktree_path: js_path(&worktree),
        }
    );
    prepare_folder(&js_path(&worktree), &worktree_plan)
        .await
        .expect("clone repository and add feature worktree");
    let target_worktree = target_path(&target_root, &worktree);
    assert_eq!(
        git(&target_worktree, &["rev-parse", "--abbrev-ref", "HEAD"]).await,
        "feature"
    );
    assert_eq!(
        std::fs::read_to_string(target_worktree.join("feature.txt")).expect("read worktree file"),
        "feature\n"
    );
    assert!(
        git(&target_project, &["worktree", "list"])
            .await
            .contains(&target_worktree.display().to_string())
    );
    std::fs::remove_dir_all(&target_root).expect("remove target root");
}
