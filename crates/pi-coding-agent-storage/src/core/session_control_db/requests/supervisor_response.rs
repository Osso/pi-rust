//! `SupervisorResponse`: the tagged response kinds and their lossless JSON (de)serialization, including question answers.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorResponse {
    Approve {
        reason: JsString,
    },
    Reject {
        reason: JsString,
    },
    Complete {
        reason: JsString,
    },
    Continue {
        instructions: JsString,
        reason: JsString,
    },
    Pause {
        reason: JsString,
    },
    Wait {
        reason: JsString,
    },
    Set {
        objective: JsString,
        reason: JsString,
    },
    Advisory {
        answer: JsString,
    },
    Answer {
        answers: IndexMap<JsString, SupervisorQuestionAnswer>,
        answered_by: Option<QuestionAnswerSource>,
        revised_at: Option<JsString>,
    },
    Escalate {
        reason: JsString,
    },
    Error {
        reason: JsString,
    },
}

type QuestionAnswerResponseFields = (
    IndexMap<JsString, SupervisorQuestionAnswer>,
    Option<QuestionAnswerSource>,
    Option<JsString>,
);

fn parse_question_answer_response<E: serde::de::Error>(value: &JsValue) -> Result<QuestionAnswerResponseFields, E> {
    let answers = js_json::from_value(
        value
            .get("answers")
            .ok_or_else(|| serde::de::Error::custom("expected supervisor response object answers"))?,
    )
    .map_err(serde::de::Error::custom)?;
    let answered_by = match value.get("answeredBy") {
        None => None,
        Some(JsValue::String(source)) => {
            let source = source.to_utf8().map_err(serde::de::Error::custom)?;
            Some(match source.as_str() {
                "supervisor" => QuestionAnswerSource::Supervisor,
                "user" => QuestionAnswerSource::User,
                "local" => QuestionAnswerSource::Local,
                _ => return Err(serde::de::Error::custom("unknown question answer source")),
            })
        }
        Some(_) => {
            return Err(serde::de::Error::custom(
                "expected supervisor response string answeredBy",
            ));
        }
    };
    let revised_at = match value.get("revisedAt") {
        None => None,
        Some(JsValue::String(timestamp)) => Some(timestamp.clone()),
        Some(_) => {
            return Err(serde::de::Error::custom(
                "expected supervisor response string revisedAt",
            ));
        }
    };
    Ok((answers, answered_by, revised_at))
}

impl<'de> Deserialize<'de> for SupervisorResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let text = |key: &str| {
            value
                .get(key)
                .and_then(JsValue::as_string)
                .cloned()
                .ok_or_else(|| serde::de::Error::custom(format!("expected supervisor response string {key}")))
        };
        let kind = text("kind")?.to_utf8().map_err(serde::de::Error::custom)?;
        Ok(match kind.as_str() {
            "approve" => Self::Approve {
                reason: text("reason")?,
            },
            "reject" => Self::Reject {
                reason: text("reason")?,
            },
            "complete" => Self::Complete {
                reason: text("reason")?,
            },
            "continue" => Self::Continue {
                instructions: text("instructions")?,
                reason: text("reason")?,
            },
            "pause" => Self::Pause {
                reason: text("reason")?,
            },
            "wait" => Self::Wait {
                reason: text("reason")?,
            },
            "set" => Self::Set {
                objective: text("objective")?,
                reason: text("reason")?,
            },
            "advisory" => Self::Advisory {
                answer: text("answer")?,
            },
            "answer" => {
                let (answers, answered_by, revised_at) = parse_question_answer_response(&value)?;
                Self::Answer {
                    answers,
                    answered_by,
                    revised_at,
                }
            }
            "escalate" => Self::Escalate {
                reason: text("reason")?,
            },
            "error" => Self::Error {
                reason: text("reason")?,
            },
            _ => return Err(serde::de::Error::custom("unknown supervisor response kind")),
        })
    }
}

fn question_answers_value(
    answers: &IndexMap<JsString, SupervisorQuestionAnswer>,
) -> Result<JsValue, serde_json::Error> {
    let mut values = JsObject::new();
    for (question, answer) in answers {
        values.insert(question.clone(), js_json::to_value(answer)?);
    }
    Ok(JsValue::Object(values))
}

fn question_answer_map_from_object(
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> Result<IndexMap<JsString, SupervisorQuestionAnswer>, ControlDbError> {
    answers
        .iter()
        .map(|(question, value)| {
            let answer = value
                .as_string()
                .cloned()
                .ok_or_else(|| ControlDbError::new(js_format!("Expected string answer for question {}", question)))?;
            Ok((
                question.clone(),
                SupervisorQuestionAnswer {
                    answer,
                    reason: JsString::default(),
                    images: images
                        .iter()
                        .filter(|image| &image.question == question)
                        .cloned()
                        .collect(),
                },
            ))
        })
        .collect()
}

pub(super) fn question_answer_response_json(
    answers: &JsObject,
    images: &[QuestionAnswerImage],
    answered_by: QuestionAnswerSource,
    revised_at: Option<JsString>,
) -> Result<JsString, ControlDbError> {
    let response = SupervisorResponse::Answer {
        answers: question_answer_map_from_object(answers, images)?,
        answered_by: Some(answered_by),
        revised_at,
    };
    let value = js_json::to_value(&response).map_err(|error| ControlDbError::new(error.to_string()))?;
    Ok(js_json::stringify_lossless(&value).into())
}

impl Serialize for SupervisorResponse {
    /// Serializes in the declared key order for each decision branch.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(None)?;
        match self {
            Self::Approve { reason } => {
                map.serialize_entry("kind", "approve")?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Reject { reason } => {
                map.serialize_entry("kind", "reject")?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Complete { reason } => {
                map.serialize_entry("kind", "complete")?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Continue { instructions, reason } => {
                map.serialize_entry("instructions", instructions)?;
                map.serialize_entry("kind", "continue")?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Pause { reason } => {
                map.serialize_entry("kind", "pause")?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Wait { reason } => {
                map.serialize_entry("kind", "wait")?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Set { objective, reason } => {
                map.serialize_entry("kind", "set")?;
                map.serialize_entry("objective", objective)?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Advisory { answer } => {
                map.serialize_entry("answer", answer)?;
                map.serialize_entry("kind", "advisory")?;
            }
            Self::Answer {
                answers,
                answered_by,
                revised_at,
            } => {
                map.serialize_entry("kind", "answer")?;
                let answer_values = question_answers_value(answers).map_err(serde::ser::Error::custom)?;
                map.serialize_entry("answers", &answer_values)?;
                if let Some(answered_by) = answered_by {
                    map.serialize_entry("answeredBy", answered_by)?;
                }
                if let Some(revised_at) = revised_at {
                    map.serialize_entry("revisedAt", revised_at)?;
                }
            }
            Self::Escalate { reason } => {
                map.serialize_entry("kind", "escalate")?;
                map.serialize_entry("reason", reason)?;
            }
            Self::Error { reason } => {
                map.serialize_entry("kind", "error")?;
                map.serialize_entry("reason", reason)?;
            }
        }
        map.end()
    }
}

impl SupervisorResponse {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Approve { .. } => "approve",
            Self::Reject { .. } => "reject",
            Self::Complete { .. } => "complete",
            Self::Continue { .. } => "continue",
            Self::Pause { .. } => "pause",
            Self::Wait { .. } => "wait",
            Self::Set { .. } => "set",
            Self::Advisory { .. } => "advisory",
            Self::Answer { .. } => "answer",
            Self::Escalate { .. } => "escalate",
            Self::Error { .. } => "error",
        }
    }
}
