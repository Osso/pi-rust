//! Port of `packages/coding-agent/extensions/bwrap/src/index.ts`.
//!
//! Deviation (approved 2026-10-18): the sandbox filesystem worker is the pi
//! executable's `--internal-bwrap-fs-worker` mode instead of Node
//! `fs-worker.cjs`; operations and protocol are identical.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use crate::utils::child_process::node_spawn_error_message;
use crate::utils::paths::{is_same_existing_file, node_basename, node_dirname, process_cwd};
use pi_agent_core::AgentToolResult;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::{
    js_json as json,
    js_json::{self, JsObject as Map, JsString, JsValue as Value, encode_node_utf8},
};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::core::detached_job_runner::detached_job_artifact_root;
use crate::core::extensions::loader::ExtensionFactory;
use crate::core::extensions::types::{
    BoxFuture, ExtensionApi, ExtensionContext, HandlerError, NotifyType, SlashCommandInfo, SlashCommandSource,
    ToolDefinition, UserBashEvent, UserBashEventResult,
};
use crate::core::multi_agent_store::MultiAgentStore;
use crate::core::permissions::presets::SandboxProfileName;
use crate::core::source_info::SourceScope;
use crate::core::tools::bash::create_bash_tool_definition;
use crate::core::tools::edit::{EditOperations, EditToolOptions, create_edit_tool_definition};
use crate::core::tools::find::{FindToolOptions, create_find_tool_definition};
use crate::core::tools::grep::{GrepToolOptions, create_grep_tool_definition};
use crate::core::tools::ls::{LsToolOptions, create_ls_tool_definition};
use crate::core::tools::path_utils::resolve_to_cwd;
use crate::core::tools::read::{ReadOperations, ReadRange, ReadToolOptions, create_read_tool_definition};
use crate::core::tools::tool_definition_wrapper::is_full_output_name;
use crate::core::tools::write::{WriteOperations, WriteToolOptions, create_write_tool_definition};
use crate::internal_runner::BWRAP_FS_WORKER_MODE;
use crate::modes::interactive::theme::ThemeColor;

use super::backend::BwrapInvocationOptions;
use super::backend::{
    BwrapSandboxProfile, build_bwrap_invocation, create_sandboxed_bash_operations, resolve_bwrap_sandbox_profile,
    run_bwrap_availability_check,
};

mod sandbox_operations;
mod sandboxed_tools;
mod worker_invocation;
use sandbox_operations::{
    SandboxEditOperations, SandboxReadOperations, SandboxWriteOperations, execute_sandboxed_tool, path_payload,
};
use sandboxed_tools::{register_sandboxed_bash_tool, register_standard_sandboxed_tools, register_worker_tools};
use worker_invocation::run_sandbox_operation;

#[cfg(test)]
#[path = "operation_tests.rs"]
mod operation_tests;

const DEFAULT_BWRAP_COMMAND: &str = "bwrap";

#[derive(Clone, Default)]
pub struct BwrapExtensionOptions {
    pub bwrap_command: Option<JsString>,
}

fn default_bwrap_command() -> JsString {
    pi_js_compat::process_env::get("PI_BWRAP_COMMAND").map_or_else(|| DEFAULT_BWRAP_COMMAND.into(), JsString::from)
}

/// The session's sandbox: its explicit profile (default full access) and network restriction.
fn read_sandbox_profile(ctx: &ExtensionContext) -> Option<BwrapSandboxProfile> {
    let (profile, network_disabled) = ctx
        .settings_manager()
        .ok()
        .flatten()
        .map(|settings| {
            let settings = settings.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                settings.get_explicit_sandbox_profile(),
                settings.is_session_network_disabled(),
            )
        })
        .unwrap_or((None, false));
    resolve_bwrap_sandbox_profile(profile.unwrap_or(SandboxProfileName::FullAccess), network_disabled)
}

/// The effective `shellCommandPrefix` and `shellPath` settings, which unsandboxed (full-access)
/// shells use exactly as they do without this extension.
#[derive(Default)]
struct ShellSettings {
    command_prefix: Option<JsString>,
    shell_path: Option<JsString>,
}

fn read_shell_settings(ctx: &ExtensionContext) -> ShellSettings {
    let Some(settings) = ctx.settings_manager().ok().flatten() else {
        return ShellSettings::default();
    };
    let settings = settings.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    ShellSettings {
        command_prefix: settings.get_shell_command_prefix().cloned(),
        shell_path: settings.get_shell_path(),
    }
}

