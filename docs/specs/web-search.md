# Web search tool

The bundled `web-search` extension registers the `web_search` tool. Every search goes to [Exa](https://exa.ai/docs), for every model (user decision 2026-12-22). Service comparison: KB `research/llm-web-search-services.md`.

## What it must do

- [x] Use Exa for Claude, GPT and Chat Completions sessions. Put no provider-hosted search tool in a request. A failed Exa call fails the tool call; there is no other search.
- [x] Ask for 5 sources with highlights. Return the title, URL and passages of each source below a header that marks them as untrusted web text. Start each passage line with `> ` and keep titles and URLs on one line, so page text cannot pose as the text around it.
- [x] Keep the whole result within the 10 KB that Pi shows to a model: the sources share the space for passages, a shortened source says so, and the header and every title and URL stay.
- [x] Trim the query; reject an empty query with `web_search query is required` before any request.
- [x] Give different errors for: key missing, key refused, query refused by content policy, credit used up, rate limit (with the wait time when Exa gives one), no answer within 30 s, Exa unavailable, request rejected. Do not repeat Exa's error text.
- [x] Retry only transport errors, 429 and 5xx: at most 3 attempts inside one 30 s deadline, with exponential backoff and jitter. Use `Retry-After` when Exa sends it; when that wait does not fit before the deadline, fail at once.
- [x] Read the API key only in the process that calls Exa, and send it only in the `Authorization` header. A pi server worker sends the query to its daemon (`web_search` worker request), so managed projects search without a copy of the key. A process without a daemon reads the key itself.
- [x] The tool needs no approval, as hosted search did not.
- [x] Sub-agents with a tool list, explore consultations and the Supervisor session keep `web_search`. A network-disabled session does not get it.
- [x] Claude Bridge offers this tool and does not enable Claude's own `WebSearch`.
- [x] Stored sessions with hosted searches still load and continue; see [transform-messages.md](transform-messages.md).

## How it works

The key file is `~/.local/state/maintenance/secrets/exa.key` of the user that runs pi server (owner-only, installed by Maintenance). `PI_EXA_ENDPOINT` (tests only) replaces `https://api.exa.ai`.

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/exa_search.rs` — Exa request, retries, errors and result text.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/web_search.rs` — tool definition; daemon or direct call.
- `crates/pi-coding-agent/src/cli/server_daemon/worker_requests.rs` — `search_web`, the daemon side.

## Tests asserting this spec

- `crates/pi-coding-agent-tools/src/core/exa_search/tests.rs` — request, result text, each error, retries, `Retry-After`, deadline, key not in errors.
- `crates/pi-coding-agent/tests/codex_hosted_tools/web_search.rs` — every model API, unchanged request payload, daemon route, abort, empty query.
- `crates/pi-coding-agent/tests/server_daemon/file_manager_pilot/web_search.rs` — real daemon with a managed and a host worker.
- `crates/pi-coding-agent/tests/agents_core_session_factories/` — `child_agent_tools_append_control_tools_in_order`, `an_explore_consultation_keeps_web_search_with_a_configured_tool_list`, `network_disabled_child_is_persisted_before_its_session_and_kept_on_reopen`.
- `claude_bridge_sdk_launch_matches_offline_sdk_captures` — Claude Bridge launch arguments.

## Out of scope

- Exa `/answer`, a second search service, and automated tests against the live service.
