//! `pi server connect`: relays stdio to the daemon socket.

use super::*;

/// With `link_host`, only a machine link of that host passes (`pi server --link HOST_ID`).
pub(super) async fn run_stdio_connector(path: &Path, link_host: Option<&str>) -> Result<(), JsString> {
    let socket = LocalStream::connect(path)
        .await
        .map_err(|error| unix_socket_connect_error(path, &error))?;
    relay_connector_stdio(socket, link_host)
        .await
        .map_err(|error| JsString::from(error.to_string()))
}

#[cfg(unix)]
pub(super) async fn relay_connector_stdio(socket: UnixStream, link_host: Option<&str>) -> io::Result<()> {
    let stdin = io::stdin();
    let file_stdin = connector_stdin_is_file(&stdin)?;
    // Tokio's stdin cannot cancel an in-flight read. The reader below waits for
    // stdin readiness or closure of the cancellation socket instead.
    let (cancel_read, cancel_write) = BlockingUnixStream::pair()?;
    let (sender, receiver) = mpsc::channel(1);
    let stdin_task = tokio::task::spawn_blocking(move || {
        if let Err(error) = read_connector_stdin(stdin.as_fd(), cancel_read.as_fd(), &sender) {
            let _ = sender.blocking_send(Err(error));
        }
    });
    let result = copy_connector_streams(socket, receiver, file_stdin, link_host).await;
    drop(cancel_write);
    let joined = stdin_task.await.map_err(io::Error::other);
    result.and(joined)
}

#[cfg(unix)]
pub(super) fn connector_stdin_is_file(stdin: &io::Stdin) -> io::Result<bool> {
    let kind = FileType::from_raw_mode(fstat(stdin)?.st_mode);
    Ok(matches!(
        kind,
        FileType::RegularFile | FileType::BlockDevice | FileType::CharacterDevice
    ) && !stdin.is_terminal())
}

pub(super) async fn copy_connector_streams(
    socket: LocalStream,
    stdin: mpsc::Receiver<io::Result<Vec<u8>>>,
    file_stdin: bool,
    link_host: Option<&str>,
) -> io::Result<()> {
    let (mut reader, mut writer) = socket.into_split();
    let input_to_socket = copy_connector_input(stdin, &mut writer, link_host);
    let socket_to_output = async {
        let mut stdout = tokio::io::stdout();
        tokio::io::copy(&mut reader, &mut stdout).await?;
        stdout.flush().await
    };
    tokio::pin!(input_to_socket, socket_to_output);
    let output_result = tokio::select! {
        result = &mut input_to_socket => {
            result?;
            if !file_stdin {
                return Ok(());
            }
            // Node's file-backed stdin ends without emitting `close`.
            socket_to_output.await
        }
        result = &mut socket_to_output => result,
    };
    match output_result {
        // A client that closed its stdout is a normal disconnect after socket connection.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

pub(super) async fn copy_connector_input(
    mut stdin: mpsc::Receiver<io::Result<Vec<u8>>>,
    writer: &mut OwnedWriteHalf,
    link_host: Option<&str>,
) -> io::Result<()> {
    if let Some(host) = link_host {
        let start = read_link_hello(&mut stdin, host).await?;
        writer.write_all(&start).await?;
    }
    while let Some(chunk) = stdin.recv().await {
        writer.write_all(&chunk?).await?;
    }
    writer.shutdown().await
}

/// Reads up to the end of the first frame, which must open a machine link for `host`, and marks the link
/// control-only. The daemon then takes link frames only, and closes the connection when it rejects the link.
async fn read_link_hello(stdin: &mut mpsc::Receiver<io::Result<Vec<u8>>>, host: &str) -> io::Result<Vec<u8>> {
    const MAX_HELLO_BYTES: usize = 64 * 1024;
    let mut start = Vec::new();
    while let Some(chunk) = stdin.recv().await {
        start.extend(chunk?);
        if let Some(end) = start.iter().position(|byte| *byte == b'\n') {
            let mut hello: serde_json::Value = serde_json::from_slice(&start[..end]).unwrap_or_default();
            if hello["type"] == "link_hello" && hello["hostId"] == host {
                hello["controlOnly"] = true.into();
                return Ok([hello.to_string().as_bytes(), &start[end..]].concat());
            }
            break;
        }
        if start.len() > MAX_HELLO_BYTES {
            break;
        }
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("This connection accepts only the machine link of {host}"),
    ))
}

#[cfg(unix)]
pub(super) fn read_connector_stdin(
    stdin: BorrowedFd<'_>,
    cancel: BorrowedFd<'_>,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
) -> io::Result<()> {
    let flags = fcntl_getfl(stdin)?;
    fcntl_setfl(stdin, flags | OFlags::NONBLOCK)?;
    let result = read_stdin_chunks(stdin, cancel, sender);
    let restored = fcntl_setfl(stdin, flags).map_err(io::Error::from);
    result.and(restored)
}

#[cfg(unix)]
pub(super) fn read_stdin_chunks(
    stdin: BorrowedFd<'_>,
    cancel: BorrowedFd<'_>,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
) -> io::Result<()> {
    let mut buffer = [0_u8; 8192];
    while wait_for_connector_stdin(stdin, cancel)? {
        let count = match rustix::io::read(stdin, &mut buffer[..]) {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        };
        if sender.blocking_send(Ok(buffer[..count].to_vec())).is_err() {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn wait_for_connector_stdin(stdin: BorrowedFd<'_>, cancel: BorrowedFd<'_>) -> io::Result<bool> {
    if cancel.as_raw_fd() as usize >= FD_SETSIZE {
        return Err(io::Error::other("stdin cancellation descriptor exceeds FD_SETSIZE"));
    }
    loop {
        let mut readable = FdSet::new();
        readable.insert(stdin);
        readable.insert(cancel);
        match select(None, &mut readable, None, None, None) {
            Ok(_) => return Ok(!readable.contains(cancel)),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

/// The connector is a standalone process. A blocking stdin read must not keep
/// the Tokio runtime alive after the daemon closes its end of the pipe.
#[cfg(windows)]
async fn relay_connector_stdio(socket: LocalStream, link_host: Option<&str>) -> io::Result<()> {
    let (sender, receiver) = mpsc::channel(1);
    std::thread::Builder::new()
        .name("pi-connector-stdin".into())
        .spawn(move || {
            use std::io::Read;
            let mut stdin = io::stdin().lock();
            let mut buffer = [0; 8192];
            loop {
                let chunk = match stdin.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => Ok(buffer[..count].to_vec()),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => Err(error),
                };
                let failed = chunk.is_err();
                if sender.blocking_send(chunk).is_err() || failed {
                    break;
                }
            }
        })?;
    copy_connector_streams(socket, receiver, false, link_host).await
}
