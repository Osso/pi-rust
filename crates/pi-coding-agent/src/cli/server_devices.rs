//! Pending approvals, replay protection, and device administration on the normal server socket.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use indexmap::IndexMap;
use ipnet::IpNet;
use pi_coding_agent_base::server_wire::frame_object;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::Instant;

use super::server_command::{CommandContext, ServerClients, SharedClient, Subscription, failure_frame, success_frame};
use super::server_daemon::broadcast;
use super::server_device_frames::VerifiedDeviceFrame;

const MAX_PENDING: usize = 16;
const NONCE_WINDOW: Duration = Duration::from_secs(120);
const MAX_NONCES: usize = 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DeviceListenerSettings {
    pub listen: SocketAddr,
    allowed_sources: Vec<IpNet>,
}

impl DeviceListenerSettings {
    pub fn read(value: Option<&JsValue>) -> Result<Option<Self>, JsString> {
        let Some(value) = value else { return Ok(None) };
        js_json::from_value(value)
            .map(Some)
            .map_err(|error| format!("server.deviceListener: {error}").into())
    }

    pub fn admits(&self, address: IpAddr) -> bool {
        let canonical = address.to_canonical();
        self.allowed_sources
            .iter()
            .any(|source| source.contains(&address) || source.contains(&canonical))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingDevice {
    fingerprint: String,
    key: String,
    device: Option<String>,
    source_ip: IpAddr,
    first_seen: String,
    last_seen: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovedDevice {
    fingerprint: String,
    key: String,
    device: Option<String>,
    approved_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    push_token: Option<String>,
}

/// `list_devices` entry: reports whether a push token is stored, never the token.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedDevice<'a> {
    fingerprint: &'a str,
    key: &'a str,
    device: Option<&'a str>,
    approved_at: &'a str,
    push: bool,
}

impl<'a> From<&'a ApprovedDevice> for ListedDevice<'a> {
    fn from(device: &'a ApprovedDevice) -> Self {
        Self {
            fingerprint: &device.fingerprint,
            key: &device.key,
            device: device.device.as_deref(),
            approved_at: &device.approved_at,
            push: device.push_token.is_some(),
        }
    }
}

/// An approved device that registered an FCM token.
pub(super) struct PushTarget {
    pub fingerprint: String,
    pub token: String,
}

/// What the listener does with an authorized frame.
pub(super) enum DeviceAction {
    Dispatch(JsObject),
    Reply(JsValue),
}

type Nonce = (String, String);

#[derive(Default)]
struct RecentNonces {
    seen: HashSet<Nonce>,
    order: VecDeque<(Instant, Nonce)>,
}

enum NonceError {
    Replay,
    Full,
}

impl NonceError {
    fn response(self, request: &JsObject) -> JsValue {
        let (code, message) = match self {
            Self::Replay => ("replay", "Device nonce was already used"),
            Self::Full => ("rate_limited", "Too many device requests"),
        };
        failure_frame(request, code, message, None)
    }
}

impl RecentNonces {
    fn expire(&mut self, now: Instant) {
        while self
            .order
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= NONCE_WINDOW)
        {
            if let Some((_, nonce)) = self.order.pop_front() {
                self.seen.remove(&nonce);
            }
        }
    }

    fn record(&mut self, now: Instant, nonce: Nonce) -> Result<(), NonceError> {
        self.expire(now);
        if self.seen.contains(&nonce) {
            return Err(NonceError::Replay);
        }
        if self.seen.len() == MAX_NONCES {
            return Err(NonceError::Full);
        }
        self.seen.insert(nonce.clone());
        self.order.push_back((now, nonce));
        Ok(())
    }
}

struct OpenConnection {
    close: watch::Sender<bool>,
    keys: HashSet<String>,
}

#[derive(Default)]
struct Devices {
    pending: IndexMap<String, PendingDevice>,
    approved: IndexMap<String, ApprovedDevice>,
    nonces: RecentNonces,
    connections: IndexMap<u64, OpenConnection>,
    next_connection: u64,
}

