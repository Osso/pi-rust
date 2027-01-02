use pi_js_compat::js_json::JsString;

/// Controls how tool calls from one assistant message are executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionMode {
    Sequential,
    Parallel,
    /// Starts when the other calls of its batch have finished; the others still run in parallel.
    AfterBatch,
    /// The later calls of its batch start when it has ended; the earlier ones run in parallel.
    BeforeLater,
}

impl ToolExecutionMode {
    /// Returns the value as a string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::Parallel => "parallel",
            Self::AfterBatch => "after-batch",
            Self::BeforeLater => "before-later",
        }
    }
}

/// Controls how queued messages are drained at a queue point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueueMode {
    All,
    OneAtATime,
}

impl QueueMode {
    /// Returns the value as a string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::OneAtATime => "one-at-a-time",
        }
    }
}

/// Thinking/reasoning level for models that support it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
}

impl ThinkingLevel {
    /// Every level, lowest first.
    pub const ALL: [Self; 8] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
        Self::Ultra,
    ];

    /// Returns the value as a string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Ultra => "ultra",
        }
    }

    /// Parses a thinking level; any other text is `None`.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == value)
    }
}

/// Context supplied while an agent tool call is executing.
#[derive(Debug)]
pub struct AgentToolExecutionContext {
    pub started_at: f64,
    pub agent_id: Option<String>,
}

/// Result returned by a before-tool-call hook.
#[derive(Debug, Clone)]
pub struct BeforeToolCallResult {
    pub block: Option<bool>,
    pub reason: Option<JsString>,
}
