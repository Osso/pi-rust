//! JSON schemas of the `send_agent_message` and `contact_parent` tools.

use serde_json::json as schema_json;

pub fn contact_parent_schema() -> serde_json::Value {
    schema_json!({
        "type": "object",
        "required": [
            "body"
        ],
        "properties": {
            "body": {
                "type": "string",
                "minLength": 1,
                "pattern": "\\S",
                "description": "Required nonblank message body, sent verbatim. Independent of assistant text or reasoning."
            },
            "fileRefs": {
                "type": "array",
                "items": file_reference_schema(),
                "description": "Optional file references to attach."
            },
            "threadId": {
                "type": "string",
                "description": "Optional thread identifier for conversation correlation."
            }
        },
        "additionalProperties": false
    })
}

fn file_reference_schema() -> serde_json::Value {
    schema_json!({
        "type": "object",
        "required": [
            "path"
        ],
        "properties": {
            "path": {
                "type": "string"
            },
            "label": {
                "type": "string"
            }
        }
    })
}

/// `contact_parent` fields followed by the target fields in schema order.
pub fn send_agent_message_schema() -> serde_json::Value {
    let mut schema = contact_parent_schema();
    schema["required"]
        .as_array_mut()
        .expect("contact_parent schema has a required array")
        .push("toAgentId".into());
    let properties = schema["properties"]
        .as_object_mut()
        .expect("contact_parent schema has properties");
    for (name, description) in [
        (
            "toAgentId",
            "Target agent ID, or 'main' when sending to another session's main thread.",
        ),
        (
            "toHost",
            "Target hostname or user@host federated address for a session on another host or user; requires toSessionId. Omit for local delivery.",
        ),
        (
            "toSessionId",
            "Optional target session ID for direct cross-session mailbox delivery.",
        ),
    ] {
        properties.insert(
            name.to_owned(),
            serde_json::json!({ "type": "string", "description": description }),
        );
    }
    schema
}
