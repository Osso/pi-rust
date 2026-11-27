//! Hub routing and cached spoke inventories for `coding-agent/src/cli/server-hub.ts`.

use std::sync::Arc;

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless};

const HUB_CLIENT: &str = "hub";
const INITIAL_DELAY_MS: u64 = 1_000;
const MAX_DELAY_MS: u64 = 30_000;
const INVENTORY_EVENTS: [&str; 3] = ["session_updated", "session_removed", "question_updated"];

pub type HubWrite = Arc<dyn Fn(JsValue) + Send + Sync>;
pub type HubListener = Arc<dyn Fn(JsValue) + Send + Sync>;

#[derive(Clone)]
pub struct HubClient {
    pub id: String,
    send: HubWrite,
}

impl HubClient {
    pub fn send(&self, frame: JsValue) {
        (self.send)(frame);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubLinkToken {
    host_id: String,
    generation: u64,
}

struct PendingRequest {
    request_id: Option<JsValue>,
    command: String,
    client_id: Option<String>,
}

struct HubLink {
    host_id: String,
    server_instance_id: JsString,
    write: HubWrite,
    online: bool,
    last_seen_at: String,
    next_id: u64,
    generation: u64,
    pending: IndexMap<String, PendingRequest>,
    sessions: IndexMap<String, JsValue>,
    questions: IndexMap<String, JsValue>,
}

/// Tracks spoke links, forwards per-client requests, and keeps the latest inventories.
pub struct ServerHub {
    pub host_id: JsString,
    links: IndexMap<String, HubLink>,
    clients: IndexMap<String, HubClient>,
    listeners: Vec<HubListener>,
    next_client_number: u64,
    next_link_generation: u64,
}

impl ServerHub {
    pub fn new(host_id: JsString) -> Self {
        Self {
            host_id,
            links: IndexMap::new(),
            clients: IndexMap::new(),
            listeners: Vec::new(),
            next_client_number: 0,
            next_link_generation: 0,
        }
    }

    pub fn add_listener(&mut self, listener: HubListener) {
        self.listeners.push(listener);
    }

    pub fn add_client(&mut self, send: HubWrite) -> HubClient {
        self.next_client_number = self.next_client_number.wrapping_add(1);
        let client = HubClient {
            id: format!("c{}", self.next_client_number),
            send,
        };
        self.clients.insert(client.id.clone(), client.clone());
        client
    }

    /// Releases pending requests and per-client state on every live spoke.
    pub fn remove_client(&mut self, client: &HubClient) {
        self.clients.shift_remove(&client.id);
        for link in self.links.values_mut() {
            link.pending
                .retain(|_, pending| pending.client_id.as_deref() != Some(client.id.as_str()));
            if link.online {
                (link.write)(object([
                    ("type", JsValue::String("client_closed".into())),
                    ("client", JsValue::String(client.id.clone().into())),
                ]));
            }
        }
    }

    /// Registers a spoke. A live link with the same host ID remains authoritative.
    pub fn register(
        &mut self,
        host_id: JsString,
        server_instance_id: JsString,
        write: HubWrite,
    ) -> Option<HubLinkToken> {
        let host_id = encode_node_utf8(&host_id);
        if self.links.get(&host_id).is_some_and(|link| link.online) {
            return None;
        }

        let (sessions, questions) = self.links.get_mut(&host_id).map_or_else(
            || (IndexMap::new(), IndexMap::new()),
            |previous| {
                (
                    std::mem::take(&mut previous.sessions),
                    std::mem::take(&mut previous.questions),
                )
            },
        );
        self.next_link_generation = self.next_link_generation.wrapping_add(1);
        let generation = self.next_link_generation;
        let link = HubLink {
            host_id: host_id.clone(),
            server_instance_id,
            write,
            online: true,
            last_seen_at: crate::utils::iso_time::now_iso_string(),
            next_id: 0,
            generation,
            pending: IndexMap::new(),
            sessions,
            questions,
        };
        self.links.insert(host_id.clone(), link);
        let token = HubLinkToken {
            host_id: host_id.clone(),
            generation,
        };
        self.request_snapshot(&token, "list_sessions");
        self.request_snapshot(&token, "list_questions");
        if let Some(link) = self.links.get(&host_id) {
            let machine = self.machine(link);
            self.publish(object([
                ("type", JsValue::String("machine_updated".into())),
                ("machine", machine),
            ]));
        }
        Some(token)
    }

    pub fn disconnect(&mut self, token: &HubLinkToken) {
        let Some(link) = self.current_link_mut(token) else {
            return;
        };
        if !link.online {
            return;
        }
        link.online = false;
        link.last_seen_at = crate::utils::iso_time::now_iso_string();
        let failures = link
            .pending
            .values()
            .filter_map(|pending| {
                pending.client_id.as_ref().map(|client_id| {
                    (
                        client_id.clone(),
                        pending.request_id.clone(),
                        pending.command.clone(),
                        link.host_id.clone(),
                    )
                })
            })
            .collect::<Vec<_>>();
        link.pending.clear();
        for (client_id, request_id, command, host_id) in failures {
            if let Some(client) = self.clients.get(&client_id) {
                client.send(machine_offline_response(request_id, command, host_id));
            }
        }
        self.publish_machine_for(&token.host_id);
    }

    /// Lists the hub first, followed by spokes in their registration order.
    pub fn machines(&self) -> Vec<JsValue> {
        let mut machines = vec![object([
            ("hostId", JsValue::String(self.host_id.clone())),
            ("status", JsValue::String("online".into())),
            (
                "lastSeenAt",
                JsValue::String(crate::utils::iso_time::now_iso_string().into()),
            ),
        ])];
        machines.extend(self.links.values().map(|link| self.machine(link)));
        machines
    }

    /// Forwards a client frame to the spoke named by its host ID.
    pub fn forward(&mut self, client: &HubClient, frame: &JsValue) -> bool {
        let Some(host_id) = string_field(frame, "hostId") else {
            return false;
        };
        let Some(link) = self.links.get_mut(&host_id) else {
            return false;
        };
        if !link.online {
            return false;
        }
        let request_id = frame.get("id").cloned();
        let command = string_field(frame, "type").unwrap_or_default();
        let id = track(
            link,
            PendingRequest {
                request_id,
                command,
                client_id: Some(client.id.clone()),
            },
        );
        let mut forwarded = clone_without(frame, &["hostId", "id"]);
        set_field(&mut forwarded, "id", JsValue::String(id.into()));
        set_field(&mut forwarded, "client", JsValue::String(client.id.clone().into()));
        (link.write)(forwarded);
        true
    }

    /// Accepts a spoke response, snapshot event, or client event for a live link.
    pub fn accept(&mut self, token: &HubLinkToken, frame: &JsValue) {
        let Some(link) = self.current_link_mut(token) else {
            return;
        };
        if !link.online {
            return;
        }
        link.last_seen_at = crate::utils::iso_time::now_iso_string();
        let client_id = string_field(frame, "client");
        let body = clone_without(frame, &["client"]);
        match string_field(&body, "type").as_deref() {
            Some("response") => self.accept_response(token, &body),
            Some("session_updated" | "session_removed" | "question_updated")
                if client_id.as_deref() == Some(HUB_CLIENT) =>
            {
                self.apply_snapshot_event(token, &body);
            }
            Some(kind) if client_id.as_deref() != Some(HUB_CLIENT) && !INVENTORY_EVENTS.contains(&kind) => {
                if let Some(client_id) = client_id
                    && let Some(client) = self.clients.get(&client_id)
                    && let Some(link) = self.links.get(&token.host_id)
                {
                    client.send(add_host_id(body, &link.host_id));
                }
            }
            _ => {}
        }
    }

    pub fn cached_sessions(&self) -> Vec<JsValue> {
        self.cached(|link| &link.sessions)
    }

    pub fn cached_questions(&self) -> Vec<JsValue> {
        self.cached(|link| &link.questions)
    }

    fn cached(&self, select: impl Fn(&HubLink) -> &IndexMap<String, JsValue>) -> Vec<JsValue> {
        self.links
            .values()
            .flat_map(|link| {
                select(link)
                    .values()
                    .map(|entry| add_stale_host(entry.clone(), &link.host_id, !link.online))
            })
            .collect()
    }

    fn request_snapshot(&mut self, token: &HubLinkToken, command: &str) {
        let Some(link) = self.current_link_mut(token) else {
            return;
        };
        let id = track(
            link,
            PendingRequest {
                request_id: None,
                command: command.to_owned(),
                client_id: None,
            },
        );
        let frame = object([
            ("type", JsValue::String(command.into())),
            (
                "includeEnded",
                if command == "list_sessions" {
                    JsValue::Bool(true)
                } else {
                    JsValue::Null
                },
            ),
            ("id", JsValue::String(id.into())),
            ("client", JsValue::String(HUB_CLIENT.into())),
        ]);
        let frame = if command == "list_sessions" {
            frame
        } else {
            clone_without(&frame, &["includeEnded"])
        };
        (link.write)(frame);
    }

    fn accept_response(&mut self, token: &HubLinkToken, frame: &JsValue) {
        let Some(id) = string_field(frame, "id") else {
            return;
        };
        let Some(link) = self.current_link_mut(token) else {
            return;
        };
        let Some(pending) = link.pending.shift_remove(&id) else {
            return;
        };
        let host_id = link.host_id.clone();
        if let Some(client_id) = pending.client_id {
            if let Some(client) = self.clients.get(&client_id) {
                let mut response = frame.clone();
                if frame.get("success").and_then(JsValue::as_bool) == Some(true)
                    && let Some(data) = frame.get("data")
                {
                    set_field(&mut response, "data", tag_list_entries(data, &host_id));
                }
                if let Some(request_id) = pending.request_id {
                    set_field(&mut response, "id", request_id);
                } else {
                    remove_field(&mut response, "id");
                }
                set_field(&mut response, "hostId", JsValue::String(host_id.into()));
                client.send(response);
            }
            return;
        }
        if frame.get("success").and_then(JsValue::as_bool) != Some(true) {
            let error = frame.get("error").map(stringify_lossless).unwrap_or_default();
            eprintln!("pi server hub: {} on {} failed: {}", pending.command, host_id, error);
            return;
        }
        let data = frame.get("data").and_then(JsValue::as_object);
        let Some(entries) = data.and_then(|data| {
            let key = if pending.command == "list_sessions" {
                "sessions"
            } else {
                "questions"
            };
            data.get(&JsString::from(key)).and_then(JsValue::as_array)
        }) else {
            return;
        };
        let scope = if pending.command == "list_sessions" {
            "sessions"
        } else {
            "questions"
        };
        if let Some(link) = self.current_link_mut(token) {
            let snapshot = entries_by_id(entries, if scope == "sessions" { "sessionId" } else { "questionId" });
            if scope == "sessions" {
                link.sessions = snapshot;
            } else {
                link.questions = snapshot;
            }
        }
        self.publish(object([
            ("type", JsValue::String("resync_required".into())),
            ("scope", JsValue::String(scope.into())),
            ("hostId", JsValue::String(host_id.into())),
        ]));
    }

    fn apply_snapshot_event(&mut self, token: &HubLinkToken, frame: &JsValue) {
        let event_type = string_field(frame, "type").unwrap_or_default();
        let host_id = {
            let Some(link) = self.current_link_mut(token) else {
                return;
            };
            match event_type.as_str() {
                "session_updated" => {
                    if let Some(session) = frame.get("session")
                        && let Some(session_id) = string_field(session, "sessionId")
                    {
                        link.sessions.insert(session_id, session.clone());
                    }
                }
                "session_removed" => {
                    if let Some(session_id) = string_field(frame, "sessionId") {
                        link.sessions.shift_remove(&session_id);
                    }
                }
                "question_updated" => {
                    if let Some(question) = frame.get("question")
                        && let Some(question_id) = string_field(question, "questionId")
                    {
                        if string_field(question, "state").as_deref() == Some("pending") {
                            link.questions.insert(question_id, question.clone());
                        } else {
                            link.questions.shift_remove(&question_id);
                        }
                    }
                }
                _ => return,
            }
            link.host_id.clone()
        };
        self.publish(add_host_id(frame.clone(), &host_id));
    }

    fn machine(&self, link: &HubLink) -> JsValue {
        let mut fields = vec![
            ("hostId", JsValue::String(link.host_id.clone().into())),
            (
                "status",
                JsValue::String(if link.online { "online" } else { "offline" }.into()),
            ),
            ("lastSeenAt", JsValue::String(link.last_seen_at.clone().into())),
        ];
        if link.online {
            fields.push(("serverInstanceId", JsValue::String(link.server_instance_id.clone())));
        }
        object(fields)
    }

    fn publish_machine_for(&self, host_id: &str) {
        if let Some(link) = self.links.get(host_id) {
            self.publish(object([
                ("type", JsValue::String("machine_updated".into())),
                ("machine", self.machine(link)),
            ]));
        }
    }

    fn publish(&self, frame: JsValue) {
        for listener in &self.listeners {
            listener(frame.clone());
        }
    }

    fn current_link_mut(&mut self, token: &HubLinkToken) -> Option<&mut HubLink> {
        let link = self.links.get_mut(&token.host_id)?;
        (link.generation == token.generation).then_some(link)
    }
}

/// Computes the jittered retry delay for a zero-based reconnect attempt.
pub fn reconnect_delay(attempt: usize, random_value: f64) -> u64 {
    let exponent = attempt.min(5) as u32;
    let ceiling = (INITIAL_DELAY_MS << exponent).min(MAX_DELAY_MS);
    (ceiling as f64 / 2.0 + random_value * ceiling as f64 / 2.0).round() as u64
}

fn track(link: &mut HubLink, pending: PendingRequest) -> String {
    link.next_id = link.next_id.wrapping_add(1);
    let id = format!("hub-{}", link.next_id);
    link.pending.insert(id.clone(), pending);
    id
}

fn entries_by_id(entries: &[JsValue], key: &str) -> IndexMap<String, JsValue> {
    entries
        .iter()
        .filter_map(|entry| string_field(entry, key).map(|id| (id, entry.clone())))
        .collect()
}

fn tag_list_entries(data: &JsValue, host_id: &str) -> JsValue {
    let mut tagged = data.clone();
    for key in ["sessions", "questions"] {
        if let Some(entries) = tagged
            .as_object_mut()
            .and_then(|data| data.get_mut(&JsString::from(key)))
            .and_then(JsValue::as_array_mut)
        {
            for entry in entries {
                *entry = add_host_id(entry.clone(), host_id);
            }
        }
    }
    tagged
}

fn add_host_id(frame: JsValue, host_id: &str) -> JsValue {
    let mut frame = frame;
    set_field(&mut frame, "hostId", JsValue::String(host_id.into()));
    frame
}

fn add_stale_host(frame: JsValue, host_id: &str, stale: bool) -> JsValue {
    let mut frame = add_host_id(frame, host_id);
    set_field(&mut frame, "stale", JsValue::Bool(stale));
    frame
}

fn machine_offline_response(request_id: Option<JsValue>, command: String, host_id: String) -> JsValue {
    let mut response = JsObject::new();
    response.insert("type".into(), JsValue::String("response".into()));
    if let Some(request_id) = request_id {
        response.insert("id".into(), request_id);
    }
    response.insert("command".into(), JsValue::String(command.into()));
    response.insert("success".into(), JsValue::Bool(false));
    response.insert("hostId".into(), JsValue::String(host_id.clone().into()));
    response.insert(
        "error".into(),
        object([
            ("code", JsValue::String("machine_offline".into())),
            (
                "message",
                JsValue::String(format!("Machine {host_id} disconnected").into()),
            ),
        ]),
    );
    JsValue::Object(response)
}

fn string_field(frame: &JsValue, key: &str) -> Option<String> {
    frame.get(key).and_then(JsValue::as_string).map(encode_node_utf8)
}

fn clone_without(frame: &JsValue, keys: &[&str]) -> JsValue {
    let Some(mut object) = frame.as_object().cloned() else {
        return JsValue::Object(JsObject::new());
    };
    for key in keys {
        object.shift_remove(&JsString::from(*key));
    }
    JsValue::Object(object)
}

fn remove_field(frame: &mut JsValue, key: &str) {
    if let Some(object) = frame.as_object_mut() {
        object.shift_remove(&JsString::from(key));
    }
}

fn set_field(frame: &mut JsValue, key: &str, value: JsValue) {
    if let Some(object) = frame.as_object_mut() {
        object.insert(JsString::from(key), value);
    }
}

fn object(fields: impl IntoIterator<Item = (&'static str, JsValue)>) -> JsValue {
    JsValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (JsString::from(key), value))
            .collect(),
    )
}
