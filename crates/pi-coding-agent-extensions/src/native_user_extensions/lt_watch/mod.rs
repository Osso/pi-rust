//! Native port of the local `lt-watch.ts` session extension.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::{decode_node_path, node_fs_error, node_read_error};
use pi_js_compat::node_timers::normalize_timeout_delay;
use pi_js_compat::number::{js_number_to_string, parse_number};
use pi_js_compat::string::js_trim;
use serde::Deserialize;
use tokio::task::JoinHandle;

use crate::lt_cli::{LtRunner, lt_runner};

use crate::core::extensions::{
    BoxFuture, CustomMessageContent, CustomMessagePayload, ExtensionApi, ExtensionContext, ExtensionRegistry,
    HandlerError, MessageDelivery, NotifyType, SendMessageOptions,
};

const MAX_LISTED: usize = 20;
const LT_TIME_LIMIT: Duration = Duration::from_secs(15);

pub fn register(registry: &mut ExtensionRegistry) {
    registry.register_hidden(
        "<native:lt-watch>",
        Arc::new(|api| {
            let result = pi_js_compat::node_os::homedir()
                .map_err(HandlerError::from)
                .and_then(|home| {
                    let directory = PathBuf::from(encode_node_utf8(&home)).join(".config/llm-tasks");
                    install(api, directory, lt_runner(LT_TIME_LIMIT))
                });
            Box::pin(async move { result })
        }),
    );
}

fn install(api: &ExtensionApi, directory: PathBuf, lt: LtRunner) -> Result<(), HandlerError> {
    let timer = Arc::new(Mutex::new(None::<JoinHandle<()>>));
    let running = timer.clone();
    let sender = api.clone();
    api.on_session_start(
        move |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let running = running.clone();
            let watch = Watch::load(&directory, sender.clone(), ctx, lt.clone());
            Box::pin(async move {
                if let Some(mut watch) = watch? {
                    watch.poll().await?;
                    let period = watch.period();
                    let notice = js_format!("lt-watch: watching as {}", watch.actor);
                    let ctx = watch.ctx.clone();
                    *running.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(spawn_timer(watch, period));
                    notify(&ctx, &notice, NotifyType::Info)?;
                }
                Ok(None)
            })
        },
    )?;
    api.on_session_shutdown(move |_, _| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
        if let Some(task) = timer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            task.abort();
        }
        Box::pin(async { Ok(None) })
    })?;
    Ok(())
}

// clearInterval stops future ticks, not the fetch that a previous tick started.
fn spawn_timer(watch: Watch, period: Duration) -> JoinHandle<()> {
    let watch = Arc::new(tokio::sync::Mutex::new(watch));
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::spawn(async move {
        loop {
            ticks.tick().await;
            let Ok(mut poll) = watch.clone().try_lock_owned() else {
                continue;
            };
            tokio::spawn(async move {
                if let Err(error) = poll.poll().await {
                    crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
                }
            });
        }
    })
}

