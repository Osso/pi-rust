use pi_coding_agent::core::detached_bash_runner::write_detached_bash_activation;
use pi_coding_agent::core::session_control_db::DetachedJobOwnershipIdentity;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::path::Path;
fn identity() -> DetachedJobOwnershipIdentity {
    js_json::from_value(&js_json::parse_lossless(r#"{"jobId":"job","owner":{"sessionId":"session","agentId":null},"processIdentity":{"pid":123,"startTimeTicks":456},"outputLabel":"Bash output"}"#).unwrap()).unwrap()
}
fn snapshot(path: &Path) -> JsValue {
    if !path.exists() {
        return JsValue::Null;
    }
    if path.is_dir() {
        return json!({"directory":true});
    }
    use std::os::unix::fs::PermissionsExt;
    json!({"bytes":std::fs::read_to_string(path).unwrap(),"mode":std::fs::metadata(path).unwrap().permissions().mode()&0o777})
}

#[test]
#[ignore = "isolated native atomic-writer syscall failures"]
fn atomic_writer_child() {
    let directory = std::env::var("PI_ATOMIC_DIR").unwrap();
    let mode = std::env::var("PI_ATOMIC_MODE").unwrap();
    let path = Path::new(&directory).join("activation.json");
    let temporary = Path::new(&directory).join("activation.json.tmp");
    if mode == "open-directory" {
        std::fs::create_dir(&temporary).unwrap();
    } else if mode == "truncated" {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)
            .unwrap()
            .write_all(&vec![b'x'; 1024])
            .unwrap();
    }
    let result = match write_detached_bash_activation(&JsString::from(path.to_str().unwrap()), &identity()) {
        Ok(()) => json!({"ok":true}),
        Err(error) => json!({"ok":false,"error":error.message()}),
    };
    println!(
        "ATOMIC_RESULT:{}",
        js_json::stringify_lossless(&json!({"result":result,"temporary":snapshot(&temporary),"final":snapshot(&path)}))
    );
}

const ACTIVATION_BYTES: &str = "{\"jobId\":\"job\",\"owner\":{\"sessionId\":\"session\",\"agentId\":null},\"processIdentity\":{\"pid\":123,\"startTimeTicks\":456},\"outputLabel\":\"Bash output\"}\n";

fn run_atomic_case(root: &Path, library: &Path, mode: &str) -> JsValue {
    let directory = root.join(mode);
    std::fs::create_dir(&directory).unwrap();
    let dir_fault = mode.starts_with("dir-");
    let needle = if dir_fault {
        directory.clone()
    } else {
        directory.join("activation.json.tmp")
    };
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", "atomic_writer_child", "--nocapture"])
        .env("LD_PRELOAD", library)
        .env("PI_ATOMIC_MODE", mode)
        .env("PI_ATOMIC_DIR", &directory)
        .env("PI_BASH_SPILL_PATH", needle)
        .env("PI_BASH_SPILL_EXACT", "1")
        .env("PI_ATOMIC_REQUIRE_CLOSED_WRITE", "1");
    if matches!(mode, "success" | "open-directory" | "truncated") {
        command.env_remove("PI_BASH_SPILL_FAIL");
    } else {
        command.env("PI_BASH_SPILL_FAIL", mode.strip_prefix("dir-").unwrap_or(mode));
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix("ATOMIC_RESULT:"))
        .unwrap_or_else(|| panic!("missing result: {stdout}"));
    js_json::parse_lossless(line.replace(directory.to_str().unwrap(), "<ROOT>")).unwrap()
}

#[test]
fn atomic_writer_preserves_exact_bytes_modes_and_fault_boundaries() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("atomic-failure.so");
    let compiled = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/bash_spill_failure.c"))
        .arg("-ldl")
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let full = json!({"bytes": ACTIVATION_BYTES, "mode": 0o600});
    let empty = json!({"bytes": "", "mode": 0o600});
    for mode in ["success", "truncated"] {
        assert_eq!(
            run_atomic_case(root.path(), &library, mode),
            json!({"result":{"ok":true},"temporary":null,"final":full.clone()}),
            "{mode}"
        );
    }
    let cases = [
        (
            "open-directory",
            "EISDIR: illegal operation on a directory, open '<ROOT>/activation.json.tmp'",
            json!({"directory":true}),
            JsValue::Null,
        ),
        ("write", "EIO: i/o error, write", empty.clone(), JsValue::Null),
        ("write-close", "EBADF: bad file descriptor, close", empty, JsValue::Null),
        (
            "close",
            "EBADF: bad file descriptor, close",
            full.clone(),
            JsValue::Null,
        ),
        ("fsync", "EIO: i/o error, fsync", full.clone(), JsValue::Null),
        (
            "close-after-sync",
            "EBADF: bad file descriptor, close",
            full.clone(),
            JsValue::Null,
        ),
        (
            "fsync-close",
            "EBADF: bad file descriptor, close",
            full.clone(),
            JsValue::Null,
        ),
        (
            "rename",
            "EIO: i/o error, rename '<ROOT>/activation.json.tmp' -> '<ROOT>/activation.json'",
            full.clone(),
            JsValue::Null,
        ),
        ("dir-fsync", "EIO: i/o error, fsync", JsValue::Null, full.clone()),
        (
            "dir-close-after-sync",
            "EBADF: bad file descriptor, close",
            JsValue::Null,
            full.clone(),
        ),
        (
            "dir-fsync-close",
            "EBADF: bad file descriptor, close",
            JsValue::Null,
            full,
        ),
    ];
    for (mode, error, temporary, final_file) in cases {
        assert_eq!(
            run_atomic_case(root.path(), &library, mode),
            json!({"result":{"ok":false,"error":error},"temporary":temporary,"final":final_file}),
            "{mode}"
        );
    }
}
