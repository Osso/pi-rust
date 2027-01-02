//! Sandboxed file tools through a real `pi --mode rpc` process and real bubblewrap, compared with
//! the same calls under full access (QA r147 EEG F1-F7).
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Fixture {
    root: tempfile::TempDir,
    workspace: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Restore access so the temporary directory can be removed.
        let _ = std::fs::set_permissions(self.workspace.join("udir"), std::fs::Permissions::from_mode(0o755));
    }
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// A git workspace with ignore files, dotfiles, `node_modules`, an unreadable directory and
/// symlinks to a directory and a file outside the workspace.
fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    let outside = root.path().join("outside");
    write(&outside.join("dir/x.txt"), "x");
    write(&outside.join("x.txt"), "x");
    std::fs::create_dir_all(workspace.join(".git")).unwrap();
    write(&workspace.join(".gitignore"), "ignored/\n*.log\ntarget/\n");
    write(&workspace.join("sub/.gitignore"), "local_ign.txt\n");
    for file in [
        "a.txt",
        ".hidden.txt",
        "debug.log",
        "ignored/x.txt",
        "target/debug/o1.rs",
        "node_modules/pkg/i.txt",
        "sub/keep.txt",
        "sub/local_ign.txt",
        "src/deep/m.rs",
        "udir/secret.txt",
    ] {
        write(&workspace.join(file), "text\n");
    }
    symlink(outside.join("dir"), workspace.join("link_outdir")).unwrap();
    symlink(outside.join("x.txt"), workspace.join("link_out.txt")).unwrap();
    std::fs::set_permissions(workspace.join("udir"), std::fs::Permissions::from_mode(0o000)).unwrap();
    Fixture { root, workspace }
}

struct RpcSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: usize,
}

impl RpcSession {
    fn start(fixture: &Fixture, profile: &str) -> Self {
        let agent_dir = fixture.root.path().join(format!("agent-{profile}"));
        write(
            &agent_dir.join("settings.json"),
            &json!({"sandboxProfile": profile}).to_string(),
        );
        let mut child = Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["--mode", "rpc", "--offline", "--no-session"])
            .current_dir(&fixture.workspace)
            .env("HOME", fixture.root.path().join("home"))
            .env("PI_CODING_AGENT_DIR", &agent_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        }
    }

    /// Calls `tool` and returns its text and whether it is an error.
    fn call(&mut self, tool: &str, params: Value) -> (String, bool) {
        self.next_id += 1;
        let id = format!("call-{}", self.next_id);
        let request = json!({"id": id, "type": "call_tool", "toolName": tool, "params": params});
        writeln!(self.stdin, "{request}").unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "rpc exited before {id}");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == id {
                let result = &message["data"]["result"];
                let text = result["content"][0]["text"].as_str().unwrap().to_owned();
                return (text, result["isError"] == true);
            }
        }
    }
}

impl Drop for RpcSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// fd prints results in parallel-walk order; compare the result lines as a set.
fn sorted_lines(text: &str) -> Vec<&str> {
    let mut lines = text.lines().collect::<Vec<_>>();
    lines.sort_unstable();
    lines
}

#[test]
fn sandboxed_searches_expand_tool_paths_before_checking_the_root() {
    let fixture = fixture();
    write(&fixture.workspace.join("notes dir/deep/task.md"), "scoped\n");
    write(&fixture.workspace.join("deep/unrelated.md"), "unrelated\n");
    let mut sandboxed = RpcSession::start(&fixture, "workspace-write");
    let path = "@notes\u{202f}dir";
    assert_eq!(
        sandboxed.call("find", json!({"path": path, "pattern": "deep/*.md"})),
        ("deep/task.md".to_owned(), false)
    );
    assert_eq!(sandboxed.call("ls", json!({"path": path})), ("deep/".to_owned(), false));
    assert_eq!(
        sandboxed.call("grep", json!({"path": path, "pattern": "scoped"})),
        ("deep/task.md:1: scoped".to_owned(), false)
    );
    let (text, error) = sandboxed.call("find", json!({"path": "~/notes", "pattern": "*"}));
    assert!(error && text.starts_with("sandbox path escapes workspace:"), "{text}");
}

