//! Port of `packages/coding-agent/src/core/agent-session-runtime.ts`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_ai::request::{BoxFuture, CallbackError};
use pi_ai::types::Model;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use tokio::sync::oneshot;

use crate::core::agent_session::{AgentSession, ReplacementUserMessage, WorkingDirectoryRecoveryHandlers};
pub use crate::core::agent_session_services::{
    AgentSessionRuntimeDiagnostic, AgentSessionServices, CreateAgentSessionFromServicesOptions,
    CreateAgentSessionServicesOptions, create_agent_session_from_services, create_agent_session_services,
};
use crate::core::desktop_notification::{DesktopNotificationSession, set_desktop_notification_session_provider};
use crate::core::detached_job_cleanup::start_detached_job_artifact_cleanup;
use crate::core::extensions::emit_session_shutdown_event;
use crate::core::extensions::runner::EmitResult;
use crate::core::extensions::types::HandlerError;
use crate::core::extensions::types::{
    CloseTranscriptHandler, ExtensionEvent, ForkPosition as ExtensionForkPosition, ProjectTrustContext,
    SessionBeforeForkEvent, SessionBeforeSwitchEvent, SessionShutdownEvent, SessionShutdownReason, SessionStartEvent,
    SessionStartReason, SessionSwitchReason,
};
use crate::core::sdk::CreateAgentSessionResult;
use crate::core::session_archive_storage::run_idle_session_archive;
use crate::core::session_control_db::assert_main_session_runtime_available;
use crate::core::session_cwd::{assert_session_cwd_exists, find_nearest_existing_cwd};
pub use crate::core::session_errors::SessionImportFileNotFoundError;
use crate::core::session_manager::{SessionManager, SetMetadataControlDbPathOptions, SharedSessionManager};
use crate::utils::paths::{
    PathInputOptions, node_basename, node_extname, node_join, node_resolve, process_cwd, resolve_path,
};

mod factory;
mod fork;
mod transitions;
use factory::user_content_text;
pub use factory::{DefaultRuntimeFactoryOptions, create_agent_session_runtime, default_runtime_factory};
mod import;
pub use import::{copy_session_for_import, import_destination_path};
mod relocation;
pub use relocation::cwd_changed_message;

/// How long a closing session waits for its running job cleanup.
const JOB_CLEANUP_CLOSE_GRACE: Duration = Duration::from_secs(5);

struct StorageMaintenance {
    task: tokio::task::JoinHandle<()>,
    /// Dropped when the session closes.
    closing: oneshot::Sender<()>,
}

async fn wait_for_cleanup_grace(on_closing: oneshot::Receiver<()>) {
    let _ = on_closing.await;
    tokio::time::sleep(JOB_CLEANUP_CLOSE_GRACE).await;
}

/// Result returned by runtime creation.
pub struct CreateAgentSessionRuntimeResult {
    pub session: AgentSession,
    pub services: AgentSessionServices,
    pub diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
    pub model_fallback_message: Option<JsString>,
}

fn build_close_transcript_handler(session: AgentSession) -> CloseTranscriptHandler {
    Arc::new(move || {
        let session = session.clone();
        Box::pin(async move { session.close_transcript().await })
    })
}

/// Options passed to a runtime factory.
pub struct CreateAgentSessionRuntimeOptions {
    pub project_trust_context: Option<crate::core::extensions::types::ProjectTrustContext>,
    pub no_supervisor: Option<bool>,
    pub cwd: JsString,
    pub agent_dir: JsString,
    pub session_manager: SessionManager,
    pub session_start_event: Option<SessionStartEvent>,
}

/// Runtime factory reused for `/new`, `/resume`, `/fork`, and imports.
pub type CreateAgentSessionRuntimeFactory = Arc<
    dyn Fn(
            CreateAgentSessionRuntimeOptions,
        ) -> BoxFuture<'static, Result<CreateAgentSessionRuntimeResult, CallbackError>>
        + Send
        + Sync,
>;

