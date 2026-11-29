use pi_js_compat::js_json::JsString;

use crate::types::ProviderEnv;

/// Resolve a provider env value from scoped overrides, then the process environment.
///
/// TypeScript falls back to `/proc/self/environ` only inside Bun compiled binaries
/// whose `process.env` is empty; native Rust reads the process environment directly,
/// so that Bun-specific fallback has no Rust equivalent (see traceability).
pub fn get_provider_env_value(name: &str, env: Option<&ProviderEnv>) -> Option<JsString> {
    resolve_provider_env_value(name, env, pi_js_compat::process_env::get)
}

/// Testable form of [`get_provider_env_value`] with an injected process environment.
///
/// JavaScript uses `||`, so empty strings fall through to the next source.
/// Process environment values are already decoded OS strings.
pub fn resolve_provider_env_value(
    name: &str,
    env: Option<&ProviderEnv>,
    process_env: impl Fn(&str) -> Option<String>,
) -> Option<JsString> {
    let scoped = env
        .and_then(|env| env.get(name))
        .filter(|value| !value.is_empty())
        .cloned();
    scoped.or_else(|| process_env(name).filter(|value| !value.is_empty()).map(JsString::from))
}

/// Explicit cache retention, else `PI_CACHE_RETENTION=long`, else short.
pub(crate) fn resolve_cache_retention(
    cache_retention: Option<crate::types::CacheRetention>,
    env: Option<&ProviderEnv>,
) -> crate::types::CacheRetention {
    if let Some(cache_retention) = cache_retention {
        return cache_retention;
    }
    if get_provider_env_value("PI_CACHE_RETENTION", env).is_some_and(|value| value == "long") {
        return crate::types::CacheRetention::Long;
    }
    crate::types::CacheRetention::Short
}
