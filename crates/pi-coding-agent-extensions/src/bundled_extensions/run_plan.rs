//! Bundled `run-plan` extension (`extensions/run-plan/src/index.ts`).

use std::sync::{Arc, Mutex};

use pi_js_compat::js_json::{JsString, JsValue as Value, encode_node_utf8};
use pi_js_compat::js_regex::JsRegex;
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::process_env;

use crate::core::extensions::types::{
    AgentSettledEvent, BoxFuture, ExtensionApi, ExtensionCommandContext, ExtensionContext, HandlerError, NotifyType,
    SendUserMessageOptions, SessionStartEvent, UserMessageContent, UserMessageDelivery,
};
use crate::core::session_history::read_session_custom_history_reverse;
use crate::core::session_manager::KnownSessionEntry;
use crate::core::tools::node_fs::node_fs_error;
use crate::utils::paths::node_resolve;

const ACTIVE_PLAN_ENTRY_TYPE: &str = "run-plan:active";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActivePlan {
    file: JsString,
    path: JsString,
}

pub fn run_plan_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let active_plan = Arc::new(Mutex::new(None));
    let session_cwd = Arc::new(Mutex::new(None));
    register_session_start_handler(pi, Arc::clone(&active_plan), Arc::clone(&session_cwd))?;
    register_agent_settled_handler(pi, Arc::clone(&active_plan))?;
    register_run_plan_command(pi, active_plan, session_cwd)
}

