use super::*;

#[test]
fn worker_identity_survives_host_binary_replacement() {
    let exe = std::env::current_exe().unwrap();
    if exe.file_name().unwrap() == "worker" {
        let mounted = exe.with_file_name("mounted");
        std::fs::rename(exe.with_file_name("staged"), &exe).unwrap();
        assert_ne!(std::env::current_exe().unwrap(), exe);
        assert!(!running_binary_is(&exe));
        assert!(running_binary_is(&mounted));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let worker = dir.path().join("worker");
    std::fs::copy(&exe, &worker).unwrap();
    // Hold the original inode like the launcher’s read-only file mount.
    std::fs::hard_link(&worker, dir.path().join("mounted")).unwrap();
    std::fs::write(dir.path().join("staged"), "replacement").unwrap();
    let child = std::process::Command::new(&worker)
        .arg("worker_identity_survives_host_binary_replacement")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{} {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(std::fs::read(&worker).unwrap(), b"replacement");
}
