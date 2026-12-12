//! Node `path.win32` operations over UTF-16 units: `/` and `\` both separate and output uses `\`.
//! Drive letters, separators and dots are ASCII; all other units are opaque.
//! Every platform compiles this module so Unix builds type-check it; only Windows selects it.

use std::ops::Range;

use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;

use super::reduce_path_components;

pub(super) const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const COLON: u16 = b':' as u16;
const DOT: u16 = b'.' as u16;

fn is_separator(unit: u16) -> bool {
    unit == SLASH || unit == BACKSLASH
}

fn has_drive(units: &[u16]) -> bool {
    matches!(units, [letter, COLON, ..] if u8::try_from(*letter).is_ok_and(|byte| byte.is_ascii_alphabetic()))
}

pub(super) fn is_absolute(units: &[u16]) -> bool {
    match units {
        [first, ..] if is_separator(*first) => true,
        [_, _, third, ..] => has_drive(units) && is_separator(*third),
        _ => false,
    }
}

/// A parsed root: the normalized device (`C:` or `\\server\share`, empty when absent),
/// the index where the root ends, and whether the path is absolute.
struct Root {
    device: Vec<u16>,
    end: usize,
    absolute: bool,
}

fn parse_root(units: &[u16]) -> Root {
    let mut root = Root {
        device: Vec::new(),
        end: 0,
        absolute: false,
    };
    match units {
        [first, second, ..] if is_separator(*first) && is_separator(*second) => {
            root.absolute = true;
            if let Some((device, end)) = parse_unc_device(units) {
                root.device = device;
                root.end = end;
            }
        }
        [first, ..] if is_separator(*first) => {
            root.absolute = true;
            root.end = 1;
        }
        _ if has_drive(units) => {
            root.device = units[..2].to_vec();
            root.absolute = units.get(2).is_some_and(|&unit| is_separator(unit));
            root.end = if root.absolute { 3 } else { 2 };
        }
        _ => {}
    }
    root
}

/// `\\server\share` after two leading separators; `None` until both names are present.
fn parse_unc_device(units: &[u16]) -> Option<(Vec<u16>, usize)> {
    let server_end = skip(units, 2, |unit| !is_separator(unit));
    if server_end == 2 || server_end == units.len() {
        return None;
    }
    let share_start = skip(units, server_end, is_separator);
    if share_start == units.len() {
        return None;
    }
    let share_end = skip(units, share_start, |unit| !is_separator(unit));
    let device = [
        &[BACKSLASH, BACKSLASH][..],
        &units[2..server_end],
        &[BACKSLASH][..],
        &units[share_start..share_end],
    ]
    .concat();
    Some((device, share_end))
}

/// The first index at or after `start` whose unit does not match `predicate`.
fn skip(units: &[u16], start: usize, predicate: impl Fn(u16) -> bool) -> usize {
    units[start..]
        .iter()
        .position(|&unit| !predicate(unit))
        .map_or(units.len(), |offset| start + offset)
}

fn normalize_tail(units: &[u16], absolute: bool) -> Vec<u16> {
    let components = units.split(|&unit| is_separator(unit)).filter(|part| !part.is_empty());
    reduce_path_components(components, absolute).join(&BACKSLASH)
}

fn with_root(device: &[u16], absolute: bool, tail: &[u16]) -> Vec<u16> {
    let separator: &[u16] = if absolute { &[BACKSLASH] } else { &[] };
    [device, separator, tail].concat()
}

pub(super) fn normalize(units: &[u16]) -> JsString {
    match units {
        [] => return ".".into(),
        [unit] if is_separator(*unit) => return "\\".into(),
        [_] => return JsString::from_utf16(units.to_vec()),
        _ => {}
    }
    let root = parse_root(units);
    let mut tail = normalize_tail(&units[root.end..], root.absolute);
    if tail.is_empty() && !root.absolute {
        tail.push(DOT);
    }
    if !tail.is_empty() && units.last().is_some_and(|&unit| is_separator(unit)) {
        tail.push(BACKSLASH);
    }
    if !root.absolute && root.device.is_empty() && needs_dot_prefix(units, &tail) {
        return JsString::from_utf16([&[DOT, BACKSLASH][..], &tail[..]].concat());
    }
    JsString::from_utf16(with_root(&root.device, root.absolute, &tail))
}

