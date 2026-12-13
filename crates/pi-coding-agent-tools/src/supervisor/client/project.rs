//! One decision per connection. Dropping the stream cancels a pending review.
use super::{RequestSupervisorDecisionInput, SupervisorResponse, cancelled, timeout_duration, wait_for_cancellation};
use pi_js_compat::{
    js_json::{self, JsValue},
    node_error::NativeNodeError,
};
use std::path::Path;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

const MAX_FRAME: usize = 8 * 1024 * 1024;

fn error(source: impl std::fmt::Display) -> NativeNodeError {
    NativeNodeError::new("Error", format!("Project Supervisor: {source}"))
}

async fn exchange(
    socket: &Path,
    input: &RequestSupervisorDecisionInput,
) -> Result<SupervisorResponse, NativeNodeError> {
    let request = pi_js_compat::js_json!({
        "kind": input.kind,
        "payload": JsValue::Object(input.payload.clone()),
        "senderSessionId": input.sender_session_id.clone(),
        "senderAgentId": input.sender_agent_id.clone(),
        "timeoutMs": input.timeout_ms,
    });
    let mut frame = js_json::stringify_lossless(&request);
    frame.push('\n');
    if frame.len() > MAX_FRAME {
        return Err(error("request exceeds 8 MiB"));
    }
    let mut stream = UnixStream::connect(socket).await.map_err(error)?;
    stream.write_all(frame.as_bytes()).await.map_err(error)?;
    let mut reply = String::new();
    BufReader::new(stream.take(MAX_FRAME as u64))
        .read_line(&mut reply)
        .await
        .map_err(error)?;
    if !reply.ends_with('\n') {
        return Err(error("incomplete reply"));
    }
    let value = js_json::parse_lossless(&reply).map_err(error)?;
    js_json::from_value(&value).map_err(error)
}

pub(super) async fn request_via_socket(
    socket: &Path,
    input: &RequestSupervisorDecisionInput,
) -> Result<SupervisorResponse, NativeNodeError> {
    tokio::select! {
        biased;
        _ = wait_for_cancellation(input.signal.as_ref()) => Ok(cancelled()),
        result = tokio::time::timeout(timeout_duration(input.timeout_ms), exchange(socket, input)) => result.map_err(error)?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session_control_db::SupervisorRequestKind;
    use pi_js_compat::abort::AbortController;
    use tokio::net::UnixListener;

    async fn round_trip(reply: Option<&str>) -> Result<SupervisorResponse, NativeNodeError> {
        let path = std::env::temp_dir().join(format!("sup-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let cancel = AbortController::new();
        let input = RequestSupervisorDecisionInput {
            control_db_path: "unused".into(),
            kind: SupervisorRequestKind::GoalIdleReview,
            payload: Default::default(),
            project_id: "not sent".into(),
            sender_session_id: "files".into(),
            sender_agent_id: None,
            timeout_ms: 3000.0,
            signal: Some(cancel.signal()),
        };
        let host = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut socket).read_line(&mut line).await.unwrap();
            let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(
                frame,
                serde_json::json!({"kind":"goal_idle_review","payload":{},"senderSessionId":"files","senderAgentId":null,"timeoutMs":3000})
            );
            if let Some(text) = reply {
                socket.write_all(text.as_bytes()).await.unwrap();
            } else {
                cancel.abort(None);
                assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            }
        };
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(host, request_via_socket(&path, &input)).1
        })
        .await;
        std::fs::remove_file(path).unwrap();
        result.unwrap()
    }

    #[tokio::test]
    async fn project_reviews_receive_the_host_decision_and_disconnect_on_cancel() {
        let reply = round_trip(Some("{\"kind\":\"wait\",\"reason\":\"scheduled\"}\n"))
            .await
            .unwrap();
        assert!(matches!(reply,SupervisorResponse::Wait { reason, .. } if reason == "scheduled"));
        assert!(round_trip(Some("not json\n")).await.is_err());
        assert!(
            matches!(round_trip(None).await.unwrap(),SupervisorResponse::Error { reason } if reason == super::super::SUPERVISOR_REQUEST_CANCELLED_REASON)
        );
    }
}
