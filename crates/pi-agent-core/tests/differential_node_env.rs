use pi_agent_core::harness::FileSystem;
use pi_agent_core::harness::env::{NodeExecutionEnv, NodeExecutionEnvOptions};
use std::sync::Arc;

fn env(root: &str) -> Arc<NodeExecutionEnv> {
    Arc::new(NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: root.into(),
        shell_env: [("CORE_CONFIG".into(), Some("configured".into()))].into(),
        ..Default::default()
    }))
}

#[tokio::test]
async fn relative_env_paths_decode_raw_process_cwd_like_node() {
    const PROBE: &str = "PI_RAW_CWD_PROBE";
    if std::env::var_os(PROBE).is_some() {
        let env = env("base");
        let actual = env.absolute_path(&"child".into(), None).await.unwrap();
        let output = std::process::Command::new("node")
            .args([
                "--eval",
                "console.log(JSON.stringify({cwd:process.cwd(),path:require('node:path').resolve('base','child')}))",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let expected = pi_js_compat::js_json::parse_lossless(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
        assert_eq!(actual, expected["path"].as_string().unwrap().clone());
        assert_eq!(
            pi_js_compat::node_fs::decode_node_path(std::env::current_dir().unwrap().as_os_str()),
            expected["cwd"].as_string().unwrap().clone()
        );
        assert!(actual.units().contains(&0xfffd));
        return;
    }
    use std::os::unix::ffi::OsStringExt;
    let root = tempfile::tempdir().unwrap();
    let raw = root
        .path()
        .join(std::ffi::OsString::from_vec(b"cwd-\xff-\xed\xa0\x80".to_vec()));
    std::fs::create_dir(&raw).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "relative_env_paths_decode_raw_process_cwd_like_node",
            "--nocapture",
        ])
        .env(PROBE, "1")
        .current_dir(&raw)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn harness_temporary_paths_read_environment_at_use_time() {
    const CHILD: &str = "PI_HARNESS_TMPDIR_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let environment = env("/cwd");
        let root = std::path::PathBuf::from(root);
        let after = root.join("after");
        pi_js_compat::process_env::set("TMPDIR", "");
        pi_js_compat::process_env::set("TMP", after.to_str().unwrap());
        let directory = environment.create_temp_dir(&"probe-".into()).await.unwrap();
        let directory = std::path::PathBuf::from(directory.to_utf8().unwrap());
        assert_eq!(directory.parent(), Some(after.as_path()));
        assert!(directory.is_dir());
        let file = environment.create_temp_file(Default::default()).await.unwrap();
        let file = std::path::PathBuf::from(file.to_utf8().unwrap());
        assert_eq!(file.parent().unwrap().parent(), Some(after.as_path()));
        assert_eq!(std::fs::read(file).unwrap(), b"");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let before = root.path().join("before");
    let after = root.path().join("after");
    std::fs::create_dir(&before).unwrap();
    std::fs::create_dir(&after).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "harness_temporary_paths_read_environment_at_use_time"])
        .env(CHILD, root.path())
        .env("TMPDIR", before)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[tokio::test]
async fn native_node_filesystem_errors_keep_codes_messages_and_state() {
    use pi_agent_core::harness::types::OperationFailure;
    use pi_agent_core::harness::{CreateDirOptions, FileContent, FileErrorCode, FileKind, RemoveOptions};
    use pi_js_compat::js_json::JsString;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let environment = env(path);
    std::fs::write(root.path().join("file"), "data").unwrap();
    std::fs::File::open(root.path().join("file"))
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH - std::time::Duration::from_secs(1)))
        .unwrap();
    std::fs::create_dir(root.path().join("dir")).unwrap();
    let info = environment.file_info(&"file".into()).await.unwrap();
    assert_eq!(info.kind, FileKind::File);
    assert_eq!(info.name, "file");
    assert_eq!(info.size, 4.0);
    assert_eq!(info.mtime_ms, -1000.0);
    let result = environment.read_text_file(&"missing".into(), None).await.unwrap_err();
    let OperationFailure::Returned(error) = result else {
        panic!("expected returned filesystem error: {result:?}")
    };
    assert_eq!(error.name, "FileError");
    assert_eq!(error.code, FileErrorCode::NotFound);
    assert_eq!(error.path, Some(JsString::from(format!("{path}/missing"))));
    assert_eq!(
        error.message,
        format!("ENOENT: no such file or directory, open '{path}/missing'")
    );
    let result = environment
        .write_file(&"file/child".into(), FileContent::Text(&"ignored".into()), None)
        .await
        .unwrap_err();
    let OperationFailure::Returned(error) = result else {
        panic!("expected returned mutation error: {result:?}")
    };
    assert_eq!(error.code, FileErrorCode::Unknown);
    assert_eq!(std::fs::read(root.path().join("file")).unwrap(), b"data");
    assert!(
        environment
            .create_dir(&"file".into(), CreateDirOptions::default())
            .await
            .is_err()
    );
    environment
        .remove(
            &"missing".into(),
            RemoveOptions {
                force: Some(true),
                recursive: None,
            },
        )
        .await
        .unwrap();
    assert!(!root.path().join("missing").exists());
}

