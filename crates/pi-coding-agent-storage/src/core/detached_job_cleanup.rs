//! Detached artifact cleanup (`core/detached-job-cleanup.ts`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::node_fs::{exists_sync, node_fs_error};
use pi_js_compat::{
    js_format,
    js_json::{JsString, encode_node_utf8},
};
use tokio::sync::oneshot;

use crate::core::detached_job_retention::{
    DetachedArtifactRetentionCandidate, DetachedArtifactRetentionPolicy, select_detached_artifact_directories_to_delete,
};
use crate::core::multi_agent_store::AgentSnapshot;
use crate::core::runtime_process::{ProcessIdentity, read_process_identity_liveness};
use crate::core::session_archive_storage::{ARCHIVED_SESSION_SUFFIX, is_archived_session_file};
use crate::core::session_control_db::{
    MultiAgentAgentKey, delete_released_terminal_multi_agent_agents,
    list_detached_artifact_agents_updated_at_or_before, list_multi_agent_agent_keys, list_session_metadata_paths,
};
use crate::utils::paths::{node_basename, node_dirname, node_extname, node_join, node_resolve};

const DETACHED_ARTIFACT_MAX_AGE_MS: f64 = (24 * 60 * 60 * 1_000) as f64;
const DETACHED_ARTIFACT_MAX_BYTES: f64 = (2_u64 * 1024 * 1024 * 1024) as f64;
/// Every finished background job asks for a cleanup, and each one reads all job directories.
const MIN_CLEANUP_INTERVAL: Duration = Duration::from_secs(10 * 60);
const ALL_TERMINAL_AGENTS_CUTOFF: &str = "9999-12-31T23:59:59.999Z";
const DETACHED_OUTPUT_LABELS: [&str; 2] = ["Bash output", "Pyrun output"];
const FOREGROUND_COMPLETION_MARKER: &str = "foreground-completed";
/// Files that carry `pi.*` requests and raw results between a foreground Pyrun job and Pi.
pub const FOREGROUND_BRIDGE_REQUEST_FILE: &str = "foreground-bridge-requests.jsonl";
pub const FOREGROUND_BRIDGE_RESPONSE_FILE: &str = "foreground-bridge-responses.jsonl";
const QUARANTINE_PREFIX: &str = ".cleanup-";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetachedJobCleanupResult {
    pub deleted_agent_rows: usize,
    pub deleted_bytes: i64,
    pub deleted_directories: Vec<JsString>,
    pub errors: Vec<JsString>,
    pub retained_bytes: i64,
    pub skipped_reason: Option<JsString>,
}

pub struct DetachedJobCleanupOptions<'a> {
    pub artifact_root: JsString,
    pub now: Option<f64>,
    pub on_directory_quarantined: Option<&'a dyn Fn(&JsString)>,
}

pub fn cleanup_detached_job_artifacts(
    control_db_path: &JsString,
    options: &DetachedJobCleanupOptions<'_>,
) -> Result<DetachedJobCleanupResult, pi_ai::request::CallbackError> {
    let Some(process_references) = read_linux_process_references()? else {
        return Ok(empty_cleanup_result(
            "live process reference inspection requires Linux /proc",
        ));
    };
    let mut errors = Vec::new();
    let now = options.now.unwrap_or_else(now_millis);
    remove_bridge_files_of_ended_jobs(control_db_path, &options.artifact_root, &mut errors)?;
    let inventory = collect_artifact_inventory(
        control_db_path,
        &options.artifact_root,
        &process_references,
        now,
        &mut errors,
    )?;
    let interrupted = list_interrupted_deletions(control_db_path, &options.artifact_root)?;
    let paths_to_delete = select_detached_artifact_directories_to_delete(
        &inventory.candidates,
        &DetachedArtifactRetentionPolicy {
            max_age: DETACHED_ARTIFACT_MAX_AGE_MS,
            max_bytes: DETACHED_ARTIFACT_MAX_BYTES,
            now,
        },
    )?;
    let mut result = delete_selected_artifact_directories(
        &inventory.candidates,
        &paths_to_delete,
        interrupted,
        &mut errors,
        options.on_directory_quarantined,
    )?;
    result.deleted_agent_rows =
        delete_released_terminal_rows(control_db_path, &inventory, &result.deleted_directories)?;
    Ok(result)
}

