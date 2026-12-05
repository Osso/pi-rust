use std::process::Command;

#[test]
fn path_consumers_use_passwd_when_home_is_unset() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "path_home_child", "--nocapture"])
        .env_remove("HOME")
        .env("USERPROFILE", "/wrong-posix-home")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
