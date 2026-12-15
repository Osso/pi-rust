//! Node filesystem IO boundaries, error messages and metadata shared by callers.
//!
//! Raw errno names reuse the existing platform table; unproven descriptions retain
//! the previous std display text. This is not a complete libuv strerror port.

mod inspect;
mod temp;
pub(crate) use inspect::inspect_console_error;
use inspect::inspect_string;
pub use inspect::{InspectStyle, inspect_console_value, inspect_console_value_with_colors, stylize};
pub use temp::mkdtemp;

#[cfg(unix)]
use rustix::io::Errno;
use std::io;
use std::path::Path;

use crate::js_format;
use crate::js_json::{JsString, JsValue, encode_node_utf8};
use crate::node_error::NativeNodeError;

/// Node's `existsSync`: encode the path at the filesystem boundary and return false on lookup errors.
pub fn exists_sync(path: &JsString) -> bool {
    Path::new(&encode_node_utf8(path)).exists()
}

/// Node fs.promises.realpath: validate before IO, retain the original native error.
pub async fn realpath(path: &JsString) -> Result<JsString, Box<NativeNodeError>> {
    let encoded = encode_realpath_argument(path)?;
    tokio::fs::canonicalize(encoded)
        .await
        .map(|path| decode_node_path(path.as_os_str()))
        .map_err(|error| Box::new(node_fs_error_record(&error, "realpath", path).into()))
}

/// Node realpathSync.native, not the default JavaScript realpathSync lstat walk.
/// Use for synchronous callers that consume the native binding or catch lookup failures.
pub fn realpath_sync_native(path: &JsString) -> Result<JsString, Box<NativeNodeError>> {
    let encoded = encode_realpath_argument(path)?;
    std::fs::canonicalize(encoded)
        .map(|path| decode_node_path(path.as_os_str()))
        .map_err(|error| Box::new(node_fs_error_record(&error, "realpath", path).into()))
}

fn encode_realpath_argument(path: &JsString) -> Result<String, Box<NativeNodeError>> {
    if let Some(error) = node_path_argument_error(path) {
        return Err(Box::new(error.into()));
    }
    Ok(encode_node_utf8(path))
}

#[cfg(windows)]
pub fn decode_node_path(path: &std::ffi::OsStr) -> JsString {
    use std::os::windows::ffi::OsStrExt;
    JsString::from_utf16(path.encode_wide().collect::<Vec<_>>())
}

#[cfg(unix)]
/// Decode a POSIX OS path at Node's UTF-8 byte-ingress boundary.
/// Invalid sequences become U+FFFD; native JS strings must not use this decoder.
pub fn decode_node_path(path: &std::ffi::OsStr) -> JsString {
    JsString::from(String::from_utf8_lossy(path.as_encoded_bytes()).as_ref())
}

/// Node's path argument validation error, without invented IO syscall/errno fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodePathArgumentError {
    pub name: &'static str,
    pub code: &'static str,
    pub message: JsString,
}

/// Validate a native string path before entering a Node filesystem operation.
/// ERR_INVALID_ARG_VALUE inspects the value, then truncates at 128 UTF-16 units.
pub fn node_path_argument_error(path: &JsString) -> Option<NodePathArgumentError> {
    let error = crate::node_child_process::validate_string_argument(
        "path",
        "must be a string, Uint8Array, or URL without null bytes",
        path,
    )
    .err()?;
    Some(NodePathArgumentError {
        name: "TypeError",
        code: "ERR_INVALID_ARG_VALUE",
        message: error.message,
    })
}

/// Shared ERR_INVALID_ARG_VALUE inspection/truncation for Node IO boundaries.
pub fn invalid_argument_value_message(name: impl Into<JsString>, reason: &str, value: &JsString) -> JsString {
    let name = name.into();
    let inspected = inspect_argument_value(value);
    let mut received: Vec<u16> = inspected.units().iter().copied().take(128).collect();
    if inspected.len() > 128 {
        received.extend("...".encode_utf16());
    }
    let kind = if name.contains('.') { "property" } else { "argument" };
    let mut message = js_format!("The {} '{}' {}. Received ", kind, name, reason);
    message.push_str(JsString::from_utf16(received));
    message
}

fn inspect_argument_value(argument: &JsString) -> JsString {
    // util.inspect's default maxStringLength is 10000 UTF-16 units; only its
    // first 128 inspected units can reach Node's path-validation diagnostic.
    let value = argument.slice(0, 10000);
    if value.len() > 76 {
        JsString::join(value.split_inclusive('\n').map(|part| inspect_string(&part)), " +\n  ")
    } else {
        inspect_string(&value)
    }
}

