// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[path = "support/anthropic.rs"]
mod shared_anthropic;
#[path = "support/oauth.rs"]
mod shared_oauth;
#[path = "support/provider_normalize.rs"]
pub mod shared_provider_normalize;
use shared_oauth::recording_fetch as shared_recording_fetch;

#[path = "abort.rs"]
pub mod abort;
#[path = "anthropic_messages.rs"]
pub mod anthropic_messages;
#[path = "api_lazy.rs"]
pub mod api_lazy;
#[path = "auth.rs"]
pub mod auth;
#[path = "cloudflare.rs"]
pub mod cloudflare;
#[path = "device_code.rs"]
pub mod device_code;
#[path = "diagnostics.rs"]
pub mod diagnostics;
#[path = "differential_google_api.rs"]
pub mod differential_google_api;
#[path = "differential_openai_responses.rs"]
pub mod differential_openai_responses;
#[path = "env_api_keys.rs"]
pub mod env_api_keys;
#[path = "error_body.rs"]
pub mod error_body;
#[path = "estimate.rs"]
pub mod estimate;
#[path = "event_stream.rs"]
pub mod event_stream;
#[path = "simple_options.rs"]
pub mod simple_options;
