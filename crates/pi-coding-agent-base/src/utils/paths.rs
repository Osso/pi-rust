use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::string::trim_js_units;

mod windows;

/// Options for the source `utils/paths.ts` input normalization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathInputOptions {
    pub trim: bool,
    pub expand_tilde: Option<bool>,
    pub home_dir: Option<JsString>,
    pub strip_at_prefix: bool,
    pub normalize_unicode_spaces: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathError {
    message: JsString,
    native: Option<Box<NativeNodeError>>,
}

impl PathError {
    fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
            native: None,
        }
    }

    pub fn native_error(&self) -> Option<&NativeNodeError> {
        self.native.as_deref()
    }

    pub fn message(&self) -> &JsString {
        &self.message
    }
}

impl std::fmt::Display for PathError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}
impl std::error::Error for PathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.native_error().map(|error| error as &dyn std::error::Error)
    }
}
impl From<NativeNodeError> for PathError {
    fn from(error: NativeNodeError) -> Self {
        Self {
            message: error.message.clone(),
            native: Some(Box::new(error)),
        }
    }
}

/// The source explicitly returns the original string after a realpath failure.
pub fn canonicalize_path(path: impl Into<JsString>) -> JsString {
    let path = path.into();
    let resolved = match node_resolve("", &path) {
        Ok(resolved) => resolved,
        Err(_) => return path,
    };
    read_realpath(resolved).unwrap_or(path)
}

/// Node's JS realpath walk retains input units in non-symlink components.
fn read_realpath(mut path: JsString) -> Result<JsString, PathError> {
    let mut known_hard = std::collections::HashSet::new();
    let mut links = RealpathLinks::default();
    let mut current = realpath_root(&path, &mut known_hard)?;
    let mut position = current.len();
    while position < path.len() {
        let previous = current;
        let next = path.units()[position..]
            .iter()
            .position(|&unit| unit == SEPARATOR)
            .map(|offset| position + offset);
        let end = next.unwrap_or(path.len());
        let base = path.slice(0, end);
        position = next.map_or(path.len(), |index| index + 1);
        current = path.slice(0, position);
        if known_hard.contains(&base) {
            if links.reached_pipe_or_socket {
                break;
            }
            continue;
        }
        let encoded = encode_node_utf8(&base);
        let metadata = std::fs::symlink_metadata(&encoded).map_err(|error| PathError::new(error.to_string()))?;
        if !metadata.file_type().is_symlink() {
            known_hard.insert(base);
            continue;
        }
        let target = links.read_target(std::path::Path::new(&encoded), &metadata)?;
        let resolved = node_resolve(previous, target)?;
        path = node_resolve(resolved, path.slice(position, path.len()))?;
        current = realpath_root(&path, &mut known_hard)?;
        position = current.len();
    }
    Ok(path)
}

/// The resolved root a realpath walk starts after. Like Node, Windows checks that it exists.
fn realpath_root(path: &JsString, known_hard: &mut std::collections::HashSet<JsString>) -> Result<JsString, PathError> {
    if !cfg!(windows) {
        return Ok("/".into());
    }
    let root = path.slice(0, windows::realpath_root_len(path.units()));
    if known_hard.insert(root.clone()) {
        std::fs::symlink_metadata(encode_node_utf8(&root)).map_err(|error| PathError::new(error.to_string()))?;
    }
    Ok(root)
}

/// Symlink targets read during one realpath walk, keyed by device and inode.
#[derive(Default)]
struct RealpathLinks {
    targets: std::collections::HashMap<(u64, u64), JsString>,
    /// Set from the most recently read link's target type.
    reached_pipe_or_socket: bool,
}

impl RealpathLinks {
    /// Reads the link target once per identity; repeated links reuse the cached target.
    fn read_target(&mut self, encoded: &std::path::Path, metadata: &std::fs::Metadata) -> Result<JsString, PathError> {
        let identity = link_identity(metadata);
        if let Some(target) = identity.and_then(|identity| self.targets.get(&identity)) {
            return Ok(target.clone());
        }
        let target_metadata = std::fs::metadata(encoded).map_err(|error| PathError::new(error.to_string()))?;
        self.reached_pipe_or_socket = is_pipe_or_socket(&target_metadata);
        let target = std::fs::read_link(encoded).map_err(|error| PathError::new(error.to_string()))?;
        let target = if cfg!(windows) {
            pi_js_compat::node_fs::decode_node_path(target.as_os_str())
        } else {
            JsString::from(target.to_string_lossy().as_ref())
        };
        if let Some(identity) = identity {
            self.targets.insert(identity, target.clone());
        }
        Ok(target)
    }
}