impl Devices {
    fn pending_list(&self) -> JsValue {
        let mut newest_first: Vec<_> = self.pending.values().rev().collect();
        newest_first.sort_by(|left, right| right.last_seen.cmp(&left.last_seen));
        js_json::to_value(&newest_first).expect("pending device records serialize")
    }

    fn refresh_pending(&mut self, frame: &VerifiedDeviceFrame, source_ip: IpAddr, now: String) {
        let first_seen = self
            .pending
            .shift_remove(&frame.fingerprint)
            .map_or_else(|| now.clone(), |previous| previous.first_seen);
        if self.pending.len() == MAX_PENDING
            && let Some((evicted, _)) = self.pending.shift_remove_index(0)
        {
            self.forget_pending_key(&evicted);
        }
        self.pending.insert(
            frame.fingerprint.clone(),
            PendingDevice {
                fingerprint: frame.fingerprint.clone(),
                key: frame.key.clone(),
                device: frame.device.clone(),
                source_ip,
                first_seen,
                last_seen: now,
            },
        );
    }

    fn forget_pending_key(&mut self, fingerprint: &str) {
        for connection in self.connections.values_mut() {
            connection.keys.remove(fingerprint);
        }
    }
}

pub struct DeviceRegistry {
    path: PathBuf,
    devices: Mutex<Devices>,
    clients: ServerClients,
}

impl DeviceRegistry {
    pub(super) fn load(agent_dir: &Path, clients: ServerClients) -> io::Result<Self> {
        let path = agent_dir.join("devices.json");
        let approved = read_approved(&path)?;
        Ok(Self {
            path,
            devices: Mutex::new(Devices {
                approved,
                ..Devices::default()
            }),
            clients,
        })
    }

    pub(super) fn register_connection(&self) -> DeviceConnection<'_> {
        let (close, revoked) = watch::channel(false);
        let mut devices = self.devices.lock().expect("device registry lock");
        let id = devices.next_connection;
        devices.next_connection = id.wrapping_add(1);
        devices.connections.insert(
            id,
            OpenConnection {
                close,
                keys: HashSet::new(),
            },
        );
        DeviceConnection {
            registry: self,
            id,
            revoked,
        }
    }

    pub(super) fn expire_nonces(&self) {
        let mut devices = self.devices.lock().expect("device registry lock");
        devices.nonces.expire(Instant::now());
    }

    fn publish_pending(&self, devices: &Devices) {
        let event = frame_object([
            ("type", JsValue::String("device_requests_updated".into())),
            ("requests", devices.pending_list()),
        ]);
        broadcast(&self.clients, Subscription::DeviceRequests, &[event]);
    }

    pub(super) fn read_push_targets(&self) -> Vec<PushTarget> {
        let devices = self.devices.lock().expect("device registry lock");
        devices
            .approved
            .values()
            .filter_map(|device| {
                let token = device.push_token.clone()?;
                let fingerprint = device.fingerprint.clone();
                Some(PushTarget { fingerprint, token })
            })
            .collect()
    }

    /// Forgets `target`'s token unless the device has registered a different one since.
    pub(super) fn clear_push_token(&self, target: &PushTarget) -> io::Result<()> {
        let mut devices = self.devices.lock().expect("device registry lock");
        let current = devices.approved.get(&target.fingerprint);
        if current.and_then(|device| device.push_token.as_ref()) != Some(&target.token) {
            return Ok(());
        }
        self.write_push_token(&mut devices, &target.fingerprint, None)
    }

    fn register_push_token(&self, devices: &mut Devices, frame: &VerifiedDeviceFrame) -> JsValue {
        let token = frame
            .request
            .get("token")
            .and_then(JsValue::as_string)
            .filter(|token| !token.is_empty())
            .map(JsString::to_utf8_lossy);
        let Some(token) = token else {
            return failure_frame(&frame.request, "invalid_request", "token is required", None);
        };
        match self.write_push_token(devices, &frame.fingerprint, Some(token)) {
            Ok(()) => success_frame(&frame.request, frame_object([])),
            Err(error) => {
                eprintln!("pi server: writing {}: {error}", self.path.display());
                failure_frame(&frame.request, "server_error", "Could not write devices.json", None)
            }
        }
    }

    fn write_push_token(&self, devices: &mut Devices, fingerprint: &str, token: Option<String>) -> io::Result<()> {
        let device = devices.approved.get_mut(fingerprint).expect("approved device");
        let previous = std::mem::replace(&mut device.push_token, token);
        let persisted = persist_approved(&self.path, devices.approved.values());
        if persisted.is_err() {
            devices
                .approved
                .get_mut(fingerprint)
                .expect("approved device")
                .push_token = previous;
        }
        persisted
    }

    fn approve(&self, devices: &mut Devices, fingerprint: &str) -> io::Result<bool> {
        let Some(pending) = devices.pending.get(fingerprint) else {
            return Ok(false);
        };
        let approved = ApprovedDevice {
            fingerprint: pending.fingerprint.clone(),
            key: pending.key.clone(),
            device: pending.device.clone(),
            approved_at: crate::utils::iso_time::now_iso_string(),
            push_token: None,
        };
        let updated = devices.approved.values().chain(std::iter::once(&approved));
        persist_approved(&self.path, updated)?;
        devices.approved.insert(fingerprint.to_owned(), approved);
        devices.pending.shift_remove(fingerprint);
        self.publish_pending(devices);
        Ok(true)
    }

    fn deny(&self, devices: &mut Devices, fingerprint: &str) -> bool {
        let removed = devices.pending.shift_remove(fingerprint).is_some();
        if removed {
            devices.forget_pending_key(fingerprint);
            self.publish_pending(devices);
        }
        removed
    }

    fn revoke(&self, devices: &mut Devices, fingerprint: &str) -> io::Result<bool> {
        if !devices.approved.contains_key(fingerprint) {
            return Ok(false);
        }
        let updated = devices
            .approved
            .values()
            .filter(|device| device.fingerprint != fingerprint);
        persist_approved(&self.path, updated)?;
        devices.approved.shift_remove(fingerprint);
        for connection in devices.connections.values() {
            if connection.keys.contains(fingerprint) {
                connection.close.send_replace(true);
            }
        }
        Ok(true)
    }
}

