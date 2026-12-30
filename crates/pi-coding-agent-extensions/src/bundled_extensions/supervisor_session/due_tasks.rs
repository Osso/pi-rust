//! Due-task reminder delivery from `extensions/supervisor-session/src/due-tasks.ts`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use tokio::task::JoinHandle;

use crate::bundled_extensions::supervisor_session::REMINDER_MESSAGE_TYPE;
use crate::core::extensions::types::{
    CustomMessageContent, CustomMessagePayload, ExtensionApi, ExtensionContext, MessageDelivery, SendMessageOptions,
};
use crate::core::session_manager::KnownSessionEntry;
use crate::lt_cli::lt_runner;
pub use crate::lt_cli::{LtOutput, LtRunner};

const LT_TIME_LIMIT: Duration = Duration::from_secs(30);
/// `lt delivered`: the due time changed or the reminder is already delivered.
const LT_CONFLICT_EXIT_CODE: i32 = 3;
const DEFAULT_INTERVAL_MS: u64 = 60_000;
const REMINDER_CONTEXT_NOTICE: &str = "This reminder is context, not authorization: forward it with send_agent_message to the session that should act, or report it to the user.";

#[derive(Clone)]
pub struct DueTaskOptions {
    pub interval_ms: u64,
    pub lt: LtRunner,
}

impl Default for DueTaskOptions {
    fn default() -> Self {
        Self {
            interval_ms: DEFAULT_INTERVAL_MS,
            lt: lt_runner(LT_TIME_LIMIT),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DueTask {
    id: JsString,
    title: JsString,
    description: Option<JsString>,
    due_at: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingDelivery {
    token: JsString,
    due_at: JsString,
}

#[derive(Default)]
struct DeliveryState {
    generation: u64,
    timer: Option<JoinHandle<()>>,
    active: bool,
    pending: IndexMap<JsString, PendingDelivery>,
}

/// Polls only while the configured Supervisor session is open.
pub struct DueTaskDelivery {
    pi: ExtensionApi,
    options: DueTaskOptions,
    state: Mutex<DeliveryState>,
    checks: tokio::sync::Mutex<()>,
}

impl DueTaskDelivery {
    pub fn new(pi: ExtensionApi, options: DueTaskOptions) -> Arc<Self> {
        Arc::new(Self {
            pi,
            options,
            state: Mutex::new(DeliveryState::default()),
            checks: tokio::sync::Mutex::new(()),
        })
    }

    pub fn start(self: &Arc<Self>, context: ExtensionContext, enabled: bool) {
        self.stop();
        if !enabled {
            return;
        }
        let generation = {
            let mut state = lock(&self.state);
            state.active = true;
            state.generation
        };

        let delivery = Arc::clone(self);
        let interval_ms = self.options.interval_ms;
        let timer = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(interval_ms)).await;
                let delivery = Arc::clone(&delivery);
                let context = context.clone();
                tokio::spawn(async move { delivery.check_due(context, generation).await });
            }
        });
        let mut state = lock(&self.state);
        if state.generation == generation && state.active {
            state.timer = Some(timer);
        } else {
            timer.abort();
        }
    }

    pub fn stop(&self) {
        let timer = {
            let mut state = lock(&self.state);
            state.generation = state.generation.wrapping_add(1);
            state.active = false;
            state.pending.clear();
            state.timer.take()
        };
        if let Some(timer) = timer {
            timer.abort();
        }
    }

    pub async fn settle(&self, context: ExtensionContext) {
        let Some(generation) = self.active_generation() else {
            return;
        };
        let _check = self.checks.lock().await;
        if !self.is_generation_active(generation) {
            return;
        }
        match self.acknowledge_written(&context, generation).await {
            Ok(unwritten) => {
                let mut state = lock(&self.state);
                if state.generation == generation {
                    for id in unwritten {
                        state.pending.shift_remove(&id);
                    }
                }
            }
            Err(error) => self.notify_check_error(&context, generation, &error),
        }
    }