fn register_session_start_handler(
    pi: &ExtensionApi,
    active_plan: Arc<Mutex<Option<ActivePlan>>>,
    session_cwd: Arc<Mutex<Option<JsString>>>,
) -> Result<(), HandlerError> {
    pi.on_session_start(
        move |_event: SessionStartEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let active_plan = Arc::clone(&active_plan);
            let session_cwd = Arc::clone(&session_cwd);
            Box::pin(async move {
                store_session_cwd(&session_cwd, ctx.cwd()?);
                clear_plan_environment();
                let persisted = read_persisted_active_plan(&ctx)?;
                if let Some(plan) = &persisted {
                    export_plan_environment(plan);
                }
                *active_plan.lock().unwrap() = persisted;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

fn register_agent_settled_handler(
    pi: &ExtensionApi,
    active_plan: Arc<Mutex<Option<ActivePlan>>>,
) -> Result<(), HandlerError> {
    let end_api = pi.clone();
    pi.on_agent_settled(
        move |_event: AgentSettledEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let active_plan = Arc::clone(&active_plan);
            let end_api = end_api.clone();
            Box::pin(async move {
                let plan = active_plan.lock().unwrap().clone();
                let Some(plan) = plan else {
                    return Ok(None);
                };
                let plan_exists = exists_sync(&plan.path);
                if !plan_exists {
                    ctx.ui()?.notify(
                        &(JsString::from("Plan file not found: ") + &plan.file + "; stopped /run-plan"),
                        Some(NotifyType::Warning),
                    )?;
                }
                if !plan_exists || !submit_next_plan_item(&plan, &ctx, &end_api, true).await? {
                    *active_plan.lock().unwrap() = None;
                    persist_active_plan(&end_api, None)?;
                }
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

fn register_run_plan_command(
    pi: &ExtensionApi,
    active_plan: Arc<Mutex<Option<ActivePlan>>>,
    session_cwd: Arc<Mutex<Option<JsString>>>,
) -> Result<(), HandlerError> {
    let command_api = pi.clone();
    pi.register_command(
        "run-plan",
        Some("Submit the first unchecked item from PLAN.md or another markdown plan file.".into()),
        Some(Arc::new(move |argument_prefix: &JsString| {
            let Some(cwd) = read_session_cwd(&session_cwd) else {
                return Ok(None);
            };
            let files = complete_markdown_files(&cwd, argument_prefix).map_err(|error| error.message)?;
            Ok(Some(
                files
                    .into_iter()
                    .map(|file| pi_js_compat::js_json!({"label": file, "value": file}))
                    .collect(),
            ))
        })),
        Arc::new(move |args: JsString, ctx: ExtensionCommandContext| {
            let active_plan = Arc::clone(&active_plan);
            let command_api = command_api.clone();
            Box::pin(async move {
                let had_active_plan = active_plan.lock().unwrap().is_some();
                let plan = run_plan(&args, &ctx, &command_api).await?;
                *active_plan.lock().unwrap() = plan.clone();
                if had_active_plan && plan.is_none() {
                    persist_active_plan(&command_api, None)?;
                }
                Ok(())
            })
        }),
    )
    .map_err(HandlerError::new)
}

/// `findNextPlanItem`.
pub fn find_next_plan_item(file_path: &JsString) -> Result<Option<JsString>, HandlerError> {
    let content = std::fs::read(encode_node_utf8(file_path))
        .map(|bytes| JsString::from(String::from_utf8_lossy(&bytes).as_ref()))
        .map_err(|error| HandlerError::new(node_fs_error(&error, "open", file_path)))?;
    let pattern = unchecked_item_pattern();
    for line in content.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)) {
        if let Some(captures) = pattern.captures(&line) {
            return Ok(Some(captures.get(1).expect("item capture").text().trim()));
        }
    }
    Ok(None)
}

fn unchecked_item_pattern() -> &'static JsRegex {
    static PATTERN: std::sync::OnceLock<JsRegex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| JsRegex::new(r"^\s*[-*]\s+\[\s\]\s+(\S.*)$").expect("unchecked item pattern"))
}

fn read_persisted_active_plan(ctx: &ExtensionContext) -> Result<Option<ActivePlan>, HandlerError> {
    let session_manager = ctx.session_manager()?;
    let history = read_session_custom_history_reverse(
        session_manager.get_branch(None),
        session_manager.get_session_file(),
        ACTIVE_PLAN_ENTRY_TYPE,
    );
    for entry in history {
        let entry = entry.map_err(|error| HandlerError::from(pi_ai::request::CallbackError::from(error)))?;
        let known = entry.known();
        let Some(KnownSessionEntry::Custom(custom)) = known.as_deref() else {
            continue;
        };
        if custom.custom_type != ACTIVE_PLAN_ENTRY_TYPE {
            continue;
        }
        let Some(Value::Object(record)) = &custom.data else {
            return Ok(None);
        };
        let (Some(Value::String(file)), Some(Value::String(path))) = (record.get("file"), record.get("path")) else {
            return Ok(None);
        };
        return Ok(Some(ActivePlan {
            file: file.clone(),
            path: path.clone(),
        }));
    }
    Ok(None)
}

fn persist_active_plan(pi: &ExtensionApi, plan: Option<&ActivePlan>) -> Result<(), HandlerError> {
    let data = match plan {
        Some(plan) => pi_js_compat::js_json!({"file": basename(&plan.file), "path": plan.path}),
        None => Value::Null,
    };
    pi.append_entry(&ACTIVE_PLAN_ENTRY_TYPE.into(), Some(data))
}

fn resolve_plan_file(cwd: &JsString, args: &JsString) -> Result<ActivePlan, HandlerError> {
    let trimmed = args.trim();
    let file = if trimmed.is_empty() {
        JsString::from("PLAN.md")
    } else {
        trimmed
    };
    let path = node_resolve(cwd, &file).map_err(|error| HandlerError::new(error.message().clone()))?;
    Ok(ActivePlan {
        file: file.to_owned(),
        path,
    })
}

fn build_plan_prompt(item: &JsString, plan_file: &JsString) -> JsString {
    pi_js_compat::js_format!(
        "{}\n\n[run-plan: Do not read {}. Work on this selected item, then check off that exact item in {} when it is resolved.]",
        item,
        plan_file,
        plan_file
    )
}

fn plan_file_env_value(plan: &ActivePlan) -> JsString {
    let base = basename(&plan.file);
    if base == "PLAN.md" { "1".into() } else { base }
}

fn clear_plan_environment() {
    for name in ["PLAN_FILE", "PLAN_PATH", "PI_PLAN_FILE", "PI_PLAN_PATH"] {
        process_env::remove(name);
    }
}

fn store_session_cwd(session_cwd: &Mutex<Option<JsString>>, cwd: JsString) {
    *session_cwd.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cwd);
}

fn read_session_cwd(session_cwd: &Mutex<Option<JsString>>) -> Option<JsString> {
    session_cwd
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn export_plan_environment(plan: &ActivePlan) {
    process_env::set("PLAN_FILE", &encode_node_utf8(&plan_file_env_value(plan)));
    process_env::set("PLAN_PATH", &encode_node_utf8(&plan.path));
    process_env::set("PI_PLAN_FILE", &encode_node_utf8(&basename(&plan.file)));
    process_env::set("PI_PLAN_PATH", &encode_node_utf8(&plan.path));
}

async fn submit_next_plan_item(
    plan: &ActivePlan,
    ctx: &ExtensionContext,
    pi: &ExtensionApi,
    follow_up: bool,
) -> Result<bool, HandlerError> {
    if !exists_sync(&plan.path) {
        return Err(HandlerError::new(JsString::from("Plan file not found: ") + &plan.file));
    }

    let Some(next_item) = find_next_plan_item(&plan.path)? else {
        ctx.ui()?.notify(
            &(JsString::from("No unchecked items in ") + &plan.file),
            Some(NotifyType::Info),
        )?;
        return Ok(false);
    };
    if next_item.is_empty() {
        ctx.ui()?.notify(
            &(JsString::from("No unchecked items in ") + &plan.file),
            Some(NotifyType::Info),
        )?;
        return Ok(false);
    }

    let prompt = build_plan_prompt(&next_item, &plan.file);
    let options = follow_up.then_some(SendUserMessageOptions {
        deliver_as: Some(UserMessageDelivery::FollowUp),
        expand_prompt_templates: None,
    });
    pi.send_user_message(UserMessageContent::Text(prompt), options)?;
    Ok(true)
}

async fn run_plan(
    args: &JsString,
    ctx: &ExtensionCommandContext,
    pi: &ExtensionApi,
) -> Result<Option<ActivePlan>, HandlerError> {
    if !ctx.is_idle()? {
        return Err(HandlerError::new("/run-plan is blocked while a task is running"));
    }

    let plan = resolve_plan_file(&ctx.cwd()?, args)?;
    if !submit_next_plan_item(&plan, ctx, pi, false).await? {
        return Ok(None);
    }

    export_plan_environment(&plan);
    persist_active_plan(pi, Some(&plan))?;
    ctx.ui()?.set_editor_text(&"".into())?;
    Ok(Some(plan))
}

fn complete_markdown_files(cwd: &JsString, argument_prefix: &JsString) -> Result<Vec<JsString>, HandlerError> {
    let normalized_prefix = argument_prefix.trim();
    let entries = std::fs::read_dir(encode_node_utf8(cwd))
        .map_err(|error| HandlerError::new(node_fs_error(&error, "scandir", cwd)))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| HandlerError::new(node_fs_error(&error, "scandir", cwd)))?;
        let name = JsString::from(entry.file_name().to_string_lossy().as_ref());
        if name.ends_with(".md") && name.starts_with(&normalized_prefix) {
            files.push(name);
        }
    }
    files.sort_by(|left, right| pi_js_compat::collator::locale_compare_utf16(left.units(), right.units()));
    Ok(files)
}

fn basename(path: &JsString) -> JsString {
    path.split('/')
        .filter(|part| !part.is_empty())
        .last()
        .filter(|part| part != "." && part != "..")
        .unwrap_or_default()
}

#[cfg(test)]
mod lossless_tests {
    use super::*;
    #[test]
    fn raw_plan_directory_survives_read_and_missing_file_error() {
        let temporary = tempfile::tempdir().unwrap();
        let cwd = JsString::from(temporary.path().to_str().expect("utf-8 test path"))
            + "/"
            + JsString::from_utf16(vec![0xd800]);
        std::fs::create_dir_all(encode_node_utf8(&cwd)).unwrap();
        let plan = resolve_plan_file(&cwd, &"PLAN.md".into()).unwrap();
        std::fs::write(encode_node_utf8(&plan.path), "- [ ] 🛠 native item\n").unwrap();
        assert_eq!(find_next_plan_item(&plan.path).unwrap(), Some("🛠 native item".into()));
        let missing = cwd + "/missing.md";
        // Node fs errors report the UTF-8-repaired path (pi_js_compat::node_fs format_fs_error_record).
        let error = find_next_plan_item(&missing).unwrap_err();
        assert!(error.message.contains(JsString::from(encode_node_utf8(&missing))));
    }

    #[test]
    fn plan_metadata_keeps_raw_filename_before_filesystem_encoding() {
        let name = JsString::from("plan-") + JsString::from_utf16(vec![0xd800]) + ".md";
        let plan = resolve_plan_file(&"/repo".into(), &name).unwrap();
        assert_eq!(plan.file, name);
        assert_eq!(plan.path, JsString::from("/repo/") + &name);
        assert_eq!(basename(&plan.path), name);
    }
}
