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

#[tokio::test]
async fn duplicate_index_and_malformed_tool_json_keep_the_last_object() {
    let input = json!({"events":[
        {"type":"content_block_start","index":7,"content_block":{"type":"tool_use","id":"first","name":"Read","input":{}}},
        {"type":"content_block_start","index":7,"content_block":{"type":"tool_use","id":"second","name":"Read","input":{}}},
        {"type":"content_block_delta","index":7,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a\"}"}},
        {"type":"content_block_delta","index":7,"delta":{"type":"input_json_delta","partial_json":"!"}},
        {"type":"content_block_stop","index":7},
        {"type":"content_block_delta","index":7,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"b\"}"}},
        {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{}}
    ]});
    let actual = collect_stream(input).await;
    assert_eq!(actual[3]["contentIndex"], 0);
    assert_eq!(actual[4]["contentIndex"], 0);
    assert_eq!(actual[4]["partial"]["content"][0]["arguments"], json!({"path":"a"}));
    assert_eq!(actual[5]["type"], "toolcall_end");
    assert_eq!(
        actual[5]["toolCall"],
        json!({"type":"toolCall","id":"first","name":"Read","arguments":{"path":"a"}})
    );
    assert_eq!(actual[6]["contentIndex"], 1);
    let done = actual.last().unwrap();
    assert_eq!(done["type"], "done");
    assert_eq!(
        done["message"]["content"],
        json!([
            {"type":"toolCall","id":"first","name":"Read","arguments":{"path":"a"}},
            {"type":"toolCall","id":"second","name":"Read","arguments":{"path":"b"},"partialJson":"{\"path\":\"b\"}","index":7}
        ])
    );
}

#[tokio::test]
async fn stream_error_removes_indices_but_retains_partial_tool_json() {
    let result=collect_stream(json!({"streamError":"broken stream","events":[
        {"type":"content_block_start","index":17,"content_block":{"type":"tool_use","id":"first","name":"Read","input":{}}},
        {"type":"content_block_delta","index":17,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}
    ]})).await;
    let last = result.last().unwrap();
    assert_eq!(last["type"], "error");
    assert_eq!(last["error"]["errorMessage"], "broken stream");
    assert_eq!(
        last["error"]["content"],
        json!([{ "type":"toolCall","id":"first","name":"Read","arguments":{},"partialJson":"{\"path\":"}])
    );
}

async fn collect_stream(input: Value) -> Vec<Value> {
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
        .unwrap()
    {
        events.push(serde_json::to_value(event.unwrap()).unwrap());
    }
    events
}
