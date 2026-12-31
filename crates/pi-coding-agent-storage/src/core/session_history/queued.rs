//! User messages that a session accepted while a turn ran and that the model has not received.
use super::super::session_manager::{KnownSessionEntry, SessionEntry, SessionManager, SessionManagerError};
use super::{QuestionRecord, ReverseEntries, error, is_older_than_retention, parse_entry};
use pi_agent_core::agent::types::AgentMessage;
use pi_js_compat::js_json::{JsString, JsValue};

/// Saved when a message is accepted: `{sessionId, behavior, message}`.
pub const QUEUED_MESSAGE_ENTRY: &str = "queued_user_message";
/// Saved when the user aborts or takes the queue back: `{sessionId}`.
pub const QUEUED_MESSAGES_CLEARED_ENTRY: &str = "queued_messages_cleared";

/// The `data` of each queued message without a delivery, oldest first. The scan ends at the
/// first entry older than the mailbox retention window.
pub fn read_undelivered_messages(session: &SessionManager) -> Result<Vec<JsValue>, SessionManagerError> {
    let now = pi_js_compat::date::js_now_millis();
    let mut scan = UndeliveredScan::new(session.get_session_id().to_owned());
    let Some(path) = session.get_session_file().filter(|_| session.has_active_slice) else {
        for entry in session.get_entries().iter().rev() {
            let expired = entry
                .timestamp()
                .is_some_and(|timestamp| is_older_than_retention(&timestamp.to_utf8_lossy(), now));
            if expired || !scan.visit(entry) {
                break;
            }
        }
        return Ok(scan.finish());
    };
    let mut source = ReverseEntries::open(path)?;
    while let Some((_, line)) = source.lines.read_line(&mut source.file).map_err(error)? {
        let record = serde_json::from_slice::<QuestionRecord>(&line).ok();
        if record.as_ref().is_some_and(|record| record.is_expired(now)) {
            break;
        }
        if record.is_none_or(|record| record.may_record_queued_message())
            && let Some(entry) = parse_entry(&line)
            && !scan.visit(&entry)
        {
            break;
        }
    }
    Ok(scan.finish())
}

impl QuestionRecord {
    fn may_record_queued_message(&self) -> bool {
        matches!(
            self.custom_type.as_deref(),
            Some(QUEUED_MESSAGE_ENTRY | QUEUED_MESSAGES_CLEARED_ENTRY)
        ) || self.message.as_ref().and_then(|message| message.role.as_deref()) == Some("user")
    }
}

/// Visits entries newest first, so a delivery is seen before its queued message.
struct UndeliveredScan {
    session_id: JsString,
    delivered: Vec<AgentMessage>,
    undelivered: Vec<JsValue>,
}

impl UndeliveredScan {
    fn new(session_id: JsString) -> Self {
        Self {
            session_id,
            delivered: Vec::new(),
            undelivered: Vec::new(),
        }
    }

    /// Returns false when no earlier entry can hold an undelivered message.
    fn visit(&mut self, entry: &SessionEntry) -> bool {
        if let Some(message) = entry.message() {
            if matches!(message.as_ref(), AgentMessage::User(_)) {
                self.delivered.push(message.into_owned());
            }
            return true;
        }
        let queued = entry.custom_type().is_some_and(|found| *found == QUEUED_MESSAGE_ENTRY);
        let cleared = entry
            .custom_type()
            .is_some_and(|found| *found == QUEUED_MESSAGES_CLEARED_ENTRY);
        if !queued && !cleared {
            return true;
        }
        let Some(KnownSessionEntry::Custom(entry)) = entry.known().map(std::borrow::Cow::into_owned) else {
            return true;
        };
        let Some(data) = entry.data.filter(|data| self.is_own(data)) else {
            return true;
        };
        if queued {
            self.visit_queued(data);
        }
        queued
    }

    /// A fork copies the entries of its parent, which still delivers its own messages.
    fn is_own(&self, data: &JsValue) -> bool {
        data.get("sessionId").and_then(JsValue::as_string) == Some(&self.session_id)
    }

    fn visit_queued(&mut self, data: JsValue) {
        let queued = data
            .get("message")
            .and_then(|message| pi_js_compat::js_json::from_value(message).ok());
        let delivery = self
            .delivered
            .iter()
            .position(|message| queued.as_ref().is_some_and(|queued| same_message(message, queued)));
        match delivery {
            Some(index) => {
                self.delivered.swap_remove(index);
            }
            None => self.undelivered.push(data),
        }
    }

