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

use super::socket_bind::{
    FEDERATION_SOCKET_CREATION_MASK, SOCKET_BIND_WORKER_PATH, SOCKET_CREATION_MASK, bind_inherited_server_socket,
    bind_private_server_socket,
};

const CHILD: &str = "PI_TEST_DAEMON_SOCKET_CREATION_CHILD";
const PARENT_UMASK: &str = "PI_TEST_DAEMON_SOCKET_PARENT_UMASK";
const BIND_UMASK: &str = "PI_TEST_DAEMON_SOCKET_BIND_UMASK";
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
        check_socket_creation(directory.path(), inherited, SOCKET_CREATION_MASK, "server.sock");
        check_socket_creation(
            directory.path(),
            inherited,
            FEDERATION_SOCKET_CREATION_MASK,
            "federation.sock",
        );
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
    let expected_bind_mask = std::env::var(BIND_UMASK).unwrap();
    let mask = u32::from_str_radix(&expected_bind_mask, 8).unwrap();
    let code = bind_inherited_server_socket(path, Mode::from_raw_mode(mask));
    // The daemon-side test is still waiting for this process to exit.
    let expected_parent_mask = std::env::var(PARENT_UMASK).unwrap();
    let parent = getppid().unwrap().as_raw_nonzero();
    let parent_status = format!("/proc/{parent}/status");
    assert_eq!(read_umask(&parent_status), expected_parent_mask, "parent during bind");
    assert_eq!(
        read_umask("/proc/thread-self/status"),
        expected_bind_mask,
        "bind worker"
    );
    if code == 0 {
        assert!(
            socket_acceptconn(std::io::stdin()).unwrap(),
            "bind worker must leave the inherited socket listening before it exits"
        );
    }
    std::process::exit(code);
}

fn socket_probe_worker(inherited: u32, creation_mask: Mode) -> Command {
    let mut worker = Command::new(std::env::current_exe().unwrap());
    worker
        .args(["--exact", TEST_NAME, "--nocapture"])
        .env(PARENT_UMASK, format!("{inherited:04o}"))
        .env(BIND_UMASK, format!("{:04o}", creation_mask.as_raw_mode()));
    worker
}

fn check_umask_after_bind_error(directory: &Path, inherited: u32) {
    let path = directory.join("occupied.sock");
    symlink("missing", &path).unwrap();
    for mask in [SOCKET_CREATION_MASK, FEDERATION_SOCKET_CREATION_MASK] {
        let error = bind_private_server_socket(&path, socket_probe_worker(inherited, mask)).unwrap_err();
        assert_unchanged_umask(inherited, "after a failed bind");
        assert_eq!(
            encode_node_utf8(&error),
            format!("listen EADDRINUSE: address already in use {}", path.display()),
        );
    }
}

fn check_socket_creation(directory: &Path, inherited: u32, creation_mask: Mode, socket_name: &str) {
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(
        &watch,
        directory,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB,
    )
    .unwrap();
    let path = directory.join(socket_name);
    let listener = bind_private_server_socket(&path, socket_probe_worker(inherited, creation_mask))
        .unwrap_or_else(|error| panic!("{}", encode_node_utf8(&error)));
    assert!(
        socket_acceptconn(&listener).unwrap(),
        "daemon receives a listening socket"
    );
    assert_unchanged_umask(inherited, "after a successful bind");
    let metadata = std::fs::symlink_metadata(&path).unwrap();
    assert!(metadata.file_type().is_socket());
    let expected_mode = 0o777 & !creation_mask.as_raw_mode();
    assert_eq!(
        metadata.permissions().mode() & 0o7777,
        expected_mode,
        "umask {inherited:04o}"
    );

    // Read queued metadata events after bind returns. Do not connect or sample a timing window.
    let mut buffer = [MaybeUninit::uninit(); 512];
    let mut reader = inotify::Reader::new(watch, &mut buffer);
    let mut socket_events = Vec::new();
    loop {
        match reader.next() {
            Ok(event) if event.file_name().map(std::ffi::CStr::to_bytes) == Some(socket_name.as_bytes()) => {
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