/// `(device, inode)`; `None` where the platform has no stable file identity.
fn link_identity(metadata: &std::fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

fn is_pipe_or_socket(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        metadata.file_type().is_fifo() || metadata.file_type().is_socket()
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

pub fn is_local_path(value: impl Into<JsString>) -> bool {
    let value = value.into();
    let trimmed = trim_js_units(value.units());
    !["npm:", "git:", "github:", "http:", "https:", "ssh:"]
        .iter()
        .any(|prefix| starts_with_ascii_case_insensitive(trimmed, prefix))
}

fn starts_with_ascii_case_insensitive(units: &[u16], prefix: &str) -> bool {
    units.len() >= prefix.len()
        && units.iter().zip(prefix.bytes()).all(|(&unit, byte)| {
            unit == u16::from(byte.to_ascii_lowercase()) || unit == u16::from(byte.to_ascii_uppercase())
        })
}

const NO_BREAK_SPACE: u16 = 0x00a0;
const EN_QUAD: u16 = 0x2000;
const HAIR_SPACE: u16 = 0x200a;
const NARROW_NO_BREAK_SPACE: u16 = 0x202f;
const MEDIUM_MATHEMATICAL_SPACE: u16 = 0x205f;
const IDEOGRAPHIC_SPACE: u16 = 0x3000;

fn is_unicode_path_space(unit: u16) -> bool {
    matches!(
        unit,
        NO_BREAK_SPACE | EN_QUAD..=HAIR_SPACE | NARROW_NO_BREAK_SPACE | MEDIUM_MATHEMATICAL_SPACE | IDEOGRAPHIC_SPACE
    )
}

fn normalize_path_options(input: JsString, options: &PathInputOptions) -> JsString {
    let units = if options.trim {
        trim_js_units(input.units())
    } else {
        input.units()
    };
    // Space replacement cannot introduce or remove '@', so skip it in the borrowed slice.
    let units = if options.strip_at_prefix {
        units.strip_prefix(&[u16::from(b'@')]).unwrap_or(units)
    } else {
        units
    };
    if options.normalize_unicode_spaces && units.iter().copied().any(is_unicode_path_space) {
        JsString::from_utf16(
            units
                .iter()
                .copied()
                .map(|unit| {
                    if is_unicode_path_space(unit) {
                        u16::from(b' ')
                    } else {
                        unit
                    }
                })
                .collect(),
        )
    } else if units.len() != input.len() {
        JsString::from_utf16(units.to_vec())
    } else {
        input
    }
}

pub fn normalize_path(input: impl Into<JsString>, options: &PathInputOptions) -> Result<JsString, PathError> {
    let normalized = normalize_path_options(input.into(), options);
    if options.expand_tilde.unwrap_or(true) {
        let home = options.home_dir.clone().map_or_else(home_directory, Ok)?;
        if normalized == "~" {
            return Ok(home);
        }
        let prefix = if cfg!(windows) && normalized.starts_with("~\\") {
            "~\\"
        } else {
            "~/"
        };
        if let Some(remainder) = normalized.strip_prefix(prefix) {
            return Ok(node_join(home, remainder));
        }
    }
    if normalized.starts_with("file://") {
        return file_url_to_path(&normalized);
    }
    Ok(normalized)
}

pub fn resolve_path(
    input: impl Into<JsString>,
    base_dir: impl Into<JsString>,
    options: &PathInputOptions,
) -> Result<JsString, PathError> {
    let normalized = normalize_path(input, options)?;
    let base = normalize_path(base_dir, &PathInputOptions::default())?;
    node_resolve(base, normalized)
}

pub fn get_cwd_relative_path(
    file_path: impl Into<JsString>,
    cwd: impl Into<JsString>,
) -> Result<Option<JsString>, PathError> {
    let resolved_cwd = resolve_path(cwd, process_cwd()?, &PathInputOptions::default())?;
    let resolved_path = resolve_path(file_path, &resolved_cwd, &PathInputOptions::default())?;
    Ok(relative_within_directory(&resolved_cwd, &resolved_path).map(|suffix| {
        if suffix.is_empty() {
            ".".into()
        } else {
            JsString::from_utf16(suffix.to_vec())
        }
    }))
}

pub fn format_path_relative_to_cwd_or_absolute(
    file_path: impl Into<JsString>,
    cwd: impl Into<JsString>,
) -> Result<JsString, PathError> {
    let cwd = cwd.into();
    let absolute = resolve_path(file_path, &cwd, &PathInputOptions::default())?;
    Ok(get_cwd_relative_path(&absolute, cwd)?.unwrap_or(absolute))
}

/// The actual argv binding, rather than the normalization functions, encodes text.
pub fn mark_path_ignored_by_cloud_sync(path: impl Into<JsString>) -> Result<(), Box<NativeNodeError>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use super::child_process::spawn_sync;
    use super::child_process::{ChildStdio, ChildStdioOptions, SpawnSyncOptions};
    let options = || SpawnSyncOptions {
        stdio: ChildStdioOptions {
            stdin: ChildStdio::Ignore,
            stdout: ChildStdio::Ignore,
            stderr: ChildStdio::Ignore,
        },
        ..Default::default()
    };
    let path = path.into();
    #[cfg(target_os = "macos")]
    for attribute in ["com.dropbox.ignored", "com.apple.fileprovider.ignore#P"] {
        spawn_sync(
            &"xattr".into(),
            &["-w".into(), attribute.into(), "1".into(), path.clone()],
            options(),
        )?;
    }
    #[cfg(target_os = "linux")]
    {
        spawn_sync(
            &"setfattr".into(),
            &[
                "-n".into(),
                "user.com.dropbox.ignored".into(),
                "-v".into(),
                "1".into(),
                path,
            ],
            options(),
        )?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (path, options);
    }
    Ok(())
}

pub fn process_cwd() -> Result<JsString, PathError> {
    pi_js_compat::process_cwd::cwd().map_err(PathError::from)
}

/// Native Node path operations: POSIX, or `path.win32` on Windows.
/// Separators, drive letters and dot components are ASCII; all other units are opaque.
pub fn node_is_absolute(path: impl Into<JsString>) -> bool {
    is_absolute_native(&path.into())
}

fn is_absolute_native(path: &JsString) -> bool {
    if cfg!(windows) {
        windows::is_absolute(path.units())
    } else {
        is_absolute_posix(path)
    }
}

fn is_absolute_posix(path: &JsString) -> bool {
    path.units().first() == Some(&SLASH_UNIT)
}

pub fn node_normalize(path: impl Into<JsString>) -> JsString {
    let path = path.into();
    if cfg!(windows) {
        return windows::normalize(path.units());
    }
    let trailing = path.units().last() == Some(&SLASH_UNIT);
    normalize_posix_paths(&path, &[], trailing)
}

fn normalize_posix_paths(first: &JsString, rest: &[&JsString], trailing: bool) -> JsString {
    const DOT: u16 = b'.' as u16;
    let absolute = is_absolute_posix(first);
    let paths = std::iter::once(first).chain(rest.iter().copied());
    let parts = reduce_path_components(paths.flat_map(posix_components), absolute);
    let mut result = Vec::with_capacity(first.len() + rest.iter().map(|path| path.len() + 1).sum::<usize>());
    if absolute {
        result.push(SLASH_UNIT);
    }
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            result.push(SLASH_UNIT);
        }
        result.extend_from_slice(part);
    }
    if result.is_empty() {
        result.push(DOT);
    }
    if trailing && result != [SLASH_UNIT] {
        result.push(SLASH_UNIT);
    }
    JsString::from_utf16(result)
}

