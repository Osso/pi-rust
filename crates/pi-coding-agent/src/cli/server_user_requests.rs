//! The user's stored requests for managed projects, on `project-models/requests.sock`.
//!
//! Contract: `docs/specs/user-requests.md`. The peer UID selects the project, and this process runs
//! the tracker program: a sandbox gets no tracker token and no request of another project. A linked
//! server asks its hub, which selects the project by the host of the link.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pi_ai::request::BoxFuture;
use pi_coding_agent_extensions::lt_cli::{LtOutput, run_lt};
use pi_coding_agent_extensions::user_requests::SOCKET;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, parse_lossless, stringify_lossless};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;

use super::server_command::{CommandContext, ServerState};
use super::server_daemon::project_models::{Relay, bind_relay};
use super::server_hub_requests::HubRequest;
use super::server_worker::{project_of_uid, read_projects_mapping};

/// A linked server sends it to the hub; `request` holds the line of the client.
pub(super) const COMMAND: &str = "user_requests";
const FRAME_LIMIT: u64 = 256 * 1024;
const READ_LIMIT: Duration = Duration::from_secs(5);
const LT_LIMIT: Duration = Duration::from_secs(10);
const LT_READ_ATTEMPTS: u32 = 3;
/// `lt api`: the tracker gave no complete answer.
const LT_NO_ANSWER: i32 = 4;

/// Runs `lt` with arguments and an optional request body.
type Tracker = Arc<dyn Fn(Vec<String>, Option<String>) -> BoxFuture<'static, Result<LtOutput, String>> + Send + Sync>;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List,
    Create {
        /// Only for a sandbox with several tracker projects; the default is its own ID.
        project: Option<String>,
        title: String,
        description: String,
        fulfillment: Option<String>,
        evidence: Option<String>,
    },
    Update {
        id: String,
        fulfillment: Option<String>,
        evidence: Option<String>,
        add_words: Option<String>,
    },
}

/// The hub of a linked server; `None` on the hub itself and without a hub.
type Hub = Arc<dyn Fn() -> Option<HubRequest> + Send + Sync>;

fn lt_tracker() -> Tracker {
    Arc::new(|args, body| Box::pin(run_lt(args, body, LT_LIMIT)))
}

pub(super) fn launch(server_socket: &Path, state: &ServerState) -> Option<Relay> {
    let link = Arc::clone(&state.spoke_link);
    let hub: Hub = Arc::new(move || {
        let link = link.lock().expect("spoke link lock");
        link.as_ref().map(|link| link.hub_request())
    });
    match bind(&server_socket.with_file_name("project-models"), lt_tracker(), hub) {
        Ok(relay) => Some(relay),
        Err(error) => {
            eprintln!("pi server: user request socket unavailable: {error}");
            None
        }
    }
}

fn bind(dir: &Path, tracker: Tracker, hub: Hub) -> io::Result<Relay> {
    bind_relay(dir, SOCKET, |listener| tokio::spawn(serve(listener, tracker, hub)))
}

async fn serve(listener: UnixListener, tracker: Tracker, hub: Hub) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    clients.spawn(serve_client(stream, Arc::clone(&tracker), Arc::clone(&hub)));
                }
                Err(error) => {
                    eprintln!("pi server: user request accept failed: {error}");
                    return;
                }
            },
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

async fn serve_client(mut stream: UnixStream, tracker: Tracker, hub: Hub) {
    let result = async {
        let uid = rustix::net::sockopt::socket_peercred(&stream)?.uid.as_raw();
        let line = tokio::time::timeout(READ_LIMIT, read_line(&mut stream)).await??;
        let reply = match answer_peer(&tracker, &hub, uid, &line).await {
            Ok(result) => json!({ "result": result }),
            Err(error) => json!({ "error": error }),
        };
        stream.write_all(format!("{reply}\n").as_bytes()).await
    }
    .await;
    if let Err(error) = result {
        eprintln!("pi server: user request client: {error}");
    }
}