fn collect_artifact_inventory(
    control_db_path: &JsString,
    artifact_root: &JsString,
    references: &BTreeSet<JsString>,
    now: f64,
    errors: &mut Vec<JsString>,
) -> Result<TerminalArtifactInventory, JsString> {
    let mut inventory = collect_terminal_artifact_candidates(
        control_db_path,
        artifact_root,
        references,
        errors,
        now - DETACHED_ARTIFACT_MAX_AGE_MS,
    )?;
    let terminal_paths: HashSet<JsString> = inventory
        .candidates
        .iter()
        .map(|candidate| candidate.directory_path.clone())
        .collect();
    let orphan_policy = OrphanJobPolicy {
        owned_jobs: list_multi_agent_agent_keys(control_db_path)
            .map_err(|error| error.message().clone())?
            .into_iter()
            .map(|(session_path, job_id)| (artifact_session_name(&session_path), job_id))
            .collect(),
        expired_at: now - DETACHED_ARTIFACT_MAX_AGE_MS,
    };
    inventory.candidates.extend(
        collect_foreground_artifact_candidates(
            list_job_directories(control_db_path, artifact_root)?,
            references,
            errors,
            &orphan_policy,
        )
        .into_iter()
        .filter(|candidate| !terminal_paths.contains(&candidate.directory_path)),
    );
    Ok(inventory)
}

fn delete_released_terminal_rows(
    control_db_path: &JsString,
    inventory: &TerminalArtifactInventory,
    deleted_directories: &[JsString],
) -> Result<usize, pi_ai::request::CallbackError> {
    let mut released_rows = inventory.stale_rows_without_directory.clone();
    for directory in deleted_directories {
        if let Some(owners) = inventory.owners_by_path.get(directory) {
            released_rows.extend(owners.iter().cloned());
        }
    }
    delete_released_terminal_multi_agent_agents(control_db_path, &released_rows)
        .map_err(|error| pi_ai::request::CallbackError::new(error.message().clone()))
}

/// When the last cleanup of each control database ended in this process; `None` while it runs.
static CLEANUPS: Mutex<BTreeMap<JsString, Option<Instant>>> = Mutex::new(BTreeMap::new());

/// Runs the cleanup on its own thread, because a large backlog takes minutes. A call while this
/// process already cleans up for `control_db_path`, or did so in the last 10 minutes, starts nothing. The receiver resolves when the
/// started cleanup ends. The process can exit at any time: the next cleanup continues.
pub fn start_detached_job_artifact_cleanup(
    control_db_path: &JsString,
    artifact_root: Option<&JsString>,
    now: Option<f64>,
) -> Result<oneshot::Receiver<()>, crate::config::ConfigError> {
    // `getAgentDir()` is a JS string: Node decodes the env/home path bytes as UTF-8.
    let artifact_root = match artifact_root {
        Some(root) => root.clone(),
        None => crate::config::get_agent_dir()?,
    };
    let (finished, on_finished) = oneshot::channel();
    if !claim_cleanup(control_db_path) {
        return Ok(on_finished);
    }
    let control_db_path = control_db_path.clone();
    std::thread::spawn(move || {
        let _finished: oneshot::Sender<()> = finished;
        let _running = RunningCleanup(control_db_path.clone());
        clean_up_and_log(&control_db_path, artifact_root, now);
    });
    Ok(on_finished)
}

struct RunningCleanup(JsString);

impl Drop for RunningCleanup {
    fn drop(&mut self) {
        lock_cleanups().insert(self.0.clone(), Some(Instant::now()));
    }
}

fn claim_cleanup(control_db_path: &JsString) -> bool {
    let mut cleanups = lock_cleanups();
    let is_due = cleanups
        .get(control_db_path)
        .is_none_or(|ended_at| ended_at.is_some_and(|ended_at| ended_at.elapsed() >= MIN_CLEANUP_INTERVAL));
    if is_due {
        cleanups.insert(control_db_path.clone(), None);
    }
    is_due
}

