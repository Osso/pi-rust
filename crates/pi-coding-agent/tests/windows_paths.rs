//! Windows cwd and path resolution that server workers depend on: drive-absolute and
//! relative paths, relative cwd values, explicit home expansion, and read tool paths.
//! Assertions compare `std::path::Path` components, so they do not fix one separator style.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::path_utils::resolve_to_cwd;
use pi_coding_agent::core::tools::read::ReadTool;
use pi_coding_agent::utils::paths::{
    PathInputOptions, format_path_relative_to_cwd_or_absolute, normalize_path, resolve_path,
};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};

fn js(path: &Path) -> JsString {
    path.to_str().expect("utf-8 test path").into()
}

fn assert_same_path(actual: &JsString, expected: &Path) {
    let actual = encode_node_utf8(actual);
    assert_eq!(Path::new(&actual), expected, "resolved path {actual:?}");
}

fn home_options(home: &Path) -> PathInputOptions {
    PathInputOptions {
        home_dir: Some(js(home)),
        ..PathInputOptions::default()
    }
}

async fn read_text(cwd: &Path, path: &str) -> Result<JsString, JsString> {
    let params = JsValue::from(serde_json::json!({ "path": path }));
    let result: AgentToolResult = ReadTool::new(js(cwd))
        .execute("call".to_owned(), params, None, Arc::new(|_result| Ok(())), None)
        .await
        .map_err(|error| error.message)?;
    Ok(JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    ))
}

#[test]
fn transcript_and_its_hard_link_are_the_same_export_target() {
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("session.jsonl");
    let link = dir.path().join("export.html");
    std::fs::write(&transcript, "{}").unwrap();
    std::fs::hard_link(&transcript, &link).unwrap();
    assert!(pi_coding_agent::utils::paths::is_same_existing_file(
        &js(&transcript),
        &js(&link)
    ));
}

#[test]
fn drive_absolute_input_ignores_the_cwd() {
    let cwd = tempfile::tempdir().unwrap();
    let resolved = resolve_path(r"D:\work\file.txt", js(cwd.path()), &PathInputOptions::default()).unwrap();
    assert_same_path(&resolved, Path::new(r"D:\work\file.txt"));
}

#[test]
fn unc_resolution_preserves_the_share_root() {
    let resolved = resolve_to_cwd(r"..\..\folder/notes.txt", r"\\host\share\work").unwrap();
    assert_same_path(&resolved, Path::new(r"\\host\share\folder\notes.txt"));
    let absolute = resolve_to_cwd("//host/share/folder/notes.txt", r"C:\work").unwrap();
    assert_eq!(absolute, resolved);
}

#[test]
fn relative_input_resolves_under_a_drive_absolute_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("work");
    let nested = resolve_to_cwd(r"src\main.rs", js(&cwd)).unwrap();
    assert_same_path(&nested, &cwd.join("src").join("main.rs"));
    let forward = resolve_to_cwd("src/main.rs", js(&cwd)).unwrap();
    assert_same_path(&forward, &cwd.join("src").join("main.rs"));
    let parent = resolve_to_cwd(r"..\shared\notes.txt", js(&cwd)).unwrap();
    assert_same_path(&parent, &temp.path().join("shared").join("notes.txt"));
}

#[test]
fn relative_cwd_resolves_against_the_process_cwd() {
    let process_cwd = std::env::current_dir().unwrap();
    let resolved = resolve_path(r"src\main.rs", r"rel-cwd", &PathInputOptions::default()).unwrap();
    assert_same_path(&resolved, &process_cwd.join("rel-cwd").join("src").join("main.rs"));
}

#[test]
fn display_paths_are_relative_inside_a_drive_cwd_and_absolute_outside() {
    let cwd = tempfile::tempdir().unwrap();
    let inside = cwd.path().join("sub").join("file.txt");
    let shown = format_path_relative_to_cwd_or_absolute(js(&inside), js(cwd.path())).unwrap();
    assert_same_path(&shown, &PathBuf::from("sub").join("file.txt"));
    let outside = format_path_relative_to_cwd_or_absolute(r"Z:\elsewhere\file.txt", js(cwd.path())).unwrap();
    assert_same_path(&outside, Path::new(r"Z:\elsewhere\file.txt"));
}

#[test]
fn tilde_expands_to_an_explicit_drive_home_with_either_separator() {
    let home = tempfile::tempdir().unwrap();
    let options = home_options(home.path());
    let expected = home.path().join(".config").join("pi").join("agent");
    assert_same_path(&normalize_path(r"~\.config\pi\agent", &options).unwrap(), &expected);
    assert_same_path(&normalize_path("~/.config/pi/agent", &options).unwrap(), &expected);
    assert_same_path(&normalize_path("~", &options).unwrap(), home.path());
    let other_cwd = tempfile::tempdir().unwrap();
    let resolved = resolve_path(r"~\.pi\agent", js(other_cwd.path()), &options).unwrap();
    assert_same_path(&resolved, &home.path().join(".pi").join("agent"));
}

#[tokio::test]
async fn read_tool_reads_relative_paths_under_a_drive_cwd() {
    let cwd = tempfile::tempdir().unwrap();
    std::fs::create_dir(cwd.path().join("sub")).unwrap();
    std::fs::write(cwd.path().join("sub").join("notes.txt"), "windows relative").unwrap();
    assert_eq!(
        read_text(cwd.path(), r"sub\notes.txt").await.unwrap(),
        "windows relative"
    );
    assert_eq!(
        read_text(cwd.path(), "sub/notes.txt").await.unwrap(),
        "windows relative"
    );
}

#[tokio::test]
async fn read_tool_reads_drive_absolute_paths_outside_its_cwd() {
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("absolute.txt");
    std::fs::write(&file, "windows absolute").unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let text = read_text(cwd.path(), file.to_str().expect("utf-8 test path"))
        .await
        .unwrap();
    assert_eq!(text, "windows absolute");
}
