//! Executable test-script creation without `ETXTBSY` spawn races.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Write `contents` to `path` and mark it executable (mode `0o755`).
pub(crate) fn write_executable_script(path: &Path, contents: &str) {
    // Callers may run with a PATH that only contains fake tools; the writer uses the system tools.
    let mut writer = Command::new("/bin/sh")
        .env("PATH", "/usr/bin:/bin")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 755 \"$1\"")
        .arg("sh")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("script writer must start");
    writer
        .stdin
        .take()
        .expect("script writer stdin must be piped")
        .write_all(contents.as_bytes())
        .expect("script contents must be writable");
    let status = writer.wait().expect("script writer must finish");
    assert!(status.success(), "script writer failed for {}", path.display());
}