fn lock_cleanups() -> MutexGuard<'static, BTreeMap<JsString, Option<Instant>>> {
    CLEANUPS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn clean_up_and_log(control_db_path: &JsString, artifact_root: JsString, now: Option<f64>) {
    match cleanup_detached_job_artifacts(
        control_db_path,
        &DetachedJobCleanupOptions {
            artifact_root,
            now,
            on_directory_quarantined: None,
        },
    ) {
        Ok(result) => {
            for error in result.errors {
                eprintln!("Detached artifact cleanup: {}", encode_node_utf8(&error));
            }
        }
        Err(error) => eprintln!("Detached artifact cleanup failed: {}", encode_node_utf8(&error.message)),
    }
}

fn now_millis() -> f64 {
    pi_js_compat::date::js_now_millis()
}

fn empty_cleanup_result(reason: &str) -> DetachedJobCleanupResult {
    DetachedJobCleanupResult {
        skipped_reason: Some(reason.into()),
        ..Default::default()
    }
}

type ArtifactCandidatesByPath<'a> = IndexMap<&'a JsString, &'a DetachedArtifactRetentionCandidate>;

fn delete_selected_artifact_directories(
    candidates: &[DetachedArtifactRetentionCandidate],
    paths_to_delete: &[JsString],
    interrupted: Vec<QuarantinedDirectory>,
    errors: &mut Vec<JsString>,
    on_directory_quarantined: Option<&dyn Fn(&JsString)>,
) -> Result<DetachedJobCleanupResult, pi_ai::request::CallbackError> {
    let candidates_by_path: ArtifactCandidatesByPath<'_> = candidates
        .iter()
        .map(|candidate| (&candidate.directory_path, candidate))
        .collect();
    let mut quarantined = quarantine_selected_artifact_directories(
        &candidates_by_path,
        paths_to_delete,
        errors,
        on_directory_quarantined,
    )?;
    quarantined.extend(interrupted);
    let process_references = if quarantined.is_empty() {
        None
    } else {
        read_linux_process_references()?
    };
    let (deleted_directories, deleted_bytes) =
        delete_quarantined_artifact_directories(quarantined, &candidates_by_path, process_references.as_ref(), errors);
    let total_bytes: f64 = candidates.iter().map(|candidate| candidate.byte_size).sum();
    Ok(DetachedJobCleanupResult {
        deleted_agent_rows: 0,
        deleted_bytes: deleted_bytes as i64,
        deleted_directories,
        errors: std::mem::take(errors),
        retained_bytes: (total_bytes - deleted_bytes) as i64,
        skipped_reason: None,
    })
}

fn quarantine_selected_artifact_directories(
    candidates_by_path: &ArtifactCandidatesByPath<'_>,
    paths_to_delete: &[JsString],
    errors: &mut Vec<JsString>,
    on_directory_quarantined: Option<&dyn Fn(&JsString)>,
) -> Result<Vec<QuarantinedDirectory>, pi_js_compat::node_error::NativeNodeError> {
    let mut quarantined = Vec::new();
    for directory_path in paths_to_delete {
        if !candidates_by_path.contains_key(directory_path) {
            continue;
        }
        if let Some(directory) = quarantine_artifact_directory(directory_path, errors, on_directory_quarantined)? {
            quarantined.push(directory);
        }
    }
    Ok(quarantined)
}

fn delete_quarantined_artifact_directories(
    quarantined: Vec<QuarantinedDirectory>,
    candidates_by_path: &ArtifactCandidatesByPath<'_>,
    process_references: Option<&BTreeSet<JsString>>,
    errors: &mut Vec<JsString>,
) -> (Vec<JsString>, f64) {
    let mut deleted_directories = Vec::new();
    let mut deleted_bytes = 0.0;
    for directory in quarantined {
        if delete_quarantined_directory(&directory, process_references, errors)
            && let Some(candidate) = candidates_by_path.get(&directory.directory_path)
        {
            deleted_bytes += candidate.byte_size;
            deleted_directories.push(directory.directory_path);
        }
    }
    (deleted_directories, deleted_bytes)
}

