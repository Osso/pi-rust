use super::*;

/// Proxy event types: the server strips `partial` to reduce bandwidth.
#[derive(Debug, Clone)]
pub enum ProxyAssistantMessageEvent {
    Start,
    TextStart {
        content_index: usize,
    },
    TextDelta {
        content_index: usize,
        delta: JsString,
    },
    TextEnd {
        content_index: usize,
        content_signature: Option<String>,
    },
    ThinkingStart {
        content_index: usize,
    },
    ThinkingDelta {
        content_index: usize,
        delta: JsString,
    },
    ThinkingEnd {
        content_index: usize,
        content_signature: Option<String>,
    },
    ToolcallStart {
        content_index: usize,
        id: String,
        tool_name: String,
    },
    ToolcallDelta {
        content_index: usize,
        delta: JsString,
    },
    ToolcallEnd {
        content_index: usize,
    },
    Done {
        reason: DoneReason,
        usage: Usage,
    },
    Error {
        reason: ErrorReason,
        error_message: Option<JsString>,
        usage: Usage,
    },
    Unknown {
        kind: JsString,
    },
}

impl<'de> Deserialize<'de> for ProxyAssistantMessageEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        decode_proxy_event(&value).map_err(serde::de::Error::custom)
    }
}

fn proxy_field<T: serde::de::DeserializeOwned>(value: &JsValue, name: &'static str) -> Result<T, serde_json::Error> {
    let field = value
        .get(name)
        .ok_or_else(|| <serde_json::Error as serde::de::Error>::missing_field(name))?;
    pi_js_compat::js_json::from_value(field)
}

fn optional_proxy_field<T: serde::de::DeserializeOwned>(
    value: &JsValue,
    name: &'static str,
) -> Result<Option<T>, serde_json::Error> {
    value
        .get(name)
        .map(pi_js_compat::js_json::from_value)
        .transpose()
        .map(Option::flatten)
}

fn decode_content_index(value: Option<&JsValue>) -> Result<usize, serde_json::Error> {
    let index = value.and_then(JsValue::as_f64);
    match index {
        Some(index) if index.is_finite() && index >= 0.0 && index.fract() == 0.0 && index < f64::from(u32::MAX) => {
            Ok(index as usize)
        }
        _ => Err(<serde_json::Error as serde::de::Error>::custom(
            "Proxy protocol error: invalid contentIndex (expected a finite, non-negative array index)",
        )),
    }
}

pub(super) fn decode_proxy_event(value: &JsValue) -> Result<ProxyAssistantMessageEvent, serde_json::Error> {
    use ProxyAssistantMessageEvent as Event;
    let kind: JsString = proxy_field(value, "type")?;
    match kind.to_utf8().as_deref() {
        Ok("start") => Ok(Event::Start),
        Ok(kind @ ("text_start" | "text_delta" | "text_end")) => decode_proxy_text_event(value, kind),
        Ok(kind @ ("thinking_start" | "thinking_delta" | "thinking_end")) => decode_proxy_thinking_event(value, kind),
        Ok(kind @ ("toolcall_start" | "toolcall_delta" | "toolcall_end")) => decode_proxy_tool_event(value, kind),
        Ok("done") => Ok(Event::Done {
            reason: proxy_field(value, "reason")?,
            usage: proxy_field(value, "usage")?,
        }),
        Ok("error") => Ok(Event::Error {
            reason: proxy_field(value, "reason")?,
            error_message: optional_proxy_field(value, "errorMessage")?,
            usage: proxy_field(value, "usage")?,
        }),
        _ => Ok(Event::Unknown { kind }),
    }
}

fn decode_proxy_text_event(value: &JsValue, kind: &str) -> Result<ProxyAssistantMessageEvent, serde_json::Error> {
    use ProxyAssistantMessageEvent as Event;
    let index = || decode_content_index(value.get("contentIndex"));
    let delta = || proxy_field(value, "delta");
    let signature = || optional_proxy_field(value, "contentSignature");
    Ok(match kind {
        "text_start" => Event::TextStart {
            content_index: index()?,
        },
        "text_delta" => Event::TextDelta {
            content_index: index()?,
            delta: delta()?,
        },
        "text_end" => Event::TextEnd {
            content_index: index()?,
            content_signature: signature()?,
        },
        _ => unreachable!("text event"),
    })
}

fn decode_proxy_thinking_event(value: &JsValue, kind: &str) -> Result<ProxyAssistantMessageEvent, serde_json::Error> {
    use ProxyAssistantMessageEvent as Event;
    let index = || decode_content_index(value.get("contentIndex"));
    let delta = || proxy_field(value, "delta");
    let signature = || optional_proxy_field(value, "contentSignature");
    Ok(match kind {
        "thinking_start" => Event::ThinkingStart {
            content_index: index()?,
        },
        "thinking_delta" => Event::ThinkingDelta {
            content_index: index()?,
            delta: delta()?,
        },
        "thinking_end" => Event::ThinkingEnd {
            content_index: index()?,
            content_signature: signature()?,
        },
        _ => unreachable!("thinking event"),
    })
}

fn decode_proxy_tool_event(value: &JsValue, kind: &str) -> Result<ProxyAssistantMessageEvent, serde_json::Error> {
    use ProxyAssistantMessageEvent as Event;
    let index = || decode_content_index(value.get("contentIndex"));
    let delta = || proxy_field(value, "delta");
    Ok(match kind {
        "toolcall_start" => Event::ToolcallStart {
            content_index: index()?,
            id: proxy_field(value, "id")?,
            tool_name: proxy_field(value, "toolName")?,
        },
        "toolcall_delta" => Event::ToolcallDelta {
            content_index: index()?,
            delta: delta()?,
        },
        "toolcall_end" => Event::ToolcallEnd {
            content_index: index()?,
        },
        _ => unreachable!("tool event"),
    })
}