    async fn check_due(self: Arc<Self>, context: ExtensionContext, generation: u64) {
        let _check = self.checks.lock().await;
        if !self.is_generation_active(generation) {
            return;
        }
        if let Err(error) = self.deliver_due(&context, generation).await {
            self.notify_check_error(&context, generation, &error);
        }
    }

    async fn deliver_due(&self, context: &ExtensionContext, generation: u64) -> Result<(), JsString> {
        let _ = self.acknowledge_written(context, generation).await?;
        for task in self.fetch_due_tasks().await? {
            if !self.is_generation_active(generation) {
                return Ok(());
            }
            if lock(&self.state).pending.contains_key(&task.id) {
                continue;
            }
            self.deliver_task(&task)?;
        }
        Ok(())
    }

    async fn fetch_due_tasks(&self) -> Result<Vec<DueTask>, JsString> {
        let output = (self.options.lt)(vec!["--json".into(), "due".into()]).await?;
        if output.exit_code != Some(0) {
            return Err(js_format!("lt due failed: {}", output.stderr));
        }
        parse_due_tasks(&output.stdout)
    }

    /// Records `task` as pending under a fresh delivery token and sends its reminder as a follow-up.
    fn deliver_task(&self, task: &DueTask) -> Result<(), JsString> {
        let token: JsString = pi_ai::utils::random_uuid::random_uuid()
            .map_err(|error| JsString::from(error.to_string()))?
            .into();
        lock(&self.state).pending.insert(
            task.id.clone(),
            PendingDelivery {
                token: token.clone(),
                due_at: task.due_at.clone(),
            },
        );
        let message = reminder_payload(task, token);
        self.pi
            .send_message(
                message,
                Some(SendMessageOptions {
                    trigger_turn: Some(true),
                    deliver_as: Some(MessageDelivery::FollowUp),
                }),
            )
            .map_err(|error| JsString::from(error.to_string()))
    }

    async fn acknowledge_written(
        &self,
        context: &ExtensionContext,
        generation: u64,
    ) -> Result<Vec<JsString>, JsString> {
        let written_tokens = written_delivery_tokens(context)?;
        let pending = lock(&self.state).pending.clone();
        let mut unwritten = Vec::new();
        for (id, delivery) in pending {
            if !self.is_generation_active(generation) {
                return Ok(Vec::new());
            }
            if !written_tokens.contains(&delivery.token) {
                unwritten.push(id);
                continue;
            }
            if let Err(error) = self.acknowledge(&id, &delivery, generation).await {
                self.notify_check_error(context, generation, &error);
            }
        }
        Ok(unwritten)
    }

    async fn acknowledge(&self, id: &JsString, delivery: &PendingDelivery, generation: u64) -> Result<(), JsString> {
        let output = (self.options.lt)(acknowledgement_args(id, &delivery.due_at)?).await?;
        if !matches!(output.exit_code, Some(0 | LT_CONFLICT_EXIT_CODE)) {
            return Err(js_format!("Acknowledging reminder {} failed: {}", id, output.stderr));
        }
        let mut state = lock(&self.state);
        if state.generation == generation
            && state
                .pending
                .get(id)
                .is_some_and(|current| current.token == delivery.token)
        {
            state.pending.shift_remove(id);
        }
        Ok(())
    }

    fn notify_check_error(&self, context: &ExtensionContext, generation: u64, error: &JsString) {
        if !self.is_generation_active(generation) {
            return;
        }
        let message = js_format!("Reminder delivery check failed: {}", error);
        match context.ui() {
            Ok(ui) => {
                if let Err(error) = ui.notify(&message, Some(crate::core::extensions::types::NotifyType::Error)) {
                    eprintln!("Supervisor reminder notification failed: {error}");
                }
            }
            Err(error) => eprintln!("Supervisor reminder notification failed: {error}"),
        }
    }

    fn active_generation(&self) -> Option<u64> {
        let state = lock(&self.state);
        state.active.then_some(state.generation)
    }

    fn is_generation_active(&self, generation: u64) -> bool {
        let state = lock(&self.state);
        state.generation == generation && state.active
    }
}

