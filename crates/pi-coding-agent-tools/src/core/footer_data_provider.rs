//! Port of `packages/coding-agent/src/core/footer-data-provider.ts`.
//!
//! Footer state (git branch, extension statuses, provider count) is data the
//! extension API cannot otherwise reach. Branch detection reads `.git/HEAD`
//! directly and falls back to `git symbolic-ref` for reftable repos, whose HEAD
//! contains the `.invalid` placeholder.

use crate::utils::paths::{node_basename, node_dirname, node_join, node_resolve};
use indexmap::IndexMap;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::string::js_trim;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_ai::request::{BoxFuture, CallbackError};
use pi_ai::types::Model;
use tokio::task::JoinHandle;

use crate::core::readonly_session_manager::ReadonlySessionManager;
use crate::utils::fs_watch::{FS_WATCH_RETRY_DELAY_MS, WatchEventKind, watch_with_error_handler};

#[doc(hidden)]
pub type FooterWatchListener = Box<dyn Fn(WatchEventKind, Option<PathBuf>) + Send>;
#[doc(hidden)]
pub type FooterWatchFailure = Arc<dyn Fn() + Send + Sync>;
#[doc(hidden)]
pub type FooterWatchHandle = Box<dyn Send>;
#[doc(hidden)]
pub type FooterWatchFactory =
    Arc<dyn Fn(&Path, FooterWatchListener, FooterWatchFailure) -> Option<FooterWatchHandle> + Send + Sync>;

fn watch_system_path(
    path: &Path,
    listener: FooterWatchListener,
    failed: FooterWatchFailure,
) -> Option<FooterWatchHandle> {
    watch_with_error_handler(path, listener, move || failed()).map(|watcher| Box::new(watcher) as FooterWatchHandle)
}

/// Debounce for file-system triggered branch refreshes.
const WATCH_DEBOUNCE_MS: u64 = 500;

/// Poll interval for WSL Windows-mounted `HEAD` files only.
const GIT_FILE_POLL_INTERVAL_MS: u64 = 1_000;

type BranchChangeCallback = (usize, Arc<dyn Fn() -> Result<(), CallbackError> + Send + Sync>);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Git metadata paths for the repository containing a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitPaths {
    pub repo_dir: JsString,
    pub common_git_dir: JsString,
    pub head_path: JsString,
}

/// Estimated context usage shown by the footer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextUsage {
    /// `None` when unknown (for example right after compaction).
    pub tokens: Option<f64>,
    pub context_window: f64,
    pub percent: Option<f64>,
}

/// Session values overriding the footer for one display cycle.
#[derive(Clone)]
pub struct FooterSessionOverride {
    pub cwd: JsString,
    pub session_manager: Option<ReadonlySessionManager>,
    pub model: Option<Model>,
    pub thinking_level: JsString,
    pub context_usage: Option<ContextUsage>,
}

pub type ExtensionStatusCallback =
    Arc<dyn Fn(Option<FooterSessionOverride>) -> Result<Option<JsString>, CallbackError> + Send + Sync>;

/// Footer text or a callback evaluated when the status is read.
#[derive(Clone)]
pub enum ExtensionStatus {
    Text(JsString),
    Callback(ExtensionStatusCallback),
}

impl ExtensionStatus {
    pub fn evaluate(&self, view: Option<FooterSessionOverride>) -> Result<Option<JsString>, CallbackError> {
        match self {
            Self::Text(text) => Ok(Some(text.clone())),
            Self::Callback(callback) => callback(view),
        }
    }
}

/// Runs `git symbolic-ref` for reftable repos. Injectable so tests can decide
/// what the `.invalid` placeholder resolves to.
pub trait GitBranchRunner: Send + Sync {
    fn resolve_sync(&self, repo_dir: &JsString) -> Option<JsString>;
    fn resolve_async(&self, repo_dir: &JsString) -> BoxFuture<'static, Option<JsString>>;
}

/// Spawns the real `git` executable.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemGitBranchRunner;

const GIT_BRANCH_ARGS: [&str; 5] = ["--no-optional-locks", "symbolic-ref", "--quiet", "--short", "HEAD"];
const GIT_MAX_BUFFER_BYTES: usize = 1024 * 1024;

fn decode_git_branch(bytes: &[u8]) -> Option<JsString> {
    let text = String::from_utf8_lossy(bytes);
    let branch = js_trim(&text);
    (!branch.is_empty()).then(|| JsString::from(branch))
}