struct QuarantinedDirectory {
    directory_path: JsString,
    quarantine_path: JsString,
}

/// Directories that a cleanup renamed but did not delete, because its process ended.
fn list_interrupted_deletions(
    control_db_path: &JsString,
    artifact_root: &JsString,
) -> Result<Vec<QuarantinedDirectory>, JsString> {
    let mut interrupted = Vec::new();
    for session in list_session_job_directories(control_db_path, artifact_root)? {
        for name in list_child_directories(&session.path)? {
            if let Some(job_id) = quarantined_job_id(&name) {
                interrupted.push(QuarantinedDirectory {
                    directory_path: node_join(&session.path, job_id),
                    quarantine_path: node_join(&session.path, &name),
                });
            }
        }
    }
    Ok(interrupted)
}

/// The job ID in `.cleanup-<job ID>-<UUID>`.
fn quarantined_job_id(name: &JsString) -> Option<JsString> {
    const UUID_SUFFIX_LENGTH: usize = 37;
    let job_and_uuid = name.strip_prefix(QUARANTINE_PREFIX)?;
    let job_id_length = job_and_uuid.len().checked_sub(UUID_SUFFIX_LENGTH)?;
    Some(job_and_uuid.slice(0, job_id_length))
}

fn quarantine_artifact_directory(
    directory_path: &JsString,
    errors: &mut Vec<JsString>,
    on_directory_quarantined: Option<&dyn Fn(&JsString)>,
) -> Result<Option<QuarantinedDirectory>, pi_js_compat::node_error::NativeNodeError> {
    let quarantine_path = node_join(
        node_dirname(directory_path),
        js_format!(
            "{}{}-{}",
            QUARANTINE_PREFIX,
            node_basename(directory_path),
            pi_ai::utils::random_uuid::random_uuid()?
        ),
    );
    if !validate_artifact_directory_for_quarantine(directory_path, errors) {
        return Ok(None);
    }
    if let Err(error) = fs::rename(encode_node_utf8(directory_path), encode_node_utf8(&quarantine_path)) {
        if error.kind() != io::ErrorKind::NotFound {
            errors.push(js_format!(
                "Could not delete detached artifact directory {}: {}",
                directory_path,
                error.to_string()
            ));
        }
        return Ok(None);
    }
    if let Some(on_directory_quarantined) = on_directory_quarantined {
        on_directory_quarantined(&quarantine_path);
    }
    Ok(Some(QuarantinedDirectory {
        directory_path: directory_path.clone(),
        quarantine_path,
    }))
}

fn validate_artifact_directory_for_quarantine(directory: &JsString, errors: &mut Vec<JsString>) -> bool {
    match fs::symlink_metadata(encode_node_utf8(directory)) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => true,
        Ok(_) => {
            errors.push(js_format!(
                "Refused to delete non-directory detached artifact path: {}",
                directory
            ));
            false
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            errors.push(js_format!(
                "Could not delete detached artifact directory {}: {}",
                directory,
                error.to_string()
            ));
            false
        }
    }
}

fn delete_quarantined_directory(
    directory: &QuarantinedDirectory,
    process_references: Option<&BTreeSet<JsString>>,
    errors: &mut Vec<JsString>,
) -> bool {
    let Some(process_references) = process_references else {
        restore_quarantined_directory(&directory.quarantine_path, &directory.directory_path, errors);
        return false;
    };
    match remove_quarantined_directory_if_unreferenced(directory, process_references) {
        Ok(true) => true,
        Ok(false) => {
            restore_quarantined_directory(&directory.quarantine_path, &directory.directory_path, errors);
            false
        }
        Err(error) => {
            restore_quarantined_directory(&directory.quarantine_path, &directory.directory_path, errors);
            errors.push(js_format!(
                "Could not delete detached artifact directory {}: {}",
                directory.directory_path,
                error.to_string()
            ));
            false
        }
    }
}