fn reduce_path_components<'a>(components: impl Iterator<Item = &'a [u16]>, absolute: bool) -> Vec<&'a [u16]> {
    const DOT: u16 = b'.' as u16;
    let mut parts: Vec<&[u16]> = Vec::new();
    for part in components {
        match part {
            [DOT] => {}
            [DOT, DOT] => {
                if parts.last().is_some_and(|&last| last != [DOT, DOT]) {
                    parts.pop();
                } else if !absolute {
                    parts.push(part);
                }
            }
            _ => parts.push(part),
        }
    }
    parts
}

pub fn node_join(base: impl Into<JsString>, tail: impl Into<JsString>) -> JsString {
    let base = base.into();
    let tail = tail.into();
    if cfg!(windows) {
        return windows::join(base.units(), tail.units());
    }
    if base.is_empty() {
        return node_normalize(tail);
    }
    if tail.is_empty() {
        return node_normalize(base);
    }
    let trailing = tail.units().last() == Some(&SLASH_UNIT);
    normalize_posix_paths(&base, &[&tail], trailing)
}

pub fn node_resolve(base: impl Into<JsString>, tail: impl Into<JsString>) -> Result<JsString, PathError> {
    resolve_native(&base.into(), &tail.into()).map_err(PathError::from)
}

fn resolve_native(base: &JsString, tail: &JsString) -> Result<JsString, NativeNodeError> {
    if cfg!(windows) {
        windows::resolve(base.units(), tail.units())
    } else {
        resolve_posix(base, tail)
    }
}