    fn finish(mut self) -> Vec<JsValue> {
        self.undelivered.reverse();
        self.undelivered
    }
}

fn same_message(left: &AgentMessage, right: &AgentMessage) -> bool {
    match (left, right) {
        (AgentMessage::User(left), AgentMessage::User(right)) => {
            left.timestamp == right.timestamp && left.content == right.content
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::js_json;

    const HOUR_MS: f64 = 3_600_000.0;

    fn user_message(text: &str, timestamp: u32) -> JsValue {
        js_json!({"role":"user","content":[{"type":"text","text":text}],"timestamp":timestamp})
    }

    fn entry(index: usize, age_ms: f64, fields: &JsValue) -> String {
        let written_at = (pi_js_compat::date::js_now_millis() - age_ms) as i64;
        let id = format!("entry-{index}");
        let parent = index.checked_sub(1).map(|parent| format!("entry-{parent}"));
        let mut entry =
            js_json!({"id":id,"parentId":parent,"timestamp":crate::utils::iso_time::format_iso_millis(written_at)});
        let object = entry.as_object_mut().unwrap();
        for (key, value) in fields.as_object().unwrap().iter() {
            object.insert(key.clone(), value.clone());
        }
        serde_json::to_string(&entry).unwrap()
    }

    fn queued(session: &str, message: &JsValue) -> JsValue {
        js_json!({"type":"custom","customType":QUEUED_MESSAGE_ENTRY,
            "data":{"sessionId":session,"behavior":"steer","message":message}})
    }

    fn delivered(message: &JsValue) -> JsValue {
        js_json!({"type":"message","message":message})
    }

    fn cleared(session: &str) -> JsValue {
        js_json!({"type":"custom","customType":QUEUED_MESSAGES_CLEARED_ENTRY,"data":{"sessionId":session}})
    }

    /// The texts restored for session `own` from these entries, with their ages.
    fn restored(entries: &[(f64, JsValue)]) -> Vec<String> {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.jsonl");
        let header =
            js_json!({"type":"session","version":3,"id":"own","timestamp":"2026-01-01T00:00:00.000Z","cwd":"/"});
        let mut lines = vec![serde_json::to_string(&header).unwrap()];
        for (index, (age, fields)) in entries.iter().enumerate() {
            lines.push(entry(index, *age, fields));
        }
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let session = SessionManager::open(&path.to_str().unwrap().into(), None, None).unwrap();
        read_undelivered_messages(&session)
            .unwrap()
            .iter()
            .map(|data| {
                data["message"]["content"][0]["text"]
                    .as_string()
                    .unwrap()
                    .to_utf8_lossy()
            })
            .collect()
    }

    #[test]
    fn only_messages_without_a_delivery_are_restored_in_order() {
        let [first, second, third] =
            [("first", 1), ("second", 2), ("third", 3)].map(|(text, at)| user_message(text, at));
        let entries = [&first, &second, &third].map(|message| (0.0, queued("own", message)));
        let mut entries = entries.to_vec();
        entries.push((0.0, delivered(&second)));
        assert_eq!(restored(&entries), ["first", "third"]);
    }

    #[test]
    fn the_same_text_sent_again_is_a_different_message() {
        let entries = [
            (0.0, queued("own", &user_message("again", 1))),
            (0.0, delivered(&user_message("again", 1))),
            (0.0, queued("own", &user_message("again", 2))),
        ];
        assert_eq!(restored(&entries), ["again"]);
    }

    #[test]
    fn cleared_foreign_and_old_messages_are_not_restored() {
        let entries = [
            (0.0, queued("own", &user_message("cleared", 1))),
            (0.0, cleared("own")),
            (0.0, queued("own", &user_message("kept", 2))),
            (0.0, queued("parent", &user_message("of the parent", 3))),
            (0.0, cleared("parent")),
        ];
        assert_eq!(restored(&entries), ["kept"]);
        let entries = [
            (25.0 * HOUR_MS, queued("own", &user_message("old", 1))),
            (23.0 * HOUR_MS, queued("own", &user_message("recent", 2))),
        ];
        assert_eq!(restored(&entries), ["recent"]);
    }

    #[test]
    fn messages_before_a_compaction_are_restored() {
        let kept = user_message("kept", 9);
        let compaction =
            js_json!({"type":"compaction","summary":"Earlier work","firstKeptEntryId":"entry-1","tokensBefore":100});
        let entries = [
            (0.0, queued("own", &user_message("waiting", 1))),
            (0.0, delivered(&kept)),
            (0.0, compaction),
        ];
        assert_eq!(restored(&entries), ["waiting"]);
    }
}