/// Node's CVE-2024-36139 guard: a relative result must not read as a drive or stream path.
fn needs_dot_prefix(units: &[u16], tail: &[u16]) -> bool {
    has_drive(tail)
        || units
            .iter()
            .enumerate()
            .any(|(index, &unit)| unit == COLON && units.get(index + 1).is_none_or(|&next| is_separator(next)))
}

pub(super) fn join(base: &[u16], tail: &[u16]) -> JsString {
    let parts: Vec<&[u16]> = [base, tail].into_iter().filter(|part| !part.is_empty()).collect();
    let Some(first) = parts.first() else {
        return ".".into();
    };
    let keeps_unc_root = matches!(*first, [a, b, c, ..] if is_separator(*a) && is_separator(*b) && !is_separator(*c));
    let joined = parts.join(&BACKSLASH);
    let leading = skip(&joined, 0, is_separator);
    if !keeps_unc_root && leading >= 2 {
        return normalize(&[&[BACKSLASH][..], &joined[leading..]].concat());
    }
    normalize(&joined)
}

pub(super) fn resolve(base: &[u16], tail: &[u16]) -> Result<JsString, NativeNodeError> {
    let mut resolution = Resolution::default();
    let complete = [tail, base]
        .into_iter()
        .filter(|path| !path.is_empty())
        .any(|path| resolution.prepend(path));
    if !complete {
        let cwd = cwd_for_device(&resolution.device)?;
        resolution.prepend(cwd.units());
    }
    Ok(resolution.finish())
}

/// Node's right-to-left `path.win32.resolve` state.
#[derive(Default)]
struct Resolution {
    device: Vec<u16>,
    tail: Vec<u16>,
    absolute: bool,
}

impl Resolution {
    /// Adds the next path to the left. Returns whether both a device and an absolute root are known.
    fn prepend(&mut self, path: &[u16]) -> bool {
        let root = parse_root(path);
        if !root.device.is_empty() {
            if self.device.is_empty() {
                self.device = root.device;
            } else if !same_ignoring_case(&root.device, &self.device) {
                return false;
            }
        }
        if !self.absolute {
            self.tail = [&path[root.end..], &[BACKSLASH][..], &self.tail[..]].concat();
            self.absolute = root.absolute;
        }
        self.absolute && !self.device.is_empty()
    }

    fn finish(self) -> JsString {
        let tail = normalize_tail(&self.tail, self.absolute);
        let resolved = with_root(&self.device, self.absolute, &tail);
        if resolved.is_empty() {
            ".".into()
        } else {
            JsString::from_utf16(resolved)
        }
    }
}

/// The directory a device-relative path resolves against: the drive's own cwd when Windows
/// records one, else the process cwd when it is on that device, else the device root.
fn cwd_for_device(device: &[u16]) -> Result<JsString, NativeNodeError> {
    if device.is_empty() {
        return pi_js_compat::process_cwd::cwd();
    }
    let cwd = match drive_cwd(device) {
        Some(cwd) => cwd,
        None => pi_js_compat::process_cwd::cwd()?,
    };
    let units = cwd.units();
    if units.get(2) == Some(&BACKSLASH) && !same_ignoring_case(&units[..2], device) {
        return Ok(JsString::from_utf16([device, &[BACKSLASH][..]].concat()));
    }
    Ok(cwd)
}

/// Windows keeps each drive's cwd in a hidden `=C:` variable, which Node reads as `process.env`.
fn drive_cwd(device: &[u16]) -> Option<JsString> {
    let name = format!("={}", encode_node_utf8(&JsString::from_utf16(device.to_vec())));
    std::env::vars_os()
        .find(|(key, _)| key.to_str().is_some_and(|key| key.eq_ignore_ascii_case(&name)))
        .map(|(_, value)| pi_js_compat::node_fs::decode_node_path(&value))
        .filter(|value| !value.is_empty())
}