impl GitBranchRunner for SystemGitBranchRunner {
    fn resolve_sync(&self, repo_dir: &JsString) -> Option<JsString> {
        use crate::utils::child_process::{ChildStdio, ChildStdioOptions, SpawnSyncOptions, spawn_sync};
        let cwd = encode_node_utf8(repo_dir);
        let arguments = GIT_BRANCH_ARGS.map(JsString::from);
        let output = spawn_sync(
            &"git".into(),
            &arguments,
            SpawnSyncOptions {
                cwd: Some(Path::new(&cwd)),
                max_buffer: Some(GIT_MAX_BUFFER_BYTES),
                stdio: ChildStdioOptions {
                    stdin: ChildStdio::Ignore,
                    stdout: ChildStdio::Pipe,
                    stderr: ChildStdio::Ignore,
                },
                ..Default::default()
            },
        )
        .ok()?;
        if output.status != Some(0) {
            return None;
        }
        decode_git_branch(output.stdout.as_deref().expect("successful piped git stdout"))
    }

    fn resolve_async(&self, repo_dir: &JsString) -> BoxFuture<'static, Option<JsString>> {
        let repo_dir = repo_dir.clone();
        Box::pin(async move {
            use std::process::Stdio;
            let mut child = tokio::process::Command::new("git")
                .args(GIT_BRANCH_ARGS)
                .current_dir(encode_node_utf8(&repo_dir))
                .env_clear()
                .envs(pi_js_compat::process_env::vars())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .ok()?;
            let captured = crate::utils::child_process::capture_child_process(
                &mut child,
                Some(GIT_MAX_BUFFER_BYTES),
                None,
                crate::utils::child_process::ChildSignal::TERM,
            )
            .await
            .ok()?;
            if captured.stopped.is_some() || captured.output.status != Some(0) {
                return None;
            }
            decode_git_branch(&captured.output.stdout)
        })
    }
}

/// Finds git metadata by walking up from `cwd`.
pub fn find_git_paths(cwd: &JsString) -> Option<GitPaths> {
    let mut dir = cwd.clone();
    loop {
        let git_path = node_join(&dir, ".git");
        if exists_sync(&git_path) {
            let metadata = std::fs::metadata(encode_node_utf8(&git_path)).ok()?;
            if metadata.is_dir() {
                return read_directory_git_paths(dir, git_path);
            }
            if metadata.is_file() {
                let content = read_trimmed_git_text(&git_path)?;
                if let Some(rest) = content.strip_prefix("gitdir: ") {
                    return read_worktree_git_paths(&dir, rest);
                }
            }
        }
        let parent = node_dirname(&dir);
        if parent == dir {
            return None;
        }
        dir = parent;
    }
}

fn read_directory_git_paths(repo_dir: JsString, common_git_dir: JsString) -> Option<GitPaths> {
    let head_path = node_join(&common_git_dir, "HEAD");
    if !exists_sync(&head_path) {
        return None;
    }
    Some(GitPaths {
        repo_dir,
        common_git_dir,
        head_path,
    })
}

fn read_worktree_git_paths(dir: &JsString, git_dir_text: &str) -> Option<GitPaths> {
    let git_dir = node_resolve(dir, js_trim(git_dir_text)).ok()?;
    let head_path = node_join(&git_dir, "HEAD");
    if !exists_sync(&head_path) {
        return None;
    }
    let common_dir_path = node_join(&git_dir, "commondir");
    let common_git_dir = if exists_sync(&common_dir_path) {
        node_resolve(&git_dir, read_trimmed_git_text(&common_dir_path)?).ok()?
    } else {
        git_dir
    };
    Some(GitPaths {
        repo_dir: dir.clone(),
        common_git_dir,
        head_path,
    })
}

fn read_head_branch(path: &JsString) -> Option<JsString> {
    let content = read_trimmed_git_text(path)?;
    Some(content.strip_prefix("ref: refs/heads/").unwrap_or("detached").into())
}

fn read_trimmed_git_text(path: &JsString) -> Option<String> {
    let bytes = std::fs::read(encode_node_utf8(path)).ok()?;
    Some(js_trim(&String::from_utf8_lossy(&bytes)).to_owned())
}

/// `normalizeFooterExecutableName`: `None` for the default `pi` binary.
pub fn normalize_footer_executable_name(name: &JsString) -> Option<JsString> {
    name.starts_with("pi-").then(|| name.clone())
}