/// Node Error name, message and own filesystem metadata (stack is caller-owned).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFsError {
    pub name: &'static str,
    pub errno: Option<i32>,
    pub code: String,
    pub syscall: JsString,
    pub path: Option<JsString>,
    pub message: JsString,
}

impl NodeFsError {
    /// Node's uncaught-error line and own properties, excluding JS stack frames.
    /// `spawnargs` is present only for a `spawnSync` failure.
    pub fn console_message(&self, spawnargs: Option<&[JsString]>) -> JsString {
        let mut error = NativeNodeError::from(self.clone());
        if let Some(args) = spawnargs {
            error = error.with_property(
                "spawnargs",
                JsValue::Array(args.iter().cloned().map(JsValue::String).collect()),
            );
        }
        error.console_message()
    }
}

/// Originating whole-file read API: Node gives these different EISDIR shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeReadApi {
    ReadFileSync,
    PromisesReadFile,
}

/// Construct a Node filesystem error without touching the filesystem.
///
/// Pass the failing Node syscall, e.g. `open`, `read`, `mkdir`, or `scandir`.
/// Raw EISDIR from `read` and `uv_cwd` errors have no path. Deleted-CWD ENOENT
/// retains Node's contextual message. ErrorKind-only errors have no invented
/// errno. Negative errno compatibility with Node is limited to Unix.
pub fn node_fs_error_record(error: &io::Error, syscall: &str, path: &JsString) -> NodeFsError {
    format_fs_error_record(error, syscall, Some(path), NodeReadApi::ReadFileSync)
}

fn node_error_description(error: &io::Error, code: &str) -> String {
    if let Some(errno) = error.raw_os_error() {
        return node_errno_description(errno);
    }
    match error.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::PermissionDenied
        | io::ErrorKind::IsADirectory
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::AlreadyExists
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::DirectoryNotEmpty => LIBUV_ERRORS
            .iter()
            .find_map(|(_, name, description)| (*name == code).then_some(*description))
            .expect("mapped ErrorKind has a libuv description")
            .to_owned(),
        _ => error.to_string(),
    }
}

fn format_fs_error_record(error: &io::Error, syscall: &str, path: Option<&JsString>, api: NodeReadApi) -> NodeFsError {
    // Node's fs binding reports its UTF-8 path back after the OS boundary.
    // Other origins (spawn, sockets, argument validation) must not use this repair.
    let pathless = path.is_none();
    let path = path
        .map(|path| JsString::from(encode_node_utf8(path)))
        .unwrap_or_default();
    let code = node_error_code(error);
    let description = node_error_description(error, &code);
    let omit_path = pathless
        || syscall == "uv_cwd"
        || (matches!(syscall, "write" | "close" | "fsync") && path.is_empty())
        || (api == NodeReadApi::ReadFileSync
            && syscall == "read"
            && code == "EISDIR"
            && error.raw_os_error().is_some());
    let message = if syscall == "uv_cwd" && code == "ENOENT" {
        js_format!(
            "{}: process.cwd failed with error {}, the current working directory was likely removed without changing the working directory, uv_cwd",
            code,
            description
        )
    } else if omit_path {
        js_format!("{}: {}, {}", code, description, syscall)
    } else {
        js_format!("{}: {}, {} '{}'", code, description, syscall, path)
    };
    NodeFsError {
        name: "Error",
        errno: error.raw_os_error().and_then(i32::checked_neg),
        code,
        syscall: syscall.into(),
        path: if omit_path { None } else { Some(path) },
        message,
    }
}

/// Node filesystem message; the record API additionally exposes metadata.
pub fn node_fs_error(error: &io::Error, syscall: &str, path: &JsString) -> JsString {
    node_fs_error_record(error, syscall, path).message
}

/// Two-path syscalls (`rename`, `copyfile`) append the repaired destination as ` -> 'dest'`.
pub fn node_fs_dest_error(error: &io::Error, syscall: &str, path: &JsString, dest: &JsString) -> JsString {
    let dest = JsString::from(encode_node_utf8(dest));
    js_format!("{} -> '{}'", node_fs_error(error, syscall, path), dest)
}