fn same_ignoring_case(first: &[u16], second: &[u16]) -> bool {
    first == second || lowercase(first) == lowercase(second)
}

fn lowercase(units: &[u16]) -> JsString {
    JsString::from_utf16(units.to_vec()).to_lowercase()
}

/// `path.win32.relative`: compares resolved components without regard to case.
pub(super) fn relative(from: &[u16], to: &[u16]) -> Result<JsString, NativeNodeError> {
    let from = resolve(&[], from)?;
    let to = resolve(&[], to)?;
    let from_parts = resolved_components(from.units());
    let to_parts = resolved_components(to.units());
    let common = from_parts
        .iter()
        .zip(&to_parts)
        .take_while(|(from_part, to_part)| same_ignoring_case(from_part, to_part))
        .count();
    if common == 0 {
        return Ok(to.clone());
    }
    let parent: &[u16] = &[DOT, DOT];
    let parts: Vec<&[u16]> = std::iter::repeat_n(parent, from_parts.len() - common)
        .chain(to_parts[common..].iter().copied())
        .collect();
    Ok(JsString::from_utf16(parts.join(&BACKSLASH)))
}

/// Components of a resolved path; a root's trailing separator adds no component.
fn resolved_components(units: &[u16]) -> Vec<&[u16]> {
    let mut parts: Vec<&[u16]> = units.split(|&unit| unit == BACKSLASH).collect();
    if parts.last().is_some_and(|part| part.is_empty()) {
        parts.pop();
    }
    parts
}

/// The suffix of `path` below `directory`, compared without regard to case like `relative`.
/// Both paths must be resolved.
pub(super) fn relative_within_directory<'a>(directory: &[u16], path: &'a [u16]) -> Option<&'a [u16]> {
    if same_ignoring_case(directory, path) {
        return Some(&[]);
    }
    let prefix = directory.strip_suffix(&[BACKSLASH]).unwrap_or(directory);
    let (head, rest) = path.split_at_checked(prefix.len())?;
    let rest = rest.strip_prefix(&[BACKSLASH])?;
    same_ignoring_case(head, prefix).then_some(rest)
}

pub(super) fn dirname(units: &[u16]) -> JsString {
    match units {
        [] => return ".".into(),
        [unit] if is_separator(*unit) => return JsString::from_utf16(units.to_vec()),
        [_] => return ".".into(),
        _ => {}
    }
    let root = parse_root(units);
    let leading_separator = is_separator(units[0]);
    let unc = leading_separator && !root.device.is_empty();
    if unc && root.end == units.len() {
        return JsString::from_utf16(units.to_vec());
    }
    let root_end = if unc {
        Some(root.end + 1)
    } else if leading_separator {
        Some(1)
    } else if root.device.is_empty() {
        None
    } else {
        Some(root.end)
    };
    let start = root_end.unwrap_or(0);
    let mut matched_separator = true;
    for (offset, &unit) in units[start..].iter().enumerate().rev() {
        if !is_separator(unit) {
            matched_separator = false;
        } else if !matched_separator {
            return JsString::from_utf16(units[..start + offset].to_vec());
        }
    }
    root_end.map_or_else(|| ".".into(), |end| JsString::from_utf16(units[..end].to_vec()))
}

/// The last component, after any drive prefix and without trailing separators.
pub(super) fn basename_range(units: &[u16]) -> Range<usize> {
    let floor = if has_drive(units) { 2 } else { 0 };
    let Some(last) = units[floor..].iter().rposition(|&unit| !is_separator(unit)) else {
        return floor..floor;
    };
    let end = floor + last + 1;
    let start = units[floor..end]
        .iter()
        .rposition(|&unit| is_separator(unit))
        .map_or(floor, |index| floor + index + 1);
    start..end
}

/// Node's win32 realpath root: a drive or UNC share plus the separators after it.
pub(super) fn realpath_root_len(units: &[u16]) -> usize {
    let root = parse_root(units);
    let device_end = if root.device.is_empty() {
        0
    } else if has_drive(units) {
        2
    } else {
        root.end
    };
    skip(units, device_end, is_separator)
}
