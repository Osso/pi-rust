# Codex web search tool

The bundled `codex-web-search` extension registers the `web_search` tool. A search runs on the provider's hosted web search and returns a short summary with sources. [Traceability](../porting/traceability/codex-web-search.md).

## What it must do

- [x] For an OpenAI Responses or Codex Responses serving model, replace the client `web_search` function tool in the request payload with the hosted `{"type": "web_search", "external_web_access": true}` tool.
- [x] For an Anthropic Messages serving model, replace the client tool with `{"type": "web_search_20250305", "name": "web_search", "max_uses": 5}`.
- [x] Do not inject hosted search for a network-disabled session.
- [x] Trim the query; reject an empty query with `web_search query is required` before any request.
- [x] When the tool runs, search with the current model if it is an OpenAI Responses model. Otherwise use the configured default model, else the first model in `enabledModels`, that is an OpenAI Responses model and has credentials. Without one, fail with `web_search needs an OpenAI Responses model as defaultModel or in enabledModels`. 2026-12-11 (user report): a `proxy/muse-ember-1.1` (Chat Completions) session got `web_search requires an OpenAI Responses model` on every call.
- [x] Stop at the 180 s deadline with `OpenAI hosted web_search timed out after 180s`, and keep the caller's abort reason.

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_web_search/mod.rs` — tool definition, payload hooks, hosted request.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/hosted_request.rs` — `resolve_hosted_model`, shared with `image_gen`.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/codex_hosted_tools.rs` — `web_search_*` tests, including `web_search_from_a_chat_completions_model_uses_the_configured_default_responses_model` and `web_search_from_a_chat_completions_model_uses_the_first_enabled_responses_model`.

## Out of scope

- Live provider requests. Tests use the `run_search` seam.
- A separate search-API backend (Brave, Tavily, ...) for hosts with no Responses model. 2026-12-11 decision (Supervisor, applying the no-fallback rule): routing through a configured Responses model is enough. Service review: KB `research/llm-web-search-services.md`.