fn notify(ctx: &ExtensionContext, message: &JsString, level: NotifyType) -> Result<(), HandlerError> {
    if ctx.has_ui()? {
        ctx.ui()?.notify(message, Some(level))?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WatchConfig {
    actor: JsString,
    interval_seconds: Option<f64>,
}

fn read_session_config(directory: &Path, id: &JsString) -> Result<Option<WatchConfig>, HandlerError> {
    let path = directory.join("watch.json");
    if !path.exists() {
        return Ok(None);
    }
    let all = parse_json(&read_text(&path)?)?;
    all.as_object()
        .and_then(|entries| entries.get(id))
        .filter(|entry| js_json::is_truthy(entry))
        .map(js_json::from_value)
        .transpose()
        .map_err(|error| HandlerError::new(error.to_string()))
}

fn read_text(path: &Path) -> Result<String, HandlerError> {
    let bytes = std::fs::read(path).map_err(|e| node_read_error(&e, &decode_node_path(path.as_os_str())))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_json(text: &str) -> Result<JsValue, HandlerError> {
    js_json::parse_lossless(text).map_err(|error| HandlerError::new(error.into_message()))
}

struct Watch {
    api: ExtensionApi,
    ctx: ExtensionContext,
    lt: LtRunner,
    actor: JsString,
    interval_seconds: f64,
    cursor_path: PathBuf,
    cursor: Option<f64>,
    last_error: JsString,
}

impl Watch {
    fn load(
        directory: &Path,
        api: ExtensionApi,
        ctx: ExtensionContext,
        lt: LtRunner,
    ) -> Result<Option<Self>, HandlerError> {
        let id = ctx.session_manager()?.get_session_id();
        let Some(config) = read_session_config(directory, &id)? else {
            return Ok(None);
        };
        let cursor_path = directory.join(format!("watch-cursor-{}", encode_node_utf8(&id)));
        let cursor = if cursor_path.exists() {
            Some(parse_number(js_trim(&read_text(&cursor_path)?)))
        } else {
            None
        };
        Ok(Some(Self {
            api,
            ctx,
            lt,
            actor: config.actor,
            interval_seconds: config.interval_seconds.unwrap_or(60.0),
            cursor_path,
            cursor,
            last_error: JsString::default(),
        }))
    }

    fn period(&self) -> Duration {
        Duration::from_millis(normalize_timeout_delay(self.interval_seconds * 1000.0) as u64)
    }

    async fn fetch_events(&self) -> Result<Vec<JsValue>, HandlerError> {
        let after = js_number_to_string(self.cursor.unwrap_or(0.0));
        let args = ["--json", "events", "--after", &after].map(str::to_owned);
        let output = (self.lt)(args.to_vec()).await.map_err(HandlerError::new)?;
        if output.exit_code != Some(0) {
            return Err(HandlerError::new(format!("lt events failed: {}", output.stderr)));
        }
        match &mut parse_json(&output.stdout)? {
            JsValue::Array(events) => Ok(std::mem::take(events)),
            JsValue::Null => Err(HandlerError::new("Cannot read properties of null (reading 'length')")),
            _ => Err(HandlerError::new("events.filter is not a function")),
        }
    }

    async fn poll(&mut self) -> Result<(), HandlerError> {
        match self.poll_and_write_cursor().await {
            Ok(()) => self.last_error = JsString::default(),
            Err(error) => {
                let message = error.caught_message();
                if self.last_error != message {
                    notify(&self.ctx, &js_format!("lt-watch: {}", message), NotifyType::Warning)?;
                }
                self.last_error = message;
            }
        }
        Ok(())
    }

    async fn poll_and_write_cursor(&mut self) -> Result<(), HandlerError> {
        let events = self.fetch_events().await?;
        let first_run = self.cursor.is_none();
        let cursor = match events.last() {
            Some(last) => last["id"]
                .as_f64()
                .ok_or_else(|| HandlerError::new("Invalid tracker event id"))?,
            None => self.cursor.unwrap_or(0.0),
        };
        self.cursor = Some(cursor);
        if !first_run {
            let foreign: Vec<_> = events
                .iter()
                .filter(|event| event["actor"].as_string() != Some(&self.actor))
                .collect();
            if !foreign.is_empty() {
                self.send_wake(&foreign)?;
            }
        }
        std::fs::write(&self.cursor_path, format!("{}\n", js_number_to_string(cursor))).map_err(|error| {
            HandlerError::new(node_fs_error(
                &error,
                "open",
                &decode_node_path(self.cursor_path.as_os_str()),
            ))
        })
    }

    fn send_wake(&self, events: &[&JsValue]) -> Result<(), HandlerError> {
        self.api.send_message(
            CustomMessagePayload {
                custom_type: "lt-watch".into(),
                content: CustomMessageContent::Text(format_wake(events)?),
                display: true,
                details: None,
            },
            Some(SendMessageOptions {
                trigger_turn: Some(true),
                deliver_as: Some(MessageDelivery::FollowUp),
            }),
        )
    }
}

fn field_text(event: &JsValue, key: &str) -> Result<JsString, HandlerError> {
    match event.get(key) {
        Some(value) => js_json::to_js_string(value).map_err(HandlerError::new),
        None => Ok("undefined".into()),
    }
}

fn describe_event(event: &JsValue) -> Result<JsString, HandlerError> {
    let task = field_text(event, "task_id")?;
    let actor = field_text(event, "actor")?;
    let action = field_text(event, "action")?;
    let value = field_text(event, "new_value")?;
    if action == "commented" {
        return Ok(js_format!("{}: comment #{} by {}", task, value, actor));
    }
    let mut line = js_format!("{}: {}", task, action);
    if js_json::is_truthy(&event["field"]) {
        line.push_str(js_format!(" {}", field_text(event, "field")?));
    }
    if js_json::is_truthy(&event["new_value"]) {
        line.push_str(js_format!(" -> {}", value));
    }
    line.push_str(js_format!(" by {}", actor));
    Ok(line)
}

fn format_wake(events: &[&JsValue]) -> Result<JsString, HandlerError> {
    let mut lines = vec![JsString::from("Shared tracker update (lt-watch):")];
    for event in events.iter().take(MAX_LISTED) {
        lines.push(describe_event(event)?);
    }
    if events.len() > MAX_LISTED {
        lines.push(format!("... and {} more", events.len() - MAX_LISTED).into());
    }
    lines.push("Read the affected tasks with `lt show <id>` and act per the task-tracker rule.".into());
    Ok(JsString::join(lines, "\n"))
}

#[cfg(test)]
mod tests;
