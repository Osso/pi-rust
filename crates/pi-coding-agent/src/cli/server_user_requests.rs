//! The user's stored requests for managed projects, on `project-models/requests.sock`.
//!
//! Contract: `docs/specs/user-requests.md`. The peer UID selects the project, and this process runs
//! the tracker program: a sandbox gets no tracker token and no request of another project.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pi_ai::request::BoxFuture;
use pi_coding_agent_extensions::lt_cli::{LtOutput, run_lt};
use pi_coding_agent_extensions::user_requests::SOCKET;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;

use super::server_daemon::project_models::{Relay, bind_relay};
use super::server_worker::{project_of_uid, read_projects_mapping};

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

pub(super) fn launch(server_socket: &Path) -> Option<Relay> {
    let tracker: Tracker = Arc::new(|args, body| Box::pin(run_lt(args, body, LT_LIMIT)));
    match bind(&server_socket.with_file_name("project-models"), tracker) {
        Ok(relay) => Some(relay),
        Err(error) => {
            eprintln!("pi server: user request socket unavailable: {error}");
            None
        }
    }
}

fn bind(dir: &Path, tracker: Tracker) -> io::Result<Relay> {
    bind_relay(dir, SOCKET, |listener| tokio::spawn(serve(listener, tracker)))
}

async fn serve(listener: UnixListener, tracker: Tracker) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    clients.spawn(serve_client(stream, Arc::clone(&tracker)));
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

async fn serve_client(mut stream: UnixStream, tracker: Tracker) {
    let result = async {
        let uid = rustix::net::sockopt::socket_peercred(&stream)?.uid.as_raw();
        let line = tokio::time::timeout(READ_LIMIT, read_line(&mut stream)).await??;
        let reply = match answer(&tracker, uid, &line).await {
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

async fn answer(tracker: &Tracker, uid: u32, line: &[u8]) -> Result<Value, String> {
    let projects = tracker_projects(uid)?;
    let request = serde_json::from_slice(line).map_err(|error| format!("Invalid request: {error}"))?;
    match request {
        Request::List => list(tracker, &projects).await.map(Value::Array),
        Request::Create {
            project,
            title,
            description,
            fulfillment,
            evidence,
        } => {
            let body = fields([
                ("project", Some(select_project(project, &projects)?)),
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
            require_own_request(tracker, &projects, &id).await?;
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

/// The peer's own project ID first, then the other tracker projects whose work it does.
fn tracker_projects(uid: u32) -> Result<Vec<String>, String> {
    let mapping = read_projects_mapping().map_err(|error| format!("Project mapping: {error}"))?;
    let own = project_of_uid(&mapping, uid)
        .ok_or("Only a managed project can use this command. On the host, use lt.")?
        .to_owned();
    let more = extra_tracker_projects()?.remove(&own).unwrap_or_default();
    Ok(std::iter::once(own).chain(more).collect())
}

/// `trackerProjects` in the global settings: `{"<managed project>": ["<tracker project>"]}`.
fn extra_tracker_projects() -> Result<HashMap<String, Vec<String>>, String> {
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Settings {
        tracker_projects: HashMap<String, Vec<String>>,
    }
    let agent_dir = crate::config::get_agent_dir().map_err(|error| error.to_string())?;
    let path = Path::new(&agent_dir.to_utf8_lossy()).join("settings.json");
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Settings>(&bytes)
            .map(|settings| settings.tracker_projects)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(HashMap::new()),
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