/// The notice of a cut result names a file in the temporary directory of the host, which is outside the
/// sandbox.
#[test]
fn sandboxed_read_opens_the_full_output_file_of_a_cut_result() {
    let fixture = fixture();
    let mut sandboxed = RpcSession::start(&fixture, "workspace-write");
    let (text, error) = sandboxed.call("bash", json!({"command": "seq -f 'row %.0f' 1 5000"}));
    assert!(!error && !text.contains("row 7\n"), "{text}");
    let log = text.split("Full output: ").nth(1).expect("the notice names the file");
    let log = log.split(']').next().unwrap();
    assert_eq!(
        sandboxed
            .call("read", json!({"path": log, "offset": 7, "limit": 1}))
            .0
            .lines()
            .next(),
        Some("row 7")
    );

    let (text, error) = sandboxed.call("write", json!({"path": log, "content": "x"}));
    assert!(error && text.starts_with("sandbox path escapes workspace:"), "{text}");
    let other = tempfile::Builder::new()
        .prefix("other-")
        .suffix(".log")
        .tempfile()
        .unwrap();
    let other = other.path().to_str().unwrap();
    assert_eq!(
        sandboxed.call("read", json!({"path": other})),
        (format!("sandbox path escapes workspace: {other}"), true)
    );
    std::fs::remove_file(log).unwrap();
}

/// F2/F3: sandboxed find applies ignore files, lists dotfiles, directories and unignored
/// `node_modules`, and skips an unreadable directory, exactly like local find.
#[test]
fn sandboxed_find_matches_local_find() {
    let fixture = fixture();
    let mut local = RpcSession::start(&fixture, "full-access");
    let mut sandboxed = RpcSession::start(&fixture, "workspace-write");
    for params in [
        json!({"pattern": "*.txt"}),
        json!({"pattern": "*.log"}),
        json!({"pattern": "o1.rs"}),
        json!({"pattern": "src/**"}),
        json!({"pattern": "**/secret*"}),
        json!({"pattern": "*.txt", "path": "udir"}),
    ] {
        let expected = local.call("find", params.clone());
        let actual = sandboxed.call("find", params.clone());
        assert_eq!(actual.1, expected.1, "{params}: {actual:?} vs {expected:?}");
        assert_eq!(sorted_lines(&actual.0), sorted_lines(&expected.0), "{params}");
    }
    let (all_text, _) = sandboxed.call("find", json!({"pattern": "*.txt"}));
    let all = sorted_lines(&all_text);
    for listed in [".hidden.txt", "node_modules/pkg/i.txt", "sub/keep.txt", "link_out.txt"] {
        assert!(all.contains(&listed), "{listed} missing");
    }
    for ignored in ["ignored/x.txt", "sub/local_ign.txt", "udir/secret.txt"] {
        assert!(!all.contains(&ignored), "{ignored} listed");
    }
    let (directories, _) = sandboxed.call("find", json!({"pattern": "src/**"}));
    assert_eq!(sorted_lines(&directories), ["src/deep/", "src/deep/m.rs"]);
}

/// F1: a sandboxed ls of 3,000 entries is one worker call, not one bwrap process per entry
/// (18.6 s before the fix), and lists the same entries as local ls.
#[test]
fn sandboxed_ls_of_3000_entries_runs_in_one_worker_call() {
    let fixture = fixture();
    for index in 0..3000 {
        write(&fixture.workspace.join(format!("flat/n{index:05}.txt")), "");
    }
    let mut local = RpcSession::start(&fixture, "full-access");
    let mut sandboxed = RpcSession::start(&fixture, "workspace-write");
    // Warm the page cache for the worker binary before timing.
    sandboxed.call("ls", json!({"path": "src"}));
    let params = json!({"path": "flat", "limit": 5000});
    let started = Instant::now();
    let actual = sandboxed.call("ls", params.clone());
    let elapsed = started.elapsed();
    assert_eq!(actual, local.call("ls", params));
    assert!(actual.0.starts_with("n00000.txt\nn00001.txt\n"), "{}", actual.0);
    assert!(actual.0.ends_with("[10.0KB limit reached]"), "{}", actual.0);
    assert!(elapsed < Duration::from_secs(5), "sandboxed ls took {elapsed:?}");
}

