use super::*;
use pi_js_compat::js_json as value;

#[test]
fn gap_ask_secret_request_validation() {
    for (params, expected) in [
        (
            value!({}),
            "ask_secret takes either path and label, or record and fields",
        ),
        (
            value!({"path":"/a","label":"Secret","record":"test","fields":[]}),
            "ask_secret takes either path and label, or record and fields",
        ),
        (value!({"label":"Secret"}), "path is required with label"),
        (value!({"path":"/a"}), "label is required with path"),
        (value!({"path":"relative","label":"Secret"}), "path must be absolute"),
        (value!({"path":"/a","label":"  "}), "label must not be empty"),
        (
            value!({"path":"/a","label":"a\nb"}),
            "label must not contain control characters",
        ),
        (value!({"fields":[]}), "record is required with fields"),
        (value!({"record":"test"}), "fields is required with record"),
        (value!({"record":"test","fields":[]}), "fields must not be empty"),
        (
            value!({"record":"test","fields":[{"type":"number","name":"Account","selector":"#account"}]}),
            "fields[0].type is invalid",
        ),
        (
            value!({"record":"../test","fields":[{"type":"email","name":"Account","selector":"#account"}]}),
            "record must be a relative Secrets Broker path",
        ),
        (
            value!({"record":"test","fields":[{"type":"password","name":"Account","selector":" "}]}),
            "fields[0].selector must not be empty",
        ),
    ] {
        let result = parse_request(&params).and_then(|request| validate_request(&request));
        assert_eq!(result.unwrap_err().message, expected, "{params:?}");
    }
    for params in [
        value!({"path":"/a","label":"Secret"}),
        value!({"record":"test","fields":[{"type":"text","name":"User","selector":"#user"},{"type":"email","name":"Email","selector":"#email"},{"type":"password","name":"Password","selector":"#pass"}]}),
    ] {
        validate_request(&parse_request(&params).unwrap()).unwrap();
    }
}

fn rename_secret() -> AskSecretRenameFile {
    Arc::new(|source, destination| {
        Box::pin(async move {
            std::fs::rename(encode_node_utf8(&source), encode_node_utf8(&destination)).unwrap();
            Ok(())
        })
    })
}

#[tokio::test]
async fn secret_fsync_failure_prevents_rename_and_preserves_existing_file() {
    const CHILD: &str = "PI_SECRET_FSYNC_TEST_DIR";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = std::path::PathBuf::from(root);
        let dest = root.join("secret");
        std::fs::write(&dest, b"previous\n").unwrap();
        let rename: AskSecretRenameFile = Arc::new(|_, _| {
            panic!("rename called after failed fsync");
        });
        let error = write_secret_payload_atomically(&dest.to_str().unwrap().into(), b"replacement\n", rename, None)
            .await
            .unwrap_err();
        assert!(
            error.message.starts_with("EIO: i/o error, fsync '"),
            "{:?}",
            error.message
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"previous\n");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("fsync-failure.so");
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pi-coding-agent/tests/support/bash_spill_failure.c");
    let output = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(fixture)
        .arg("-ldl")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let secret_dir = root.path().join("secrets");
    std::fs::create_dir(&secret_dir).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "bundled_extensions::ask_secret::gap_ask_secret_tests::secret_fsync_failure_prevents_rename_and_preserves_existing_file", "--nocapture"])
        .env(CHILD, &secret_dir).env("LD_PRELOAD", &library)
        .env("PI_BASH_SPILL_PATH", secret_dir.join(".secret."))
        .env_remove("PI_BASH_SPILL_EXACT").env("PI_BASH_SPILL_FAIL", "fsync")
        .output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("1 passed"), "{stdout}");
}

#[tokio::test]
async fn gap_ask_secret_file_permissions_cleanup_and_failed_rename() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("private");
    let file = parent.join("secret");
    let path = JsString::from(file.to_str().unwrap());
    write_secret_payload_atomically(&path, b"first\n", rename_secret(), None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"first\n");
    assert_eq!(std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let fail: AskSecretRenameFile = Arc::new(|source, destination| {
        Box::pin(async move {
            assert_eq!(std::fs::read(encode_node_utf8(&source)).unwrap(), b"second\n");
            assert_eq!(std::fs::read(encode_node_utf8(&destination)).unwrap(), b"first\n");
            Err(HandlerError::new("fixture rename failed"))
        })
    });
    let error = write_secret_payload_atomically(&path, b"second\n", fail, None)
        .await
        .unwrap_err();
    assert_eq!(error.message, "fixture rename failed");
    assert_eq!(std::fs::read(&file).unwrap(), b"first\n");
    assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
    let link = parent.join("link");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    let error = write_secret_payload_atomically(&link.to_str().unwrap().into(), b"third\n", rename_secret(), None)
        .await
        .unwrap_err();
    assert_eq!(error.message, "path must not reference a symbolic link");
    let error = write_secret_payload_atomically(&parent.to_str().unwrap().into(), b"third\n", rename_secret(), None)
        .await
        .unwrap_err();
    assert_eq!(error.message, "path must reference a regular file or not exist");
    assert_eq!(std::fs::read(&file).unwrap(), b"first\n");
}
