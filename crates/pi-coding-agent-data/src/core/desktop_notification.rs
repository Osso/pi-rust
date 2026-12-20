//! Linux desktop notifications.

use pi_coding_agent_base::utils::paths::node_basename;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use std::io::Read;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};

pub const DEFAULT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS: i64 = -1;
pub const NEVER_EXPIRE_DESKTOP_NOTIFICATION_MS: i64 = 0;
pub const PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS: i64 = 999_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopNotificationUrgency {
    Critical,
    Low,
    Normal,
}

impl DesktopNotificationUrgency {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Low => "low",
            Self::Normal => "normal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotification {
    pub body: JsString,
    pub expire_time_ms: Option<i64>,
    pub title: JsString,
    pub urgency: Option<DesktopNotificationUrgency>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotificationSession {
    pub session_name: Option<JsString>,
    pub cwd: JsString,
    pub session_id: JsString,
}

pub type DesktopNotificationSessionProvider = Arc<dyn Fn() -> Option<DesktopNotificationSession> + Send + Sync>;

/// Add the session label used by desktop notifications.
pub fn format_desktop_notification_title(title: &JsString, session: &DesktopNotificationSession) -> JsString {
    let session_name = session
        .session_name
        .as_ref()
        .map(JsString::trim)
        .filter(|name| !name.is_empty());
    let session_label = if let Some(name) = session_name {
        name
    } else {
        let cwd_name = node_basename(session.cwd.clone());
        let cwd_name = if cwd_name.is_empty() {
            session.cwd.clone()
        } else {
            cwd_name
        };
        js_format!("{} ({})", cwd_name, session.session_id.slice(0, 8))
    };
    js_format!("{}: {}", session_label, title)
}

pub trait DesktopNotificationHandle: Send + Sync {
    fn close(&self) -> Result<(), CallbackError>;
}

/// A host-provided notifier; `None` means the notification was not delivered.
pub trait DesktopNotifier: Send + Sync {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, CallbackError>;
}

/// Desktop notifier: the live session label comes from the provider slot.
pub struct SystemDesktopNotifier;

impl DesktopNotifier for SystemDesktopNotifier {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, CallbackError> {
        Ok(send_desktop_notification(notification, None))
    }
}

/// Log the original error; native errors omit V8 stacks.
pub fn report_callback_error(prefix: impl Into<JsString>, error: &CallbackError) {
    use pi_js_compat::abort::AbortReason;
    use pi_js_compat::js_json::JsValue;
    use pi_js_compat::node_fs::inspect_console_value;

    let value = match &error.thrown_value() {
        AbortReason::Value(JsValue::String(value)) => value.clone(),
        AbortReason::Value(value) => inspect_console_value(value),
        AbortReason::Error(error) | AbortReason::DomException(error) => {
            let mut properties = error.value().as_object().expect("native error object").clone();
            properties.shift_remove(&JsString::from("name"));
            properties.shift_remove(&JsString::from("message"));
            let header = error.string_value();
            if properties.is_empty() {
                header
            } else {
                pi_js_compat::js_format!("{} {}", header, inspect_console_value(&JsValue::Object(properties)))
            }
        }
    };
    eprintln!("{} {}", encode_node_utf8(&prefix.into()), encode_node_utf8(&value));
}

fn session_provider_slot() -> &'static Mutex<Option<DesktopNotificationSessionProvider>> {
    static PROVIDER: OnceLock<Mutex<Option<DesktopNotificationSessionProvider>>> = OnceLock::new();
    PROVIDER.get_or_init(|| Mutex::new(None))
}

/// Set the live session used when a notification has no explicit session.
pub fn set_desktop_notification_session_provider(provider: Option<DesktopNotificationSessionProvider>) {
    *session_provider_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = provider;
}

#[derive(Default, serde::Deserialize)]
struct NotificationPreferences {
    enabled: Option<bool>,
    questions: Option<bool>,
    completed: Option<bool>,
    errors: Option<bool>,
    sound: Option<bool>,
}

fn read_notification_preferences() -> Option<NotificationPreferences> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))?;
    let path = config.join("pi-desktop/notifications.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(NotificationPreferences::default()),
        Err(error) => {
            eprintln!("Cannot read {}: {error}", path.display());
            return None;
        }
    };
    let parsed = pi_js_compat::js_json::parse_lossless(text)
        .map_err(|error| error.to_string())
        .and_then(|value| pi_js_compat::js_json::from_value(&value).map_err(|error| error.to_string()));
    parsed
        .inspect_err(|error| eprintln!("Invalid {}: {error}", path.display()))
        .ok()
}