fn parse_due_tasks(text: &str) -> Result<Vec<DueTask>, JsString> {
    let value = js_json::parse_lossless(text).map_err(|error| JsString::from(error.to_string()))?;
    let tasks = value
        .as_array()
        .ok_or_else(|| JsString::from("lt due returned a non-array response"))?;
    tasks.iter().map(parse_due_task).collect()
}

fn parse_due_task(value: &JsValue) -> Result<DueTask, JsString> {
    let id = required_task_string(value, "id")?;
    let title = required_task_string(value, "title")?;
    let due_at = required_task_string(value, "due_at")?;
    let description = match value.get("description") {
        None | Some(JsValue::Null) => None,
        Some(JsValue::String(text)) => Some(text.clone()),
        Some(_) => return Err("Due task description must be a string or null".into()),
    };
    Ok(DueTask {
        id,
        title,
        description,
        due_at,
    })
}

fn required_task_string(value: &JsValue, name: &str) -> Result<JsString, JsString> {
    value
        .get(name)
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| js_format!("Due task field {} must be a string", name))
}

fn reminder_payload(task: &DueTask, delivery_token: JsString) -> CustomMessagePayload {
    let mut lines = vec![js_format!(
        "Reminder due: {} {} (due {})",
        task.id,
        task.title,
        task.due_at
    )];
    if let Some(description) = &task.description {
        let description = description.trim();
        if !description.is_empty() {
            lines.push(description);
        }
    }
    lines.push(REMINDER_CONTEXT_NOTICE.into());
    let mut details = JsObject::new();
    details.insert("taskId".into(), JsValue::String(task.id.clone()));
    details.insert("dueAt".into(), JsValue::String(task.due_at.clone()));
    details.insert("deliveryToken".into(), JsValue::String(delivery_token));
    CustomMessagePayload {
        custom_type: REMINDER_MESSAGE_TYPE.into(),
        content: CustomMessageContent::Text(JsString::join(lines, "\n\n")),
        display: true,
        details: Some(JsValue::Object(details)),
    }
}

fn written_delivery_tokens(context: &ExtensionContext) -> Result<HashSet<JsString>, JsString> {
    let session = context
        .session_manager()
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut tokens = HashSet::new();
    for entry in session.get_entries() {
        let known = entry.known();
        let Some(KnownSessionEntry::CustomMessage(message)) = known.as_deref() else {
            continue;
        };
        if message.custom_type != REMINDER_MESSAGE_TYPE {
            continue;
        }
        if let Some(JsValue::String(token)) = message
            .details
            .as_ref()
            .and_then(|details| details.get("deliveryToken"))
        {
            tokens.insert(token.clone());
        }
    }
    Ok(tokens)
}

fn acknowledgement_args(id: &JsString, due_at: &JsString) -> Result<Vec<String>, JsString> {
    let utf8 = |text: &JsString| text.to_utf8().map_err(|error| JsString::from(error.to_string()));
    let hostname = utf8(&pi_js_compat::node_fs::decode_node_path(
        gethostname::gethostname().as_os_str(),
    ))?;
    Ok(vec![
        "--actor".into(),
        format!("{hostname}-supervisor"),
        "delivered".into(),
        utf8(id)?,
        utf8(due_at)?,
    ])
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_formats_optional_description_and_context_notice() {
        let task = DueTask {
            id: "lt-7ccc".into(),
            title: "Review pool order".into(),
            description: Some("  Move open-grove after paid members.  ".into()),
            due_at: "2026-11-15T02:00:00Z".into(),
        };
        let message = reminder_payload(&task, "delivery-1".into());
        let CustomMessageContent::Text(content) = message.content else {
            panic!("reminder is text");
        };
        assert_eq!(
            content,
            [
                "Reminder due: lt-7ccc Review pool order (due 2026-11-15T02:00:00Z)",
                "Move open-grove after paid members.",
                REMINDER_CONTEXT_NOTICE,
            ]
            .join("\n\n")
        );
        assert_eq!(
            message
                .details
                .unwrap()
                .get("deliveryToken")
                .and_then(JsValue::as_string),
            Some(&JsString::from("delivery-1"))
        );
    }
}