pub(super) struct DeviceConnection<'a> {
    registry: &'a DeviceRegistry,
    id: u64,
    pub revoked: watch::Receiver<bool>,
}

impl DeviceConnection<'_> {
    /// Returns None if revocation won the race with this frame; the reader must stop.
    pub fn authorize(&self, frame: VerifiedDeviceFrame, source_ip: IpAddr) -> Option<DeviceAction> {
        let mut devices = self.registry.devices.lock().expect("device registry lock");
        if *self.revoked.borrow() {
            return None;
        }
        let action = match self.check_approval(&mut devices, &frame, source_ip) {
            Err(reply) => DeviceAction::Reply(reply),
            Ok(()) if frame.registers_push_token() => {
                DeviceAction::Reply(self.registry.register_push_token(&mut devices, &frame))
            }
            Ok(()) => DeviceAction::Dispatch(frame.request),
        };
        Some(action)
    }

    fn check_approval(
        &self,
        devices: &mut Devices,
        frame: &VerifiedDeviceFrame,
        source_ip: IpAddr,
    ) -> Result<(), JsValue> {
        let nonce = (frame.fingerprint.clone(), frame.nonce.clone());
        devices
            .nonces
            .record(Instant::now(), nonce)
            .map_err(|error| error.response(&frame.request))?;
        devices
            .connections
            .get_mut(&self.id)
            .expect("registered device connection")
            .keys
            .insert(frame.fingerprint.clone());
        if !devices.approved.contains_key(&frame.fingerprint) {
            devices.refresh_pending(frame, source_ip, crate::utils::iso_time::now_iso_string());
            self.registry.publish_pending(devices);
            return Err(not_approved_response(frame));
        }
        if !frame.command_allowed() {
            return Err(failure_frame(
                &frame.request,
                "forbidden",
                "Command is not allowed for devices",
                None,
            ));
        }
        Ok(())
    }
}