/// Host scheduler for lifecycle work; the runtime retains sole ownership of the FIFO gate.
pub type HostTransitionExecutor = Arc<dyn Fn(BoxFuture<'static, ()>) -> Result<(), CallbackError> + Send + Sync>;

/// Callback receiving the replacement session.
pub type RebindSessionHandler =
    Arc<dyn Fn(AgentSession) -> BoxFuture<'static, Result<(), CallbackError>> + Send + Sync>;
/// Callback invoked before the outgoing session is invalidated.
pub type BeforeSessionInvalidateHandler = Arc<dyn Fn() -> Result<(), CallbackError> + Send + Sync>;
/// Callback invoked before a process restart.
pub type BeforeProcessRestartHandler = Arc<dyn Fn() -> BoxFuture<'static, Result<(), CallbackError>> + Send + Sync>;
/// Replacement for `restartCurrentProcess`.
pub type ProcessRestarter =
    Arc<dyn Fn(ProcessRestartOptions) -> BoxFuture<'static, Result<(), CallbackError>> + Send + Sync>;

/// Arguments for a process restart.
#[derive(Debug, Clone, Default)]
pub struct ProcessRestartOptions {
    pub session_file: JsString,
    pub prompt: Option<pi_js_compat::js_json::JsString>,
    pub interrupted_run: bool,
}

/// `fork` position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkPosition {
    Before,
    At,
}

/// Result of a session switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTransitionResult {
    pub cancelled: bool,
}

/// Result of `fork`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkResult {
    pub cancelled: bool,
    pub selected_text: Option<pi_js_compat::js_json::JsString>,
}

/// Session setup callback used by `newSession`.
pub type SessionSetupCallback =
    Arc<dyn Fn(SharedSessionManager) -> BoxFuture<'static, Result<(), CallbackError>> + Send + Sync>;
/// Callback receiving the replacement session context.
pub type ReplacedSessionCallback = Arc<
    dyn Fn(crate::core::extensions::types::ReplacedSessionContext) -> BoxFuture<'static, Result<(), CallbackError>>
        + Send
        + Sync,
>;

/// Options for `newSession`.
#[derive(Default)]
pub struct NewSessionOptions {
    pub parent_session: Option<JsString>,
    pub setup: Option<SessionSetupCallback>,
    pub with_session: Option<ReplacedSessionCallback>,
}

pub type ProjectTrustContextFactory =
    Arc<dyn Fn(&JsString) -> Result<crate::core::extensions::types::ProjectTrustContext, CallbackError> + Send + Sync>;

#[derive(Default)]
pub struct SwitchSessionOptions {
    pub cwd_override: Option<JsString>,
    pub with_session: Option<ReplacedSessionCallback>,
    pub project_trust_context_factory: Option<ProjectTrustContextFactory>,
    /// Result for the tool call that requested this switch. It is appended to the outgoing
    /// session's transcript once the switch commits, just before that session is torn down.
    pub source_tool_result: Option<pi_ai::types::ToolResultMessage>,
}

/// Cloneable owner of the current session and its serialized lifecycle.
#[derive(Clone)]
pub struct AgentSessionRuntime {
    inner: Arc<RuntimeInner>,
}

struct RuntimeInner {
    state: Mutex<RuntimeState>,
    reported_diagnostics: Mutex<std::collections::HashSet<AgentSessionRuntimeDiagnostic>>,
    create_runtime: CreateAgentSessionRuntimeFactory,
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    storage_maintenance: Mutex<Option<StorageMaintenance>>,
    prepared_tool_result_relocation: Mutex<Option<PreparedToolResultRelocation>>,
}

struct RuntimeState {
    session: AgentSession,
    services: AgentSessionServices,
    diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
    model_fallback_message: Option<JsString>,
    rebind_session: Option<RebindSessionHandler>,
    replacement_user_messages: Option<tokio::sync::mpsc::UnboundedSender<ReplacementUserMessage>>,
    before_session_invalidate: Option<BeforeSessionInvalidateHandler>,
    before_process_restart: Option<BeforeProcessRestartHandler>,
    process_restarter: ProcessRestarter,
    host_transition_executor: Option<HostTransitionExecutor>,
}

struct PreparedCwdRelocation {
    project_trust_context: Option<ProjectTrustContext>,
    target_cwd: JsString,
}

struct PreparedToolResultRelocation {
    relocation: PreparedCwdRelocation,
    permit: tokio::sync::OwnedMutexGuard<()>,
}

