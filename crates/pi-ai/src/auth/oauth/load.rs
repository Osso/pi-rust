//! Statically linked OAuth flow loaders; no override registry.

use super::{anthropic::AnthropicOAuth, openai_codex::OpenAICodexOAuth};
use crate::auth::OAuthAuth;
use std::sync::Arc;

pub fn load_anthropic_oauth() -> Arc<dyn OAuthAuth> {
    Arc::new(AnthropicOAuth::new())
}

pub fn load_openai_codex_oauth() -> Arc<dyn OAuthAuth> {
    Arc::new(OpenAICodexOAuth::new())
}
