//! Read appfw refusal notes for one shell invocation.

use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_js_compat::date::{date_parse_millis, to_iso_string};
use regex::Regex;
use serde::Deserialize;

/// Path to the per-user appfw refusal logs, if `XDG_RUNTIME_DIR` is set to an absolute path.
pub fn refusal_dir() -> Option<PathBuf> {
    let runtime_dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    runtime_dir.is_absolute().then(|| runtime_dir.join("appfw/refusals"))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Warp,
    LocalNetwork,
}

impl Kind {
    fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Warp => ("WARP access", "WARP access"),
            Self::LocalNetwork => ("Local network access", "Local network"),
        }
    }
}

#[derive(Deserialize)]
struct Refusal {
    at: String,
    kind: Kind,
    process: String,
    destination: String,
    pid: u32,
    ancestors: Vec<u32>,
}

impl Refusal {
    fn matches(&self, pid: u32, window: &RangeInclusive<SystemTime>) -> bool {
        if self.pid != pid && !self.ancestors.contains(&pid) {
            return false;
        }
        parse_utc(&self.at).is_some_and(|at| window.contains(&at))
    }

    fn note(&self) -> String {
        let (access, menu) = self.kind.labels();
        let process = single_line(&self.process);
        let destination = single_line(&self.destination);
        format!(
            "\n{access} is off for this session: {process} -> {destination} was refused by the firewall on aso. \
             This is not a login or server problem. Ask the user to turn on \"{menu}\" in the session menu of Pi Desktop."
        )
    }
}

fn single_line(value: &str) -> String {
    value.replace(|ch: char| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'), " ")
}

/// Return newline-prefixed notes for the first matching refusal of each kind, or an empty string.
/// A refusal must name `pid` or one of its descendants and fall between `started` and now.
pub fn read_refusal_notes(root_session_id: &str, pid: u32, started: SystemTime) -> String {
    let Some(directory) = refusal_dir() else {
        return String::new();
    };
    read_notes_in(&directory, root_session_id, pid, started..=SystemTime::now())
}

fn read_notes_in(directory: &Path, session: &str, pid: u32, window: RangeInclusive<SystemTime>) -> String {
    if session.is_empty()
        || !session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return String::new();
    }
    let path = directory.join(format!("{session}.jsonl"));
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                eprintln!("Cannot open appfw refusal log {}: {error}", path.display());
            }
            return String::new();
        }
    };
    let lines = BufReader::new(file).split(b'\n').map_while(|line| {
        line.inspect_err(|error| eprintln!("Cannot read appfw refusal log {}: {error}", path.display()))
            .ok()
    });
    collect_notes(lines, pid, &window)
}

fn collect_notes(lines: impl Iterator<Item = Vec<u8>>, pid: u32, window: &RangeInclusive<SystemTime>) -> String {
    let mut notes = String::new();
    let mut seen = [false; 2];
    for line in lines {
        let Ok(refusal) = serde_json::from_slice::<Refusal>(&line) else {
            continue;
        };
        let kind = refusal.kind as usize;
        if seen[kind] || !refusal.matches(pid, window) {
            continue;
        }
        seen[kind] = true;
        notes.push_str(&refusal.note());
        if seen.iter().all(|&seen| seen) {
            break;
        }
    }
    notes
}

