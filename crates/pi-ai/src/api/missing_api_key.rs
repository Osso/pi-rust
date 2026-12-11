//! The error a provider request fails with when no API key resolved for it. Clients
//! recognise it as a missing login (RPC `loginRequired`), so the text has one builder
//! and its reader lives beside it.

const PREFIX: &str = "No API key for provider: ";

/// `No API key for provider: {provider}`.
pub fn missing_api_key_message(provider: &str) -> String {
    format!("{PREFIX}{provider}")
}

/// The provider named by a [`missing_api_key_message`], if `message` is one.
pub fn missing_api_key_provider(message: &str) -> Option<&str> {
    message
        .strip_prefix(PREFIX)
        .filter(|provider| !provider.is_empty() && !provider.contains(char::is_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reader_returns_the_provider_the_builder_named() {
        assert_eq!(
            missing_api_key_provider(&missing_api_key_message("authp")),
            Some("authp")
        );
        assert_eq!(
            missing_api_key_provider(&missing_api_key_message("vertex.eu")),
            Some("vertex.eu")
        );
        assert_eq!(missing_api_key_provider("No API key for provider: "), None);
        assert_eq!(missing_api_key_provider("No API key for provider: a (retry 2)"), None);
        assert_eq!(missing_api_key_provider("HTTP 401: Unauthorized"), None);
    }
}
