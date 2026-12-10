//! Known-provider detection behind the chat-completions compat defaults.

use crate::types::{MaxTokensField, ThinkingFormat};

/// Known providers matched by a model's provider name or base URL.
/// A provider name and URL can match different providers at the same time.
pub(super) struct ChatProviderFlags {
    zai: bool,
    together: bool,
    moonshot: bool,
    pub(super) router: bool,
    workers: bool,
    gateway: bool,
    nvidia: bool,
    ant: bool,
    pub(super) deepseek: bool,
    grok: bool,
    chutes: bool,
    other_nonstandard: bool,
}

impl ChatProviderFlags {
    pub(super) fn detect(provider_is: &impl Fn(&str) -> bool, host_contains: &impl Fn(&str) -> bool) -> Self {
        let matches = |names: &[&str], hosts: &[&str]| {
            names.iter().any(|name| provider_is(name)) || hosts.iter().any(|host| host_contains(host))
        };
        Self {
            zai: matches(&["zai", "zai-coding-cn"], &["api.z.ai", "open.bigmodel.cn"]),
            together: matches(&["together"], &["api.together.ai", "api.together.xyz"]),
            moonshot: matches(&["moonshotai", "moonshotai-cn"], &["api.moonshot."]),
            router: matches(&["openrouter"], &["openrouter.ai"]),
            workers: matches(&["cloudflare-workers-ai"], &["api.cloudflare.com"]),
            gateway: matches(&["cloudflare-ai-gateway"], &["gateway.ai.cloudflare.com"]),
            nvidia: matches(&["nvidia"], &["integrate.api.nvidia.com"]),
            ant: matches(&["ant-ling"], &["api.ant-ling.com"]),
            deepseek: matches(&["deepseek"], &["deepseek.com"]),
            grok: matches(&["xai"], &["api.x.ai"]),
            chutes: host_contains("chutes.ai"),
            // Only the URL marks DeepSeek non-standard; the provider name alone does not.
            other_nonstandard: matches(
                &["cerebras", "opencode"],
                &["cerebras.ai", "opencode.ai", "deepseek.com"],
            ),
        }
    }

    pub(super) fn nonstandard(&self) -> bool {
        [
            self.other_nonstandard,
            self.chutes,
            self.grok,
            self.together,
            self.zai,
            self.moonshot,
            self.workers,
            self.gateway,
            self.nvidia,
            self.ant,
        ]
        .contains(&true)
    }

    pub(super) fn supports_reasoning_effort(&self) -> bool {
        ![
            self.grok,
            self.zai,
            self.moonshot,
            self.together,
            self.gateway,
            self.nvidia,
            self.ant,
        ]
        .contains(&true)
    }

    pub(super) fn supports_strict_mode(&self) -> bool {
        ![self.moonshot, self.together, self.gateway, self.nvidia].contains(&true)
    }

    pub(super) fn supports_long_cache_retention(&self) -> bool {
        ![self.together, self.workers, self.gateway, self.nvidia, self.ant].contains(&true)
    }

    pub(super) fn max_tokens_field(&self) -> MaxTokensField {
        if [
            self.chutes,
            self.moonshot,
            self.gateway,
            self.together,
            self.nvidia,
            self.ant,
        ]
        .contains(&true)
        {
            MaxTokensField::MaxTokens
        } else {
            MaxTokensField::MaxCompletionTokens
        }
    }

    pub(super) fn thinking_format(&self, together_reasoning_only: bool) -> ThinkingFormat {
        [
            (self.deepseek, ThinkingFormat::Deepseek),
            (self.zai, ThinkingFormat::Zai),
            (self.together && !together_reasoning_only, ThinkingFormat::Together),
            (self.ant, ThinkingFormat::AntLing),
            (self.router, ThinkingFormat::Openrouter),
        ]
        .into_iter()
        .find_map(|(matches, format)| matches.then_some(format))
        .unwrap_or(ThinkingFormat::Openai)
    }
}