async fn read_line(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(stream)
        .take(FRAME_LIMIT)
        .read_until(b'\n', &mut line)
        .await?;
    Ok(line)
}

async fn answer_peer(tracker: &Tracker, hub: &Hub, uid: u32, line: &[u8]) -> Result<Value, String> {
    let request = serde_json::from_slice(line).map_err(invalid_request)?;
    if let Some(project) = managed_project(uid)? {
        return answer(tracker, &tracker_projects(project)?, request).await;
    }
    // Only the user of this server speaks for the host.
    match hub().filter(|_| uid == rustix::process::getuid().as_raw()) {
        Some(hub) => ask_hub(&hub, &request, line).await,
        None => Err("Only a managed project can use this command. On the host, use lt.".to_owned()),
    }
}

fn invalid_request(error: serde_json::Error) -> String {
    format!("Invalid request: {error}")
}

async fn ask_hub(hub: &HubRequest, request: &Request, line: &[u8]) -> Result<Value, String> {
    let line = String::from_utf8_lossy(line);
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String(COMMAND.into()));
    frame.insert("request".into(), JsValue::String(line.as_ref().into()));
    let reply = hub.request(frame).await;
    if reply.get("success") == Some(&JsValue::Bool(true)) {
        let result = reply.get("data").map(stringify_lossless).unwrap_or_default();
        return serde_json::from_str(&result).map_err(|error| format!("Invalid answer of the hub: {error}"));
    }
    let message = reply["error"]["message"].as_string().map(JsString::to_utf8_lossy);
    let error = message.unwrap_or_else(|| "The hub did not answer".to_owned());
    let lost = reply["error"]["code"].as_string() == Some(&JsString::from("machine_offline"));
    Err(if lost && !matches!(request, Request::List) {
        unknown_outcome(error)
    } else {
        error
    })
}

/// The hub side of [`ask_hub`]. `host` comes from the link, so a linked server cannot select another project.
pub(super) async fn answer_link(context: &CommandContext<'_>, host: &JsString) {
    let request = context.frame.get("request").and_then(JsValue::as_string);
    let request = request.map(JsString::to_utf8_lossy).unwrap_or_default();
    let answer = answer_host(&lt_tracker(), &host.to_utf8_lossy(), &request).await;
    match answer.and_then(|result| parse_lossless(result.to_string()).map_err(|error| error.to_string())) {
        Ok(result) => context.respond(result),
        Err(message) => context.fail("user_requests_failed", message),
    }
}

async fn answer_host(tracker: &Tracker, host: &str, request: &str) -> Result<Value, String> {
    let project = settings()?
        .tracker_hosts
        .remove(host)
        .ok_or_else(|| format!("The hub has no trackerHosts entry for {host}. With a tracker login, use lt."))?;
    let request = serde_json::from_str(request).map_err(invalid_request)?;
    answer(tracker, &tracker_projects(project)?, request).await
}

async fn answer(tracker: &Tracker, projects: &[String], request: Request) -> Result<Value, String> {
    match request {
        Request::List => list(tracker, projects).await.map(Value::Array),
        Request::Create {
            project,
            title,
            description,
            fulfillment,
            evidence,
        } => {
            let body = fields([
                ("project", Some(select_project(project, projects)?)),
                ("title", Some(title)),
                ("description", Some(description)),
                ("fulfillment", fulfillment),
                ("evidence", evidence),
            ]);
            write(tracker, "POST", "/requests", body).await
        }
        Request::Update {
            id,
            fulfillment,
            evidence,
            add_words,
        } => {
            require_own_request(tracker, projects, &id).await?;
            let body = fields([
                ("fulfillment", fulfillment),
                ("evidence", evidence),
                ("add_words", add_words),
            ]);
            write(tracker, "PATCH", &format!("/requests/{id}"), body).await
        }
    }
}

