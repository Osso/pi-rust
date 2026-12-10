//! Shared interactive and RPC grant selector.
use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::core::extensions::types::{BoxFuture, ExtensionApi, ExtensionCommandContext, HandlerError, NotifyType};
use crate::core::remote_host::{HubConnection, server_host_id};

pub type GrantProvider = Arc<dyn Fn(JsString, Value) -> BoxFuture<'static, Result<Value, HandlerError>> + Send + Sync>;

pub fn register(pi: &ExtensionApi) -> Result<(), HandlerError> {
    register_with_provider(
        pi,
        Arc::new(|session, fields| Box::pin(request_server(session, fields))),
    )
}

pub fn register_with_provider(pi: &ExtensionApi, provider: GrantProvider) -> Result<(), HandlerError> {
    pi.register_command(
        "grants",
        Some("List and revoke session grants".into()),
        None,
        Arc::new(move |_, ctx| {
            let provider = Arc::clone(&provider);
            Box::pin(async move { select_grants(&ctx, &provider).await })
        }),
    )
    .map_err(HandlerError::new)
}

struct Choice {
    text: JsString,
    request: Option<Value>,
}

impl Choice {
    fn notice(label: &str, status: &str) -> Self {
        Self {
            text: format!("{label}: {status}").into(),
            request: None,
        }
    }
}

fn append_choices(choices: &mut Vec<Choice>, source: &str, reply: &Value) -> Result<(), HandlerError> {
    let (label, field) = if source == "broker" {
        ("Secrets Broker", "grants")
    } else {
        ("Network", "rules")
    };
    if reply["status"] == "unavailable" {
        choices.push(Choice::notice(label, "not available"));
        return Ok(());
    }
    let entries = reply[field]
        .as_array()
        .ok_or_else(|| HandlerError::new(format!("Invalid {label} grants response")))?;
    if entries.is_empty() {
        choices.push(Choice::notice(label, "no grants"));
        return Ok(());
    }
    for entry in entries {
        choices.push(revocation_choice(source, entry)?);
    }
    choices.push(Choice {
        text: format!("Revoke all {label} grants").into(),
        request: Some(json!({"action":"revoke","source":source})),
    });
    Ok(())
}

fn revocation_choice(source: &str, entry: &Value) -> Result<Choice, HandlerError> {
    if source == "broker" {
        let scope = entry["scope"]
            .as_str()
            .ok_or_else(|| HandlerError::new("Invalid broker scope"))?;
        return Ok(Choice {
            text: format!("Broker: {scope} ({})", entry["label"].as_str().unwrap_or("")).into(),
            request: Some(json!({"action":"revoke","source":source,"scope":scope})),
        });
    }
    let id = entry["id"]
        .as_u64()
        .ok_or_else(|| HandlerError::new("Invalid network rule ID"))?;
    let port = entry["port"]
        .as_u64()
        .map_or_else(|| "all ports".to_owned(), |port| port.to_string());
    Ok(Choice {
        text: format!(
            "Network #{id}: {} / {port} / {}",
            entry["destination"],
            entry["protocol"].as_str().unwrap_or("")
        )
        .into(),
        request: Some(json!({"action":"revoke","source":source,"ruleId":id})),
    })
}

async fn request_server(session: JsString, mut fields: Value) -> Result<Value, HandlerError> {
    let connection = HubConnection::open_configured(server_host_id(), None)
        .await
        .map_err(|_| HandlerError::new("Session grants need pi server"))?;
    fields["sessionId"] = json!(session.to_utf8_lossy());
    fields["workerPid"] = json!(std::process::id());
    let result = connection.request("session_grants", JsValue::from(fields)).await;
    connection.close();
    let reply = result.map_err(HandlerError::new)?;
    serde_json::from_str(&stringify_lossless(&reply)).map_err(|error| HandlerError::new(error.to_string()))
}

async fn select_grants(ctx: &ExtensionCommandContext, provider: &GrantProvider) -> Result<(), HandlerError> {
    let ui = ctx.ui()?;
    ui.set_editor_text(&JsString::default())?;
    let session = ctx.session_manager()?.get_session_id();
    if let Err(error) = show_grants(ctx, provider, &session).await {
        ui.notify(&error.message, Some(NotifyType::Error))?;
    }
    Ok(())
}

async fn fetch_choices(provider: &GrantProvider, session: &JsString) -> Result<Vec<Choice>, HandlerError> {
    let mut choices = Vec::new();
    for source in ["broker", "network"] {
        let reply = provider(session.clone(), json!({"action":"list","source":source})).await?;
        append_choices(&mut choices, source, &reply)?;
    }
    let has_grants = |source| {
        choices.iter().any(|choice| {
            choice
                .request
                .as_ref()
                .is_some_and(|request| request["source"] == source)
        })
    };
    if has_grants("broker") && has_grants("network") {
        choices.push(Choice {
            text: "Revoke all grants".into(),
            request: Some(json!({"action":"revoke","source":"all"})),
        });
    }
    Ok(choices)
}

async fn show_grants(
    ctx: &ExtensionCommandContext,
    provider: &GrantProvider,
    session: &JsString,
) -> Result<(), HandlerError> {
    let choices = fetch_choices(provider, session).await?;
    let labels: Vec<_> = choices.iter().map(|choice| choice.text.clone()).collect();
    let ui = ctx.ui()?;
    let selected = ui
        .select(&"Session grants (select to revoke)".into(), &labels, None)
        .await
        .map_err(HandlerError::from)?;
    let Some(selection) = choices
        .into_iter()
        .find(|choice| Some(&choice.text) == selected.as_ref())
        .and_then(|choice| choice.request)
    else {
        return Ok(());
    };
    revoke_selection(ctx, provider, session, selection).await
}

async fn revoke_selection(
    ctx: &ExtensionCommandContext,
    provider: &GrantProvider,
    session: &JsString,
    selection: Value,
) -> Result<(), HandlerError> {
    let ui = ctx.ui()?;
    let sources = if selection["source"] == "all" {
        vec![
            json!({"action":"revoke","source":"broker"}),
            json!({"action":"revoke","source":"network"}),
        ]
    } else {
        vec![selection]
    };
    for fields in sources {
        let (message, level) = match provider(session.clone(), fields).await {
            Ok(reply) if reply["status"] == "ok" => ("Session grants revoked".into(), NotifyType::Info),
            Ok(_) => ("Grant service not available".into(), NotifyType::Warning),
            Err(error) => (error.message, NotifyType::Error),
        };
        ui.notify(&message, Some(level))?;
    }
    Ok(())
}