fn remove_quarantined_directory_if_unreferenced(
    directory: &QuarantinedDirectory,
    process_references: &BTreeSet<JsString>,
) -> io::Result<bool> {
    let canonical = fs::canonicalize(encode_node_utf8(&directory.quarantine_path))?;
    let canonical = filesystem_path_text(&canonical);
    if directory_has_live_reference(&canonical, process_references) {
        return Ok(false);
    }
    match fs::remove_dir_all(encode_node_utf8(&directory.quarantine_path)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn restore_quarantined_directory(quarantine: &JsString, directory: &JsString, errors: &mut Vec<JsString>) {
    if !exists_sync(quarantine) || exists_sync(directory) {
        return;
    }
    if let Err(error) = fs::rename(encode_node_utf8(quarantine), encode_node_utf8(directory)) {
        errors.push(js_format!(
            "Could not restore referenced detached artifact directory {}: {}",
            directory,
            error.to_string()
        ));
    }
}

#[derive(Default)]
struct TerminalArtifactInventory {
    candidates: Vec<DetachedArtifactRetentionCandidate>,
    candidate_indexes: IndexMap<JsString, usize>,
    owners_by_path: IndexMap<JsString, Vec<MultiAgentAgentKey>>,
    stale_rows_without_directory: Vec<MultiAgentAgentKey>,
}

fn collect_terminal_artifact_candidates(
    control_db_path: &JsString,
    artifact_root: &JsString,
    references: &BTreeSet<JsString>,
    errors: &mut Vec<JsString>,
    expired_at: f64,
) -> Result<TerminalArtifactInventory, JsString> {
    let records = list_detached_artifact_agents_updated_at_or_before(control_db_path, ALL_TERMINAL_AGENTS_CUTOFF)
        .map_err(|error| error.message().clone())?;
    let mut inventory = TerminalArtifactInventory::default();
    for record in records {
        record_terminal_artifact_owner(
            &record.agent,
            &record.session_path,
            artifact_root,
            references,
            expired_at,
            errors,
            &mut inventory,
        )?;
    }
    Ok(inventory)
}

fn record_terminal_artifact_owner(
    agent: &AgentSnapshot,
    session_path: &JsString,
    artifact_root: &JsString,
    references: &BTreeSet<JsString>,
    expired_at: f64,
    errors: &mut Vec<JsString>,
    inventory: &mut TerminalArtifactInventory,
) -> Result<(), JsString> {
    let owner = MultiAgentAgentKey {
        session_path: session_path.clone(),
        agent_id: agent.id.clone(),
    };
    let candidate = terminal_artifact_candidate(agent, session_path, artifact_root, references, errors)?;
    let Some(candidate) = candidate else {
        if is_expired_row_without_output_directory(agent, expired_at) {
            inventory.stale_rows_without_directory.push(owner);
        }
        return Ok(());
    };
    inventory
        .owners_by_path
        .entry(candidate.directory_path.clone())
        .or_default()
        .push(owner);
    if let Some(index) = inventory.candidate_indexes.get(&candidate.directory_path).copied() {
        inventory.candidates[index].protected_by_live_reference = true;
    } else {
        let index = inventory.candidates.len();
        inventory
            .candidate_indexes
            .insert(candidate.directory_path.clone(), index);
        inventory.candidates.push(candidate);
    }
    Ok(())
}

fn is_expired_row_without_output_directory(agent: &AgentSnapshot, expired_at: f64) -> bool {
    let Some(output_path) = detached_output_path(agent) else {
        return false;
    };
    let updated_at = pi_js_compat::date::date_parse_utf16(agent.updated_at.units());
    if !output_path.starts_with("/") || !updated_at.is_finite() || updated_at > expired_at {
        return false;
    }
    !exists_sync(&node_dirname(&output_path))
}

struct OrphanJobPolicy {
    /// `(artifact session directory name, job ID)` of every job with a control row. Job IDs such
    /// as `bash_1` repeat across sessions, so ownership is per session.
    owned_jobs: HashSet<(JsString, JsString)>,
    expired_at: f64,
}

fn collect_foreground_artifact_candidates(
    jobs: Vec<JobDirectory>,
    references: &BTreeSet<JsString>,
    errors: &mut Vec<JsString>,
    orphans: &OrphanJobPolicy,
) -> Vec<DetachedArtifactRetentionCandidate> {
    let mut candidates = Vec::new();
    for job in jobs {
        let owned = orphans.owned_jobs.contains(&(job.session_name, job.job_id));
        let orphan_cutoff = (!owned).then_some(orphans.expired_at);
        if let Some(candidate) = foreground_artifact_candidate(&job.path, references, errors, orphan_cutoff) {
            candidates.push(candidate);
        }
    }
    candidates
}

struct JobDirectory {
    session_name: JsString,
    job_id: JsString,
    path: JsString,
}

/// The directories that can hold `detached-jobs`: the agent directory, its session directories and
/// the directory of every known session, such as a moved history (`.pi-move-*`) outside of them.
fn list_job_roots(control_db_path: &JsString, artifact_root: &JsString) -> Result<IndexSet<JsString>, JsString> {
    let sessions_root = node_join(artifact_root, "sessions");
    let session_paths = list_session_metadata_paths(control_db_path).map_err(|error| error.message().clone())?;
    let mut roots = IndexSet::from([artifact_root.clone()]);
    roots.extend(
        list_child_directories(&sessions_root)?
            .into_iter()
            .map(|session_name| node_join(&sessions_root, session_name)),
    );
    roots.extend(session_paths.iter().map(node_dirname));
    Ok(roots)
}

struct SessionJobDirectory {
    session_name: JsString,
    path: JsString,
}

fn list_session_job_directories(
    control_db_path: &JsString,
    artifact_root: &JsString,
) -> Result<Vec<SessionJobDirectory>, JsString> {
    let mut sessions = Vec::new();
    for root in list_job_roots(control_db_path, artifact_root)? {
        let jobs_root = node_join(&root, "detached-jobs");
        sessions.extend(
            list_child_directories(&jobs_root)?
                .into_iter()
                .map(|session_name| SessionJobDirectory {
                    path: node_join(&jobs_root, &session_name),
                    session_name,
                }),
        );
    }
    Ok(sessions)
}

fn list_job_directories(control_db_path: &JsString, artifact_root: &JsString) -> Result<Vec<JobDirectory>, JsString> {
    let mut jobs = Vec::new();
    for session in list_session_job_directories(control_db_path, artifact_root)? {
        jobs.extend(
            list_child_directories(&session.path)?
                .into_iter()
                .filter(|name| !name.starts_with(QUARANTINE_PREFIX))
                .map(|job_id| JobDirectory {
                    path: node_join(&session.path, &job_id),
                    session_name: session.session_name.clone(),
                    job_id,
                }),
        );
    }
    Ok(jobs)
}

/// A runner removes its bridge files when it ends. This removes those of a runner that was killed.
/// They hold raw tool results, so they do not wait for the age limit of the job directory.
fn remove_bridge_files_of_ended_jobs(
    control_db_path: &JsString,
    artifact_root: &JsString,
    errors: &mut Vec<JsString>,
) -> Result<(), JsString> {
    for job in list_job_directories(control_db_path, artifact_root)? {
        let directory = PathBuf::from(encode_node_utf8(&job.path));
        let files = [FOREGROUND_BRIDGE_REQUEST_FILE, FOREGROUND_BRIDGE_RESPONSE_FILE].map(|name| directory.join(name));
        if !files.iter().any(|file| file.exists()) || !has_foreground_job_ended(&directory) {
            continue;
        }
        for file in files {
            if let Err(error) = remove_file_if_present(&file) {
                errors.push(format!("Could not remove {}: {error}", file.display()).into());
            }
        }
    }
    Ok(())
}

/// Only proof counts: a runner whose state cannot be read, for example in another PID namespace,
/// may still need its files.
fn has_foreground_job_ended(directory: &Path) -> bool {
    directory.join(FOREGROUND_COMPLETION_MARKER).exists()
        || read_runner_identity(directory).is_some_and(|runner| read_process_identity_liveness(&runner) == Some(false))
}

fn read_runner_identity(directory: &Path) -> Option<ProcessIdentity> {
    let manifest = fs::read_to_string(directory.join("launch.json")).ok()?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest).ok()?;
    serde_json::from_value(manifest.get("runnerProcessIdentity")?.clone()).ok()
}

pub fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

fn list_child_directories(directory: &JsString) -> Result<Vec<JsString>, JsString> {
    let entries = match fs::read_dir(encode_node_utf8(directory)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string().into()),
    };
    let mut directories = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| JsString::from(error.to_string()))?;
        let file_type = entry.file_type().map_err(|error| JsString::from(error.to_string()))?;
        let file_name = entry.file_name();
        let name = filesystem_path_text(Path::new(&file_name));
        if file_type.is_dir() {
            directories.push(name);
        }
    }
    Ok(directories)
}