#[derive(Clone)]
struct SandboxParams {
    bwrap_command: JsString,
    cwd: JsString,
    profile: BwrapSandboxProfile,
}

#[derive(Clone)]
struct ExternalFile {
    path: JsString,
    real_path: JsString,
}

/// The file outside the workspace that `read` may open: a registered user skill, or a file to which Pi
/// saved the output of a tool call or of a job of this session. A skill can have several paths, for example bind mounts of one
/// folder; instructions may name any of them.
fn find_readable_external_file(
    commands: &[SlashCommandInfo],
    job_directories: &[JsString],
    requested_path: &JsString,
    cwd: &JsString,
) -> Result<Option<ExternalFile>, HandlerError> {
    let is_registered = commands.iter().any(|command| {
        command.source == SlashCommandSource::Skill
            && command.source_info.scope == SourceScope::User
            && is_same_existing_file(&command.source_info.path, requested_path)
    });
    if !is_registered && !is_full_output_file(requested_path) && !is_job_log(requested_path, job_directories) {
        return Ok(None);
    }
    let Some(real_path) = find_external_real_path(requested_path, cwd)? else {
        return Ok(None);
    };
    Ok(Some(ExternalFile {
        path: requested_path.clone(),
        real_path,
    }))
}

/// Where the background jobs of this session have their folders: `bash` uses the agent directory, Pyrun the
/// directory of the session file. The jobs of sub-agents are in the folders of the main session, whose file
/// the store names.
fn session_job_directories(store: Option<&MultiAgentStore>) -> Result<Vec<JsString>, HandlerError> {
    let Some(target) = store.and_then(MultiAgentStore::get_persistence_target) else {
        return Ok(Vec::new());
    };
    let session_file = target.session_path;
    let agent_directory = crate::config::get_agent_dir().map_err(|error| HandlerError::new(error.to_string()))?;
    [agent_directory, node_dirname(&session_file)]
        .iter()
        .map(|root| detached_job_artifact_root(root, &session_file))
        .collect::<Result<_, _>>()
        .map_err(|error| HandlerError::new(error.to_string()))
}

fn is_job_log(path: &JsString, job_directories: &[JsString]) -> bool {
    let job_directory = node_dirname(path);
    node_basename(path) == "output.log"
        && job_directories.contains(&node_dirname(&job_directory))
        && std::fs::symlink_metadata(encode_node_utf8(path)).is_ok_and(|metadata| metadata.is_file())
}