fn create_import_session_directory(path: &JsString) -> Result<(), CallbackError> {
    let encoded = encode_node_utf8(path);
    // Rust's recursive mkdir accepts an empty path as a no-op; Node's mkdirSync
    // rejects it. Keep the source's in-memory import failure, not a recovery path.
    let result = if path.is_empty() {
        std::fs::create_dir(&encoded)
    } else {
        std::fs::create_dir_all(&encoded)
    };
    result.map_err(|error| {
        let record = pi_js_compat::node_fs::node_fs_error_record(&error, "mkdir", path);
        CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(record)).with_original(Arc::new(error))
    })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn default_process_restarter() -> ProcessRestarter {
    // Embedders construct the runtime without going through the pi binary entry point.
    crate::core::self_restart::capture_process_executable();
    Arc::new(|options| {
        Box::pin(async move {
            let request = crate::core::self_restart::SelfRestartRequest {
                session_file: options.session_file,
                prompt: options.prompt,
                old_pid: None,
                interrupted_run: Some(options.interrupted_run),
            };
            crate::core::self_restart::restart_current_process(
                request,
                &crate::core::self_restart::SelfRestartDependencies::default(),
            )
            .await
        })
    })
}

impl AgentSessionRuntime {
    pub fn new(
        session: AgentSession,
        services: AgentSessionServices,
        create_runtime: CreateAgentSessionRuntimeFactory,
        diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
        model_fallback_message: Option<JsString>,
    ) -> Self {
        let runtime = Self {
            inner: Arc::new(RuntimeInner {
                state: Mutex::new(RuntimeState {
                    session,
                    services,
                    diagnostics,
                    model_fallback_message,
                    rebind_session: None,
                    replacement_user_messages: None,
                    before_session_invalidate: None,
                    before_process_restart: None,
                    process_restarter: default_process_restarter(),
                    host_transition_executor: None,
                }),
                reported_diagnostics: Mutex::new(std::collections::HashSet::new()),
                create_runtime,
                lifecycle: Arc::new(tokio::sync::Mutex::new(())),
                storage_maintenance: Mutex::new(None),
                prepared_tool_result_relocation: Mutex::new(None),
            }),
        };
        runtime.bind_session_runtime_actions();
        runtime
    }

    pub fn services(&self) -> AgentSessionServices {
        lock(&self.inner.state).services.clone()
    }

    pub fn session(&self) -> AgentSession {
        lock(&self.inner.state).session.clone()
    }

    pub fn cwd(&self) -> JsString {
        lock(&self.inner.state).services.cwd.clone()
    }

    pub fn diagnostics(&self) -> Vec<AgentSessionRuntimeDiagnostic> {
        lock(&self.inner.state).diagnostics.clone()
    }

    /// Returns current runtime diagnostics once per runtime instance and `(type, message)` pair.
    pub fn take_unreported_diagnostics(&self) -> Vec<AgentSessionRuntimeDiagnostic> {
        let diagnostics = self.diagnostics();
        let mut reported = lock(&self.inner.reported_diagnostics);
        diagnostics
            .into_iter()
            .filter(|diagnostic| reported.insert(diagnostic.clone()))
            .collect()
    }

    /// Drains pending settings load/write errors as warnings worded
    /// `(<context>, <scope> settings) <message>`, like the startup diagnostics.
    pub fn take_settings_diagnostics(&self, context: &str) -> Vec<AgentSessionRuntimeDiagnostic> {
        let settings_manager = lock(&self.inner.state).services.settings_manager.clone();
        let errors = crate::core::settings_manager::lock_settings_manager(&settings_manager).drain_errors();
        errors
            .into_iter()
            .map(|error| AgentSessionRuntimeDiagnostic {
                diagnostic_type: "warning".to_owned(),
                message: pi_js_compat::js_format!("({}, {} settings) {}", context, error.scope.as_str(), error.message),
            })
            .collect()
    }

    pub fn model_fallback_message(&self) -> Option<JsString> {
        lock(&self.inner.state).model_fallback_message.clone()
    }

    pub fn set_rebind_session(&self, handler: Option<RebindSessionHandler>) {
        lock(&self.inner.state).rebind_session = handler;
    }

    /// Hand replacement user messages to a one-shot driver instead of spawning them.
    pub fn defer_replacement_user_messages(&self, sender: tokio::sync::mpsc::UnboundedSender<ReplacementUserMessage>) {
        lock(&self.inner.state).replacement_user_messages = Some(sender);
    }

