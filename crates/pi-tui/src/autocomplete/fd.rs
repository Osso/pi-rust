//! Runs `fd` for fuzzy file search: argument building, process execution with abort, and output parsing.

use super::*;

pub(super) async fn walk_directory_with_fd(
    base_dir: &JsString,
    project_dir: &JsString,
    fd_path: &JsString,
    query: &JsString,
    max_results: usize,
    signal: Option<&AbortSignal>,
) -> Vec<FdEntry> {
    let scope = relative_project_scope(project_dir, base_dir).unwrap_or_default();
    let in_project = !scope.is_empty() && !scope.starts_with("..");
    let fd_root = if in_project { project_dir } else { base_dir };
    let args = build_fd_args(fd_root, &scope, in_project, query, max_results);
    if signal.is_some_and(AbortSignal::aborted) {
        return Vec::new();
    }
    let Some(stdout) = run_fd(fd_path, &args, signal).await else {
        return Vec::new();
    };
    parse_fd_output(&stdout, &scope, in_project)
}

fn build_fd_args(
    fd_root: &JsString,
    scope: &JsString,
    in_project: bool,
    query: &JsString,
    max_results: usize,
) -> Vec<JsString> {
    let mut args: Vec<JsString> = vec![
        JsString::from("--base-directory"),
        fd_root.clone(),
        JsString::from("--max-results"),
        JsString::from(max_results.to_string()),
        JsString::from("--type"),
        JsString::from("f"),
        JsString::from("--type"),
        JsString::from("d"),
        JsString::from("--follow"),
        JsString::from("--hidden"),
        JsString::from("--ignore-case"),
        JsString::from("--no-ignore-vcs"),
        JsString::from("--exclude"),
        JsString::from(".git"),
        JsString::from("--exclude"),
        JsString::from(".git/*"),
        JsString::from("--exclude"),
        JsString::from(".git/**"),
    ];

    let project_ignore_file = posix_join(&[fd_root.clone(), JsString::from(".gitignore")]);
    if exists_sync(&project_ignore_file) {
        args.push(JsString::from("--ignore-file"));
        args.push(project_ignore_file);
    }
    if to_display_path(query).contains("/") {
        args.push(JsString::from("--full-path"));
    }
    if !query.is_empty() || in_project {
        args.push(JsString::from("--"));
        args.push(if query.is_empty() {
            JsString::from(".")
        } else {
            build_fd_path_query(query)
        });
        if in_project {
            args.push(scope.clone());
        }
    }
    args
}

/// Runs fd and returns its stdout, or `None` when it fails, is aborted, or prints nothing.
async fn run_fd(fd_path: &JsString, args: &[JsString], signal: Option<&AbortSignal>) -> Option<JsString> {
    let mut command = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(encode_node_utf8(
        fd_path,
    )));
    command
        .args(args.iter().map(encode_node_utf8))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = tokio::spawn(async move {
        let mut output = Vec::new();
        let _ = stdout.read_to_end(&mut output).await;
        JsString::from(String::from_utf8_lossy(&output).as_ref())
    });

    let status = match signal {
        Some(token) => tokio::select! {
            status = child.wait() => status,
            _ = token.wait() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                let _ = reader.await;
                return None;
            }
        },
        None => child.wait().await,
    };
    let status = status.ok()?;
    let stdout = reader.await.unwrap_or_default();
    (status.success() && !stdout.is_empty()).then_some(stdout)
}

fn parse_fd_output(stdout: &JsString, scope: &JsString, in_project: bool) -> Vec<FdEntry> {
    let trimmed = stdout.trim();
    let mut results = Vec::new();
    for line in trimmed.split('\n').filter(|line| !line.is_empty()) {
        let normalized_line = to_display_path(&line);
        let git_check_path = normalized_line.strip_prefix("./").unwrap_or(normalized_line.clone());
        if git_check_path.split('/').any(|part| part == ".git") {
            continue;
        }
        let display_line = if in_project {
            normalized_line.slice(scope.len() + 1, normalized_line.len())
        } else if normalized_line.starts_with("./") {
            normalized_line.slice(2, normalized_line.len())
        } else {
            normalized_line
        };
        let has_trailing_separator = display_line.ends_with("/");
        results.push(FdEntry {
            path: display_line,
            is_directory: has_trailing_separator,
        });
    }
    results
}
