use super::*;
use pi_ai::request::SimpleStreamOptions;

#[tokio::test]
async fn nonobject_tool_arguments_are_ignored_while_streaming() {
    for partial_json in ["null", "[]", "42", "true", "\"scalar\""] {
        let input = json!({"events":[
            {"type":"content_block_start","index":7,"content_block":{"type":"tool_use","id":"c","name":"Read","input":{}}},
            {"type":"content_block_delta","index":7,"delta":{"type":"input_json_delta","partial_json":partial_json}},
            {"type":"content_block_stop","index":7},
            {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{}}
        ]});
        let (provider, _) = provider(&input, Arc::new(Mutex::new(vec![]))).await;
        let mut stream = stream_fixture(
            &provider,
            provider.models.as_ref().unwrap()[0].clone(),
            serde_json::from_value(json!({"messages":[]})).unwrap(),
            SimpleStreamOptions::default(),
        );
        let mut events = vec![];
        while let Some(event) = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .expect("nonobject input must not strand the stream")
        {
            events.push(serde_json::to_value(event.unwrap()).unwrap());
        }
        assert_eq!(
            events
                .iter()
                .map(|event| event["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["start", "toolcall_start", "toolcall_delta", "toolcall_end", "done"],
            "{partial_json}: {events:?}"
        );
        assert_eq!(events[2]["delta"], partial_json);
        assert_eq!(events[3]["toolCall"]["arguments"], json!({}));
        assert!(events[3]["toolCall"].get("partialJson").is_none());
        assert_eq!(
            serde_json::to_value(stream.result().await.unwrap()).unwrap(),
            events[4]["message"]
        );
    }
}