fn foreground_artifact_candidate(
    directory: &JsString,
    references: &BTreeSet<JsString>,
    errors: &mut Vec<JsString>,
    orphan_cutoff: Option<f64>,
) -> Option<DetachedArtifactRetentionCandidate> {
    let terminal_at = match foreground_terminal_at(directory, orphan_cutoff) {
        Ok(timestamp) => timestamp?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            errors.push(js_format!(
                "Could not inspect foreground job directory {}: {}",
                directory,
                error.to_string()
            ));
            return None;
        }
    };
    let byte_size = read_directory_byte_size(directory, errors)?;
    let canonical = match fs::canonicalize(encode_node_utf8(directory)) {
        Ok(canonical) => filesystem_path_text(&canonical),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            errors.push(js_format!(
                "Could not inspect foreground job directory {}: {}",
                directory,
                error.to_string()
            ));
            return None;
        }
    };
    Some(DetachedArtifactRetentionCandidate {
        protected_by_live_reference: directory_has_live_reference(&canonical, references),
        byte_size: byte_size as f64,
        directory_path: directory.clone(),
        terminal_at,
    })
}

fn foreground_terminal_at(directory: &JsString, orphan_cutoff: Option<f64>) -> io::Result<Option<f64>> {
    let path = PathBuf::from(encode_node_utf8(directory));
    match fs::symlink_metadata(path.join(FOREGROUND_COMPLETION_MARKER)) {
        Ok(metadata) => return Ok(Some(system_time_millis(metadata.modified()?))),
        Err(error) if error.kind() == io::ErrorKind::NotFound && orphan_cutoff.is_some() => {}
        Err(error) => return Err(error),
    }
    let Some(cutoff) = orphan_cutoff else {
        return Ok(None);
    };
    let last_write = last_job_write(&path)?;
    Ok((last_write <= cutoff).then_some(last_write))
}