fn parse_utc(value: &str) -> Option<SystemTime> {
    static UTC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2})(?:\.([0-9]{1,9}))?(?:Z|\+00:00)\z")
            .expect("valid UTC timestamp pattern")
    });
    let captures = UTC.captures(value)?;
    let whole_second = format!("{}.000Z", &captures[1]);
    let millis = date_parse_millis(&whole_second)?;
    if to_iso_string(millis) != whole_second {
        return None;
    }
    let fraction = captures.get(2).map_or("0", |digits| digits.as_str());
    let nanoseconds = format!("{fraction:0<9}").parse().ok()?;
    let elapsed = Duration::from_millis(millis.try_into().ok()?) + Duration::from_nanos(nanoseconds);
    UNIX_EPOCH.checked_add(elapsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SESSION: &str = "root-session";
    const WARP_NOTE: &str = "\nWARP access is off for this session: kubectl -> 24.199.66.69:443 was refused by the firewall on aso. This is not a login or server problem. Ask the user to turn on \"WARP access\" in the session menu of Pi Desktop.";
    const LOCAL_NOTE: &str = "\nLocal network access is off for this session: curl -> 192.168.1.5:80 was refused by the firewall on aso. This is not a login or server problem. Ask the user to turn on \"Local network\" in the session menu of Pi Desktop.";

    fn window() -> RangeInclusive<SystemTime> {
        UNIX_EPOCH + Duration::from_micros(100)..=UNIX_EPOCH + Duration::from_micros(200)
    }

    fn write_log(directory: &Path, contents: &str) {
        fs::write(directory.join("root-session.jsonl"), contents).unwrap();
    }

    #[test]
    fn separates_concurrent_commands_and_keeps_the_first_destination_per_kind() {
        let dir = tempfile::tempdir().unwrap();
        write_log(
            dir.path(),
            concat!(
                r#"{"at":"1970-01-01T00:00:00.000101Z","kind":"local_network","process":"curl","destination":"192.168.1.5:80","pid":20,"ancestors":[6]}"#,
                "\n",
                r#"{"at":"1970-01-01T00:00:00.000102Z","kind":"warp","process":"kubectl","destination":"24.199.66.69:443","pid":45,"ancestors":[44,10,6]}"#,
                "\n",
                r#"{"at":"1970-01-01T00:00:00.000103Z","kind":"warp","process":"kubectl","destination":"24.199.66.70:443","pid":10,"ancestors":[6]}"#,
                "\n",
                r#"{"at":"1970-01-01T00:00:00.000104Z","kind":"local_network","process":"curl","destination":"192.168.1.5:80","pid":10,"ancestors":[6]}"#,
                "\n",
                r#"{"at":"1970-01-01T00:00:00.000105Z","kind":"local_network","process":"curl","destination":"192.168.1.6:80","pid":10,"ancestors":[6]}"#,
            ),
        );
        assert_eq!(
            read_notes_in(dir.path(), SESSION, 10, window()),
            format!("{WARP_NOTE}{LOCAL_NOTE}")
        );
        assert_eq!(read_notes_in(dir.path(), SESSION, 20, window()), LOCAL_NOTE);
    }

    #[test]
    fn ignores_stale_future_and_invalid_records_and_includes_both_time_bounds() {
        let dir = tempfile::tempdir().unwrap();
        write_log(
            dir.path(),
            concat!(
                r#"{"at":"1970-01-01T00:00:00.000099999Z","kind":"warp","process":"stale","destination":"24.199.66.71:443","pid":10,"ancestors":[]}"#,
                "\n",
                r#"{"at":"1970-01-01T00:00:00.000200001Z","kind":"local_network","process":"future","destination":"192.168.1.7:80","pid":10,"ancestors":[]}"#,
                "\n",
                r#"{"at":"1969-12-31T24:00:00.000150Z","kind":"warp","process":"invalid","destination":"24.199.66.72:443","pid":10,"ancestors":[]}"#,
                "\n",
                "{unfinished\n",
                r#"{"at":"1970-01-01T00:00:00.000100Z","kind":"warp","process":"kubectl","destination":"24.199.66.69:443","pid":10,"ancestors":[]}"#,
                "\n",
                r#"{"at":"1970-01-01T00:00:00.000200+00:00","kind":"local_network","process":"curl","destination":"192.168.1.5:80","pid":10,"ancestors":[]}"#,
            ),
        );
        assert_eq!(
            read_notes_in(dir.path(), SESSION, 10, window()),
            format!("{WARP_NOTE}{LOCAL_NOTE}")
        );
    }

    #[test]
    fn keeps_untrusted_process_and_destination_on_one_line() {
        let dir = tempfile::tempdir().unwrap();
        write_log(
            dir.path(),
            r#"{"at":"1970-01-01T00:00:00.000100Z","kind":"warp","process":"kube\nctl","destination":"24.199.66.69:\r\u001b\u2028433","pid":10,"ancestors":[]}"#,
        );
        assert_eq!(
            read_notes_in(dir.path(), SESSION, 10, window()),
            WARP_NOTE.replace("kubectl -> 24.199.66.69:443", "kube ctl -> 24.199.66.69:   433")
        );
    }

    #[test]
    fn missing_and_unsafe_session_files_return_no_notes() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("refusals");
        fs::create_dir(&nested).unwrap();
        assert_eq!(read_notes_in(&nested, SESSION, 10, window()), "");
        write_log(
            dir.path(),
            r#"{"at":"1970-01-01T00:00:00.000100Z","kind":"warp","process":"kubectl","destination":"24.199.66.69:443","pid":10,"ancestors":[]}"#,
        );
        assert_eq!(read_notes_in(&nested, "../root-session", 10, window()), "");
        assert_eq!(
            read_notes_in(dir.path(), dir.path().join(SESSION).to_str().unwrap(), 10, window()),
            ""
        );
    }
}
