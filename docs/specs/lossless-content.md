# Lossless shared message content (Q18)

Approved 2026-10-21: shared JS message text and arbitrary JSON properties retain exact UTF-16 as single authorities. Frozen source: `4f9e6f8a4`; [implementation and proof](../porting/traceability/lossless-content.md).

## What it must do

- [x] `TextContent.text` preserves lone surrogates through shared JSON serialization/deserialization.
- [x] `ToolResultMessage.details` preserves arbitrary nested UTF-16 strings/keys and distinguishes omission from explicit null.
- [x] `ProviderNativeContext.value` is a lossless JSON authority, including native request items passed through Responses APIs.
- [x] Pi-messages HTTP context and `OnPayload` replacements serialize unmatched units as escapes, matching Node `JSON.stringify`.
- [x] Explicit provider `sanitizeSurrogates` sites remove unmatched units, retaining valid pairs; no mutation of shared text precedes that boundary.
- [x] Shared Node UTF-8 boundary replaces unmatched units with U+FFFD only when encoding to streams, filesystem paths, process arguments or environment values.
- [x] Native environment names remain String; values remain JsString until the OS boundary. Lone-surrogate names are a typed exclusion, not a value-text exclusion. Invalid names never create or alias entries; Node first-NUL prefix aliasing is excluded by the approved runtime-oddity rule ([proof](../porting/traceability/process-env.md)). Human labels retain their separate UTF-16 authority.
- [x] User and thinking text use the same UTF-16 authority.
- [x] Core custom-message text uses the same UTF-16 authority; coding-agent consumers remain pending.
- [x] Plan-mode generated todo text retains split surrogate units through status/widgets, progress and execution/completion messages, JSONL persistence and restoration ([proof](../porting/traceability/example-plan-mode.md)).
- [x] Handoff and summary examples preserve existing raw message/compaction text and arbitrary tool-argument values while building conversation prompts ([handoff](../porting/traceability/example-handoff.md), [summary](../porting/traceability/example-summarize.md)).
- [x] Tool-call arguments and complete/partial JSON argument parsing use lossless object/value authorities.
- [x] Core `AgentTool` and coding extension/context definitions retain native UTF-16 label/description through provider context and definition conversion.
- [x] Human `Tool.description` preserves unmatched UTF-16 units through all nine chat API request bodies, whole-Tool serialization and token estimators; it is not opaque scalar metadata.
- [x] Anthropic SSE retains text/thinking and native UTF-16 JSON fragments through ordered block/delta/stop handling.
- [x] User classification (2026-10-21): “Approve scalar metadata gap” for opaque provider IDs/names, type/stop tags and signatures. Unpaired units must cause explicit errors, never replacement; arbitrary argument keys named `id`/`name`/`type` and human text/errors are not covered.
- [x] Input values, UTF-16 cursor positions, inside-pair edits and rendered lines must match frozen source (`pi-tui::suite_core raw_input::native_input_edits_paste_kill_yank_undo_and_submit_match_frozen_source`, 108 scenarios). User chose “Widen Input to UTF-16” (2026-10-21), not a representation gap.
- [x] Core execution/hook parameters use those same authorities; coding-agent tool wrappers remain pending.
- [x] Agent result text/details survive agent loop, JSONL append/reload and TS reread in both directions (`pi-agent-core` `lossless_agent`; `lossless_session::session_jsonl_retains_message_summary_and_custom_units_on_reload`; `lossless_session_manager_io::ts_file_load_lookup_tree_context_fork_and_write_remain_lossless` for TS-written and Rust-appended toolResult records).
- [x] Question relay, ask-questions, mailbox and session-name tools preserve arbitrary UTF-16 (`question_relay::relay_requests_validation_and_cancellation_match_frozen_whole_module`, `ask_questions_tool::panel_history_preserves_exact_colors_utf16_focus_render_requests_and_finished_state`, `lossless_coordination_format`, `lossless_runtime_mailbox`, `lossless_session::in_memory_session_name_keeps_units_after_source_normalization`).
- [x] Incoming control-message producer and claimed/delivered content use native UTF-16. SQLite TEXT encoding alone applies Node replacement; completion/failure transitions must not mutate the caller's text.
- [x] Coding tool caps preserve retained UTF-16 lines/prefixes; only the frozen Buffer suffix boundary decodes encoded bytes (`lossless_session::tool_truncation_keeps_units_until_the_source_utf8_suffix_boundary`, `lossless_tools::tool_spill_keeps_raw_tail_and_detail_keys_but_encodes_file_bytes_like_node`).

