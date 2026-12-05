use super::*;

fn raw(units: &[u16]) -> JsString {
    JsString::from_utf16(units.to_vec())
}

#[test]
fn regex_matcher_preserves_legacy_units_and_literal_lowercase() {
    let options = GrepOptions {
        context: 0,
        glob: None,
        ignore_case: false,
        limit: 100,
        literal: false,
        pattern: JsString::from("^..$"),
        root_is_directory: false,
        root_path: PathBuf::from("."),
    };
    assert!(compile_matcher(&options).unwrap().is_match("😀").unwrap());
    let options = GrepOptions {
        pattern: raw(&[0xd800]),
        ..options
    };
    assert!(!compile_matcher(&options).unwrap().is_match(raw(&[0xdc00])).unwrap());
    assert!(compile_matcher(&options).unwrap().is_match(raw(&[0xd800])).unwrap());
    let options = GrepOptions {
        literal: true,
        ignore_case: true,
        pattern: raw(&[65, 0xd800]),
        ..options
    };
    assert!(compile_matcher(&options).unwrap().is_match(raw(&[97, 0xd800])).unwrap());
    assert!(!compile_matcher(&options).unwrap().is_match(raw(&[97, 0xdc00])).unwrap());
}

#[test]
fn empty_directory_still_rejects_invalid_regex_before_scanning() {
    let directory = std::env::temp_dir().join(format!("q18-empty-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let payload = json!({"workspace":directory.to_string_lossy().into_owned(),"path":".","pattern":raw(&[91,0xd800])});
    let result = run_operation_json("grep", &payload);
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!(
        result
            .err()
            .map(|error| crate::utils::uncaught::format_uncaught(&error)),
        Some(
            JsString::from("SyntaxError: Invalid regular expression: /")
                + raw(&[91, 0xd800])
                + "/: Unterminated character class"
        )
    );
}

#[test]
fn grep_resolves_parent_components_before_accessing_the_filesystem() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().to_str().unwrap();
    std::fs::create_dir(directory.path().join("src")).unwrap();
    std::fs::write(directory.path().join("src/main.txt"), "TODO\n").unwrap();

    for path in ["build/../src".to_owned(), format!("{workspace}/build/../src")] {
        let payload = json!({"workspace": workspace, "path": path, "pattern": "TODO"});
        assert_eq!(
            run_operation_json("grep", &payload).unwrap(),
            json!({"text": "main.txt:1: TODO", "details": {}})
        );
    }
}

#[test]
fn grep_treats_an_empty_glob_as_no_filter() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().to_str().unwrap();
    std::fs::write(directory.path().join("notes.txt"), "TODO\n").unwrap();
    let payload = json!({"workspace": workspace, "glob": "", "pattern": "TODO"});

    assert_eq!(
        run_operation_json("grep", &payload).unwrap(),
        json!({"text": "notes.txt:1: TODO", "details": {}})
    );
}

#[test]
fn worker_grep_operation_distinguishes_pair_and_unit_regex() {
    let directory = std::env::temp_dir().join(format!("q18-worker-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("sample"), "😀\nA\n").unwrap();
    let workspace = directory.to_string_lossy().into_owned();
    let payload = json!({"workspace":workspace,"path":"sample","pattern":"^..$"});
    let result = run_operation_json("grep", &payload).unwrap();
    assert_eq!(
        result.get("text").and_then(Value::as_string),
        Some(&JsString::from("sample:1: 😀"))
    );
    let payload = json!({"workspace":workspace,"path":"sample","pattern":raw(&[91,0xd800,45,0xdfff,93])});
    assert_eq!(
        run_operation_json("grep", &payload)
            .unwrap()
            .get("text")
            .and_then(Value::as_string),
        Some(&JsString::from("sample:1: 😀"))
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn find_matching_retains_linux_backslash_filename() {
    let directory = std::env::temp_dir().join(format!("q18-backslash-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("a\\b.x"), "a").unwrap();
    let payload = json!({"workspace":directory.to_string_lossy().into_owned(),"cwd":".","pattern":"*.x"});
    let result = run_operation_json("find", &payload).unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!(result, json!({"results":["a\\b.x"]}));
}