    /// Get the current session after any in-progress lifecycle transition releases its permit.
    pub async fn session_after_transition(&self) -> AgentSession {
        let _permit = self.inner.lifecycle.lock().await;
        self.session()
    }

    pub fn set_before_session_invalidate(&self, handler: Option<BeforeSessionInvalidateHandler>) {
        lock(&self.inner.state).before_session_invalidate = handler;
    }

    pub fn set_before_process_restart(&self, handler: Option<BeforeProcessRestartHandler>) {
        lock(&self.inner.state).before_process_restart = handler;
    }

    pub fn set_process_restarter(&self, restarter: ProcessRestarter) {
        lock(&self.inner.state).process_restarter = restarter;
    }

    pub fn set_host_transition_executor(&self, executor: Option<HostTransitionExecutor>) {
        lock(&self.inner.state).host_transition_executor = executor;
    }

    async fn dispatch_transition<T: Send + 'static>(
        &self,
        transition: BoxFuture<'static, Result<T, CallbackError>>,
    ) -> Result<T, CallbackError> {
        let executor = lock(&self.inner.state).host_transition_executor.clone();
        let Some(executor) = executor else {
            return transition.await;
        };
        let (respond, receiver) = tokio::sync::oneshot::channel();
        executor(Box::pin(async move {
            let _ = respond.send(transition.await);
        }))?;
        receiver
            .await
            .map_err(|_| CallbackError::new("Agent session runtime is not available"))?
    }

    async fn run_lifecycle_transition<T>(
        &self,
        transition: impl Future<Output = Result<T, CallbackError>>,
    ) -> Result<T, CallbackError> {
        let _permit = self.inner.lifecycle.clone().lock_owned().await;
        transition.await
    }

    pub async fn switch_session(
        &self,
        session_path: &JsString,
        options: SwitchSessionOptions,
    ) -> Result<SessionTransitionResult, CallbackError> {
        if self.session().no_supervisor() {
            return Err("Session resume is unavailable in standalone worker mode".into());
        }
        let runtime = self.clone();
        let session_path = session_path.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(runtime.switch_session_unlocked(&session_path, options))
                .await
        }))
        .await
    }

    pub async fn new_session(&self, options: NewSessionOptions) -> Result<SessionTransitionResult, CallbackError> {
        let runtime = self.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(runtime.new_session_unlocked(options))
                .await
        }))
        .await
    }

    pub async fn fork(
        &self,
        entry_id: &JsString,
        position: ForkPosition,
        with_session: Option<ReplacedSessionCallback>,
    ) -> Result<ForkResult, CallbackError> {
        let runtime = self.clone();
        let entry_id = entry_id.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(runtime.fork_unlocked(&entry_id, position, with_session))
                .await
        }))
        .await
    }

    pub async fn import_from_jsonl(
        &self,
        input_path: &JsString,
        cwd_override: Option<&JsString>,
    ) -> Result<SessionTransitionResult, CallbackError> {
        if self.session().no_supervisor() {
            return Err("Session import is unavailable in standalone worker mode".into());
        }
        let runtime = self.clone();
        let input_path = input_path.clone();
        let cwd_override = cwd_override.cloned();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(runtime.import_from_jsonl_unlocked(&input_path, cwd_override.as_ref()))
                .await
        }))
        .await
    }

    pub async fn relocate(
        &self,
        target_cwd: &JsString,
        project_trust_context: Option<crate::core::extensions::types::ProjectTrustContext>,
    ) -> Result<(), CallbackError> {
        let runtime = self.clone();
        let target_cwd = target_cwd.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(runtime.relocate_unlocked(&target_cwd, project_trust_context))
                .await
        }))
        .await
    }

    pub async fn prepare_tool_result_relocation(&self, target_cwd: &JsString) -> Result<(), CallbackError> {
        let runtime = self.clone();
        let target_cwd = target_cwd.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime.prepare_tool_result_relocation_unlocked(&target_cwd).await
        }))
        .await
    }

    pub async fn activate_tool_result_relocation(&self) -> Result<(), CallbackError> {
        let runtime = self.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime.activate_tool_result_relocation_unlocked().await
        }))
        .await
    }

    pub async fn reload(
        &self,
        before_session_start: Option<Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>,
    ) -> Result<(), CallbackError> {
        let runtime = self.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(runtime.reload_unlocked(before_session_start))
                .await
        }))
        .await
    }

    pub async fn restart(&self, notice: Option<&JsString>, process: bool) -> Result<(), CallbackError> {
        let runtime = self.clone();
        let notice = notice.cloned();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(runtime.restart_unlocked(notice.as_ref(), process))
                .await
        }))
        .await
    }

    /// Install session-bound notification, recovery, and relocation handlers.
    pub fn bind_session_runtime_actions(&self) {
        let notification_runtime = Arc::downgrade(&self.inner);
        set_desktop_notification_session_provider(Some(Arc::new(move || {
            let runtime = notification_runtime.upgrade()?;
            let session = lock(&runtime.state).session.clone();
            let session_manager = session.session_manager();
            Some(DesktopNotificationSession {
                session_name: session_manager.get_session_name(),
                cwd: session_manager.get_cwd().clone(),
                session_id: session_manager.get_session_id().clone(),
            })
        })));
        let weak = Arc::downgrade(&self.inner);
        self.session()
            .set_working_directory_recovery_handlers(WorkingDirectoryRecoveryHandlers {
                before_run: build_before_working_directory_recovery_handler(&weak),
                after_turn: build_after_working_directory_recovery_handler(&weak),
            });
        self.session().bind_session_runtime_relocation(
            build_relocate_handler(&weak),
            build_prepare_tool_result_relocation_handler(&weak),
            build_activate_tool_result_relocation_handler(&weak),
        );
    }

    async fn recover_working_directory_before_run(&self) -> Result<Option<AgentSession>, CallbackError> {
        let target = find_nearest_existing_cwd(&self.cwd())?;
        self.repair_process_working_directory(&target).await?;
        if target == self.cwd() {
            return Ok(None);
        }
        self.relocate(&target, None).await?;
        Ok(Some(self.session()))
    }

    async fn prepare_working_directory_recovery(&self) -> Result<(), CallbackError> {
        let runner = self.session().extension_runner();
        if runner.has_prepared_tool_result_relocation() {
            return Ok(());
        }
        let target = find_nearest_existing_cwd(&self.cwd())?;
        self.repair_process_working_directory(&target).await?;
        if target != self.cwd() {
            runner
                .prepare_working_directory_relocation(&target)
                .await
                .map_err(CallbackError::from)?;
        }
        Ok(())
    }

    async fn repair_process_working_directory(&self, target: &JsString) -> Result<(), CallbackError> {
        if let Some(notice) = repair_deleted_process_cwd(target)? {
            self.session()
                .send_custom_message(
                    &"process_cwd_recovered".into(),
                    pi_agent_core::harness::messages::CustomMessageContent::Text(notice),
                    true,
                    None,
                    Some(false),
                    None,
                )
                .await
                .map_err(CallbackError::from)?;
        }
        Ok(())
    }

    /// Removes old job directories and archives idle transcripts in the background, so that neither
    /// delays the session. A session without a control DB does neither.
    pub fn start_storage_maintenance(&self) {
        let session = self.session();
        let Some(control_db_path) = session.session_manager().get_metadata_control_db_path().cloned() else {
            return;
        };
        let agent_dir = self.services().agent_dir;
        let current_session = session.session_manager().get_session_file().cloned();
        let (closing, on_closing) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            match start_detached_job_artifact_cleanup(&control_db_path, Some(&agent_dir), None) {
                Ok(cleaned) => tokio::select! {
                    _ = cleaned => {}
                    () = wait_for_cleanup_grace(on_closing) => return,
                },
                Err(error) => eprintln!("Detached artifact cleanup failed: {error}"),
            }
            run_idle_session_archive(&control_db_path, &agent_dir, current_session.as_ref()).await;
        });
        *lock(&self.inner.storage_maintenance) = Some(StorageMaintenance { task, closing });
    }

    /// Waits for the archive of idle transcripts, but only [`JOB_CLEANUP_CLOSE_GRACE`] for the job
    /// cleanup: the next session continues an interrupted one.
    async fn finish_storage_maintenance(&self) -> Result<(), CallbackError> {
        let Some(maintenance) = lock(&self.inner.storage_maintenance).take() else {
            return Ok(());
        };
        drop(maintenance.closing);
        maintenance
            .task
            .await
            .map_err(|error| CallbackError::new(error.to_string()))
    }

    /// Disposes the runtime and its session on the host owner, under the same lifecycle permit.
    pub async fn dispose(&self) -> Result<(), CallbackError> {
        let runtime = self.clone();
        self.dispatch_transition(Box::pin(async move {
            runtime
                .run_lifecycle_transition(async {
                    let teardown = runtime.teardown_current(SessionShutdownReason::Quit, None).await;
                    runtime.finish_storage_maintenance().await?;
                    teardown
                })
                .await
        }))
        .await
    }
}