/// Only local question and turn notifications use the Desktop preferences.
pub enum LocalNotificationKind {
    Question,
    Completed,
    Error,
}

impl LocalNotificationKind {
    pub fn send(
        self,
        notification: &DesktopNotification,
        session: Option<&DesktopNotificationSession>,
    ) -> Option<Box<dyn DesktopNotificationHandle>> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let preferences = read_notification_preferences()?;
        let enabled = match self {
            Self::Question => preferences.questions,
            Self::Completed => preferences.completed,
            Self::Error => preferences.errors,
        };
        if preferences.enabled == Some(false) || enabled == Some(false) {
            return None;
        }
        send_with_sound(notification, session, preferences.sound)
    }
}

/// Send a notification through `notify-send`; `None` outside Linux.
pub fn send_desktop_notification(
    notification: &DesktopNotification,
    session: Option<&DesktopNotificationSession>,
) -> Option<Box<dyn DesktopNotificationHandle>> {
    send_with_sound(notification, session, None)
}

fn send_with_sound(
    notification: &DesktopNotification,
    session: Option<&DesktopNotificationSession>,
    sound: Option<bool>,
) -> Option<Box<dyn DesktopNotificationHandle>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let session = session.cloned().or_else(read_provided_notification_session);
    let title = session.as_ref().map_or_else(
        || notification.title.clone(),
        |session| format_desktop_notification_title(&notification.title, session),
    );
    let pending = PendingNotification::new();
    let mut child = spawn_notify_send(notification, &title, sound)?;
    let mut stdout = child.stdout.take()?;
    let state = Arc::clone(&pending.state);
    std::thread::spawn(move || {
        let mut output = String::new();
        let _ = stdout.read_to_string(&mut output);
        let _ = child.wait();
        if let Some(notification_id) = parse_notification_id(&output) {
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .resolve(notification_id);
        }
    });
    Some(Box::new(pending))
}

fn read_provided_notification_session() -> Option<DesktopNotificationSession> {
    let provider = session_provider_slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    provider.and_then(|provider| provider())
}

/// Starts `notify-send --print-id`; the caller reads the notification ID from its stdout.
fn spawn_notify_send(
    notification: &DesktopNotification,
    title: &JsString,
    sound: Option<bool>,
) -> Option<std::process::Child> {
    let expire_time_ms = notification
        .expire_time_ms
        .unwrap_or(DEFAULT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS);
    let urgency = notification.urgency.unwrap_or(DesktopNotificationUrgency::Critical);
    let sound_hint = sound.map(|enabled| match enabled {
        true => "--hint=string:sound-name:message-new-instant",
        false => "--hint=boolean:suppress-sound:true",
    });
    pi_js_compat::node_child_process::node_command("notify-send")
        .arg("--print-id")
        .arg("--app-name=Pi")
        .arg(format!("--expire-time={expire_time_ms}"))
        .arg(format!("--urgency={}", urgency.as_str()))
        .args(sound_hint)
        .arg(encode_node_utf8(title))
        .arg(encode_node_utf8(&notification.body))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn parse_notification_id(output: &str) -> Option<u32> {
    let trimmed = output.trim_start();
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

struct PendingNotification {
    state: Arc<Mutex<NotificationState>>,
}

#[derive(Default)]
struct NotificationState {
    close_requested: bool,
    resolved_id: Option<u32>,
}

impl PendingNotification {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(NotificationState::default())),
        }
    }
}

impl NotificationState {
    fn resolve(&mut self, notification_id: u32) {
        self.resolved_id = Some(notification_id);
        if self.close_requested {
            close_desktop_notification(notification_id);
        }
    }

    fn request_close(&mut self) {
        self.close_requested = true;
        if let Some(notification_id) = self.resolved_id {
            close_desktop_notification(notification_id);
        }
    }
}

impl DesktopNotificationHandle for PendingNotification {
    fn close(&self) -> Result<(), CallbackError> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .request_close();
        Ok(())
    }
}

fn close_desktop_notification(notification_id: u32) {
    // `detached: true` + `unref()`: a new session that outlives this call. Node still reaps the
    // exited child, so a background thread waits for it instead of leaving a zombie.
    let mut command = pi_js_compat::node_child_process::node_command("busctl");
    command.args([
        "--user",
        "call",
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "CloseNotification",
        "u",
    ]);
    command
        .arg(notification_id.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    pi_js_compat::node_child_process::set_node_detached(&mut command);
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}
