//! `pi server requests`: the user's stored requests of this managed project or linked host.

use std::path::{Path, PathBuf};

use pi_coding_agent_extensions::user_requests::{SANDBOX_DIR, SOCKET, call, is_open, summary_line};
use pi_js_compat::js_json::JsString;
use serde_json::{Map, Value, json};

const USAGE: &str = "Usage: pi server requests <command>
  list [--all]              Open requests of this project, one per line; --all adds the done ones
  show <ID>                 One request in full, as JSON
  create --title <TEXT> --words <TEXT> [--project <NAME>] [--state <STATE>] [--evidence <TEXT>]
                            Store a request; --words has his exact words with the date
  update <ID> [--state <STATE>] [--evidence <TEXT>] [--add-words <TEXT>]
                            --evidence replaces the old text; --add-words appends his later words
States: not_checked, partial, fulfilled, missing, dropped";

/// An option of the command and its field in the request to pi server.
type OptionField = (&'static str, &'static str);
const CREATE_OPTIONS: [OptionField; 5] = [
    ("--title", "title"),
    ("--words", "description"),
    ("--project", "project"),
    ("--state", "fulfillment"),
    ("--evidence", "evidence"),
];
const UPDATE_OPTIONS: [OptionField; 3] = [
    ("--state", "fulfillment"),
    ("--evidence", "evidence"),
    ("--add-words", "add_words"),
];

/// Runs `pi server requests …`; `None` for other server arguments.
pub(super) async fn run(args: &[String]) -> Option<Result<(), JsString>> {
    let args = args.strip_prefix(&["server".to_owned(), "requests".to_owned()])?;
    let output = match socket_path() {
        Ok(socket) => answer(args, &socket).await,
        Err(error) => Err(error),
    };
    Some(
        output
            .map(|text| crate::main_runner::write_stdout(format!("{text}\n")))
            .map_err(JsString::from),
    )
}

fn socket_path() -> Result<PathBuf, String> {
    if crate::config::is_project_worker() {
        return Ok(Path::new(SANDBOX_DIR).join(SOCKET));
    }
    pi_coding_agent_base::server_wire::socket_path()
        .map(|path| path.with_file_name("project-models").join(SOCKET))
        .map_err(|error| error.to_string())
}

async fn answer(args: &[String], socket: &Path) -> Result<String, String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args.iter().any(|arg| matches!(*arg, "--help" | "-h")) {
        return Ok(USAGE.to_owned());
    }
    match args.as_slice() {
        ["list"] => Ok(lines(&list(socket).await?, is_open)),
        ["list", "--all"] => Ok(lines(&list(socket).await?, |_| true)),
        ["show", id] => list(socket)
            .await?
            .iter()
            .find(|request| request["id"] == **id)
            .map(pretty)
            .ok_or_else(|| format!("No request {id} in this project")),
        ["create", options @ ..] => {
            let frame = parse_options(options, &CREATE_OPTIONS)?;
            if !frame.contains_key("title") || !frame.contains_key("description") {
                return Err(format!("--title and --words are required\n{USAGE}"));
            }
            send_change(socket, "create", frame).await
        }
        ["update", id, options @ ..] if !id.starts_with("--") => {
            let mut frame = parse_options(options, &UPDATE_OPTIONS)?;
            if frame.is_empty() {
                return Err(format!("Nothing to change\n{USAGE}"));
            }
            frame.insert("id".into(), (*id).into());
            send_change(socket, "update", frame).await
        }
        _ => Err(USAGE.to_owned()),
    }
}

async fn send_change(socket: &Path, action: &str, mut frame: Map<String, Value>) -> Result<String, String> {
    frame.insert("action".into(), action.into());
    call(socket, &Value::Object(frame))
        .await
        .map(|request| pretty(&request))
}

async fn list(socket: &Path) -> Result<Vec<Value>, String> {
    match call(socket, &json!({"action":"list"})).await? {
        Value::Array(requests) => Ok(requests),
        _ => Err("pi server did not return a list".to_owned()),
    }
}

fn lines(requests: &[Value], shown: impl Fn(&Value) -> bool) -> String {
    let lines: Vec<_> = requests
        .iter()
        .filter(|request| shown(request))
        .map(summary_line)
        .collect();
    if lines.is_empty() {
        return "No requests".to_owned();
    }
    lines.join("\n")
}

fn pretty(request: &Value) -> String {
    format!("{request:#}")
}

fn parse_options(options: &[&str], names: &[OptionField]) -> Result<Map<String, Value>, String> {
    let mut frame = Map::new();
    for pair in options.chunks(2) {
        let [flag, value] = pair else {
            return Err(format!("{} needs a value\n{USAGE}", pair[0]));
        };
        let (_, field) = names
            .iter()
            .find(|(name, _)| name == flag)
            .ok_or_else(|| format!("Unknown option {flag}\n{USAGE}"))?;
        frame.insert((*field).to_owned(), (*value).into());
    }
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn refused(args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        answer(&args, Path::new("/nonexistent")).await.unwrap_err()
    }

    #[tokio::test]
    async fn wrong_arguments_are_refused_before_the_server_is_asked() {
        assert!(
            refused(&["create", "--title", "t"])
                .await
                .starts_with("--title and --words are required")
        );
        assert!(refused(&["update", "req-1"]).await.starts_with("Nothing to change"));
        assert!(
            refused(&["update", "req-1", "--project", "x"])
                .await
                .starts_with("Unknown option --project")
        );
        assert!(
            refused(&["update", "req-1", "--state"])
                .await
                .starts_with("--state needs a value")
        );
        assert!(refused(&["remove"]).await.starts_with("Usage: pi server requests"));
        assert!(refused(&["list"]).await.starts_with("/nonexistent: "));
    }
}