fn last_job_write(directory: &Path) -> io::Result<f64> {
    let mut latest = fs::symlink_metadata(directory)?.modified()?;
    for entry in fs::read_dir(directory)? {
        let timestamp = fs::symlink_metadata(entry?.path())?.modified()?;
        latest = latest.max(timestamp);
    }
    Ok(system_time_millis(latest))
}

fn system_time_millis(timestamp: SystemTime) -> f64 {
    match timestamp.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs_f64() * 1_000.0,
        Err(error) => -error.duration().as_secs_f64() * 1_000.0,
    }
}

fn terminal_artifact_candidate(
    agent: &AgentSnapshot,
    session_path: &JsString,
    artifact_root: &JsString,
    references: &BTreeSet<JsString>,
    errors: &mut Vec<JsString>,
) -> Result<Option<DetachedArtifactRetentionCandidate>, JsString> {
    if crate::core::multi_agent_store::is_active_lifecycle(agent.lifecycle) {
        return Ok(None);
    }
    let Some(output_path) = detached_output_path(agent) else {
        return Ok(None);
    };
    let Some(directory_path) = detached_artifact_directory(&output_path, session_path, &agent.id, artifact_root)?
    else {
        return Ok(None);
    };
    let terminal_at = pi_js_compat::date::date_parse_utf16(agent.updated_at.units());
    if !terminal_at.is_finite() {
        errors.push(js_format!(
            "Invalid detached artifact terminal timestamp for {}#{}",
            session_path,
            agent.id
        ));
        return Ok(None);
    }
    let Some(byte_size) = read_directory_byte_size(&directory_path, errors) else {
        return Ok(None);
    };
    Ok(Some(DetachedArtifactRetentionCandidate {
        protected_by_live_reference: directory_has_live_reference(&directory_path, references),
        byte_size: byte_size as f64,
        directory_path,
        terminal_at,
    }))
}