fn not_approved_response(frame: &VerifiedDeviceFrame) -> JsValue {
    let data = frame_object([("fingerprint", JsValue::String(frame.fingerprint.as_str().into()))]);
    failure_frame(
        &frame.request,
        "device_not_approved",
        "Device is not approved",
        Some(data),
    )
}

impl Drop for DeviceConnection<'_> {
    fn drop(&mut self) {
        let mut devices = self.registry.devices.lock().expect("device registry lock");
        devices.connections.swap_remove(&self.id);
    }
}

pub(super) fn dispatch_device_admin(command: &str, context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(registry) = &context.state.devices else {
        return administer_disabled_listener(command, context);
    };
    let mut devices = registry.devices.lock().expect("device registry lock");
    match command {
        "list_device_requests" => {
            subscribe_to_requests(context.client);
            context.respond(frame_object([("requests", devices.pending_list())]));
        }
        "list_devices" => {
            let approved: Vec<_> = devices.approved.values().map(ListedDevice::from).collect();
            let data = js_json::to_value(&approved).expect("approved device records serialize");
            context.respond(frame_object([("devices", data)]));
        }
        _ => change_approval(command, context, registry, &mut devices)?,
    }
    Ok(())
}

fn change_approval(
    command: &str,
    context: &CommandContext<'_>,
    registry: &DeviceRegistry,
    devices: &mut Devices,
) -> Result<(), JsString> {
    let Some(fingerprint) = requested_fingerprint(context) else {
        return Ok(());
    };
    let changed = match command {
        "approve_device" => registry.approve(devices, &fingerprint),
        "deny_device" => Ok(registry.deny(devices, &fingerprint)),
        "revoke_device" => registry.revoke(devices, &fingerprint),
        _ => unreachable!("non-admin command"),
    }
    .map_err(|error| {
        eprintln!("pi server: writing {}: {error}", registry.path.display());
        JsString::from("Could not write devices.json")
    })?;
    if changed {
        context.respond(frame_object([]));
    } else {
        context.fail("not_found", "Device fingerprint not found");
    }
    Ok(())
}

fn requested_fingerprint(context: &CommandContext<'_>) -> Option<String> {
    let result = context
        .frame
        .get("fingerprint")
        .and_then(JsValue::as_string)
        .filter(|value| !value.is_empty())
        .map(JsString::to_utf8_lossy);
    if result.is_none() {
        context.fail("invalid_request", "fingerprint is required");
    }
    result
}

fn administer_disabled_listener(command: &str, context: &CommandContext<'_>) -> Result<(), JsString> {
    match command {
        "list_device_requests" => context.respond(frame_object([("requests", JsValue::Array(Vec::new()))])),
        "list_devices" => context.respond(frame_object([("devices", JsValue::Array(Vec::new()))])),
        _ => {
            if requested_fingerprint(context).is_some() {
                context.fail("not_found", "Device fingerprint not found");
            }
        }
    }
    Ok(())
}

fn subscribe_to_requests(client: &SharedClient) {
    client
        .lock()
        .expect("client lock")
        .subscriptions
        .lock()
        .expect("client subscriptions lock")
        .insert(Subscription::DeviceRequests);
}

fn read_approved(path: &Path) -> io::Result<IndexMap<String, ApprovedDevice>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(IndexMap::new()),
        Err(error) => return Err(error),
    };
    let approved: Vec<ApprovedDevice> = serde_json::from_reader(file)?;
    Ok(approved
        .into_iter()
        .map(|entry| (entry.fingerprint.clone(), entry))
        .collect())
}

fn persist_approved<'a>(path: &Path, approved: impl Iterator<Item = &'a ApprovedDevice>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let agent_dir = path.parent().expect("devices.json has an agent directory");
    let mut file = tempfile::NamedTempFile::new_in(agent_dir)?;
    file.as_file().set_permissions(fs::Permissions::from_mode(0o600))?;
    let approved: Vec<_> = approved.collect();
    serde_json::to_writer_pretty(file.as_file_mut(), &approved)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