/// The random name protects the files of other sessions. A sandboxed command has its own `/tmp`, so it
/// cannot make such a file.
fn is_full_output_file(path: &JsString) -> bool {
    let path = encode_node_utf8(path);
    let path = Path::new(&path);
    let directory = encode_node_utf8(&pi_js_compat::node_os::tmpdir());
    path.parent() == Some(Path::new(&directory))
        && path
            .file_name()
            .is_some_and(|name| is_full_output_name(&name.to_string_lossy()))
        && std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

fn find_external_real_path(requested_path: &JsString, cwd: &JsString) -> Result<Option<JsString>, HandlerError> {
    let requested_native_path = encode_node_utf8(requested_path);
    let requested_native_path = Path::new(&requested_native_path);
    if !requested_native_path.exists() {
        return Ok(None);
    }
    let real_path =
        std::fs::canonicalize(requested_native_path).map_err(|error| HandlerError::new(error.to_string()))?;
    let real_cwd =
        std::fs::canonicalize(encode_node_utf8(cwd)).map_err(|error| HandlerError::new(error.to_string()))?;
    if real_path.starts_with(&real_cwd) {
        return Ok(None);
    }
    let real_path = pi_js_compat::node_fs::decode_node_path(real_path.as_os_str());
    Ok(Some(real_path))
}

fn path_for_external_file(path: &JsString, skill: Option<&ExternalFile>) -> JsString {
    match skill {
        Some(skill) if skill.path == *path => skill.real_path.clone(),
        _ => path.clone(),
    }
}

fn sandbox_read_path_payload(path: &JsString, skill: Option<&ExternalFile>) -> Map {
    let mut payload = path_payload(&path_for_external_file(path, skill));
    if let Some(skill) = skill {
        payload.insert("readOnlyFile".into(), Value::String(skill.real_path.clone()));
    }
    payload
}

fn read_sandbox_params(
    ctx: &ExtensionContext,
    bwrap_command: &JsString,
) -> Result<Option<SandboxParams>, HandlerError> {
    let Some(profile) = read_sandbox_profile(ctx) else {
        return Ok(None);
    };
    Ok(Some(SandboxParams {
        bwrap_command: bwrap_command.clone(),
        cwd: ctx.cwd()?,
        profile,
    }))
}

struct BwrapRuntime {
    bwrap_command: JsString,
    local_cwd: JsString,
}

fn create_bwrap_runtime(options: &BwrapExtensionOptions) -> Result<BwrapRuntime, HandlerError> {
    Ok(BwrapRuntime {
        bwrap_command: options.bwrap_command.clone().unwrap_or_else(default_bwrap_command),
        local_cwd: process_cwd().map_err(|error| HandlerError::new(error.message()))?,
    })
}

fn register_bwrap_session_start(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), String> {
    let bwrap_command = runtime.bwrap_command.clone();
    pi.on_session_start(move |_event, ctx| {
        let bwrap_command = bwrap_command.clone();
        Box::pin(publish_bwrap_session_status(ctx, bwrap_command))
            as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })
}

async fn publish_bwrap_session_status(
    ctx: ExtensionContext,
    bwrap_command: JsString,
) -> Result<Option<()>, HandlerError> {
    let profile = read_sandbox_profile(&ctx);
    // `ctx.ui.theme` throws before `initTheme`; the source's runner
    // records the error, so surface it as a handler error.
    let theme =
        crate::modes::interactive::theme::try_current_theme().map_err(|error| HandlerError::new(error.message()))?;
    let Some(profile) = profile else {
        if let Ok(ui) = ctx.ui() {
            ui.set_status(
                &"bwrap".into(),
                Some(crate::core::footer_data_provider::ExtensionStatus::Text(
                    theme.fg(ThemeColor::Muted, "bwrap: full access"),
                )),
            )?;
        }
        return Ok(None);
    };
    if let Ok(ui) = ctx.ui() {
        match run_bwrap_availability_check(&bwrap_command) {
            Ok(()) => ui.set_status(
                &"bwrap".into(),
                Some(crate::core::footer_data_provider::ExtensionStatus::Text(
                    theme.fg(ThemeColor::Accent, &js_format!("bwrap: {}", profile.label())),
                )),
            )?,
            Err(message) => {
                ui.set_status(
                    &"bwrap".into(),
                    Some(crate::core::footer_data_provider::ExtensionStatus::Text(
                        theme.fg(ThemeColor::Error, "bwrap unavailable"),
                    )),
                )?;
                ui.notify(&message, Some(NotifyType::Error))?;
            }
        }
    }
    Ok(None)
}

fn register_bwrap_tool_gate(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), String> {
    let bwrap_command = runtime.bwrap_command.clone();
    pi.register_tool_gate(Arc::new(move |_event, ctx| {
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            if read_sandbox_profile(&ctx).is_none() {
                return Ok(None);
            }
            match run_bwrap_availability_check(&bwrap_command) {
                Ok(()) => Ok(None),
                Err(reason) => Ok(Some(crate::core::extensions::types::ToolCallEventResult {
                    block: Some(true),
                    input: None,
                    reason: Some(reason),
                    terminate: None,
                })),
            }
        })
            as BoxFuture<'static, Result<Option<crate::core::extensions::types::ToolCallEventResult>, HandlerError>>
    }))
}

fn register_user_bash_handler(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), String> {
    let bwrap_command = runtime.bwrap_command.clone();
    pi.on_user_bash(move |_event: UserBashEvent, ctx: ExtensionContext| {
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            let profile = read_sandbox_profile(&ctx);
            // A sandboxed shell runs inside the sandbox; only the unsandboxed one uses the host shell.
            let shell_path = profile
                .is_none()
                .then(|| read_shell_settings(&ctx).shell_path)
                .flatten();
            Ok(Some(UserBashEventResult {
                operations: Some(create_sandboxed_bash_operations(bwrap_command, profile, shell_path)),
                result: None,
            }))
        }) as BoxFuture<'static, Result<Option<UserBashEventResult>, HandlerError>>
    })
}

