//! The user's answer to a permission request of an ACP program.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

use crate::core::extensions::types::{ExtensionContext, ExtensionUiDialogOptions, HandlerError};

const ALLOW_ONCE: &str = "Allow once";
const ALLOW_SESSION: &str = "Allow for this pi session";
const DENY: &str = "Deny";

/// Pi session IDs and the program that the user allowed in each; kept in memory only.
pub(in super::super) type SessionGrants = Arc<Mutex<HashSet<(JsString, Vec<String>)>>>;

/// The permission of one program in one Pi session.
#[derive(Clone)]
pub(super) struct Grant {
    grants: SessionGrants,
    session_and_command: (JsString, Vec<String>),
}

impl Grant {
    pub(super) fn new(grants: SessionGrants, session_id: JsString, command: Vec<String>) -> Self {
        Self {
            grants,
            session_and_command: (session_id, command),
        }
    }

    fn is_given(&self) -> bool {
        self.grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&self.session_and_command)
    }

    fn give(&self) {
        self.grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(self.session_and_command.clone());
    }

    fn program(&self) -> String {
        self.session_and_command.1.join(" ")
    }
}

/// Asks the user, whatever the approval preset is: Pi's reviewers do not know the program's tools.
pub(super) struct PermissionDialog {
    pub(super) ctx: ExtensionContext,
    pub(super) agent_name: JsString,
    pub(super) signal: AbortSignal,
    pub(super) grant: Grant,
}

impl PermissionDialog {
    pub(super) async fn ask(&self, call: &Value) -> Result<bool, JsString> {
        if self.grant.is_given() {
            return Ok(true);
        }
        if !self.ctx.has_ui().map_err(|error| error.message)? {
            return Ok(false);
        }
        let choice = self.select_answer(call).await?;
        let for_session = choice.as_ref().is_some_and(|choice| *choice == ALLOW_SESSION);
        if for_session {
            self.grant.give();
        }
        Ok(for_session || choice.is_some_and(|choice| choice == ALLOW_ONCE))
    }

    async fn select_answer(&self, call: &Value) -> Result<Option<JsString>, JsString> {
        let ui = self.ctx.ui().map_err(|error| error.message)?;
        let title = js_format!(
            "Approve {} for agent {}?\n\n{}\n\n\"{}\" covers every later request of {} in this session, also file changes and commands. Pi's sandbox does not contain this program.",
            call["title"].as_str().unwrap_or("a tool call"),
            self.agent_name,
            describe_call(call),
            ALLOW_SESSION,
            self.grant.program()
        );
        let options = ExtensionUiDialogOptions {
            signal: Some(self.signal.clone()),
            ..Default::default()
        };
        let choices = [ALLOW_ONCE.into(), ALLOW_SESSION.into(), DENY.into()];
        ui.select(&title, &choices, Some(&options))
            .await
            .map_err(|error| HandlerError::from(error).message)
    }
}

/// Selects an answer for this one call. A program that offers no such answer gets a cancellation.
pub(super) fn permission_outcome(options: &Value, allowed: bool) -> Value {
    let wanted = if allowed { "allow_once" } else { "reject_once" };
    let option = options
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option["kind"] == wanted);
    match option {
        Some(option) => json!({"outcome":"selected","optionId":option["optionId"]}),
        None => json!({"outcome":"cancelled"}),
    }
}

/// File changes as old and new text, then each input that the changes do not already show.
fn describe_call(call: &Value) -> String {
    let content = call["content"].as_array().map_or(&[][..], Vec::as_slice);
    let (changes, other): (Vec<&Value>, Vec<&Value>) = content.iter().partition(|part| part["type"] == "diff");
    let is_shown = |value: &Value| {
        let fields = ["path", "oldText", "newText"];
        changes
            .iter()
            .any(|change| fields.iter().any(|field| change[field] == *value))
    };
    let inputs = call["rawInput"].as_object().into_iter().flatten();
    let inputs = inputs
        .filter(|(_, value)| !is_shown(value))
        .map(|(name, value)| format!("{name}: {}", plain_text(value)));
    let changes = changes.iter().map(|change| describe_change(change));
    let other = other.into_iter().map(super::transcript::describe_content);
    changes.chain(inputs).chain(other).collect::<Vec<_>>().join("\n")
}

fn describe_change(change: &Value) -> String {
    let path = plain_text(&change["path"]);
    let new_text = plain_text(&change["newText"]);
    match change["oldText"].as_str() {
        Some(old_text) => format!("Edit {path}\n\nOld text:\n{old_text}\n\nNew text:\n{new_text}\n"),
        None => format!("Create {path}\n\nText:\n{new_text}\n"),
    }
}

fn plain_text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}
