use std::mem::MaybeUninit;
use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use pi_js_compat::js_json::encode_node_utf8;
use rustix::fs::{Mode, inotify};
use rustix::io::Errno;
use rustix::net::sockopt::socket_acceptconn;
use rustix::process::{getppid, umask};

use super::{SOCKET_BIND_WORKER_PATH, bind_inherited_server_socket, bind_private_server_socket};

const CHILD: &str = "PI_TEST_DAEMON_SOCKET_CREATION_CHILD";
const PARENT_UMASK: &str = "PI_TEST_DAEMON_SOCKET_PARENT_UMASK";
const SOCKET_NAME: &str = "server.sock";
const TEST_NAME: &str = "cli::server_daemon::socket_tests::private_socket_creation_and_umask_restoration";

#[tokio::test]
async fn private_socket_creation_and_umask_restoration() {
    if let Some(path) = std::env::var_os(SOCKET_BIND_WORKER_PATH) {
        run_socket_probe_worker(Path::new(&path));
    }
    if std::env::var_os(CHILD).is_none() {
        run_socket_probe_in_subprocess().await;
        return;
    }

    let masks = [0o027, 0o427, 0o627];
    umask(Mode::from_raw_mode(masks[0]));
    let directories = masks.map(|_| tempfile::tempdir().unwrap());
    for (inherited, directory) in masks.into_iter().zip(directories) {
        umask(Mode::from_raw_mode(inherited));
        check_umask_after_bind_error(directory.path(), inherited);
        check_private_socket_creation(directory.path(), inherited);
    }
}

async fn run_socket_probe_in_subprocess() {
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", TEST_NAME]).env(CHILD, "1").kill_on_drop(true);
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

fn run_socket_probe_worker(path: &Path) -> ! {
    let code = bind_inherited_server_socket(path);
    // The daemon-side test is still waiting for this process to exit.
    let expected_parent_mask = std::env::var(PARENT_UMASK).unwrap();
    let parent = getppid().unwrap().as_raw_nonzero();
    let parent_status = format!("/proc/{parent}/status");
    assert_eq!(read_umask(&parent_status), expected_parent_mask, "parent during bind");
    assert_eq!(read_umask("/proc/thread-self/status"), "0177", "bind worker");
    if code == 0 {
        assert!(
            socket_acceptconn(std::io::stdin()).unwrap(),
            "bind worker must leave the inherited socket listening before it exits"
        );
    }
    std::process::exit(code);
}

fn socket_probe_worker(inherited: u32) -> Command {
    let mut worker = Command::new(std::env::current_exe().unwrap());
    worker
        .args(["--exact", TEST_NAME, "--nocapture"])
        .env(PARENT_UMASK, format!("{inherited:04o}"));
    worker
}

fn check_umask_after_bind_error(directory: &Path, inherited: u32) {
    let path = directory.join("occupied.sock");
    symlink("missing", &path).unwrap();
    let error = bind_private_server_socket(&path, socket_probe_worker(inherited)).unwrap_err();
    assert_unchanged_umask(inherited, "after a failed bind");
    assert_eq!(
        encode_node_utf8(&error),
        format!("listen EADDRINUSE: address already in use {}", path.display()),
    );
}

fn check_private_socket_creation(directory: &Path, inherited: u32) {
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(
        &watch,
        directory,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB,
    )
    .unwrap();
    let path = directory.join(SOCKET_NAME);
    let listener = bind_private_server_socket(&path, socket_probe_worker(inherited))
        .unwrap_or_else(|error| panic!("{}", encode_node_utf8(&error)));
    assert!(
        socket_acceptconn(&listener).unwrap(),
        "daemon receives a listening socket"
    );
    assert_unchanged_umask(inherited, "after a successful bind");
    let metadata = std::fs::symlink_metadata(&path).unwrap();
    assert!(metadata.file_type().is_socket());
    assert_eq!(metadata.permissions().mode() & 0o7777, 0o600, "umask {inherited:04o}");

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

fn assert_unchanged_umask(expected: u32, operation: &str) {
    assert_eq!(
        read_umask("/proc/thread-self/status"),
        format!("{expected:04o}"),
        "umask {operation}"
    );
}

fn read_umask(status_file: &str) -> String {
    let status = std::fs::read_to_string(status_file).unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("Umask:"))
        .unwrap()
        .trim()
        .to_owned()
}