fn register_before_agent_start_handler(pi: &ExtensionApi) -> Result<(), String> {
    pi.on_before_agent_start(
        move |event: crate::core::extensions::types::BeforeAgentStartEvent, ctx: ExtensionContext| {
            Box::pin(async move {
                let Some(profile) = read_sandbox_profile(&ctx) else {
                    return Ok(None);
                };
                // The prompt's cwd: a relocated session keeps its system prompt byte-identical.
                let cwd = event.system_prompt_options.cwd.clone();
                let local_line = js_format!("Current working directory: {}", cwd);
                let sandbox_line = sandbox_prompt_line(&cwd, profile);
                let system_prompt = if event.system_prompt.contains(&local_line) {
                    {
                        let mut prompt = event.system_prompt.clone();
                        let start = prompt.find(&local_line).expect("line found");
                        prompt.replace_range(start..start + local_line.len(), &sandbox_line);
                        prompt
                    }
                } else {
                    event.system_prompt.clone() + js_format!("\n\n{}", sandbox_line)
                };
                Ok(Some(crate::core::extensions::types::BeforeAgentStartEventResult {
                    message: None,
                    system_prompt: Some(system_prompt),
                }))
            })
                as BoxFuture<
                    'static,
                    Result<Option<crate::core::extensions::types::BeforeAgentStartEventResult>, HandlerError>,
                >
        },
    )
}

fn sandbox_prompt_line(cwd: &JsString, profile: BwrapSandboxProfile) -> JsString {
    js_format!(
        "Current working directory: {} (Linux bubblewrap sandbox, profile {}; HOME is fake, only runtime paths plus workspace are mounted by default; file tools cannot use /tmp, and commands get an empty /tmp for each call; read can open registered user skill files and the \"Full output\" files and job logs of tool results read-only; Pyrun executes inside the sandbox without Pi bridge capabilities)",
        cwd,
        profile.label()
    )
}

fn register_bwrap_status_command(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), JsString> {
    let bwrap_command = runtime.bwrap_command.clone();
    pi.register_command(
        "bwrap",
        Some("Show bubblewrap sandbox status".into()),
        None,
        Arc::new(move |_args, ctx| {
            let bwrap_command = bwrap_command.clone();
            Box::pin(show_bwrap_status(ctx, bwrap_command)) as BoxFuture<'static, Result<(), HandlerError>>
        }),
    )
}

async fn show_bwrap_status(
    ctx: crate::core::extensions::types::ExtensionCommandContext,
    bwrap_command: JsString,
) -> Result<(), HandlerError> {
    let profile = read_sandbox_profile(&ctx);
    let (mode, notify_type) = match profile {
        Some(profile) => match run_bwrap_availability_check(&bwrap_command) {
            Ok(()) => (js_format!("sandboxed ({})", profile.label()), NotifyType::Info),
            Err(reason) => (
                js_format!("{}: {}; tools blocked", profile.label(), reason),
                NotifyType::Error,
            ),
        },
        None => (JsString::from("unsandboxed/full-access"), NotifyType::Info),
    };
    if let Ok(ui) = ctx.ui() {
        let cwd = ctx.cwd()?;
        ui.notify(
            &JsString::join(
                [
                    js_format!("bwrap backend: {}", mode),
                    js_format!("cwd: {}", cwd),
                    js_format!("bwrap: {}", bwrap_command),
                ],
                "\n",
            ),
            Some(notify_type),
        )?;
    }
    Ok(())
}

/// `bwrapExtension`.
pub fn install_bwrap_extension(pi: &ExtensionApi, options: BwrapExtensionOptions) -> Result<(), HandlerError> {
    let runtime = create_bwrap_runtime(&options)?;
    register_bwrap_session_start(pi, &runtime).map_err(HandlerError::from)?;
    register_bwrap_tool_gate(pi, &runtime).map_err(HandlerError::from)?;
    register_standard_sandboxed_tools(pi, &runtime)?;
    register_worker_tools(pi, &runtime)?;
    register_sandboxed_bash_tool(pi, &runtime)?;
    register_user_bash_handler(pi, &runtime).map_err(HandlerError::from)?;
    register_before_agent_start_handler(pi).map_err(HandlerError::from)?;
    register_bwrap_status_command(pi, &runtime).map_err(HandlerError::from)
}

/// Registered factory for `<first-party:bwrap>`.
pub fn bwrap_extension_factory(options: BwrapExtensionOptions) -> ExtensionFactory {
    Arc::new(move |pi| {
        let result = install_bwrap_extension(pi, options.clone());
        Box::pin(async move { result })
    })
}