/// Whole-file read failure: directory reads use `read`, other failures use `open`.
pub fn node_read_error_record(error: &io::Error, path: &JsString, api: NodeReadApi) -> NodeFsError {
    let syscall = if error.kind() == io::ErrorKind::IsADirectory {
        "read"
    } else {
        "open"
    };
    format_fs_error_record(error, syscall, Some(path), api)
}

/// Node `readFileSync` message, including its pathless raw EISDIR/read shape.
pub fn node_read_error(error: &io::Error, path: &JsString) -> JsString {
    node_read_error_record(error, path, NodeReadApi::ReadFileSync).message
}

/// Node `promises.readFile` message, retaining the path on EISDIR/read.
pub fn node_promises_read_error(error: &io::Error, path: &JsString) -> JsString {
    node_read_error_record(error, path, NodeReadApi::PromisesReadFile).message
}

/// ChildProcess spawn errors: deferred launch failures include the executable;
/// synchronous libuv failures (for example ENOTDIR) use the bare `spawn` syscall.
pub fn node_spawn_error_record(error: &io::Error, program: &JsString) -> NodeFsError {
    let code = node_error_code(error);
    let deferred = matches!(code.as_str(), "EACCES" | "EAGAIN" | "EMFILE" | "ENFILE" | "ENOENT");
    let syscall = if deferred {
        js_format!("spawn {}", program)
    } else {
        "spawn".into()
    };
    NodeFsError {
        name: "Error",
        errno: error.raw_os_error().and_then(i32::checked_neg),
        message: js_format!("{} {}", syscall, code),
        code,
        syscall,
        path: deferred.then(|| program.to_owned()),
    }
}

/// Unix pipe connection errors use Node's path-bearing stream diagnostic.
pub fn node_unix_connect_error(error: &io::Error, path: &JsString) -> JsString {
    js_format!("connect {} {}", node_error_code(error), path)
}

/// TCP and Unix pipe listen failures. Only Unix maps an absent bind parent to EACCES.
pub fn node_unix_listen_error(error: &io::Error, path: &JsString) -> JsString {
    #[cfg(unix)]
    let missing_parent = io::Error::from_raw_os_error(Errno::ACCESS.raw_os_error());
    #[cfg(unix)]
    let error = if error.kind() == io::ErrorKind::NotFound {
        &missing_parent
    } else {
        error
    };
    let code = node_error_code(error);
    js_format!("listen {}: {} {}", code, node_error_description(error, &code), path)
}

/// A read from an already-open file reports `read` without the open path.
pub fn node_file_read_error_record(error: &io::Error) -> NodeFsError {
    format_fs_error_record(error, "read", None, NodeReadApi::ReadFileSync)
}

/// A write to an already-open file reports `write` without the open path.
pub fn node_file_write_error_record(error: &io::Error) -> NodeFsError {
    node_fs_error_record(error, "write", &JsString::default())
}

/// Writable pipe callback errors use `write EPIPE`, without a filesystem path.
pub fn node_pipe_write_error_record(error: &io::Error) -> NodeFsError {
    node_stream_error_record(error, "write")
}

/// Pipe/socket stream errors retain the originating read/write syscall.
pub fn node_stream_error_record(error: &io::Error, syscall: &str) -> NodeFsError {
    let code = node_error_code(error);
    NodeFsError {
        name: "Error",
        errno: error.raw_os_error().and_then(i32::checked_neg),
        message: js_format!("{} {}", syscall, code),
        code,
        syscall: syscall.into(),
        path: None,
    }
}

/// `rmSync(path)` rejects directories without recursive mode using SystemError's
/// message, unlike the ordinary `unlinkSync` EISDIR formatting.
pub fn node_rm_error(error: &io::Error, path: &JsString) -> JsString {
    if error.kind() == io::ErrorKind::IsADirectory {
        return js_format!("Path is a directory: rm returned EISDIR (is a directory) {}", path);
    }
    node_rm_recursive_error_record(error, path).message
}

#[cfg(windows)]
pub fn node_rm_recursive_error_record(error: &io::Error, path: &JsString) -> NodeFsError {
    node_fs_error_record(error, "rm", path)
}

