//! Active sub-agents of each live session, as published by the server.

use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, stringify_lossless};

use crate::core::session_control_db::{ControlDbError, with_control_db};

const ACTIVE_AGENTS_SQL: &str = "SELECT session_path, agent_id,
        json_extract(data, '$.parentId') AS parent_id,
        json_extract(data, '$.displayName') AS display_name,
        json_extract(data, '$.agentType') AS agent_type,
        json_extract(data, '$.lifecycle') AS lifecycle,
        json_extract(data, '$.currentActivity.phase') AS phase,
        json_extract(data, '$.currentActivity.toolName') AS tool_name,
        json_extract(data, '$.currentActivity.detail') AS detail,
        json_extract(data, '$.lastActivity.description') AS last_description,
        json_extract(data, '$.model.providerId') AS provider_id,
        json_extract(data, '$.model.modelId') AS model_id,
        json_extract(data, '$.createdAt') AS created_at
    FROM multi_agent_agents
    WHERE session_path IN (SELECT value FROM json_each(?)) AND json_valid(data)
        AND json_extract(data, '$.lifecycle') NOT IN ('completed','failed','aborted')
    ORDER BY session_path, json_extract(data, '$.createdAt'), agent_id";

struct ActiveAgentRow {
    session_path: JsString,
    id: JsString,
    parent_id: Option<JsString>,
    display_name: Option<JsString>,
    agent_type: Option<JsString>,
    lifecycle: JsString,
    phase: Option<JsString>,
    tool_name: Option<JsString>,
    detail: Option<JsString>,
    last_description: Option<JsString>,
    provider_id: Option<JsString>,
    model_id: Option<JsString>,
    created_at: Option<JsString>,
}

impl ActiveAgentRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            session_path: row.get(0)?,
            id: row.get(1)?,
            parent_id: row.get(2)?,
            display_name: row.get(3)?,
            agent_type: row.get(4)?,
            lifecycle: row.get(5)?,
            phase: row.get(6)?,
            tool_name: row.get(7)?,
            detail: row.get(8)?,
            last_description: row.get(9)?,
            provider_id: row.get(10)?,
            model_id: row.get(11)?,
            created_at: row.get(12)?,
        })
    }

    fn describe_activity(&self) -> JsString {
        if self.phase.as_ref() == Some(&"thinking".into()) {
            return "thinking".into();
        }
        if self.phase.as_ref() == Some(&"tool".into())
            && let Some(name) = self.tool_name.as_ref().filter(|name| !name.is_empty())
        {
            return match self.detail.as_ref().filter(|detail| !detail.is_empty()) {
                Some(detail) => js_format!("{}: {}", name, detail),
                None => name.clone(),
            };
        }
        self.last_description.clone().unwrap_or_default()
    }

    fn model_name(&self) -> Option<JsString> {
        let model = self.model_id.as_ref().filter(|id| !id.is_empty())?;
        Some(
            match self.provider_id.as_ref().filter(|provider| !provider.is_empty()) {
                Some(provider) => js_format!("{}/{}", provider, model),
                None => model.clone(),
            },
        )
    }

    fn summary(&self) -> JsValue {
        let optional = |value: &Option<JsString>| value.clone().map_or(JsValue::Null, JsValue::String);
        let mut summary: JsObject = [
            ("id", JsValue::String(self.id.clone())),
            ("parentId", optional(&self.parent_id)),
            ("displayName", optional(&self.display_name)),
            ("agentType", optional(&self.agent_type)),
            ("lifecycle", JsValue::String(self.lifecycle.clone())),
            ("activity", JsValue::String(self.describe_activity())),
            ("createdAt", optional(&self.created_at)),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect();
        if let Some(model) = self.model_name() {
            summary.insert("model".into(), JsValue::String(model));
        }
        JsValue::Object(summary)
    }
}

/// Active-agent summary for a full `get_agents`/`agent_updated` record.
///
/// Only allowlisted fields cross this boundary; missing `id`/`lifecycle` and
/// terminal (`completed`/`failed`/`aborted`) agents return `None`. Model is
/// the summary string (`"<provider>/<modelId>"`), omitted when absent/empty.
pub(crate) fn rpc_agent_summary(agent: &JsValue) -> Option<JsValue> {
    fn string(owner: &JsValue, key: &str) -> Option<JsString> {
        owner.get(key).and_then(JsValue::as_string).cloned()
    }
    let id = string(agent, "id")?;
    let lifecycle = string(agent, "lifecycle")?;
    if matches!(lifecycle.to_utf8_lossy().as_str(), "completed" | "failed" | "aborted") {
        return None;
    }
    let current = agent.get("currentActivity").cloned().unwrap_or(JsValue::Null);
    let last = agent.get("lastActivity").cloned().unwrap_or(JsValue::Null);
    let model = agent.get("model").cloned().unwrap_or(JsValue::Null);
    Some(
        ActiveAgentRow {
            session_path: JsString::default(),
            id,
            parent_id: string(agent, "parentId"),
            display_name: string(agent, "displayName"),
            agent_type: string(agent, "agentType"),
            lifecycle,
            phase: string(&current, "phase"),
            tool_name: string(&current, "toolName"),
            detail: string(&current, "detail"),
            last_description: string(&last, "description"),
            provider_id: string(&model, "providerId"),
            model_id: string(&model, "modelId"),
            created_at: string(agent, "createdAt"),
        }
        .summary(),
    )
}

/// Non-terminal agents for the given session paths, in creation order; empty sessions are absent.
pub fn read_active_session_agents(
    control_db_path: &JsString,
    session_paths: &[JsString],
) -> Result<IndexMap<JsString, Vec<JsValue>>, ControlDbError> {
    if session_paths.is_empty() {
        return Ok(IndexMap::new());
    }
    let paths = JsValue::Array(session_paths.iter().cloned().map(JsValue::String).collect());
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare(ACTIVE_AGENTS_SQL)?;
        let rows = statement.query_map([stringify_lossless(&paths)], ActiveAgentRow::from_row)?;
        let mut grouped: IndexMap<JsString, Vec<JsValue>> = IndexMap::new();
        for row in rows {
            let row = row?;
            grouped.entry(row.session_path.clone()).or_default().push(row.summary());
        }
        Ok(grouped)
    })
}
