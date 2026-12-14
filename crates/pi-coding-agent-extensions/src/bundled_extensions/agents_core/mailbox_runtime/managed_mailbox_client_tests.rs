use super::*;
use crate::core::extensions::types::{BoxFuture, WorkerTransport};
use tokio::sync::mpsc::UnboundedReceiver;

struct Mailbox(Result<Value, JsString>);

impl WorkerTransport for Mailbox {
    fn request<'a>(&'a self, method: &'a str, payload: Value) -> BoxFuture<'a, Result<Value, JsString>> {
        assert_eq!(method, "mailbox_send");
        assert_eq!(payload, message());
        Box::pin(async { self.0.clone() })
    }

    fn subscribe(&self, _: JsString) -> UnboundedReceiver<Value> {
        panic!("mailbox does not subscribe")
    }

    fn unregister(&self, _: &JsString) {
        panic!("mailbox does not subscribe")
    }
}

fn message() -> Value {
    json!({"recipientSessionId":"sibling","body":"hello\r\nworld","threadId":"thread-1"})
}

#[tokio::test]
async fn managed_mailbox_client_sends_text_without_claiming_a_sender() {
    let rpc: WorkerRpc = Arc::new(Mailbox(Ok(Value::Null)));
    send(Some(&rpc), "sender".into(), message()).await.unwrap();
}

#[tokio::test]
async fn managed_mailbox_client_returns_server_error_verbatim() {
    let rpc: WorkerRpc = Arc::new(Mailbox(Err("unknown recipient".into())));
    let error = send(Some(&rpc), "sender".into(), message()).await.unwrap_err();
    assert_eq!(error, "unknown recipient");
}
