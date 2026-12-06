//! `AgentSessionError` and its conversions.

use super::*;

/// Failure surfaced by [`AgentSession`] operations.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSessionError {
    message: JsString,
    original: Option<Box<AgentSessionErrorSource>>,
}

#[derive(Debug, Clone, PartialEq)]
enum AgentSessionErrorSource {
    Native(pi_js_compat::node_error::NativeNodeError),
    Callback(pi_ai::request::CallbackError),
}

impl AgentSessionError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
            original: None,
        }
    }
    pub fn message(&self) -> &JsString {
        &self.message
    }
}
impl From<AgentSessionError> for pi_ai::request::CallbackError {
    fn from(error: AgentSessionError) -> Self {
        Self::from_error(error.message().clone(), error)
    }
}

impl From<AgentSessionError> for crate::core::extensions::types::HandlerError {
    fn from(error: AgentSessionError) -> Self {
        Self::from(pi_ai::request::CallbackError::from(error))
    }
}

impl std::fmt::Display for AgentSessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}

impl std::error::Error for AgentSessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.original.as_deref().map(|source| match source {
            AgentSessionErrorSource::Native(error) => error as &dyn std::error::Error,
            AgentSessionErrorSource::Callback(error) => error as &dyn std::error::Error,
        })
    }
}

impl From<pi_js_compat::node_error::NativeNodeError> for AgentSessionError {
    fn from(error: pi_js_compat::node_error::NativeNodeError) -> Self {
        Self {
            message: error.message.clone(),
            original: Some(Box::new(AgentSessionErrorSource::Native(error))),
        }
    }
}
impl From<pi_ai::request::CallbackError> for AgentSessionError {
    fn from(error: pi_ai::request::CallbackError) -> Self {
        Self {
            message: error.message.clone(),
            original: Some(Box::new(AgentSessionErrorSource::Callback(error))),
        }
    }
}
impl From<crate::config::ConfigError> for AgentSessionError {
    fn from(error: crate::config::ConfigError) -> Self {
        error.into_native_error().into()
    }
}
impl From<SessionManagerError> for AgentSessionError {
    fn from(error: SessionManagerError) -> Self {
        match error.native_error() {
            Some(native) => Self::from(native.clone()),
            None => Self::new(error.message()),
        }
    }
}

impl From<ControlDbError> for AgentSessionError {
    fn from(error: ControlDbError) -> Self {
        CallbackError::from(error).into()
    }
}

impl From<crate::core::multi_agent_store::MultiAgentStoreError> for AgentSessionError {
    fn from(error: crate::core::multi_agent_store::MultiAgentStoreError) -> Self {
        CallbackError::from_error(error.message.clone(), error).into()
    }
}

impl From<AgentError> for AgentSessionError {
    fn from(error: AgentError) -> Self {
        pi_ai::request::CallbackError::from_error(error.message().clone(), error).into()
    }
}

pub(super) fn error(message: impl Into<JsString>) -> AgentSessionError {
    AgentSessionError::new(message)
}
