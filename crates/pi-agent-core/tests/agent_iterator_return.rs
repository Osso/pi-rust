use pi_ai::utils::event_stream::{StreamFailure, create_assistant_message_event_stream};
use std::sync::Arc;

#[tokio::test]
async fn iterator_return_carrier_is_optional_and_preserves_both_failure_channels() {
    let (_, mut stream) = create_assistant_message_event_stream();
    assert!(stream.return_iterator().unwrap().is_none());
    stream.set_iterator_return(Some(Arc::new(|| Err(StreamFailure::new("synchronous")))));
    assert_eq!(stream.return_iterator().err().unwrap().message(), "synchronous");
    stream.set_iterator_return(Some(Arc::new(|| {
        Ok(Box::pin(async { Err(StreamFailure::new("asynchronous")) }))
    })));
    assert_eq!(
        stream.return_iterator().unwrap().unwrap().await.unwrap_err().message(),
        "asynchronous"
    );
    stream.set_iterator_return(None);
    assert!(stream.return_iterator().unwrap().is_none());
}
