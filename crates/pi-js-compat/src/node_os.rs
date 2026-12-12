//! Shared POSIX Node `os.homedir()` and `os.tmpdir()` authorities.

use crate::{
    js_format,
    js_json::{JsObject, JsString, JsValue},
    node_error::{NativeErrorClass, NativeNodeError},
    node_fs::decode_node_path,
};
use std::io;

#[cfg(unix)]
use nix::{
    errno::Errno,
    unistd::{Uid, User},
};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuTimes {
    pub idle: f64,
    pub total: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryInfo {
    pub total: u64,
    pub available: u64,
}

#[cfg(windows)]
pub fn homedir() -> Result<JsString, NativeNodeError> {
    crate::process_env::get_native("USERPROFILE")
        .filter(|path| !path.is_empty())
        .ok_or_else(|| homedir_system_error(-2, "ENOENT", "USERPROFILE is not set"))
}

#[cfg(unix)]
/// Like Node, a missing passwd record or failed lookup throws; USERPROFILE is not a POSIX fallback.
pub fn homedir() -> Result<JsString, NativeNodeError> {
    if let Some(home) = crate::process_env::get_native("HOME") {
        return Ok(home);
    }
    match User::from_uid(Uid::effective()) {
        Ok(Some(user)) => Ok(decode_node_path(user.dir.as_os_str())),
        Ok(None) => Err(passwd_error(Errno::ENOENT)),
        Err(error) => Err(passwd_error(error)),
    }
}

/// Reads Linux per-CPU counters used by Node's `os.cpus()`.
///
/// Other platforms return `None`; load reporting is not implemented there.
pub fn cpu_times() -> io::Result<Option<CpuTimes>> {
    #[cfg(target_os = "linux")]
    {
        let proc_stat = std::fs::read_to_string("/proc/stat")?;
        parse_cpu_times(&proc_stat).map(Some)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(None)
    }
}

/// Reads Linux `MemTotal` and `MemAvailable`, matching `os.totalmem()` and `os.freemem()`.
///
/// Other platforms return `None`; load reporting is not implemented there.
pub fn memory_info() -> io::Result<Option<MemoryInfo>> {
    #[cfg(target_os = "linux")]
    {
        let proc_meminfo = std::fs::read_to_string("/proc/meminfo")?;
        let total = memory_info_value(&proc_meminfo, "MemTotal")?;
        let available = memory_info_value(&proc_meminfo, "MemAvailable")?;
        Ok(Some(MemoryInfo { total, available }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(None)
    }
}

#[cfg(target_os = "linux")]
fn parse_cpu_times(proc_stat: &str) -> io::Result<CpuTimes> {
    let mut total = CpuTimes::default();
    let mut found_cpu = false;
    for line in proc_stat.lines() {
        let Some(cpu) = parse_cpu_line(line)? else {
            continue;
        };
        total.idle += cpu.idle;
        total.total += cpu.total;
        found_cpu = true;
    }
    if found_cpu {
        Ok(total)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "no per-CPU counters in /proc/stat",
        ))
    }
}

#[cfg(target_os = "linux")]
fn parse_cpu_line(line: &str) -> io::Result<Option<CpuTimes>> {
    let mut fields = line.split_whitespace();
    let Some(label) = fields.next() else {
        return Ok(None);
    };
    let is_per_cpu = label
        .strip_prefix("cpu")
        .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()));
    if !is_per_cpu {
        return Ok(None);
    }
    let counters = fields
        .take(6)
        .map(|field| {
            field
                .parse::<f64>()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid /proc/stat CPU counter"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let [user, nice, system, idle, _iowait, irq] = counters.as_slice() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete /proc/stat CPU counters",
        ));
    };
    Ok(Some(CpuTimes {
        idle: *idle,
        total: user + nice + system + idle + irq,
    }))
}

#[cfg(target_os = "linux")]
fn memory_info_value(proc_meminfo: &str, key: &str) -> io::Result<u64> {
    let value = proc_meminfo
        .lines()
        .find_map(|line| {
            let (name, fields) = line.split_once(':')?;
            (name == key).then(|| fields.split_whitespace().next()).flatten()
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("missing {key} in /proc/meminfo")))?;
    value
        .parse::<u64>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("invalid {key} in /proc/meminfo")))
}

#[cfg(windows)]
pub fn tmpdir() -> JsString {
    decode_node_path(std::env::temp_dir().as_os_str())
}

#[cfg(unix)]
/// Node v26.11.1 `lib/os.js::tmpdir` / POSIX getTempDir binding.
/// Reads TMPDIR || TMP || TEMP || '/tmp', then removes exactly one trailing slash
/// from non-root values, retaining native UTF-16 through the path boundary.
pub fn tmpdir() -> JsString {
    let path = ["TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .find_map(|key| crate::process_env::get_native(key).filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "/tmp".into());
    if path.len() > 1 && path.ends_with('/') {
        path.slice(0, path.len() - 1)
    } else {
        path
    }
}

#[cfg(unix)]
fn passwd_error(error: Errno) -> NativeNodeError {
    let code = crate::node_fs::node_error_code(&std::io::Error::from_raw_os_error(error as i32));
    let description = crate::node_fs::node_errno_description(error as i32);
    // Approved gap: nix reads errno rather than getpwuid_r's return code.
    homedir_system_error(-(error as i32), &code, &description)
}

/// Node's ERR_SYSTEM_ERROR, with the binding context retained as `info`.
pub fn homedir_system_error(errno: i32, code: &str, description: &str) -> NativeNodeError {
    let syscall = "uv_os_homedir";
    let info = JsObject::from([
        ("errno".into(), JsValue::Number(f64::from(errno))),
        ("code".into(), JsValue::String(code.into())),
        ("message".into(), JsValue::String(description.into())),
        ("syscall".into(), JsValue::String(syscall.into())),
    ]);
    NativeNodeError::from_constructor(
        NativeErrorClass::SystemError,
        js_format!(
            "A system error occurred: {} returned {} ({})",
            syscall,
            code,
            description
        ),
    )
    .with_property("code", JsValue::String("ERR_SYSTEM_ERROR".into()))
    .with_property("info", JsValue::Object(info))
    .with_property("errno", JsValue::Number(f64::from(errno)))
    .with_property("syscall", JsValue::String(syscall.into()))
}

#[cfg(all(test, target_os = "linux"))]
mod load_tests {
    use super::*;

    #[test]
    fn proc_stat_sums_per_cpu_user_nice_system_idle_and_irq_counters() {
        let stat = "cpu 900 900 900 900 900 900 900\ncpu0 1 2 3 4 5 6 7\ncpu1 10 20 30 40 50 60 70\nintr 1";
        let times = parse_cpu_times(stat).expect("per-CPU counters parse");
        assert_eq!(times.idle, 44.0);
        assert_eq!(times.total, 176.0);
    }

    #[test]
    fn proc_meminfo_reads_total_and_available_memory() {
        let meminfo = "MemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 600 kB\nBuffers: 20 kB";
        assert_eq!(memory_info_value(meminfo, "MemTotal").unwrap(), 1000);
        assert_eq!(memory_info_value(meminfo, "MemAvailable").unwrap(), 600);
    }
}