fn footer_name_from_path(path: impl Into<JsString>) -> Option<JsString> {
    normalize_footer_executable_name(&node_basename(path))
}

fn footer_name_from_os_path(path: &std::ffi::OsStr) -> Option<JsString> {
    footer_name_from_path(pi_js_compat::node_fs::decode_node_path(path))
}

/// Resolves the executable name shown by the footer.
pub fn resolve_footer_executable_name_with_env(
    paths: &[JsString],
    configured_name: Option<&JsString>,
) -> Option<JsString> {
    if let Some(name) = configured_name.and_then(normalize_footer_executable_name) {
        return Some(name);
    }
    paths.iter().find_map(footer_name_from_path)
}

/// Resolves the executable name from `PI_EXECUTABLE_NAME` and native executable paths.
pub fn resolve_footer_executable_name() -> Option<JsString> {
    let configured = pi_js_compat::process_env::get("PI_EXECUTABLE_NAME").map(JsString::from);
    configured
        .as_ref()
        .and_then(normalize_footer_executable_name)
        .or_else(|| footer_name_from_os_path(&std::env::args_os().next()?))
        .or_else(|| footer_name_from_os_path(std::env::current_exe().ok()?.as_os_str()))
}

fn is_wsl_environment() -> bool {
    cfg!(target_os = "linux")
        && (pi_js_compat::process_env::get("WSL_DISTRO_NAME").is_some_and(|value| !value.is_empty())
            || pi_js_compat::process_env::get("WSL_INTEROP").is_some_and(|value| !value.is_empty()))
}

fn is_windows_mounted_repo_path(path: &JsString) -> bool {
    let units = path.units();
    let prefix_matches = units.get(..5).is_some_and(|prefix| {
        prefix
            .iter()
            .copied()
            .map(|unit| match unit {
                65..=90 => unit + 32,
                _ => unit,
            })
            .eq("/mnt/".encode_utf16())
    });
    let drive_matches = units.get(5).is_some_and(|unit| matches!(unit, 65..=90 | 97..=122));
    prefix_matches && drive_matches && matches!(units.get(6), None | Some(47))
}

fn should_poll_git_head(repo_dir: &JsString) -> bool {
    is_wsl_environment() && is_windows_mounted_repo_path(repo_dir)
}

struct FooterState {
    cwd: Mutex<JsString>,
    extension_statuses: Mutex<IndexMap<JsString, ExtensionStatus>>,
    /// `None` = not computed yet, `Some(None)` = not a repo / detached.
    cached_branch: Mutex<Option<Option<JsString>>>,
    git_paths: Mutex<Option<GitPaths>>,
    branch_change_callbacks: Mutex<Vec<BranchChangeCallback>>,
    next_callback_id: AtomicUsize,
    available_provider_count: AtomicU64,
    refresh_timer: Mutex<Option<JoinHandle<()>>>,
    git_watcher_retry_timer: Mutex<Option<JoinHandle<()>>>,
    refresh_in_flight: AtomicBool,
    refresh_pending: AtomicBool,
    disposed: AtomicBool,
    session_override: Mutex<Option<FooterSessionOverride>>,
    head_watcher: Mutex<Option<FooterWatchHandle>>,
    reftable_watchers: Mutex<Vec<FooterWatchHandle>>,
    poll_timer: Mutex<Option<JoinHandle<()>>>,
    git: Arc<dyn GitBranchRunner>,
    watch: FooterWatchFactory,
}

impl FooterState {
    fn notify_branch_change(&self) -> Result<(), CallbackError> {
        let mut previous = None;
        loop {
            let next = lock(&self.branch_change_callbacks)
                .iter()
                .find(|(id, _)| previous.is_none_or(|previous| *id > previous))
                .cloned();
            let Some((id, callback)) = next else {
                return Ok(());
            };
            previous = Some(id);
            callback()?;
        }
    }

    fn unsubscribe(&self, id: usize) {
        lock(&self.branch_change_callbacks).retain(|(callback_id, _)| *callback_id != id);
    }

    /// The HEAD branch, or `Err(repo_dir)` when git must resolve a detached HEAD.
    fn read_head(&self) -> Option<Result<JsString, JsString>> {
        let paths = lock(&self.git_paths).clone()?;
        let branch = read_head_branch(&paths.head_path)?;
        Some(if branch == ".invalid" {
            Err(paths.repo_dir)
        } else {
            Ok(branch)
        })
    }