## How it works

- [Shared serde contract](js-json.md#shared-serde-q18-2026-10-21).
- [Boundary and proof mapping](../porting/traceability/lossless-content.md).

## Implementation inventory

- `crates/pi-js-compat/src/js_json.rs` — UTF-16 authorities, JSON serde and explicitly named external encoding boundary.
- `crates/pi-ai/src/types.rs` — shared text/tool-result fields and lossless union decoding.
- `crates/pi-ai/src/request.rs` — lossless payload callback authority.
- `crates/pi-ai/src/api/` — per-source provider sanitation and callback-to-HTTP JSON transport.
- `crates/pi-ai/src/utils/text.rs` — lossless content extraction.

## Tests asserting this spec

- `crates/pi-js-compat/tests/js_json_serde.rs`.
- `crates/pi-ai/tests/lossless_content.rs`.
- `crates/pi-ai/tests/tool_description.rs` — actual frozen request descriptions for all nine chat APIs.
- `crates/pi-ai/tests/tool_metadata.rs` — whole-Tool JSON, Faux and context estimates including unmatched description units.
- `crates/pi-agent-core/tests/lossless_agent.rs`.
- `crates/pi-coding-agent/tests/lossless_session.rs`, `lossless_tools.rs` and `lossless_session_manager_io.rs`.
- `crates/pi-coding-agent/tests/lossless_incoming_content.rs` — native DTO/producer/claim and real SQLite/frozen source boundary.
- `oracle/lossless-content-oracle.ts` — frozen sanitizer plus Node JSON/string-unit inspection.

## Known gaps (current cycle)

- [x] Downstream compilation, persisted JSONL proof and session-name runtime integration: the workspace compiles warning-free under clippy, and all `lossless_session`/`lossless_tools` tests pass in the full suite (`a6ed076b1`).
- [x] Raw UI text survives component rendering/composition to the actual terminal write: `Component::render` returns `Vec<JsString>`, `ProcessTerminal` encodes only at `write_all` ([TUI raw UTF-16](../porting/traceability/tui-raw-utf16.md); `raw_text`, `raw_utils`, `raw_frame` frozen comparisons).
- [x] OpenRouter image captions, nonstream SDK JSON and image onPayload replacement preserve native UTF-16/JSON; default caption sanitation remains at the source request site. See [image API trace](../porting/traceability/openrouter-images.md).
- [x] Human provider errors keep UTF-16 downstream: `AssistantMessage.errorMessage` is a `JsString`. Lone-surrogate error/aborted/length explanations render like frozen (`differential_assistant_message::separate_thinking_slots_status_truthiness_and_raw_values_match_frozen`). TS-written and Rust-appended error/aborted turns persist and rebuild context like frozen (`lossless_session_manager_io::ts_file_load_lookup_tree_context_fork_and_write_remain_lossless`). Provider ingress is `pi-ai::lossless_provider_errors`. The runtime/bundled [lane checkpoints](../porting/traceability/lossless-content.md#merged-lane-checkpoints) are historical; the merged tree compiles and passes the full suite. Opaque scalar protocol metadata remains an approved gap with explicit rejection.

## Out of scope

Frozen source is immutable. No parallel raw/typed copies or lossy fallbacks are allowed. Ordinary serde formats cannot express lone-surrogate strings; raw JSON serde is required for lossless decoding.
