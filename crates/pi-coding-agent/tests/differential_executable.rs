#[test]
fn executable_lookup_matches_frozen_with_scalar_and_raw_os_cwds() {
    use std::os::unix::ffi::OsStringExt;
    let temp = tempfile::tempdir().unwrap();
    for name in [
        std::ffi::OsString::from("ordinary"),
        std::ffi::OsString::from_vec(b"raw-\xff".to_vec()),
    ] {
        let cwd = temp.path().join(name);
        std::fs::create_dir(&cwd).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "executable_probe", "--nocapture"])
            .current_dir(cwd)
            .env("PI_Q5_EXECUTABLE_PROBE", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap()
        );
    }
}