fn repair_deleted_process_cwd(target: &JsString) -> Result<Option<JsString>, CallbackError> {
    let previous = match pi_js_compat::process_cwd::cwd() {
        Ok(previous) => {
            if crate::core::session_cwd::stat_cwd_directory(&previous)? {
                return Ok(None);
            }
            Some(previous)
        }
        Err(error) => {
            let value = error.value();
            if !matches!(value.get("code").and_then(JsValue::as_string), Some(code) if code == "ENOENT" || code == "ENOTDIR")
            {
                return Err(error.into());
            }
            None
        }
    };
    pi_js_compat::process_cwd::chdir(target).map_err(CallbackError::from)?;
    let prefix = previous
        .filter(|cwd| !cwd.is_empty())
        .map(|cwd| JsString::from(" ") + cwd)
        .unwrap_or_default();
    Ok(Some(pi_js_compat::js_format!(
        "Deleted process working directory{}; recovered in {}.",
        prefix,
        target
    )))
}

type SharedRuntimeWeak = std::sync::Weak<RuntimeInner>;

fn upgrade_runtime(weak: &SharedRuntimeWeak) -> Result<AgentSessionRuntime, HandlerError> {
    weak.upgrade()
        .map(|inner| AgentSessionRuntime { inner })
        .ok_or_else(|| HandlerError::new("Agent session runtime is not available"))
}

