//! The stored requests of the user for the managed project of this process. pi server selects the
//! project and holds the tracker access. Contract: `docs/specs/user-requests.md`.

use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// The socket name beside the other project sockets of pi server.
pub const SOCKET: &str = "requests.sock";
/// The directory of these sockets in a project sandbox.
pub const SANDBOX_DIR: &str = "/opt/pi-project/models";
/// Longer than the server's own limit, so that its error arrives.
const REPLY_LIMIT: Duration = Duration::from_secs(45);
const REMINDER_LIMIT: Duration = Duration::from_secs(10);
const REMINDER_REQUESTS: usize = 5;
const REMINDER_EVIDENCE_CHARS: usize = 200;

/// Sends one request line and returns the `result` of the reply line.
pub async fn call(path: &Path, frame: &Value) -> Result<Value, String> {
    let reply = tokio::time::timeout(REPLY_LIMIT, exchange(path, frame))
        .await
        .map_err(|_| "pi server did not answer".to_owned())?
        .map_err(|error| format!("{}: {error}", path.display()))?;
    match reply["error"].as_str() {
        Some(error) => Err(error.to_owned()),
        None => Ok(reply["result"].clone()),
    }
}

async fn exchange(path: &Path, frame: &Value) -> io::Result<Value> {
    let mut stream = UnixStream::connect(path).await?;
    stream.write_all(format!("{frame}\n").as_bytes()).await?;
    let mut line = String::new();
    if BufReader::new(&mut stream).read_line(&mut line).await? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    serde_json::from_str(&line).map_err(io::Error::other)
}

pub fn is_open(request: &Value) -> bool {
    !matches!(request["fulfillment"].as_str(), Some("fulfilled" | "dropped"))
}

/// The date of the user's first words. The tracker stores no other time.
pub fn first_date(request: &Value) -> Option<&str> {
    let text = request["description"].as_str()?;
    text.char_indices()
        .filter_map(|(start, _)| text.get(start..start + 10))
        .find(|part| {
            part.bytes().enumerate().all(|(index, byte)| match index {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            })
        })
}

/// One line: ID, state, date of the first words, project and title.
pub fn summary_line(request: &Value) -> String {
    let text = |key: &str| request[key].as_str().unwrap_or("?").replace('\n', " ");
    format!(
        "{} [{}, {}, {}] {}",
        text("id"),
        text("fulfillment"),
        first_date(request).unwrap_or("no date"),
        text("project"),
        text("title")
    )
}

/// The open requests for the model, or `None` when nothing is open.
pub async fn reminder(path: &Path) -> Option<String> {
    let listed = tokio::time::timeout(REMINDER_LIMIT, call(path, &json!({"action":"list"})))
        .await
        .unwrap_or_else(|_| Err("no answer in time".to_owned()));
    match listed {
        Ok(requests) => reminder_text(requests.as_array().map_or(&[][..], Vec::as_slice)),
        Err(error) => Some(format!(
            "<open-requests>\nThe stored requests of the user could not be read: {error}\n</open-requests>"
        )),
    }
}

fn reminder_text(requests: &[Value]) -> Option<String> {
    let mut open: Vec<&Value> = requests.iter().filter(|request| is_open(request)).collect();
    if open.is_empty() {
        return None;
    }
    // A request without a date comes last.
    open.sort_by_key(|request| first_date(request).map_or((true, ""), |date| (false, date)));
    let shown = open.iter().take(REMINDER_REQUESTS).map(|request| {
        let evidence = request["evidence"].as_str().unwrap_or_default().replace('\n', " ");
        let evidence: String = evidence.chars().take(REMINDER_EVIDENCE_CHARS).collect();
        format!("- {}\n  {evidence}", summary_line(request))
    });
    Some(format!(
        "<open-requests>\n\
         The user asked for these things in this project and they are not done: {} open, the oldest {} are shown.\n\
         {}\n\
         When you choose your next work, take one of these before work that he did not ask for, unless it waits for him, a release or a date. \
         Merged or built is not done: a request is done when it works where he uses it. Update its state then.\n\
         All open ones: pi server requests list. One in full: pi server requests show <ID>.\n\
         </open-requests>",
        open.len(),
        open.len().min(REMINDER_REQUESTS),
        shown.collect::<Vec<_>>().join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str, state: &str, words: &str) -> Value {
        json!({"id":id,"project":"alpha","title":"Title","description":words,"fulfillment":state,"evidence":"Missing: x"})
    }

    #[test]
    fn the_reminder_shows_the_oldest_open_requests_first() {
        let mut requests: Vec<Value> = (1..=6)
            .rev()
            .map(|day| request(&format!("req-{day}"), "partial", &format!("2026-12-0{day}: \"é\"")))
            .collect();
        requests.push(request("req-undated", "missing", "no date"));
        requests.push(request("req-done", "fulfilled", "2026-01-01: \"old\""));
        requests.push(request("req-dropped", "dropped", "2026-01-01: \"old\""));
        let text = reminder_text(&requests).unwrap();
        assert!(text.contains("7 open, the oldest 5 are shown"), "{text}");
        let shown: Vec<&str> = text.lines().filter(|line| line.starts_with("- ")).collect();
        assert_eq!(shown.len(), 5);
        assert_eq!(shown[0], "- req-1 [partial, 2026-12-01, alpha] Title");
        assert!(shown[4].starts_with("- req-5 "));
        assert!(text.contains("Missing: x"));
    }

    #[test]
    fn no_open_request_gives_no_reminder() {
        assert_eq!(reminder_text(&[request("req-1", "fulfilled", "")]), None);
    }

    #[tokio::test]
    async fn an_unreachable_server_is_named_in_the_reminder() {
        let text = reminder(Path::new("/nonexistent/requests.sock")).await.unwrap();
        assert!(text.contains("could not be read: /nonexistent/requests.sock"), "{text}");
    }
}