    fn resolve_branch_sync(&self) -> Option<JsString> {
        match self.read_head()? {
            Ok(branch) => Some(branch),
            Err(repo_dir) => Some(self.git.resolve_sync(&repo_dir).unwrap_or_else(detached_branch)),
        }
    }

    async fn resolve_branch_async(&self) -> Option<JsString> {
        match self.read_head()? {
            Ok(branch) => Some(branch),
            Err(repo_dir) => Some(self.git.resolve_async(&repo_dir).await.unwrap_or_else(detached_branch)),
        }
    }
}

fn detached_branch() -> JsString {
    "detached".into()
}

/// Provides git branch and extension statuses to the footer.
#[derive(Clone)]
pub struct FooterDataProvider {
    state: Arc<FooterState>,
    runtime: tokio::runtime::Handle,
}

impl FooterDataProvider {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_git_runner(cwd, Arc::new(SystemGitBranchRunner))
    }

    pub fn with_git_runner(cwd: impl Into<JsString>, git: Arc<dyn GitBranchRunner>) -> Self {
        Self::with_git_and_watch_factory(cwd, git, Arc::new(watch_system_path))
    }

    /// Footer-only fault injection for runtime watcher failures absent from real inotify probes.
    #[doc(hidden)]
    pub fn with_git_and_watch_factory(
        cwd: impl Into<JsString>,
        git: Arc<dyn GitBranchRunner>,
        watch: FooterWatchFactory,
    ) -> Self {
        let cwd = cwd.into();
        let state = Arc::new(FooterState {
            git_paths: Mutex::new(find_git_paths(&cwd)),
            cwd: Mutex::new(cwd),
            extension_statuses: Mutex::new(IndexMap::new()),
            cached_branch: Mutex::new(None),
            branch_change_callbacks: Mutex::new(Vec::new()),
            next_callback_id: AtomicUsize::new(0),
            available_provider_count: AtomicU64::new(0.0_f64.to_bits()),
            refresh_timer: Mutex::new(None),
            git_watcher_retry_timer: Mutex::new(None),
            refresh_in_flight: AtomicBool::new(false),
            refresh_pending: AtomicBool::new(false),
            disposed: AtomicBool::new(false),
            session_override: Mutex::new(None),
            head_watcher: Mutex::new(None),
            reftable_watchers: Mutex::new(Vec::new()),
            poll_timer: Mutex::new(None),
            git,
            watch,
        });
        let provider = Self {
            state,
            runtime: tokio::runtime::Handle::current(),
        };
        provider.setup_git_watcher();
        provider
    }

    /// Current branch; `None` when not in a repository, `"detached"` for detached HEAD.
    pub fn get_git_branch(&self) -> Option<JsString> {
        let mut cached = lock(&self.state.cached_branch);
        if cached.is_none() {
            *cached = Some(self.state.resolve_branch_sync());
        }
        cached.clone().flatten()
    }

    pub fn get_executable_name(&self) -> Option<JsString> {
        resolve_footer_executable_name()
    }

    pub fn get_extension_statuses(&self) -> Result<IndexMap<JsString, JsString>, CallbackError> {
        let statuses = lock(&self.state.extension_statuses).clone();
        let mut texts = IndexMap::with_capacity(statuses.len());
        for (key, status) in statuses {
            let text = match status {
                ExtensionStatus::Text(text) => Some(text),
                ExtensionStatus::Callback(callback) => callback(self.get_session_override())?,
            };
            if let Some(text) = text {
                texts.insert(key, text);
            }
        }
        Ok(texts)
    }

    /// Subscribes to branch changes; dropping the subscription unsubscribes.
    pub fn on_branch_change(
        &self,
        callback: impl Fn() -> Result<(), CallbackError> + Send + Sync + 'static,
    ) -> BranchChangeSubscription {
        let id = self.state.next_callback_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.state.branch_change_callbacks).push((id, Arc::new(callback)));
        BranchChangeSubscription {
            state: Arc::clone(&self.state),
            id,
        }
    }

    pub fn get_session_override(&self) -> Option<FooterSessionOverride> {
        lock(&self.state.session_override).clone()
    }

    pub fn set_session_override(&self, value: FooterSessionOverride) {
        *lock(&self.state.session_override) = Some(value);
    }

    pub fn clear_session_override(&self) {
        *lock(&self.state.session_override) = None;
    }

    pub fn set_extension_status(&self, key: &JsString, text: Option<ExtensionStatus>) {
        let mut statuses = lock(&self.state.extension_statuses);
        match text {
            Some(text) => {
                statuses.insert(key.to_owned(), text);
            }
            None => {
                statuses.shift_remove(key);
            }
        }
    }

    pub fn clear_extension_statuses(&self) {
        lock(&self.state.extension_statuses).clear();
    }

    pub fn get_available_provider_count(&self) -> f64 {
        f64::from_bits(self.state.available_provider_count.load(Ordering::SeqCst))
    }

    pub fn set_available_provider_count(&self, count: f64) {
        self.state
            .available_provider_count
            .store(count.to_bits(), Ordering::SeqCst);
    }

    pub fn set_cwd(&self, cwd: impl Into<JsString>) -> Result<(), CallbackError> {
        let cwd = cwd.into();
        {
            let mut current = lock(&self.state.cwd);
            if *current == cwd {
                return Ok(());
            }
            *current = cwd.clone();
        }
        if let Some(timer) = lock(&self.state.refresh_timer).take() {
            timer.abort();
        }
        self.clear_git_watchers();
        *lock(&self.state.cached_branch) = None;
        *lock(&self.state.git_paths) = find_git_paths(&cwd);
        self.setup_git_watcher();
        self.state.notify_branch_change()
    }

    pub fn dispose(&self) {
        self.state.disposed.store(true, Ordering::SeqCst);
        if let Some(timer) = lock(&self.state.refresh_timer).take() {
            timer.abort();
        }
        self.clear_git_watchers();
        lock(&self.state.branch_change_callbacks).clear();
    }

    fn schedule_refresh(&self) {
        let mut timer = lock(&self.state.refresh_timer);
        if self.state.disposed.load(Ordering::SeqCst) || timer.is_some() {
            return;
        }
        if self.state.refresh_in_flight.load(Ordering::SeqCst) {
            self.state.refresh_pending.store(true, Ordering::SeqCst);
            return;
        }
        let provider = self.clone();
        let handle = self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(WATCH_DEBOUNCE_MS)).await;
            *lock(&provider.state.refresh_timer) = None;
            provider
                .refresh_git_branch_async()
                .await
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        });
        *timer = Some(handle);
    }

    async fn refresh_git_branch_async(&self) -> Result<(), CallbackError> {
        if self.state.disposed.load(Ordering::SeqCst) {
            return Ok(());
        }
        if self.state.refresh_in_flight.swap(true, Ordering::SeqCst) {
            self.state.refresh_pending.store(true, Ordering::SeqCst);
            return Ok(());
        }
        let result = self.publish_refreshed_branch().await;
        self.state.refresh_in_flight.store(false, Ordering::SeqCst);
        if !self.state.disposed.load(Ordering::SeqCst) && self.state.refresh_pending.swap(false, Ordering::SeqCst) {
            self.schedule_refresh();
        }
        result
    }

    async fn publish_refreshed_branch(&self) -> Result<(), CallbackError> {
        let next_branch = self.state.resolve_branch_async().await;
        if self.state.disposed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let previous = lock(&self.state.cached_branch).replace(next_branch.clone());
        if previous.is_some_and(|previous| previous != next_branch) {
            self.state.notify_branch_change()?;
        }
        Ok(())
    }

    fn clear_git_watchers(&self) {
        drop(lock(&self.state.head_watcher).take());
        if let Some(timer) = lock(&self.state.poll_timer).take() {
            timer.abort();
        }
        drop(std::mem::take(&mut *lock(&self.state.reftable_watchers)));
        if let Some(timer) = lock(&self.state.git_watcher_retry_timer).take() {
            timer.abort();
        }
    }

    fn schedule_git_watcher_retry(&self) {
        if self.state.disposed.load(Ordering::SeqCst) || lock(&self.state.git_watcher_retry_timer).is_some() {
            return;
        }
        let provider = self.clone();
        let handle = self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(FS_WATCH_RETRY_DELAY_MS)).await;
            *lock(&provider.state.git_watcher_retry_timer) = None;
            provider.setup_git_watcher();
        });
        *lock(&self.state.git_watcher_retry_timer) = Some(handle);
    }

    fn handle_git_watcher_error(&self) {
        self.clear_git_watchers();
        self.schedule_git_watcher_retry();
    }

    fn setup_git_watcher(&self) {
        self.clear_git_watchers();
        let Some(paths) = lock(&self.state.git_paths).clone() else {
            return;
        };
        let poll_git_head = should_poll_git_head(&paths.repo_dir);
        self.watch_head_directory(&paths.head_path);
        if poll_git_head {
            self.start_head_polling(paths.head_path.clone());
        }
        if lock(&self.state.head_watcher).is_none() && !poll_git_head {
            return;
        }
        self.watch_reftable_paths(&paths.common_git_dir, &paths.head_path);
    }

    fn watcher_error_handler(&self) -> FooterWatchFailure {
        let provider = self.clone();
        Arc::new(move || provider.handle_git_watcher_error())
    }

    fn watch_head_directory(&self, head_path: &JsString) {
        let head_dir = node_dirname(head_path);
        let provider = self.clone();
        let watcher = (self.state.watch)(
            Path::new(&encode_node_utf8(&head_dir)),
            Box::new(move |_, filename| {
                let matches = filename
                    .as_ref()
                    .is_none_or(|path| path.file_name().is_some_and(|name| name == "HEAD"));
                if matches {
                    provider.schedule_refresh();
                }
            }),
            self.watcher_error_handler(),
        );
        *lock(&self.state.head_watcher) = watcher;
    }

    fn watch_refresh_path(&self, path: &JsString) -> Option<FooterWatchHandle> {
        let provider = self.clone();
        (self.state.watch)(
            Path::new(&encode_node_utf8(path)),
            Box::new(move |_, _| provider.schedule_refresh()),
            self.watcher_error_handler(),
        )
    }

    /// Branch switches in reftable repos update the reftable directory instead of HEAD. A linked worktree
    /// keeps its HEAD in its own reftable directory next to HEAD; the main worktree uses the common one.
    fn watch_reftable_paths(&self, common_git_dir: &JsString, head_path: &JsString) {
        let directories = indexmap::IndexSet::from([
            node_join(common_git_dir, "reftable"),
            node_join(node_dirname(head_path), "reftable"),
        ]);
        for directory in directories {
            if !exists_sync(&directory) {
                continue;
            }
            let tables = node_join(&directory, "tables.list");
            let mut watch_paths = vec![directory];
            if exists_sync(&tables) {
                watch_paths.push(tables);
            }
            for path in watch_paths {
                let Some(watcher) = self.watch_refresh_path(&path) else {
                    return;
                };
                lock(&self.state.reftable_watchers).push(watcher);
            }
        }
    }

    fn start_head_polling(&self, head_path: JsString) {
        let provider = self.clone();
        let handle = self.runtime.spawn(async move {
            let mut head_stamp = file_stamp(&head_path);
            let mut ticker = tokio::time::interval(Duration::from_millis(GIT_FILE_POLL_INTERVAL_MS));
            loop {
                ticker.tick().await;
                if provider.state.disposed.load(Ordering::SeqCst) {
                    return;
                }
                let current = file_stamp(&head_path);
                if current != head_stamp {
                    head_stamp = current;
                    provider.schedule_refresh();
                }
            }
        });
        *lock(&self.state.poll_timer) = Some(handle);
    }
}