fn build_before_working_directory_recovery_handler(
    weak: &SharedRuntimeWeak,
) -> crate::core::agent_session::BeforeWorkingDirectoryRecoveryRun {
    let weak = weak.clone();
    Arc::new(move || {
        let weak = weak.clone();
        Box::pin(async move {
            let runtime = upgrade_runtime(&weak).map_err(CallbackError::from)?;
            runtime.recover_working_directory_before_run().await
        })
    })
}

fn build_after_working_directory_recovery_handler(
    weak: &SharedRuntimeWeak,
) -> crate::core::agent_session::AfterWorkingDirectoryRecoveryTurn {
    let weak = weak.clone();
    Arc::new(move || {
        let weak = weak.clone();
        Box::pin(async move {
            let runtime = upgrade_runtime(&weak).map_err(CallbackError::from)?;
            runtime.prepare_working_directory_recovery().await
        })
    })
}

fn build_relocate_handler(weak: &SharedRuntimeWeak) -> crate::core::extensions::types::RelocateCallback {
    let weak = weak.clone();
    Arc::new(move |target_cwd: &JsString| {
        let weak = weak.clone();
        let target_cwd = target_cwd.to_owned();
        Box::pin(async move {
            let shared = upgrade_runtime(&weak)?;
            shared.relocate(&target_cwd, None).await.map_err(HandlerError::from)
        }) as BoxFuture<'static, Result<(), HandlerError>>
    })
}

fn build_prepare_tool_result_relocation_handler(
    weak: &SharedRuntimeWeak,
) -> crate::core::extensions::types::RelocateCallback {
    let weak = weak.clone();
    Arc::new(move |target_cwd: &JsString| {
        let weak = weak.clone();
        let target_cwd = target_cwd.to_owned();
        Box::pin(async move {
            let shared = upgrade_runtime(&weak)?;
            shared
                .prepare_tool_result_relocation(&target_cwd)
                .await
                .map_err(HandlerError::from)
        }) as BoxFuture<'static, Result<(), HandlerError>>
    })
}

fn build_activate_tool_result_relocation_handler(
    weak: &SharedRuntimeWeak,
) -> crate::core::extensions::types::ActivateToolResultRelocationHandler {
    let weak = weak.clone();
    Arc::new(move || {
        let weak = weak.clone();
        Box::pin(async move {
            let shared = upgrade_runtime(&weak)?;
            shared
                .activate_tool_result_relocation()
                .await
                .map_err(HandlerError::from)
        }) as BoxFuture<'static, Result<(), HandlerError>>
    })
}