fn detached_output_path(agent: &AgentSnapshot) -> Option<JsString> {
    agent.result.as_ref()?.file_refs.as_ref()?.iter().find_map(|reference| {
        reference
            .label
            .as_ref()
            .filter(|label| DETACHED_OUTPUT_LABELS.iter().any(|expected| *label == expected))
            .map(|_| reference.path.clone())
    })
}

fn detached_artifact_directory(
    output_path: &JsString,
    session_path: &JsString,
    job_id: &JsString,
    artifact_root: &JsString,
) -> Result<Option<JsString>, JsString> {
    if !output_path.starts_with("/") || !is_path_segment(job_id) || node_basename(output_path) != "output.log" {
        return Ok(None);
    }
    let directory_path = resolve_path(&node_dirname(output_path))?;
    let session_name = artifact_session_name(session_path);
    if !is_path_segment(&session_name) {
        return Ok(None);
    }
    let session_root = node_dirname(session_path);
    let mut owning_root = None;
    for root in [artifact_root, &session_root] {
        let expected = resolve_path(&node_join(
            node_join(node_join(root, "detached-jobs"), &session_name),
            job_id,
        ))?;
        if directory_path == expected {
            owning_root = Some(root);
            break;
        }
    }
    let Some(owning_root) = owning_root.filter(|root| !root.is_empty()) else {
        return Ok(None);
    };
    verify_artifact_directory(&directory_path, owning_root, &session_name, job_id)
}

/// The `detached-jobs/<name>` directory name of a session: its transcript basename without the
/// extension, the same for a plain and an archived transcript.
pub fn artifact_session_name(session_path: &JsString) -> JsString {
    let plain_session_path = if is_archived_session_file(session_path) {
        session_path.slice(0, session_path.len() - ARCHIVED_SESSION_SUFFIX.len())
    } else {
        session_path.clone()
    };
    let name = node_basename(&plain_session_path);
    name.slice(0, name.len() - node_extname(&name).len())
}

fn verify_artifact_directory(
    directory_path: &JsString,
    owning_root: &JsString,
    session_name: &JsString,
    job_id: &JsString,
) -> Result<Option<JsString>, JsString> {
    let metadata = match fs::symlink_metadata(encode_node_utf8(directory_path)) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string().into()),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Ok(None);
    }
    let canonical_directory =
        fs::canonicalize(encode_node_utf8(directory_path)).map_err(|error| JsString::from(error.to_string()))?;
    let canonical_root =
        fs::canonicalize(encode_node_utf8(owning_root)).map_err(|error| JsString::from(error.to_string()))?;
    let canonical_directory = filesystem_path_text(&canonical_directory);
    let expected_canonical = node_join(
        node_join(
            node_join(filesystem_path_text(&canonical_root), "detached-jobs"),
            session_name,
        ),
        job_id,
    );
    Ok((canonical_directory == expected_canonical).then_some(canonical_directory))
}

fn is_path_segment(value: &JsString) -> bool {
    !value.is_empty() && value != "." && value != ".." && node_basename(value) == *value
}

fn resolve_path(path: &JsString) -> Result<JsString, JsString> {
    node_resolve("", path).map_err(|error| error.message().clone())
}

/// OS-returned UTF-8 filenames are decoded only after the filesystem boundary.
fn filesystem_path_text(path: &Path) -> JsString {
    path.to_string_lossy().into_owned().into()
}

mod process_references;
use process_references::directory_has_live_reference;
pub use process_references::read_linux_process_references;

mod measurement;
use measurement::read_directory_byte_size;
