//! Frozen Codex quota fallback helpers.

pub use pi_ai::compat::is_quota_exhaustion_error;

pub const CODEX_FALLBACK_PROVIDERS: [(&str, [&str; 2]); 3] = [
    ("openai-codex", ["openai-codex-gc", "openai-codex-team"]),
    ("openai-codex-gc", ["openai-codex", "openai-codex-team"]),
    ("openai-codex-team", ["openai-codex", "openai-codex-gc"]),
];
