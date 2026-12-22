//! `pi sessions redact-secrets`: overwrites secret values in saved sessions and logs.
//!
//! The output names files and variables only. It never contains a value or the text around it.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_ai::request::CallbackError;
use pi_js_compat::js_json::encode_node_utf8;

use super::sessions_command::{SessionsCommandDependencies, SessionsCommandOutcome};
use crate::utils::secret_filter::{SecretFilter, SecretStreamFilter};

const ZSTD_MAGIC: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd];
const TEMP_LOG_PREFIXES: [&str; 3] = ["pi-tool-", "pi-bash-", "pi-pyrun-"];
const READ_CHUNK_BYTES: usize = 1024 * 1024;
/// A job reads its launch file directly after its start.
const LAUNCH_READ_TIME: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Options {
    apply: bool,
    names: Vec<String>,
    values_file: Option<PathBuf>,
    paths: Vec<PathBuf>,
}

#[derive(Clone, Copy, PartialEq)]
enum FileKind {
    /// A session or a log: a record that nothing reads its credentials from.
    Record,
    Zstd,
    /// Databases, and files that can be the working copy of a credential, such as `auth.json`.
    Other,
}

type Counts = BTreeMap<String, usize>;

#[derive(Default)]
struct Report {
    lines: Vec<String>,
    errors: Vec<String>,
    replaceable: Counts,
    report_only: Counts,
    files: usize,
    launch_files: usize,
}

pub(super) fn handle_redact_secrets(
    args: &[String],
    dependencies: &dyn SessionsCommandDependencies,
) -> Result<SessionsCommandOutcome, CallbackError> {
    let outcome = parse_options(args).and_then(|options| {
        let filter = SecretFilter::from_variables(read_variables(&options)?);
        let missing = missing_names(&options, &filter);
        if filter.is_empty() || !missing.is_empty() {
            return Err(format!("No usable value for: {}", missing.join(", ")));
        }
        let targets = redaction_targets(&options, dependencies).map_err(|error| encode_node_utf8(&error.message))?;
        Ok((redact(&targets, &filter, options.apply), options.apply))
    });
    match outcome {
        Ok((report, apply)) => {
            dependencies.stdout(&format_report(&report, apply).into());
            if report.errors.is_empty() {
                return Ok(SessionsCommandOutcome::handled());
            }
            dependencies.stderr(&format!("Errors:\n{}\n", report.errors.join("\n")).into());
        }
        Err(message) => dependencies.stderr(&format!("pi sessions redact-secrets: {message}\n").into()),
    }
    Ok(SessionsCommandOutcome::failed())
}

fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--apply" => options.apply = true,
            "--name" => options.names.push(value()?.clone()),
            "--values-file" => options.values_file = Some(value()?.into()),
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            path => options.paths.push(path.into()),
        }
    }
    Ok(options)
}

/// The secret variables from the owner-only file or the environment, limited to the chosen names.
fn read_variables(options: &Options) -> Result<Vec<(String, String)>, String> {
    let variables = match &options.values_file {
        Some(path) => read_values_file(path)?,
        None => pi_js_compat::process_env::vars(),
    };
    Ok(variables
        .into_iter()
        .filter(|(name, _)| options.names.is_empty() || options.names.contains(name))
        .collect())
}

fn read_values_file(path: &Path) -> Result<Vec<(String, String)>, String> {
    let describe = |error: io::Error| format!("{}: {error}", path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path).map_err(describe)?.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "{}: other users can read this file; set mode 600",
                path.display()
            ));
        }
    }
    let text = fs::read_to_string(path).map_err(describe)?;
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            let (name, value) = line
                .split_once('=')
                .ok_or_else(|| format!("{}: line {} is not NAME=VALUE", path.display(), index + 1))?;
            Ok((name.to_owned(), value.to_owned()))
        })
        .collect()
}

fn missing_names(options: &Options, filter: &SecretFilter) -> Vec<String> {
    options
        .names
        .iter()
        .filter(|name| !filter.has_name(name))
        .cloned()
        .collect()
}

/// The chosen paths, or the agent directory and the control database.
fn redaction_targets(
    options: &Options,
    dependencies: &dyn SessionsCommandDependencies,
) -> Result<Vec<PathBuf>, CallbackError> {
    if !options.paths.is_empty() {
        return Ok(options.paths.clone());
    }
    let agent_dir = PathBuf::from(encode_node_utf8(&dependencies.agent_dir()?));
    let database = encode_node_utf8(&dependencies.control_db_path()?);
    let database_files = [database.clone(), format!("{database}-wal")]
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| path.exists() && !path.starts_with(&agent_dir));
    Ok(std::iter::once(agent_dir.clone()).chain(database_files).collect())
}

fn redact(targets: &[PathBuf], filter: &SecretFilter, apply: bool) -> Report {
    let mut report = Report::default();
    let temp_logs = list_temp_logs(&mut report);
    let mut files = temp_logs.clone();
    for path in targets {
        list_files(path, &mut files, &mut report);
    }
    let (launch_files, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|path| is_leftover_bash_launch(path));
    for path in &launch_files {
        delete_launch_file(path, apply, &mut report);
    }
    for path in &files {
        redact_file(path, filter, apply, &mut report);
    }
    if apply {
        for path in &temp_logs {
            make_private(path, &mut report);
        }
    }
    report
}

