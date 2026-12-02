use std::mem::MaybeUninit;
use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};
use std::path::Path;
use std::time::Duration;

use pi_js_compat::js_json::encode_node_utf8;
use rustix::fs::{Mode, inotify};
use rustix::io::Errno;
use rustix::process::umask;

use super::bind_server_listener;

const CHILD: &str = "PI_TEST_DAEMON_SOCKET_CREATION_CHILD";
const SOCKET_NAME: &str = "server.sock";

#[tokio::test]
async fn private_socket_creation_and_umask_restoration() {
    if std::env::var_os(CHILD).is_none() {
        run_socket_probe_in_subprocess().await;
        return;
    }

    let inherited = Mode::from_raw_mode(0o027);
    umask(inherited);
    let directory = tempfile::tempdir().unwrap();
    let restricted_directory = tempfile::tempdir().unwrap();
    check_umask_after_bind_error(directory.path(), inherited).await;
    check_private_socket_creation(directory.path(), inherited, 0o600).await;

    let owner_read_masked = Mode::from_raw_mode(0o427);
    umask(owner_read_masked);
    check_private_socket_creation(restricted_directory.path(), owner_read_masked, 0o200).await;
}

async fn run_socket_probe_in_subprocess() {
    let test_name = "cli::server_daemon::socket_tests::private_socket_creation_and_umask_restoration";
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", test_name]).env(CHILD, "1").kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(10), child.output())
        .await
        .expect("socket creation probe exits")
        .expect("socket creation probe runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed; 0 failed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr),
    );
}

async fn check_umask_after_bind_error(directory: &Path, inherited: Mode) {
    let path = directory.join("occupied.sock");
    symlink("missing", &path).unwrap();
    let error = bind_server_listener(&path).await.unwrap_err();
    assert_eq!(umask(inherited), inherited, "umask after a failed bind");
    assert_eq!(
        encode_node_utf8(&error),
        format!("listen EADDRINUSE: address already in use {}", path.display()),
    );
}

async fn check_private_socket_creation(directory: &Path, inherited: Mode, expected_mode: u32) {
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(
        &watch,
        directory,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB,
    )
    .unwrap();
    let path = directory.join(SOCKET_NAME);
    let _listener = bind_server_listener(&path).await.unwrap();
    assert_eq!(umask(inherited), inherited, "umask after a successful bind");
    let metadata = std::fs::symlink_metadata(&path).unwrap();
    assert!(metadata.file_type().is_socket());
    assert_eq!(metadata.permissions().mode() & 0o777, expected_mode);

    // Read queued metadata events after bind returns. Do not connect or sample a timing window.
    let mut buffer = [MaybeUninit::uninit(); 512];
    let mut reader = inotify::Reader::new(watch, &mut buffer);
    let mut socket_events = Vec::new();
    loop {
        match reader.next() {
            Ok(event) if event.file_name().map(std::ffi::CStr::to_bytes) == Some(SOCKET_NAME.as_bytes()) => {
                socket_events.push(event.events());
            }
            Ok(_) => (),
            Err(Errno::AGAIN) => break,
            Err(error) => panic!("read socket creation events: {error}"),
        }
    }
    assert_eq!(
        socket_events,
        [inotify::ReadFlags::CREATE],
        "socket mode changed after creation"
    );
}