fn resolve_posix(base: &JsString, tail: &JsString) -> Result<JsString, NativeNodeError> {
    if is_absolute_posix(tail) {
        return Ok(normalize_posix_paths(tail, &[], false));
    }
    if is_absolute_posix(base) {
        return Ok(normalize_posix_paths(base, &[tail], false));
    }
    let cwd = pi_js_compat::process_cwd::cwd()?;
    Ok(normalize_posix_paths(&cwd, &[base, tail], false))
}

const SLASH_UNIT: u16 = b'/' as u16;
/// Node's native `path.sep`.
const SEPARATOR: u16 = if cfg!(windows) { windows::BACKSLASH } else { SLASH_UNIT };

/// Replace the resolved home directory with `~`. A relative home is resolved against cwd.
pub fn shorten_home_path(path: &JsString, home_dir: &JsString) -> Result<JsString, NativeNodeError> {
    if home_dir.is_empty() || !is_absolute_native(path) {
        return Ok(path.clone());
    }
    let home = resolve_native(&JsString::default(), home_dir)?;
    let target = resolve_native(&JsString::default(), path)?;
    Ok(abbreviate_resolved_home(path, &target, &home))
}

/// Display the resolved path relative to home, keeping the original spelling outside home.
/// `path` and `home` must be absolute and normalized by native `resolve`.
pub fn abbreviate_resolved_home(original: &JsString, path: &JsString, home: &JsString) -> JsString {
    match relative_within_directory(home, path) {
        Some([]) => "~".into(),
        Some(suffix) => JsString::from_utf16([&[b'~' as u16, SEPARATOR], suffix].concat()),
        None => original.clone(),
    }
}

/// Both paths must be resolved native paths: absolute, with no trailing separator except root.
fn relative_within_directory<'a>(directory: &JsString, path: &'a JsString) -> Option<&'a [u16]> {
    if cfg!(windows) {
        return windows::relative_within_directory(directory.units(), path.units());
    }
    if directory == path {
        return Some(&[]);
    }
    let prefix = directory
        .units()
        .strip_suffix(&[SLASH_UNIT])
        .unwrap_or(directory.units());
    path.units().strip_prefix(prefix)?.strip_prefix(&[SLASH_UNIT])
}

pub fn relative_path(from: impl Into<JsString>, to: impl Into<JsString>) -> Result<JsString, PathError> {
    let from = from.into();
    let to = to.into();
    if from == to {
        return Ok(JsString::default());
    }
    relative_path_after_resolving(&from, &to)
}

