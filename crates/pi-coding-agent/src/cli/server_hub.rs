//! Hub routing and cached spoke inventories for `coding-agent/src/cli/server-hub.ts`.

use crate::cli::server_load::{MachineLoad, MachineLoadSampler, load_frame};
use pi_coding_agent_base::server_wire::{frame_object, set_frame_field};
use std::sync::Arc;

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless};

pub(super) const HUB_CLIENT: &str = "hub";
const INVENTORY_EVENTS: [&str; 4] = [
    "session_updated",
    "session_removed",
    "question_updated",
    "secret_prompts_updated",
];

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
    home: Option<JsString>,
    load: Option<MachineLoad>,
    write: HubWrite,
    online: bool,
    /// When the spoke said that it stops cleanly; absent after a crash or a lost link.
    stopping_at: Option<String>,
    last_seen_at: String,
    next_id: u64,
    generation: u64,
    pending: IndexMap<String, PendingRequest>,
    sessions: IndexMap<String, JsValue>,
    questions: IndexMap<String, JsValue>,
    questions_fresh: bool,
    secret_prompts: Vec<JsValue>,
}

/// Tracks spoke links, forwards per-client requests, and keeps the latest inventories.
pub struct ServerHub {
    pub host_id: JsString,
    links: IndexMap<String, HubLink>,
    clients: IndexMap<String, HubClient>,
    listeners: Vec<HubListener>,
    next_client_number: u64,
    next_link_generation: u64,
    load_sampler: MachineLoadSampler,
    own_load: Option<MachineLoad>,
}