fn list_temp_logs(report: &mut Report) -> Vec<PathBuf> {
    let directory = PathBuf::from(encode_node_utf8(&pi_js_compat::node_os::tmpdir()));
    let mut files = Vec::new();
    list_files_matching(&directory, &mut files, report, |path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        TEMP_LOG_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) && name.ends_with(".log")
    });
    files
}

/// Adds the regular files at or below `path`. Symbolic links are not followed.
fn list_files(path: &Path, files: &mut Vec<PathBuf>, report: &mut Report) {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => files.push(path.to_owned()),
        Ok(metadata) if metadata.is_dir() => {
            for entry in read_directory(path, report) {
                list_files(&entry, files, report);
            }
        }
        Ok(_) => {}
        Err(error) => report.errors.push(format!("{}: {error}", path.display())),
    }
}

fn list_files_matching(
    directory: &Path,
    files: &mut Vec<PathBuf>,
    report: &mut Report,
    is_wanted: impl Fn(&Path) -> bool,
) {
    for entry in read_directory(directory, report) {
        if is_wanted(&entry) {
            list_files(&entry, files, report);
        }
    }
}

fn read_directory(path: &Path, report: &mut Report) -> Vec<PathBuf> {
    let entries = fs::read_dir(path).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()
    });
    match entries {
        Ok(mut entries) => {
            entries.sort();
            entries
        }
        Err(error) => {
            report.errors.push(format!("{}: {error}", path.display()));
            Vec::new()
        }
    }
}

fn delete_launch_file(path: &Path, apply: bool, report: &mut Report) {
    match if apply { fs::remove_file(path) } else { Ok(()) } {
        Ok(()) => report.launch_files += 1,
        Err(error) => report.errors.push(format!("{}: {error}", path.display())),
    }
}

fn redact_file(path: &Path, filter: &SecretFilter, apply: bool, report: &mut Report) {
    report.files += 1;
    let mut counts = Counts::new();
    let mut count = |name: &str| *counts.entry(name.to_owned()).or_default() += 1;
    let scanned = file_kind(path).and_then(|kind| {
        match kind {
            FileKind::Record => filter.scan_file(path, apply, &mut count)?,
            FileKind::Other => filter.scan_file(path, false, &mut count)?,
            FileKind::Zstd => scan_compressed(path, filter, &mut count)?,
        }
        Ok(kind)
    });
    let kind = match scanned {
        Ok(kind) => kind,
        Err(error) => {
            report.errors.push(format!("{}: {error}", path.display()));
            return;
        }
    };
    if counts.is_empty() {
        return;
    }
    let (note, totals) = if kind == FileKind::Record {
        ("", &mut report.replaceable)
    } else {
        (" (report only)", &mut report.report_only)
    };
    report
        .lines
        .push(format!("{}: {}{note}", path.display(), format_counts(&counts)));
    for (name, count) in counts {
        *totals.entry(name).or_default() += count;
    }
}

fn file_kind(path: &Path) -> io::Result<FileKind> {
    let mut start = Vec::new();
    File::open(path)?
        .take(ZSTD_MAGIC.len() as u64)
        .read_to_end(&mut start)?;
    let is_record = path
        .extension()
        .is_some_and(|extension| extension == "jsonl" || extension == "log");
    Ok(if start == ZSTD_MAGIC {
        FileKind::Zstd
    } else if is_record {
        FileKind::Record
    } else {
        FileKind::Other
    })
}

/// Older versions left the launch file of a Bash job, with its whole environment, after the job had
/// read it. A Pyrun job has a script beside its launch file and reads that file again on restore.
fn is_leftover_bash_launch(path: &Path) -> bool {
    let is_launch = path.file_name().is_some_and(|name| name == "launch.json")
        && path
            .ancestors()
            .any(|parent| parent.file_name().is_some_and(|name| name == "detached-jobs"));
    is_launch && !path.with_file_name("script.py").exists() && is_older_than(path, LAUNCH_READ_TIME)
}

fn is_older_than(path: &Path, age: Duration) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| modified.elapsed().is_ok_and(|elapsed| elapsed > age))
}

fn scan_compressed(path: &Path, filter: &SecretFilter, on_match: &mut impl FnMut(&str)) -> io::Result<()> {
    let mut reader = zstd::stream::read::Decoder::new(File::open(path)?)?;
    let mut stream = SecretStreamFilter::new(filter.clone());
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        stream.push_counting(&chunk[..read], &mut *on_match);
    }
}

fn make_private(path: &Path, report: &mut Report) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            report.errors.push(format!("{}: {error}", path.display()));
        }
    }
    #[cfg(windows)]
    let _ = (path, report);
}

fn format_counts(counts: &Counts) -> String {
    if counts.is_empty() {
        return "none".to_owned();
    }
    counts
        .iter()
        .map(|(name, count)| format!("{name}={count}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_report(report: &Report, apply: bool) -> String {
    let (action, deletion) = if apply {
        ("Replaced", "Deleted")
    } else {
        ("Would replace", "Would delete")
    };
    let mut lines = report.lines.clone();
    lines.push(format!(
        "Scanned {} files, {} with matches.",
        report.files,
        report.lines.len()
    ));
    lines.push(format!("{action}: {}", format_counts(&report.replaceable)));
    lines.push(format!(
        "{deletion}: {} old Bash launch files with a complete environment",
        report.launch_files
    ));
    lines.push(format!(
        "Not replaced, in databases, archives and files that are not sessions or logs: {}",
        format_counts(&report.report_only)
    ));
    lines.join("\n") + "\n"
}
