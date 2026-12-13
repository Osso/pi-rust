use super::*;

/// `type` discriminator of an extension UI request line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionUiRequestTag {
    #[default]
    #[serde(rename = "extension_ui_request")]
    ExtensionUiRequest,
}

/// Extension UI request payload, tagged by `method`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RpcExtensionUiRequestPayload {
    Select {
        title: JsString,
        options: Vec<JsString>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "pi_js_compat::number::serialize_option"
        )]
        timeout: Option<f64>,
    },
    Confirm {
        title: JsString,
        message: JsString,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "pi_js_compat::number::serialize_option"
        )]
        timeout: Option<f64>,
    },
    Input {
        title: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<JsString>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "pi_js_compat::number::serialize_option"
        )]
        timeout: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<bool>,
    },
    Editor {
        title: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefill: Option<JsString>,
    },
    Questions {
        questions: Vec<ExtensionUiQuestion>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocking: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<JsString>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review: Option<ExtensionUiQuestionReview>,
    },
    Notify {
        message: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notify_type: Option<NotifyType>,
    },
    SetStatus {
        status_key: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status_text: Option<JsString>,
    },
    SetWidget {
        widget_key: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        widget_lines: Option<Vec<JsString>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        widget_placement: Option<WidgetPlacement>,
    },
    SetTitle {
        title: JsString,
    },
    #[serde(rename = "set_editor_text")]
    SetEditorText {
        text: JsString,
    },
}

/// An extension UI request line (`RpcExtensionUIRequest`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcExtensionUiRequest {
    #[serde(rename = "type")]
    pub kind: ExtensionUiRequestTag,
    pub id: JsString,
    #[serde(flatten)]
    pub payload: RpcExtensionUiRequestPayload,
}

impl<'de> Deserialize<'de> for RpcExtensionUiRequestPayload {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        decode_ui_request_payload(&value).map_err(serde::de::Error::custom)
    }
}

impl<'de> Deserialize<'de> for RpcExtensionUiRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        Ok(Self {
            kind: command_field(&value, "type").map_err(serde::de::Error::custom)?,
            id: command_field(&value, "id").map_err(serde::de::Error::custom)?,
            payload: decode_ui_request_payload(&value).map_err(serde::de::Error::custom)?,
        })
    }
}

fn decode_ui_request_payload(value: &JsValue) -> Result<RpcExtensionUiRequestPayload, String> {
    use RpcExtensionUiRequestPayload as Payload;
    let method: String = command_field(value, "method")?;
    Ok(match method.as_str() {
        "select" => Payload::Select {
            title: command_field(value, "title")?,
            options: command_field(value, "options")?,
            timeout: optional_command_field(value, "timeout")?,
        },
        "confirm" => Payload::Confirm {
            title: command_field(value, "title")?,
            message: command_field(value, "message")?,
            timeout: optional_command_field(value, "timeout")?,
        },
        "input" => Payload::Input {
            title: command_field(value, "title")?,
            placeholder: optional_command_field(value, "placeholder")?,
            timeout: optional_command_field(value, "timeout")?,
            secret: optional_command_field(value, "secret")?,
        },
        "editor" => Payload::Editor {
            title: command_field(value, "title")?,
            prefill: optional_command_field(value, "prefill")?,
        },
        _ => return decode_ui_display_request(&method, value),
    })
}

fn decode_ui_display_request(method: &str, value: &JsValue) -> Result<RpcExtensionUiRequestPayload, String> {
    use RpcExtensionUiRequestPayload as Payload;
    Ok(match method {
        "questions" => return decode_questions_request(value),
        "notify" => Payload::Notify {
            message: command_field(value, "message")?,
            notify_type: optional_command_field(value, "notifyType")?,
        },
        "setStatus" => Payload::SetStatus {
            status_key: command_field(value, "statusKey")?,
            status_text: optional_command_field(value, "statusText")?,
        },
        "setWidget" => Payload::SetWidget {
            widget_key: command_field(value, "widgetKey")?,
            widget_lines: optional_command_field(value, "widgetLines")?,
            widget_placement: optional_command_field(value, "widgetPlacement")?,
        },
        "setTitle" => Payload::SetTitle {
            title: command_field(value, "title")?,
        },
        "set_editor_text" => Payload::SetEditorText {
            text: command_field(value, "text")?,
        },
        _ => return Err(format!("unknown UI request method `{method}`")),
    })
}

fn decode_questions_request(value: &JsValue) -> Result<RpcExtensionUiRequestPayload, String> {
    Ok(RpcExtensionUiRequestPayload::Questions {
        questions: command_field(value, "questions")?,
        blocking: optional_command_field(value, "blocking")?,
        tool_call_id: optional_command_field(value, "toolCallId")?,
        review: optional_command_field(value, "review")?,
    })
}

/// `type` discriminator of an extension UI response line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionUiResponseTag {
    #[default]
    #[serde(rename = "extension_ui_response")]
    ExtensionUiResponse,
}

/// Extension UI response payload: exactly one of `value`, `confirmed`, `cancelled`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum RpcExtensionUiResponsePayload {
    Value {
        value: JsString,
    },
    Confirmed {
        confirmed: bool,
    },
    Answers {
        #[serde(serialize_with = "pi_js_compat::js_json::serialize_object")]
        answers: JsObject,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<crate::core::session_control_db::QuestionAnswerImage>,
    },
    Cancelled {
        #[serde(serialize_with = "serialize_cancelled")]
        cancelled: bool,
    },
}

fn serialize_cancelled<S: serde::Serializer>(cancelled: &bool, serializer: S) -> Result<S::Ok, S::Error> {
    if !cancelled {
        return Err(serde::ser::Error::custom("cancelled must be true"));
    }
    serializer.serialize_bool(true)
}

/// A client answer to an extension UI request (`RpcExtensionUIResponse`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcExtensionUiResponse {
    #[serde(rename = "type")]
    pub kind: ExtensionUiResponseTag,
    pub id: JsString,
    #[serde(flatten)]
    pub payload: RpcExtensionUiResponsePayload,
}

// Like commands, decode the raw tree so a lone unit in `value` reaches JsString intact; the
// variants are tried in the untagged declaration order.
impl<'de> Deserialize<'de> for RpcExtensionUiResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        decode_ui_response(&value).map_err(serde::de::Error::custom)
    }
}

fn decode_ui_response(value: &JsValue) -> Result<RpcExtensionUiResponse, String> {
    use RpcExtensionUiResponsePayload as Payload;
    let payload = if let Ok(answer) = command_field::<JsString>(value, "value") {
        Payload::Value { value: answer }
    } else if let Ok(confirmed) = command_field::<bool>(value, "confirmed") {
        Payload::Confirmed { confirmed }
    } else if let Ok(answers) = command_field::<JsObject>(value, "answers") {
        let images = optional_command_field(value, "images")?.unwrap_or_default();
        Payload::Answers { answers, images }
    } else if command_field::<bool>(value, "cancelled") == Ok(true) {
        Payload::Cancelled { cancelled: true }
    } else {
        return Err("data did not match any variant of untagged enum RpcExtensionUiResponsePayload".into());
    };
    Ok(RpcExtensionUiResponse {
        kind: command_field(value, "type")?,
        id: command_field(value, "id")?,
        payload,
    })
}
