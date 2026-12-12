use super::*;

#[tokio::test]
async fn empty_directory_still_rejects_invalid_regex_before_scanning() {
    let directory = tempfile::tempdir().unwrap();
    let payload = json!({"workspace": directory.path().to_str().unwrap(), "pattern": "["});
    let error = run_operation_json("grep", &payload).await.unwrap_err();
    assert!(error.message.contains("unclosed character class"), "{error}");
}

#[tokio::test]
async fn grep_resolves_parent_components_before_accessing_the_filesystem() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().to_str().unwrap();
    std::fs::create_dir(directory.path().join("src")).unwrap();
    std::fs::write(directory.path().join("src/main.txt"), "TODO\n").unwrap();

    for path in ["build/../src".to_owned(), format!("{workspace}/build/../src")] {
        let payload = json!({"workspace": workspace, "path": path, "pattern": "TODO"});
        assert_eq!(
            run_operation_json("grep", &payload).await.unwrap(),
            json!({"text": "main.txt:1: TODO"})
        );
    }
}

#[tokio::test]
async fn grep_treats_an_empty_glob_as_no_filter() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().to_str().unwrap();
    std::fs::write(directory.path().join("notes.txt"), "TODO\n").unwrap();
    let payload = json!({"workspace": workspace, "glob": "", "pattern": "TODO"});

    assert_eq!(
        run_operation_json("grep", &payload).await.unwrap(),
        json!({"text": "notes.txt:1: TODO"})
    );
}

#[tokio::test]
async fn worker_grep_matches_unicode_scalars_and_decodes_invalid_utf8() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().to_str().unwrap();
    std::fs::write(
        directory.path().join("sample"),
        b"\xf0\x9f\x98\x80\nbefore\xe2\x82after\xff\n",
    )
    .unwrap();
    let payload = json!({"workspace": workspace, "path":"sample", "pattern":"^.$|before"});
    assert_eq!(
        run_operation_json("grep", &payload).await.unwrap(),
        json!({"text":"sample:1: 😀\nsample:2: before\u{fffd}after\u{fffd}"})
    );
}

#[tokio::test]
async fn find_matching_retains_linux_backslash_filename() {
    let directory = std::env::temp_dir().join(format!("q18-backslash-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("a\\b.x"), "a").unwrap();
    let payload = json!({"workspace":directory.to_string_lossy().into_owned(),"cwd":".","pattern":"*.x"});
    let result = run_operation_json("find", &payload).await.unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!(result, json!({"results":["a\\b.x"]}));
}