/// Change stamp compared for equality between polls: modified time, change time, and size.
#[cfg(unix)]
fn file_stamp(path: &JsString) -> Option<(f64, f64, f64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(encode_node_utf8(path)).ok()?;
    let modified_ms = metadata.mtime() as f64 * 1000.0 + metadata.mtime_nsec() as f64 / 1_000_000.0;
    let changed_ms = metadata.ctime() as f64 * 1000.0 + metadata.ctime_nsec() as f64 / 1_000_000.0;
    Some((modified_ms, changed_ms, metadata.len() as f64))
}

/// Windows has no inode change time; the stamp uses last-write and creation times
/// (100 ns FILETIME ticks) and size. Only equality between polls matters.
#[cfg(windows)]
fn file_stamp(path: &JsString) -> Option<(f64, f64, f64)> {
    use std::os::windows::fs::MetadataExt;
    let metadata = std::fs::metadata(encode_node_utf8(path)).ok()?;
    Some((
        metadata.last_write_time() as f64,
        metadata.creation_time() as f64,
        metadata.len() as f64,
    ))
}

/// Unsubscribes a branch-change callback on drop.
pub struct BranchChangeSubscription {
    state: Arc<FooterState>,
    id: usize,
}

impl Drop for BranchChangeSubscription {
    fn drop(&mut self) {
        self.state.unsubscribe(self.id);
    }
}
