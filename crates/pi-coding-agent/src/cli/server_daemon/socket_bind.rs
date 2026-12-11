//! Binds the private daemon and federation sockets through a masked bind worker.

use super::*;

pub(super) const SERVER_DIR_MODE: u32 = 0o700;
pub(super) const SOCKET_BIND_WORKER_MODE: &str = "--internal-server-socket-bind";
pub(super) const FEDERATION_BIND_WORKER_MODE: &str = "--internal-server-federation-socket-bind";
pub(super) const SOCKET_BIND_WORKER_PATH: &str = "PI_INTERNAL_SERVER_SOCKET_BIND_PATH";
pub(super) const SOCKET_CREATION_MASK: Mode = Mode::from_raw_mode(0o177);
pub(super) const FEDERATION_SOCKET_CREATION_MASK: Mode = Mode::from_raw_mode(0o117);
// Keep mio's UnixListener::bind backlog.
pub(super) const SOCKET_LISTEN_BACKLOG: i32 = if cfg!(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_vendor = "apple"
)) {
    -1
} else if cfg!(any(target_os = "redox", target_os = "espidf", target_os = "horizon")) {
    128
} else {
    nix::libc::SOMAXCONN
};

#[cfg(unix)]
pub(super) async fn bind_server_listener(
    path: &Path,
    find_bind_worker: impl FnOnce() -> io::Result<PathBuf>,
) -> Result<(UnixListener, PathBuf), JsString> {
    prepare_socket_directory(path)?;
    remove_stale_socket(path).await?;
    let executable =
        find_bind_worker().map_err(|error| JsString::from(format!("find socket bind worker executable: {error}")))?;
    let mut worker = Command::new(&executable);
    worker.arg(SOCKET_BIND_WORKER_MODE);
    let listener = bind_private_server_socket(path, worker)?;
    Ok((listener, executable))
}

#[cfg(unix)]
pub(in crate::cli) async fn bind_federation_listener(path: &Path, executable: &Path) -> Result<UnixListener, JsString> {
    // The shared-group directory must already exist; never create or chmod it.
    remove_stale_socket(path).await?;
    let mut worker = Command::new(executable);
    worker.arg(FEDERATION_BIND_WORKER_MODE);
    bind_private_server_socket(path, worker)
}

#[cfg(unix)]
pub(super) fn bind_private_server_socket(path: &Path, worker: Command) -> Result<UnixListener, JsString> {
    let listen_error = |error| unix_socket_listen_error(path, &error);
    // Keep the previous Tokio pathname-length check before creating the socket.
    UnixSocketAddr::from_pathname(path).map_err(listen_error)?;
    // Retain an owned fd that can be adopted without calling UnixSocket::listen.
    let listener_fd = UnixSocket::new_stream()
        .and_then(|socket| socket.as_fd().try_clone_to_owned())
        .map_err(listen_error)?;
    let worker_fd = listener_fd.try_clone().map_err(listen_error)?;
    run_socket_bind_worker(worker, path, worker_fd)?;
    UnixListener::from_std(StdUnixListener::from(listener_fd)).map_err(listen_error)
}

#[cfg(unix)]
pub(super) fn run_socket_bind_worker(mut worker: Command, path: &Path, socket: OwnedFd) -> Result<(), JsString> {
    let output = worker
        .env(SOCKET_BIND_WORKER_PATH, path)
        .stdin(Stdio::from(socket))
        .stdout(Stdio::null())
        .output()
        .map_err(|error| JsString::from(format!("start socket bind worker for {}: {error}", path.display())))?;
    if output.status.success() {
        return Ok(());
    }
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    let diagnostic = diagnostic.trim();
    if let (Some(1), Ok(errno)) = (output.status.code(), diagnostic.parse::<i32>()) {
        return Err(unix_socket_listen_error(path, &io::Error::from_raw_os_error(errno)));
    }
    Err(format!("socket bind worker failed ({}): {diagnostic}", output.status).into())
}

/// Dispatches the private bind worker before starting the CLI runtime.
#[cfg(unix)]
#[doc(hidden)]
pub fn run_internal_server_socket_bind_worker() -> Option<i32> {
    let command = std::env::args_os().nth(1)?;
    let mask = if command == SOCKET_BIND_WORKER_MODE {
        SOCKET_CREATION_MASK
    } else if command == FEDERATION_BIND_WORKER_MODE {
        FEDERATION_SOCKET_CREATION_MASK
    } else {
        return None;
    };
    let path = std::env::var_os(SOCKET_BIND_WORKER_PATH)?;
    Some(bind_inherited_server_socket(Path::new(&path), mask))
}

#[cfg(unix)]
pub(super) fn bind_inherited_server_socket(path: &Path, creation_mask: Mode) -> i32 {
    let result = SocketAddrUnix::new(path).and_then(|address| {
        // Only this child changes its mask. Bind and listen on the daemon's
        // socket without making readiness wait for the child to exit.
        let socket = io::stdin();
        umask(creation_mask);
        bind(&socket, &address)?;
        listen(socket, SOCKET_LISTEN_BACKLOG)
    });
    if let Err(error) = result {
        eprintln!("{}", error.raw_os_error());
        return 1;
    }
    0
}

#[cfg(unix)]
pub(super) fn prepare_socket_directory(path: &Path) -> Result<(), JsString> {
    let directory = path
        .parent()
        .ok_or_else(|| JsString::from("Server socket path has no parent directory"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(SERVER_DIR_MODE)
        .create(directory)
        .map_err(|error| socket_fs_error("mkdir", directory, &error))?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(SERVER_DIR_MODE))
        .map_err(|error| socket_fs_error("chmod", directory, &error))
}