fn select_project(requested: Option<String>, projects: &[String]) -> Result<String, String> {
    let project = requested.unwrap_or_else(|| projects[0].clone());
    if !projects.contains(&project) {
        return Err(format!("Project {project} is not one of: {}", projects.join(", ")));
    }
    Ok(project)
}

/// The tracker does not compare the project of a changed request.
async fn require_own_request(tracker: &Tracker, projects: &[String], id: &str) -> Result<(), String> {
    let own = list(tracker, projects).await?;
    if !own.iter().any(|request| request["id"] == *id) {
        return Err(format!("No request {id} in: {}", projects.join(", ")));
    }
    Ok(())
}

/// `None` also on a host without managed projects, which has no mapping file.
fn managed_project(uid: u32) -> Result<Option<String>, String> {
    match read_projects_mapping() {
        Ok(mapping) => Ok(project_of_uid(&mapping, uid).map(str::to_owned)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Project mapping: {error}")),
    }
}

/// The project itself first, then the other tracker projects whose work it does.
fn tracker_projects(own: String) -> Result<Vec<String>, String> {
    let more = settings()?.tracker_projects.remove(&own).unwrap_or_default();
    Ok(std::iter::once(own).chain(more).collect())
}

/// The part of the global settings for this socket.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    /// `{"<managed project>": ["<tracker project>"]}`
    tracker_projects: HashMap<String, Vec<String>>,
    /// On the hub: `{"<host ID of a linked server>": "<project>"}`
    tracker_hosts: HashMap<String, String>,
}

fn settings() -> Result<Settings, String> {
    let agent_dir = crate::config::get_agent_dir().map_err(|error| error.to_string())?;
    let path = Path::new(&agent_dir.to_utf8_lossy()).join("settings.json");
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn fields<const N: usize>(entries: [(&str, Option<String>); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), Value::String(value?))))
        .collect()
}

async fn list(tracker: &Tracker, projects: &[String]) -> Result<Vec<Value>, String> {
    let mut requests = Vec::new();
    for project in projects {
        let found = read(tracker, &format!("/requests?project={project}")).await?;
        let Value::Array(found) = found else {
            return Err("The tracker did not return a list".to_owned());
        };
        // An older tracker ignores the filter and returns the requests of all projects.
        requests.extend(found.into_iter().filter(|request| request["project"] == **project));
    }
    Ok(requests)
}

async fn read(tracker: &Tracker, path: &str) -> Result<Value, String> {
    let mut attempt = 1;
    loop {
        let output = tracker(vec!["api".into(), "GET".into(), path.into()], None).await?;
        if output.exit_code != Some(LT_NO_ANSWER) || attempt == LT_READ_ATTEMPTS {
            return parse_output(&output);
        }
        tokio::time::sleep(Duration::from_millis(500) * attempt).await;
        attempt += 1;
    }
}

/// Never repeated: a lost answer does not show whether the tracker stored the change.
async fn write(tracker: &Tracker, method: &str, path: &str, body: Map<String, Value>) -> Result<Value, String> {
    let args = ["api", method, path, "--data", "-"].map(str::to_owned).to_vec();
    let output = tracker(args, Some(Value::Object(body).to_string()))
        .await
        .map_err(unknown_outcome)?;
    if output.exit_code == Some(LT_NO_ANSWER) {
        return Err(unknown_outcome(output.stderr));
    }
    parse_output(&output)
}

fn unknown_outcome(error: String) -> String {
    format!("{error}. It is not known if the change was stored: list the requests before you repeat it.")
}

fn parse_output(output: &LtOutput) -> Result<Value, String> {
    if output.exit_code != Some(0) {
        return Err(format!("lt exit {:?}: {}", output.exit_code, output.stderr));
    }
    serde_json::from_str(&output.stdout).map_err(|error| format!("Invalid tracker answer: {error}"))
}

#[cfg(test)]
mod tests;