/// F5: existing paths outside the workspace are reported as escapes, not `Path not found`; a
/// missing path is still `Path not found`; links that leave the workspace stay in the listing.
#[test]
fn sandboxed_ls_and_find_report_outside_paths_as_escapes() {
    let fixture = fixture();
    let mut sandboxed = RpcSession::start(&fixture, "workspace-write");
    let escape = |path: &str| (format!("sandbox path escapes workspace: {path}"), true);
    assert_eq!(sandboxed.call("ls", json!({"path": ".."})), escape(".."));
    assert_eq!(sandboxed.call("ls", json!({"path": "/"})), escape("/"));
    assert_eq!(
        sandboxed.call("find", json!({"pattern": "*.txt", "path": ".."})),
        escape("..")
    );
    let symlink_escape = ("sandbox path symlink escapes workspace: link_outdir".to_owned(), true);
    assert_eq!(sandboxed.call("ls", json!({"path": "link_outdir"})), symlink_escape);
    assert_eq!(
        sandboxed.call("find", json!({"pattern": "*", "path": "link_outdir"})),
        symlink_escape
    );
    for missing in ["nope", "a.txt/x"] {
        let expected = format!("Path not found: {}", fixture.workspace.join(missing).display());
        assert_eq!(sandboxed.call("ls", json!({"path": missing})), (expected, true));
    }
    let (listing, is_error) = sandboxed.call("ls", json!({}));
    assert!(!is_error, "{listing}");
    let entries = listing.lines().collect::<Vec<_>>();
    assert!(entries.contains(&"link_out.txt"), "{listing}");
    assert!(entries.contains(&"link_outdir"), "{listing}");
}

/// F4/F6/F7: sandboxed grep and read fail with the local error text: a missing grep path is
/// `Path not found`, a regex error has no ripgrep build hint (the sandbox resolves its own rg), and
/// worker errors reach read and edit without an extra `Error: ` prefix.
#[test]
fn sandboxed_tool_errors_match_local_errors() {
    let fixture = fixture();
    let pipe = fixture.workspace.join("pipe");
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let mut local = RpcSession::start(&fixture, "full-access");
    let mut sandboxed = RpcSession::start(&fixture, "workspace-write");
    for (tool, params) in [
        ("grep", json!({"pattern": "foo", "path": "nope"})),
        ("grep", json!({"pattern": "foo", "path": "nope/deeper"})),
        ("grep", json!({"pattern": "foo", "path": "a.txt/x"})),
        ("grep", json!({"pattern": "(?<=x)foo"})),
        ("read", json!({"path": "pipe"})),
    ] {
        let expected = local.call(tool, params.clone());
        assert!(expected.1, "{tool} {params}: {expected:?}");
        assert_eq!(sandboxed.call(tool, params.clone()), expected, "{tool} {params}");
    }
    let missing = format!(
        "ENOENT: no such file or directory, realpath '{}'",
        fixture.workspace.join("nope.txt").display()
    );
    assert_eq!(
        sandboxed.call("read", json!({"path": "nope.txt"})),
        (missing.clone(), true)
    );
    let edit = json!({"path": "nope.txt", "edits": [{"oldText": "a", "newText": "b"}]});
    assert_eq!(
        sandboxed.call("edit", edit),
        (format!("Could not edit file: nope.txt. Error: {missing}."), true)
    );
}
