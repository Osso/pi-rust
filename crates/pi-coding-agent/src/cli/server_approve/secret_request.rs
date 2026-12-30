//! A Secrets Broker request for a passphrase or key that the user types into a masked client window.
//!
//! Wire contract: `docs/specs/session-grants.md`, "Secret requests of the broker". The value goes from
//! the `answer_secret_prompt` frame to the broker's socket. It must never reach a session process, a
//! log, a summary or a reply to a client.

use super::*;

const MAX_SECRET_BYTES: usize = 8 * 1024;

/// Open prompts by dialog ID. One pi server daemon runs per process.
static PROMPTS: LazyLock<Mutex<IndexMap<JsString, Prompt>>> = LazyLock::new(Default::default);

struct Prompt {
    summary: JsObject,
    answer: oneshot::Sender<Answer>,
}

enum Answer {
    Secret(String),
    Cancelled,
}

impl Answer {
    fn reply(self) -> Value {
        match self {
            Self::Secret(secret) => json!({"status":"answered","secret":secret}),
            Self::Cancelled => json!({"status":"cancelled"}),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SecretRequest {
    #[serde(rename = "kind")]
    _kind: SecretKind,
    pid: u32,
    start_time: u64,
    command: String,
    purpose: String,
    timeout_secs: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum SecretKind {
    Secret,
}

impl SecretRequest {
    pub(super) fn is_valid(&self) -> bool {
        (1..=MAX_TIMEOUT_SECS).contains(&self.timeout_secs) && !self.command.is_empty() && !self.purpose.is_empty()
    }

    fn summary(&self, session_id: &JsString, root_ref: &JsString, dialog_id: &JsString) -> JsObject {
        let text = |value: &str| JsValue::String(value.into());
        JsObject::from([
            ("sessionId".into(), JsValue::String(session_id.clone())),
            ("rootRef".into(), JsValue::String(root_ref.clone())),
            ("dialogId".into(), JsValue::String(dialog_id.clone())),
            ("title".into(), text(&self.command)),
            (
                "createdAt".into(),
                JsValue::String(crate::cli::server_worker::now_iso()),
            ),
            (
                "broker".into(),
                JsValue::object([
                    (
                        "hostId",
                        JsValue::String(pi_coding_agent_base::server_wire::server_host_id()),
                    ),
                    ("command", text(&self.command)),
                    ("purpose", text(&self.purpose)),
                ]),
            ),
        ])
    }
}

/// Open prompts in the shape of a worker's secret dialogs, with the broker's own description.
pub(in crate::cli) fn broker_secret_prompts() -> Vec<JsObject> {
    let prompts = PROMPTS.lock().expect("secret prompts lock");
    prompts.values().map(|prompt| prompt.summary.clone()).collect()
}

/// Shows the prompt until an answer, the timeout or the broker's disconnect; `None` means no reply.
pub(super) async fn ask(stream: &mut UnixStream, request: SecretRequest, approver: &Approver) -> Option<Value> {
    let process = ProcessRequest {
        pid: request.pid,
        start_time: request.start_time,
    };
    let (session_id, root_ref) = match attested_session(process, approver, false).await {
        Ok(identity) => identity,
        Err(reply) => return Some(reply),
    };
    // Before a value can arrive: a crash of this process must not write it to a core dump.
    if let Err(error) = rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable) {
        eprintln!("pi server: secret prompt refused: cannot disable process dumps: {error}");
        return Some(json!({"status":"error"}));
    }
    let Ok(id) = pi_ai::utils::random_uuid::random_uuid() else {
        eprintln!("pi server: secret prompt id: no randomness");
        return Some(json!({"status":"error"}));
    };
    let dialog_id = JsString::from(format!("broker-secret-{id}"));
    let (answer, mut answered) = oneshot::channel();
    let summary = request.summary(&session_id, &root_ref, &dialog_id);
    PROMPTS
        .lock()
        .expect("secret prompts lock")
        .insert(dialog_id.clone(), Prompt { summary, answer });
    (approver.publish)();
    let mut byte = [0];
    let reply = tokio::select! {
        answer = &mut answered => Some(answer.map_or_else(|_| json!({"status":"error"}), Answer::reply)),
        () = tokio::time::sleep(Duration::from_secs(request.timeout_secs)) => Some(json!({"status":"timeout"})),
        _ = stream.read(&mut byte) => None,
    };
    PROMPTS.lock().expect("secret prompts lock").shift_remove(&dialog_id);
    (approver.publish)();
    reply
}

/// Handles `answer_secret_prompt`. Only the user may answer; the response has no value.
pub(in crate::cli) fn handle_answer_secret_prompt(context: &CommandContext<'_>) {
    if context.client.lock().expect("client lock").peer != ClientPeer::User {
        context.fail("not_allowed", "Only the user can answer a secret prompt");
        return;
    }
    let Some((dialog_id, answer)) = read_answer(context.frame) else {
        context.fail(
            "invalid_request",
            "dialogId and a nonempty value or cancelled are required",
        );
        return;
    };
    let prompt = PROMPTS.lock().expect("secret prompts lock").shift_remove(dialog_id);
    if prompt.is_some_and(|prompt| prompt.answer.send(answer).is_ok()) {
        context.respond(JsValue::Object(JsObject::new()));
    } else {
        context.fail("already_resolved", "The secret prompt is no longer open");
    }
}

fn read_answer(frame: &JsObject) -> Option<(&JsString, Answer)> {
    let dialog_id = frame.get("dialogId")?.as_string()?;
    if frame.get("cancelled") == Some(&JsValue::Bool(true)) {
        return Some((dialog_id, Answer::Cancelled));
    }
    let secret = frame.get("value")?.as_string()?.to_utf8().ok()?;
    (1..=MAX_SECRET_BYTES)
        .contains(&secret.len())
        .then(|| (dialog_id, Answer::Secret(secret.to_string())))
}