#[tokio::test]
async fn native_node_execution_reports_missing_working_directory_and_merges_env() {
    use pi_agent_core::harness::types::OperationFailure;
    use pi_agent_core::harness::{ExecutionErrorCode, Shell, ShellExecOptions};
    let root = tempfile::tempdir().unwrap();
    let environment = env(root.path().to_str().unwrap());
    let result = environment
        .exec(
            &"printf '%s:%s' \"$CORE_CONFIG\" \"$CORE_EXTRA\"".into(),
            ShellExecOptions {
                env: Some([("CORE_EXTRA".into(), "extra".into())].into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "configured:extra");
    let error = environment
        .exec(
            &"printf never".into(),
            ShellExecOptions {
                cwd: Some("missing".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    let OperationFailure::Returned(error) = error else {
        panic!("expected returned execution error: {error:?}")
    };
    assert_eq!(error.name, "ExecutionError");
    assert_eq!(error.code, ExecutionErrorCode::SpawnError);
    assert!(error.message.starts_with("spawn "), "{error:?}");
    assert!(error.message.ends_with(" ENOENT"), "{error:?}");
}

fn assert_native_filesystem_failure<T: std::fmt::Debug>(
    result: Result<T, pi_agent_core::harness::types::OperationFailure<pi_agent_core::harness::FileError>>,
    code: pi_agent_core::harness::FileErrorCode,
    path: &str,
    message: &str,
) {
    use pi_agent_core::harness::types::OperationFailure;
    let error = result.unwrap_err();
    let OperationFailure::Returned(error) = error else {
        panic!("expected FileError: {error:?}")
    };
    assert_eq!(error.name, "FileError");
    assert_eq!(error.code, code);
    assert_eq!(error.path.as_ref().unwrap(), path);
    assert_eq!(error.message, message);
}

#[tokio::test]
async fn native_node_filesystem_read_and_mutation_failure_matrix() {
    use pi_agent_core::harness::{FileErrorCode as Code, FileKind};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let filesystem = env(path);
    std::fs::write(root.path().join("file"), "data").unwrap();
    std::fs::create_dir(root.path().join("dir")).unwrap();
    std::os::unix::fs::symlink("missing", root.path().join("broken")).unwrap();
    let fifo = root.path().join("fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let info = filesystem.file_info(&"dir///".into()).await.unwrap();
    assert_eq!(info.kind, FileKind::Directory);
    assert_eq!(info.name, "dir");
    assert_native_filesystem_failure(
        filesystem.exists(&"fifo".into(), None).await,
        Code::Invalid,
        &format!("{path}/fifo"),
        "Unsupported file type",
    );
    assert!(filesystem.exists(&"broken".into(), None).await.unwrap());
    assert!(!filesystem.exists(&"missing".into(), None).await.unwrap());
    assert_native_filesystem_failure(
        filesystem.file_info(&"fifo".into()).await,
        Code::Invalid,
        &format!("{path}/fifo"),
        "Unsupported file type",
    );
    assert_native_filesystem_failure(
        filesystem.read_text_file(&"dir".into(), None).await,
        Code::IsDirectory,
        &format!("{path}/dir"),
        &format!("EISDIR: illegal operation on a directory, read '{path}/dir'"),
    );
    assert_native_filesystem_failure(
        filesystem.file_info(&"file/child".into()).await,
        Code::NotDirectory,
        &format!("{path}/file/child"),
        &format!("ENOTDIR: not a directory, lstat '{path}/file/child'"),
    );
    assert_native_filesystem_failure(
        filesystem.canonical_path(&"missing".into()).await,
        Code::NotFound,
        &format!("{path}/missing"),
        &format!("ENOENT: no such file or directory, realpath '{path}/missing'"),
    );
    assert_native_filesystem_failure(
        filesystem.list_dir(&"file".into(), None).await,
        Code::NotDirectory,
        &format!("{path}/file"),
        &format!("ENOTDIR: not a directory, scandir '{path}/file'"),
    );
    verify_native_mutations(&filesystem, root.path(), path).await;
}

async fn verify_native_mutations(filesystem: &NodeExecutionEnv, root: &std::path::Path, path: &str) {
    use pi_agent_core::harness::{CreateDirOptions, FileContent, FileErrorCode as Code, RemoveOptions};
    for append in [false, true] {
        let content = FileContent::Text(&"text".into());
        let result = if append {
            filesystem.append_file(&"dir".into(), content, None).await
        } else {
            filesystem.write_file(&"dir".into(), content, None).await
        };
        assert_native_filesystem_failure(
            result,
            Code::IsDirectory,
            &format!("{path}/dir"),
            &format!("EISDIR: illegal operation on a directory, open '{path}/dir'"),
        );
    }
    assert_native_filesystem_failure(
        filesystem.create_dir(&"file".into(), CreateDirOptions::default()).await,
        Code::Unknown,
        &format!("{path}/file"),
        &format!("EEXIST: file already exists, mkdir '{path}/file'"),
    );
    assert_native_filesystem_failure(
        filesystem
            .create_dir(&"parent/child".into(), CreateDirOptions { recursive: Some(false) })
            .await,
        Code::NotFound,
        &format!("{path}/parent/child"),
        &format!("ENOENT: no such file or directory, mkdir '{path}/parent/child'"),
    );
    filesystem
        .remove(&"broken".into(), RemoveOptions::default())
        .await
        .unwrap();
    assert!(root.join("broken").symlink_metadata().is_err());
    let raw = pi_js_compat::js_json::JsString::from_utf16(vec![0xd800, 0x61]);
    filesystem
        .write_file(&"nested/new".into(), FileContent::Text(&raw), None)
        .await
        .unwrap();
    filesystem
        .append_file(&"nested/new".into(), FileContent::Text(&raw), None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(root.join("nested/new")).unwrap(), "�a�a".as_bytes());
    filesystem
        .remove(
            &"dir".into(),
            RemoveOptions {
                recursive: Some(true),
                force: None,
            },
        )
        .await
        .unwrap();
    assert!(!root.join("dir").exists());
}