#[cfg(unix)]
/// Node rmSync's C++ filesystem errors use positive errno and syscall `rm`,
/// unlike libuv unlink/rmdir errors. Source: node_file.cc::RmSync1778-1803.
pub fn node_rm_recursive_error_record(error: &io::Error, path: &JsString) -> NodeFsError {
    let (errno, code, description) = match error.raw_os_error() {
        Some(errno) if errno == Errno::PERM.raw_os_error() => (errno, "EPERM", "Operation not permitted:".to_owned()),
        Some(errno) if errno == Errno::NOTEMPTY.raw_os_error() => {
            (errno, "ENOTEMPTY", "Directory not empty:".to_owned())
        }
        Some(errno) if errno == Errno::NOTDIR.raw_os_error() => (errno, "ENOTDIR", "Not a directory:".to_owned()),
        Some(errno) if errno == Errno::ACCESS.raw_os_error() => (errno, "EACCES", "Permission denied:".to_owned()),
        other => {
            let description = other.map_or_else(
                || error.to_string(),
                |errno| nix::errno::Errno::from_raw(errno).desc().to_owned(),
            );
            (-4094, "", format!("Unknown error: {description}"))
        }
    };
    let path = JsString::from(encode_node_utf8(path));
    NodeFsError {
        name: "Error",
        errno: Some(errno),
        code: code.to_owned(),
        syscall: "rm".into(),
        message: js_format!("{}, {} '{}'", code, description, path),
        path: Some(path),
    }
}

/// Node `error.code` for an `io::Error`: the raw OS errno name first, then the
/// `ErrorKind` mapping for errors std constructs without an errno.
pub fn node_error_code(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => node_errno_name(code).map_or_else(|| os_errno_name(code), str::to_owned),
        None => error_kind_code(error.kind()).to_owned(),
    }
}

/// Node/libuv `uv_err_name` for a positive raw OS error number.
pub fn node_errno_name(code: i32) -> Option<&'static str> {
    #[cfg(windows)]
    return Some(error_kind_code(io::Error::from_raw_os_error(code).kind()));
    #[cfg(unix)]
    LIBUV_ERRORS
        .iter()
        .find_map(|(errno, name, _)| (*errno == code).then_some(*name))
}

/// Node/libuv `uv_strerror`, including Node's exact unknown-number diagnostic.
pub fn node_errno_description(code: i32) -> String {
    #[cfg(windows)]
    return io::Error::from_raw_os_error(code).to_string();
    #[cfg(unix)]
    LIBUV_ERRORS
        .iter()
        .find_map(|(errno, _, description)| (*errno == code).then_some(*description))
        .map_or_else(|| os_errno_description(code), str::to_owned)
}

/// Name for an errno libuv does not know (e.g. EDQUOT), from the OS errno table.
fn os_errno_name(code: i32) -> String {
    #[cfg(unix)]
    if let Some(errno) = known_os_errno(code) {
        return format!("{errno:?}");
    }
    unknown_system_error(code)
}

/// Lowercase OS description for an errno libuv does not know, in libuv's style.
fn os_errno_description(code: i32) -> String {
    #[cfg(unix)]
    if let Some(errno) = known_os_errno(code) {
        return errno.desc().to_lowercase();
    }
    unknown_system_error(code)
}

#[cfg(unix)]
fn known_os_errno(code: i32) -> Option<nix::errno::Errno> {
    let errno = nix::errno::Errno::from_raw(code);
    (errno != nix::errno::Errno::UnknownErrno).then_some(errno)
}

fn unknown_system_error(code: i32) -> String {
    format!("Unknown system error {}", -i64::from(code))
}

fn error_kind_code(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::NotFound => "ENOENT",
        #[cfg(windows)]
        io::ErrorKind::AddrInUse => "EADDRINUSE",
        #[cfg(windows)]
        io::ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        #[cfg(windows)]
        io::ErrorKind::BrokenPipe => "EPIPE",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::IsADirectory => "EISDIR",
        io::ErrorKind::NotADirectory => "ENOTDIR",
        io::ErrorKind::AlreadyExists => "EEXIST",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        _ => "EIO",
    }
}