/// `path.relative(path.resolve(from), path.resolve(to))`: resolve both inputs even when equal.
pub fn relative_path_after_resolving(from: &JsString, to: &JsString) -> Result<JsString, PathError> {
    if cfg!(windows) {
        return windows::relative(from.units(), to.units()).map_err(PathError::from);
    }
    let base = JsString::default();
    let from = resolve_posix(&base, from)?;
    let to = resolve_posix(&base, to)?;
    let mut from_parts = posix_components(&from).peekable();
    let mut to_parts = posix_components(&to).peekable();
    while from_parts.peek().is_some() && from_parts.peek() == to_parts.peek() {
        from_parts.next();
        to_parts.next();
    }
    let parent = [b'.' as u16; 2];
    let mut result = Vec::new();
    for part in from_parts.map(|_| parent.as_slice()).chain(to_parts) {
        if !result.is_empty() {
            result.push(SLASH_UNIT);
        }
        result.extend_from_slice(part);
    }
    Ok(JsString::from_utf16(result))
}

fn posix_components(path: &JsString) -> impl Iterator<Item = &[u16]> {
    path.units()
        .split(|&unit| unit == SLASH_UNIT)
        .filter(|part| !part.is_empty())
}

fn basename_range(units: &[u16]) -> std::ops::Range<usize> {
    if cfg!(windows) {
        return windows::basename_range(units);
    }
    let end = units
        .iter()
        .rposition(|&unit| unit != SLASH_UNIT)
        .map_or(0, |index| index + 1);
    let start = units[..end]
        .iter()
        .rposition(|&unit| unit == SLASH_UNIT)
        .map_or(0, |index| index + 1);
    start..end
}

pub fn node_dirname(path: impl Into<JsString>) -> JsString {
    let path = path.into();
    if cfg!(windows) {
        return windows::dirname(path.units());
    }
    let units = path.units();
    let absolute = units.first() == Some(&SLASH_UNIT);
    match basename_range(units).start {
        0 if absolute => "/".into(),
        0 => ".".into(),
        1 => "/".into(),
        // Node preserves two leading slashes immediately before the basename.
        2 if absolute => "//".into(),
        start => path.slice(0, start - 1),
    }
}

pub fn node_basename(path: impl Into<JsString>) -> JsString {
    let path = path.into();
    let range = basename_range(path.units());
    path.slice(range.start, range.end)
}

/// POSIX `path.extname`: the last `.` suffix of the basename, unless that dot leads it.
pub fn node_extname(path: impl Into<JsString>) -> JsString {
    const DOT: u16 = b'.' as u16;
    let path = path.into();
    let range = basename_range(path.units());
    let name = &path.units()[range.start..range.end];
    if name == [DOT, DOT] {
        return JsString::default();
    }
    match name.iter().rposition(|&unit| unit == DOT) {
        Some(dot) if dot > 0 => path.slice(range.start + dot, range.end),
        _ => JsString::default(),
    }
}

pub fn home_directory() -> Result<JsString, NativeNodeError> {
    pi_js_compat::node_os::homedir()
}

fn file_url_to_path(value: &JsString) -> Result<JsString, PathError> {
    let file = pi_js_compat::node_url::FileUrl::parse(value);
    // Existing IDNA/host validation only. This parser never owns the pathname.
    let host_url = format!("file://{}/", file.host());
    let url = url::Url::parse(&host_url).map_err(|_| {
        PathError::from(
            NativeNodeError::from_constructor(pi_js_compat::node_error::NativeErrorClass::TypeError, "Invalid URL")
                .with_property("code", pi_js_compat::js_json::JsValue::String("ERR_INVALID_URL".into()))
                .with_property(
                    "input",
                    pi_js_compat::js_json::JsValue::String(encode_node_utf8(value).into()),
                ),
        )
    })?;
    file.into_posix_path(url.host_str().unwrap_or(""))
        .map_err(PathError::from)
}

/// Whether two paths name the same existing file, including through hard links or symlinks.
/// Export writers use it to refuse overwriting the session transcript they read.
pub fn is_same_existing_file(first: &JsString, second: &JsString) -> bool {
    let (first, second) = (encode_node_utf8(first), encode_node_utf8(second));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(first), Ok(second)) = (std::fs::metadata(first), std::fs::metadata(second)) else {
            return false;
        };
        first.dev() == second.dev() && first.ino() == second.ino()
    }
    #[cfg(windows)]
    {
        same_file::is_same_file(first, second).unwrap_or(false)
    }
}
