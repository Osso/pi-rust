# Coding-agent CLI example re-pin deltas

Source transition: `4f9e6f8a4` → `258073c32`. The 15 example rows in the CLI lane were audited against their TypeScript diffs and the Rust modules below.

**UNVERIFIED-host:** TypeScript oracle tests for these examples were not run because this host has Node v26.13.0 and the oracle setup requires v26.11.1. Native tests are listed separately from that missing oracle proof.

| TypeScript source | Rust path | Re-pin disposition and proof |
| --- | --- | --- |
| `coding-agent/examples/extensions/custom-provider-anthropic/index.ts` | `crates/pi-coding-agent/examples/extensions/custom_provider_anthropic.rs`, `custom_provider_anthropic/{request,stream}.rs` | Added the `thinking`/`redacted_thinking` cache-control exclusion. Non-object streamed tool JSON now leaves the prior arguments unchanged and emits the normal delta/end events. `nonobject_tool_arguments_are_ignored_while_streaming` covers null, array, number, boolean, and string JSON values. |
| `coding-agent/examples/extensions/doom-overlay/doom-engine.ts` | `crates/pi-coding-agent/examples/extensions/doom_overlay/doom_engine.rs` | Source delta only narrows TypeScript types and guards; the Rust port uses typed values. Existing ABI/error tests cover reachable behavior. |
| `coding-agent/examples/extensions/doom-overlay/index.ts` | `crates/pi-coding-agent/examples/extensions/doom_overlay/index.rs` | Already-portable factory, loading, and overlay behavior matched the source delta. |
| `coding-agent/examples/extensions/handoff.ts` | `crates/pi-coding-agent/examples/extensions/handoff.rs` | Source type cleanup is already represented by the existing lossless native message helper; no missing runtime branch. |
| `coding-agent/examples/extensions/minimal-mode.ts` | `crates/pi-coding-agent/examples/extensions/minimal_mode.rs` | Read-call labels now use shared `formatReadLineRange` via `core::tools::render_utils::format_read_line_range`. `read_line_range_uses_shared_formatter_for_numeric_strings` checks the visible `:2-4` label. |
| `coding-agent/examples/extensions/modal-editor.ts` | `crates/pi-coding-agent/examples/extensions/modal_editor.rs` | Type-only source change; current native key and render branches already match. |
| `coding-agent/examples/extensions/overlay-qa-tests.ts` | `crates/pi-coding-agent/examples/extensions/overlay_qa_tests.rs` and `overlay_qa_tests/` | Type-only source change; typed Rust QA commands and records already cover reachable behavior. |
| `coding-agent/examples/extensions/overlay-test.ts` | `crates/pi-coding-agent/examples/extensions/overlay_test.rs` | Type-only source change; typed Rust overlay inputs already cover reachable behavior. |
| `coding-agent/examples/extensions/qna.ts` | `crates/pi-coding-agent/examples/extensions/qna.rs` | Existing native command and UI behavior matches the source delta. |
| `coding-agent/examples/extensions/rainbow-editor.ts` | `crates/pi-coding-agent/examples/extensions/rainbow_editor.rs` | Type-only source change; existing native timer and render behavior is unchanged. |
| `coding-agent/examples/extensions/subagent/index.ts` | `crates/pi-coding-agent/examples/extensions/subagent/{index,render}.rs` | Read labels use the shared formatter; JSONL non-object values are ignored; abort now sends SIGKILL after five seconds if the child remains live. Native tests cover numeric-string labels, non-object JSONL events, and a real SIGTERM-ignoring child with reaping proof. |
| `coding-agent/examples/extensions/tool-override.ts` | `crates/pi-coding-agent/examples/extensions/tool_override.rs` | Type-only source change; typed native tool arguments already cover reachable behavior. |
| `coding-agent/examples/extensions/truncated-tool.ts` | `crates/pi-coding-agent/examples/extensions/truncated_tool.rs` | Type-only source change; native process and truncation behavior is unchanged. |
| `coding-agent/examples/extensions/working-indicator.ts` | `crates/pi-coding-agent/examples/extensions/working_indicator.rs` | Source assertion narrowing has no runtime counterpart in Rust. |
| `coding-agent/examples/rpc-extension-ui.ts` | `crates/pi-coding-agent/examples/rpc_extension_ui.rs` | Type-only source change; typed native RPC UI inputs already enforce the relevant shapes. |

Detailed module proofs remain in the linked per-module traceability documents and coverage rows. These audit notes do not replace their existing behavior maps.