// Node 26.11.1 / libuv 1.52.1, Linux x64: util.getSystemErrorMap().
// Positive magnitudes match io::Error::raw_os_error at the Rust boundary.
static LIBUV_ERRORS: &[(i32, &str, &str)] = &[
    (4095, "EOF", "end of file"),
    (4094, "UNKNOWN", "unknown error"),
    (4080, "ECHARSET", "invalid Unicode character"),
    (3014, "EAI_PROTOCOL", "resolved protocol is unknown"),
    (3013, "EAI_BADHINTS", "invalid value for hints"),
    (3011, "EAI_SOCKTYPE", "socket type not supported"),
    (3010, "EAI_SERVICE", "service not available for socket type"),
    (3009, "EAI_OVERFLOW", "argument buffer overflow"),
    (3008, "EAI_NONAME", "unknown node or service"),
    (3007, "EAI_NODATA", "no address"),
    (3006, "EAI_MEMORY", "out of memory"),
    (3005, "EAI_FAMILY", "ai_family not supported"),
    (3004, "EAI_FAIL", "permanent failure"),
    (3003, "EAI_CANCELED", "request canceled"),
    (3002, "EAI_BADFLAGS", "bad ai_flags value"),
    (3001, "EAI_AGAIN", "temporary failure"),
    (3000, "EAI_ADDRFAMILY", "address family not supported"),
    (4028, "EFTYPE", "inappropriate file type or format"),
    (125, "ECANCELED", "operation canceled"),
    (121, "EREMOTEIO", "remote I/O error"),
    (114, "EALREADY", "connection already in progress"),
    (113, "EHOSTUNREACH", "host is unreachable"),
    (112, "EHOSTDOWN", "host is down"),
    (111, "ECONNREFUSED", "connection refused"),
    (110, "ETIMEDOUT", "connection timed out"),
    (108, "ESHUTDOWN", "cannot send after transport endpoint shutdown"),
    (107, "ENOTCONN", "socket is not connected"),
    (106, "EISCONN", "socket is already connected"),
    (105, "ENOBUFS", "no buffer space available"),
    (104, "ECONNRESET", "connection reset by peer"),
    (103, "ECONNABORTED", "software caused connection abort"),
    (101, "ENETUNREACH", "network is unreachable"),
    (100, "ENETDOWN", "network is down"),
    (99, "EADDRNOTAVAIL", "address not available"),
    (98, "EADDRINUSE", "address already in use"),
    (97, "EAFNOSUPPORT", "address family not supported"),
    (95, "ENOTSUP", "operation not supported on socket"),
    (94, "ESOCKTNOSUPPORT", "socket type not supported"),
    (93, "EPROTONOSUPPORT", "protocol not supported"),
    (92, "ENOPROTOOPT", "protocol not available"),
    (91, "EPROTOTYPE", "protocol wrong type for socket"),
    (90, "EMSGSIZE", "message too long"),
    (89, "EDESTADDRREQ", "destination address required"),
    (88, "ENOTSOCK", "socket operation on non-socket"),
    (84, "EILSEQ", "illegal byte sequence"),
    (75, "EOVERFLOW", "value too large for defined data type"),
    (71, "EPROTO", "protocol error"),
    (64, "ENONET", "machine is not on the network"),
    (61, "ENODATA", "no data available"),
    (49, "EUNATCH", "protocol driver not attached"),
    (40, "ELOOP", "too many symbolic links encountered"),
    (39, "ENOTEMPTY", "directory not empty"),
    (38, "ENOSYS", "function not implemented"),
    (36, "ENAMETOOLONG", "name too long"),
    (34, "ERANGE", "result too large"),
    (32, "EPIPE", "broken pipe"),
    (31, "EMLINK", "too many links"),
    (30, "EROFS", "read-only file system"),
    (29, "ESPIPE", "invalid seek"),
    (28, "ENOSPC", "no space left on device"),
    (27, "EFBIG", "file too large"),
    (26, "ETXTBSY", "text file is busy"),
    (25, "ENOTTY", "inappropriate ioctl for device"),
    (24, "EMFILE", "too many open files"),
    (23, "ENFILE", "file table overflow"),
    (22, "EINVAL", "invalid argument"),
    (21, "EISDIR", "illegal operation on a directory"),
    (20, "ENOTDIR", "not a directory"),
    (19, "ENODEV", "no such device"),
    (18, "EXDEV", "cross-device link not permitted"),
    (17, "EEXIST", "file already exists"),
    (16, "EBUSY", "resource busy or locked"),
    (14, "EFAULT", "bad address in system call argument"),
    (13, "EACCES", "permission denied"),
    (12, "ENOMEM", "not enough memory"),
    (11, "EAGAIN", "resource temporarily unavailable"),
    (9, "EBADF", "bad file descriptor"),
    (8, "ENOEXEC", "exec format error"),
    (7, "E2BIG", "argument list too long"),
    (6, "ENXIO", "no such device or address"),
    (5, "EIO", "i/o error"),
    (4, "EINTR", "interrupted system call"),
    (3, "ESRCH", "no such process"),
    (2, "ENOENT", "no such file or directory"),
    (1, "EPERM", "operation not permitted"),
];