impl HubLinkToken {
    pub fn host_id(&self) -> &str {
        &self.host_id
    }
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
            load_sampler: MachineLoadSampler::new(),
            own_load: None,
        }
    }

    pub fn add_listener(&mut self, listener: HubListener) {
        self.listeners.push(listener);
    }

    pub fn sample_initial_load(&mut self) -> Result<(), JsString> {
        self.own_load = self.load_sampler.sample()?;
        Ok(())
    }

    pub fn sample_and_publish_load(&mut self) -> Result<(), JsString> {
        self.sample_initial_load()?;
        if self.own_load.is_none() {
            return Ok(());
        }
        let machine = self.own_machine()?;
        self.publish(&frame_object([
            ("type", JsValue::String("machine_updated".into())),
            ("machine", machine),
        ]));
        Ok(())
    }

    pub fn set_load(&mut self, token: &HubLinkToken, load: MachineLoad) {
        let Some(link) = self.current_link_mut(token) else {
            return;
        };
        if !link.online {
            return;
        }
        link.load = Some(load);
        self.publish_machine_for(&token.host_id);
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
                (link.write)(frame_object([
                    ("type", JsValue::String("client_closed".into())),
                    ("client", JsValue::String(client.id.clone().into())),
                ]));
            }
        }
    }

    pub(crate) fn local_network_changed(&self, source: Option<&str>) {
        let peers = self
            .links
            .values()
            .filter(|l| l.online && source != Some(l.host_id.as_str()));
        for peer in peers {
            (peer.write)(super::server_hub_requests::network_change_frame());
        }
    }

    /// Registers a spoke. A live link with the same host ID remains authoritative.
    pub fn register(
        &mut self,
        host_id: &JsString,
        server_instance_id: JsString,
        write: HubWrite,
        home: Option<JsString>,
    ) -> Option<HubLinkToken> {
        let host_id = encode_node_utf8(host_id);
        if self.links.get(&host_id).is_some_and(|link| link.online) {
            return None;
        }

        let (sessions, questions) = self.take_cached_inventory(&host_id);
        let token = self.insert_link(host_id, server_instance_id, write, home, sessions, questions);
        self.request_snapshot(&token, "list_sessions");
        self.request_snapshot(&token, "list_questions");
        self.publish_machine_for(&token.host_id);
        self.local_network_changed(Some(token.host_id()));
        Some(token)
    }

    fn take_cached_inventory(&mut self, host_id: &str) -> (IndexMap<String, JsValue>, IndexMap<String, JsValue>) {
        self.links.get_mut(host_id).map_or_else(
            || (IndexMap::new(), IndexMap::new()),
            |previous| {
                (
                    std::mem::take(&mut previous.sessions),
                    std::mem::take(&mut previous.questions),
                )
            },
        )
    }

    fn insert_link(
        &mut self,
        host_id: String,
        server_instance_id: JsString,
        write: HubWrite,
        home: Option<JsString>,
        sessions: IndexMap<String, JsValue>,
        questions: IndexMap<String, JsValue>,
    ) -> HubLinkToken {
        self.next_link_generation = self.next_link_generation.wrapping_add(1);
        let generation = self.next_link_generation;
        let token = HubLinkToken {
            host_id: host_id.clone(),
            generation,
        };
        let link = HubLink {
            host_id: host_id.clone(),
            server_instance_id,
            home,
            load: None,
            write,
            online: true,
            stopping_at: None,
            last_seen_at: crate::utils::iso_time::now_iso_string(),
            next_id: 0,
            generation,
            pending: IndexMap::new(),
            sessions,
            questions_fresh: questions.is_empty(),
            questions,
            secret_prompts: Vec::new(),
        };
        self.links.insert(host_id, link);
        token
    }

    /// The spoke said that it stops cleanly. Its link closes next.
    pub fn mark_stopping(&mut self, token: &HubLinkToken) {
        if let Some(link) = self.current_link_mut(token) {
            link.stopping_at = Some(crate::utils::iso_time::now_iso_string());
        }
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
                client.send(machine_offline_response(request_id, command, &host_id));
            }
        }
        self.publish_machine_for(&token.host_id);
        self.local_network_changed(Some(token.host_id()));
    }

    /// Lists the hub first, followed by spokes in their registration order.
    pub fn machines(&mut self) -> Result<Vec<JsValue>, JsString> {
        if self.own_load.is_none() {
            self.sample_initial_load()?;
        }
        let mut machines = vec![self.own_machine()?];
        machines.extend(self.links.values().map(Self::machine));
        Ok(machines)
    }

    fn own_machine(&self) -> Result<JsValue, JsString> {
        let home = pi_js_compat::node_os::homedir().map_err(|error| error.message)?;
        let mut fields = vec![
            ("hostId", JsValue::String(self.host_id.clone())),
            ("status", JsValue::String("online".into())),
            (
                "lastSeenAt",
                JsValue::String(crate::utils::iso_time::now_iso_string().into()),
            ),
            ("home", JsValue::String(home.clone())),
        ];
        if let Some(load) = self.own_load {
            fields.push(("load", load_frame(load)));
        }
        #[cfg(unix)]
        match disk_frame(&home) {
            Ok(disk) => fields.push(("disk", disk)),
            Err(error) => eprintln!("pi server hub: disk sample failed: {error}"),
        }
        Ok(frame_object(fields))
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
        set_frame_field(&mut forwarded, "id", JsValue::String(id.into()));
        set_frame_field(&mut forwarded, "client", JsValue::String(client.id.clone().into()));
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
            Some("secret_prompts_updated") if client_id.as_deref() == Some(HUB_CLIENT) => {
                self.store_secret_prompts(token, body.get("secretPrompts"));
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
        self.links
            .values()
            .flat_map(|link| {
                let stale = !link.online || !link.questions_fresh;
                link.questions
                    .values()
                    .map(move |entry| add_stale_host(entry.clone(), &link.host_id, stale))
            })
            .collect()
    }

    /// Open secret dialogs of the online machines. A dialog on an offline machine cannot be opened.
    pub fn cached_secret_prompts(&self) -> Vec<JsValue> {
        self.links
            .values()
            .filter(|link| link.online)
            .flat_map(|link| {
                link.secret_prompts
                    .iter()
                    .map(|prompt| add_host_id(prompt.clone(), &link.host_id))
            })
            .collect()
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
        let frame = frame_object([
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
        let Some((host_id, pending)) = self.take_pending_response(token, &id) else {
            return;
        };
        let PendingRequest {
            request_id,
            command,
            client_id,
        } = pending;
        if let Some(client_id) = client_id {
            self.forward_client_response(&client_id, request_id, frame, &host_id);
            return;
        }
        self.replace_snapshot(token, &command, frame, &host_id);
    }

    fn take_pending_response(&mut self, token: &HubLinkToken, id: &str) -> Option<(String, PendingRequest)> {
        let link = self.current_link_mut(token)?;
        let pending = link.pending.shift_remove(id)?;
        Some((link.host_id.clone(), pending))
    }

    fn forward_client_response(&self, client_id: &str, request_id: Option<JsValue>, frame: &JsValue, host_id: &str) {
        let Some(client) = self.clients.get(client_id) else {
            return;
        };
        let mut response = frame.clone();
        if frame.get("success").and_then(JsValue::as_bool) == Some(true)
            && let Some(data) = frame.get("data")
        {
            set_frame_field(&mut response, "data", tag_list_entries(data, host_id));
        }
        if let Some(request_id) = request_id {
            set_frame_field(&mut response, "id", request_id);
        } else {
            remove_field(&mut response, "id");
        }
        set_frame_field(&mut response, "hostId", JsValue::String(host_id.into()));
        client.send(response);
    }

    fn replace_snapshot(&mut self, token: &HubLinkToken, command: &str, frame: &JsValue, host_id: &str) {
        if frame.get("success").and_then(JsValue::as_bool) != Some(true) {
            let error = frame.get("error").map(stringify_lossless).unwrap_or_default();
            eprintln!("pi server hub: {command} on {host_id} failed: {error}");
            return;
        }
        let scope = if command == "list_sessions" {
            "sessions"
        } else {
            "questions"
        };
        let Some(snapshot) = snapshot_entries(frame, scope) else {
            return;
        };
        self.store_snapshot(token, scope, snapshot);
        if scope == "questions" {
            self.store_secret_prompts(token, frame.get("data").and_then(|data| data.get("secretPrompts")));
        }
        self.publish(&frame_object([
            ("type", JsValue::String("resync_required".into())),
            ("scope", JsValue::String(scope.into())),
            ("hostId", JsValue::String(host_id.into())),
        ]));
    }

    fn store_snapshot(&mut self, token: &HubLinkToken, scope: &str, snapshot: IndexMap<String, JsValue>) {
        let Some(link) = self.current_link_mut(token) else {
            return;
        };
        if scope == "sessions" {
            link.sessions = snapshot;
        } else {
            let previous = std::mem::replace(&mut link.questions, snapshot);
            // The spoke lists only pending dialogs; see `update_link_question` for the answered ones.
            for (id, question) in previous {
                if string_field(&question, "state").as_deref() == Some("answered") {
                    link.questions.entry(id).or_insert(question);
                }
            }
            link.questions_fresh = true;
        }
    }

    /// Replaces the machine's list; a spoke without this list has no entries.
    fn store_secret_prompts(&mut self, token: &HubLinkToken, prompts: Option<&JsValue>) {
        if let Some(link) = self.current_link_mut(token) {
            link.secret_prompts = prompts.and_then(JsValue::as_array).cloned().unwrap_or_default();
        }
    }

    fn apply_snapshot_event(&mut self, token: &HubLinkToken, frame: &JsValue) {
        let Some(host_id) = self.update_snapshot_from_event(token, frame) else {
            return;
        };
        self.publish(&add_host_id(frame.clone(), &host_id));
    }

    fn update_snapshot_from_event(&mut self, token: &HubLinkToken, frame: &JsValue) -> Option<String> {
        let event_type = string_field(frame, "type").unwrap_or_default();
        let link = self.current_link_mut(token)?;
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
            "question_updated" => Self::update_link_question(link, frame),
            _ => return None,
        }
        Some(link.host_id.clone())
    }

    fn update_link_question(link: &mut HubLink, frame: &JsValue) {
        let Some(question) = frame.get("question") else {
            return;
        };
        let Some(question_id) = string_field(question, "questionId") else {
            return;
        };
        // An answered dialog stays cached: until the spoke's relayed cancellation resolves the
        // stored escalation, it is what hides that `a{id}` from this hub's question list.
        if matches!(string_field(question, "state").as_deref(), Some("pending" | "answered")) {
            link.questions.insert(question_id, question.clone());
        } else {
            link.questions.shift_remove(&question_id);
        }
    }

    fn machine(link: &HubLink) -> JsValue {
        let mut fields = vec![
            ("hostId", JsValue::String(link.host_id.clone().into())),
            (
                "status",
                JsValue::String(if link.online { "online" } else { "offline" }.into()),
            ),
            ("lastSeenAt", JsValue::String(link.last_seen_at.clone().into())),
        ];
        if let Some(home) = &link.home {
            fields.push(("home", JsValue::String(home.clone())));
        }
        if link.online {
            fields.push(("serverInstanceId", JsValue::String(link.server_instance_id.clone())));
            if let Some(load) = link.load {
                fields.push(("load", load_frame(load)));
            }
        } else if let Some(stopping_at) = &link.stopping_at {
            fields.push(("stoppingAt", JsValue::String(stopping_at.clone().into())));
        }
        frame_object(fields)
    }

    fn publish_machine_for(&self, host_id: &str) {
        if let Some(link) = self.links.get(host_id) {
            self.publish(&frame_object([
                ("type", JsValue::String("machine_updated".into())),
                ("machine", Self::machine(link)),
            ]));
        }
    }

    fn publish(&self, frame: &JsValue) {
        for listener in &self.listeners {
            listener(frame.clone());
        }
    }

    fn current_link_mut(&mut self, token: &HubLinkToken) -> Option<&mut HubLink> {
        let link = self.links.get_mut(&token.host_id)?;
        (link.generation == token.generation).then_some(link)
    }
}

#[cfg(unix)]
fn disk_frame(home: &JsString) -> Result<JsValue, String> {
    let path = encode_node_utf8(home);
    let stats = rustix::fs::statvfs(std::path::Path::new(&path)).map_err(|error| error.to_string())?;
    let (total, available) = disk_bytes(stats.f_frsize, stats.f_blocks, stats.f_bavail)?;
    Ok(frame_object([
        ("totalBytes", JsValue::Number(total)),
        ("availableBytes", JsValue::Number(available)),
    ]))
}

#[cfg(unix)]
fn disk_bytes(f_frsize: u64, f_blocks: u64, f_bavail: u64) -> Result<(f64, f64), String> {
    let total = f_frsize
        .checked_mul(f_blocks)
        .ok_or_else(|| "disk total overflows u64".to_string())?;
    let available = f_frsize
        .checked_mul(f_bavail)
        .ok_or_else(|| "disk available overflows u64".to_string())?;
    if total == 0 {
        return Err("disk total is zero".into());
    }
    Ok((total as f64, available as f64))
}

fn track(link: &mut HubLink, pending: PendingRequest) -> String {
    link.next_id = link.next_id.wrapping_add(1);
    let id = format!("hub-{}", link.next_id);
    link.pending.insert(id.clone(), pending);
    id
}

fn snapshot_entries(frame: &JsValue, scope: &str) -> Option<IndexMap<String, JsValue>> {
    let id_key = if scope == "sessions" { "sessionId" } else { "questionId" };
    let entries = frame
        .get("data")
        .and_then(JsValue::as_object)
        .and_then(|data| data.get(&JsString::from(scope)))
        .and_then(JsValue::as_array)?;
    Some(entries_by_id(entries, id_key))
}

fn entries_by_id(entries: &[JsValue], key: &str) -> IndexMap<String, JsValue> {
    entries
        .iter()
        .filter_map(|entry| string_field(entry, key).map(|id| (id, entry.clone())))
        .collect()
}

fn tag_list_entries(data: &JsValue, host_id: &str) -> JsValue {
    let mut tagged = data.clone();
    for key in ["sessions", "questions", "secretPrompts"] {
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
    set_frame_field(&mut frame, "hostId", JsValue::String(host_id.into()));
    frame
}

fn add_stale_host(frame: JsValue, host_id: &str, stale: bool) -> JsValue {
    let mut frame = add_host_id(frame, host_id);
    set_frame_field(&mut frame, "stale", JsValue::Bool(stale));
    frame
}

fn machine_offline_response(request_id: Option<JsValue>, command: String, host_id: &str) -> JsValue {
    let mut response = JsObject::new();
    response.insert("type".into(), JsValue::String("response".into()));
    if let Some(request_id) = request_id {
        response.insert("id".into(), request_id);
    }
    response.insert("command".into(), JsValue::String(command.into()));
    response.insert("success".into(), JsValue::Bool(false));
    response.insert("hostId".into(), JsValue::String(host_id.into()));
    response.insert(
        "error".into(),
        frame_object([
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

#[cfg(all(test, unix))]
mod tests {
    use super::ServerHub;
    use pi_js_compat::js_json::{JsValue, encode_node_utf8, stringify_lossless};
    use std::sync::Arc;

    #[test]
    fn own_machine_disk_reports_home_usage_only_for_hub() {
        let mut hub = ServerHub::new("hub-host".into());
        hub.register(&"spoke-host".into(), "instance".into(), Arc::new(|_| {}), None)
            .expect("spoke registers");
        let machines = hub.machines().expect("machines list");
        assert_eq!(machines.len(), 2);
        let own = &machines[0];
        assert_eq!(own.get("status"), Some(&JsValue::String("online".into())));
        let disk = own.get("disk").expect("own machine reports disk");
        let total = disk
            .get("totalBytes")
            .and_then(JsValue::as_f64)
            .expect("totalBytes is a number");
        let available = disk
            .get("availableBytes")
            .and_then(JsValue::as_f64)
            .expect("availableBytes is a number");
        assert!(total > 0.0, "totalBytes positive, got {total}");
        assert!(
            (0.0..=total).contains(&available),
            "availableBytes within total, got {available} of {total}"
        );
        let home = own
            .get("home")
            .and_then(JsValue::as_string)
            .map(encode_node_utf8)
            .expect("own machine reports home");
        let stats = rustix::fs::statvfs(std::path::Path::new(&home)).expect("statvfs of home succeeds");
        let frsize = stats.f_frsize as f64;
        assert_eq!(total, frsize * stats.f_blocks as f64);
        let serialized = stringify_lossless(own);
        let parsed: serde_json::Value = serde_json::from_str(&serialized).expect("own machine serializes");
        assert!(
            parsed["disk"]["totalBytes"].as_u64().is_some(),
            "totalBytes serializes as integer, got {}",
            parsed["disk"]["totalBytes"]
        );
        assert!(
            parsed["disk"]["availableBytes"].as_u64().is_some(),
            "availableBytes serializes as integer, got {}",
            parsed["disk"]["availableBytes"]
        );
        assert!(machines[1].get("disk").is_none(), "spoke machines carry no disk sample");
    }

    #[test]
    fn disk_bytes_converts_fixed_sample_exactly() {
        use super::disk_bytes;
        let (total, available) = disk_bytes(4096, 1000, 250).expect("fixed sample converts");
        assert_eq!(total, 4_096_000.0);
        assert_eq!(available, 1_024_000.0);
        assert!(disk_bytes(0, 1000, 1).is_err(), "zero fragment size is rejected");
        assert!(disk_bytes(4096, 0, 0).is_err(), "zero total is rejected");
        assert!(disk_bytes(u64::MAX, 2, 0).is_err(), "overflowing total is rejected");
    }
}
