# Native Claude bridge — work in progress

Source: frozen pin `258073c32c31095f6c887f64585f3820893aa130`, `packages/coding-agent/extensions/claude-bridge/src/`. Requirements: [native bridge spec](../../specs/claude-bridge-native.md).

Proof logs below predate the Ask removal and do not prove the updated Rust tree; rerun the focused bridge suite before claiming current status.

| Feature | Current coverage | Proof |
|---|---|---|
| Config merge / startup marker | Nested override; unknown properties and UTF-16 retained; malformed config not overwritten | Native behavioral tests |
| Model catalog | Anthropic projection, source filtering/order, zero cost, context gates | Native behavioral tests with Opus 5.5 and Haiku 5.5 |
| Native identity | Hidden factory, package settings discovery, provider/models registered during activation | Actual settings/packages/resource-loader test |
| Streaming | Text, thinking, tool arguments, partial usage, tool boundary and result errors | Native wire-frame tests |
| CLI / MCP | Local child, initialize, stream-json, tools/list, ID-paired tools/call; Pi read round trip | Offline fake executable through registered provider |
| Prompt capture | Exact/inherited capture projection; recency/reachable captures; portable context/custom/append/skills; explicit unresolved/unsafe failures; approved user-rules mapping; before_agent_start/agent_start/turn_start hooks | Native inheritance test and exact rules-present/rules-absent test |
| Transcript conversion | Provider tool names; tool IDs; text/images/thinking; parallel-result hoisting past steers and empty aborted turns | Native tests and frozen TS provider fixture |
| Session import | Provider imports prior history into cc-session-io-shaped records and supplies `--resume`; lossless JSONL and recorded Pi associations; prefix/attachment helpers | Fake executable rejects missing resume/history; frozen writer fields and TS reader round trip; parallel-result/prefix/file-attachment tests |
| Session lifecycle / accounts / usage / summaries | Still in progress; lifecycle rewrite/shutdown hooks, account and summary integration remain | No completion claim |

Prompt checkpoint: RED `/tmp/claude-bridge-red-prompt.log`; 18 targeted tests GREEN `/tmp/claude-bridge-prompt-integrated.log`; the exact rules-present/rules-absent text is asserted by `claude_bridge_prompt_exact_rules_present_and_absent`. The provider uses projected captures, not the raw harness prompt.

Conversion checkpoint: RED `/tmp/claude-bridge-red-conversion.log`; native GREEN `/tmp/claude-bridge-green-conversion.log`; pinned provider-fixture proof `/tmp/claude-bridge-conversion-fixtures.log`. `fixtures/session-oracle.mjs` consumes a byte-identical temporary copy of pinned `convert.ts` with `cc-session-io@0.4.0`; a temporary `skills.ts` shim supplies only the exact `MCP_TOOL_PREFIX` constant. **VERIFIED:** frozen `pi-agent-core/dist/index.js` is absent (`ERR_MODULE_NOT_FOUND`), so this oracle does not execute skill rendering. Conversion does not exercise skill rendering. Remove this shim when the frozen workspace package is built for oracle runs. Deterministic clock/UUID/random values freeze persisted records. Fixture `session-oracle.json` is provider-only and generated offline from source pin `258073c32c31095f6c887f64585f3820893aa130`. Workspace all-target check, strict changed-crate clippy, and fmt check passed in `/tmp/claude-bridge-conversion-{check,clippy}.log`. Imported-record bidirectional proof now compares native records to this frozen writer fixture and reads native JSONL with the unmodified test-only cc-session-io snapshot (`fixtures/cc-session-io.mjs`, with its MIT license). Generated UUIDs, timestamps and slug are normalized only for comparison; record content, field order and parent links remain checked.

Mechanical core API additions: readonly `ExtensionApi::cwd()` and discovered `extension_path()` accessors, for project config and package-relative executable lookup. No loader-resolution implementation is duplicated.

Proof ledger (local artifacts):

- Foundation `4266e8c9a`: targeted RED/GREEN in `/tmp/claude-bridge-red-models-2.log`, `/tmp/claude-bridge-red-config.log`, `/tmp/claude-bridge-green-foundation.log`; workspace all-target check and strict extension-crate clippy passed in `/tmp/claude-bridge-foundation-{check,clippy}.log`. Later additions invalidate their integration scope.
- Provider checkpoint: native decoder RED `/tmp/claude-bridge-red-stream.log`; registration RED `/tmp/claude-bridge-red-registration.log`; full fake-process RED `/tmp/claude-bridge-red-process.log`; 10 tests GREEN `/tmp/claude-bridge-process-green-3.log`. Workspace check `/tmp/claude-bridge-provider-check.log` passed; clippy found one redundant `Ok(...?)`, fixed before commit. These proofs cover only the rows above, not full source parity.

Approved source discrepancy (user decision 2026-10-25): forward `rulesContent` as `<user_rules>` at the source custom-sections position. See the [spec](../../specs/claude-bridge-native.md).

## UTF-8 decoding sweep (2026-10-26)

| Frozen source pin (258073c32) | Native sites / contract | Proof |
|---|---|---|
| `account-profiles.ts:74,123`; `index.ts:159` | `read_credentials`, `freshest`, `read_active_profile`: read UTF-8 with replacement; copying credentials writes the decoded text just like TS | `account_profiles::utf8_tests::{credentials_replace_invalid_utf8_in_values_and_copy_bytes,active_profile_replaces_invalid_utf8,freshest_ignores_a_nonmatching_invalid_utf8_marker}` |
| `auth-trace.ts:98,112` | Descriptor credentials and active marker decode with replacement, not unreadable state | `auth_trace::utf8_tests::{credential_trace_replaces_invalid_utf8,profile_trace_replaces_invalid_utf8_marker}` |
| `native-prefix.ts:258` | Recorded session association JSON replaces invalid bytes without dropping the association | `sessions::utf8_tests::association_replaces_invalid_utf8` |
| `cc-session-io` frozen `jsonl.ts` reader | Session records survive invalid UTF-8; following records still load | `session_records::utf8_tests::session_records_replace_invalid_utf8_bidirectionally`: unmodified frozen reader on malformed bytes and native-written JSONL |
| `session-verify.ts:18` | Post-write verification reads with replacement, retains matching session/count | `session_verify::utf8_tests::verification_replaces_invalid_utf8` |

RED logs: `/tmp/utf8-bridge-red.log` (eight failures at the exact read boundaries); `/tmp/utf8-bridge-copy-red.log` (decoded credential copy bytes). GREEN: `/tmp/utf8-bridge-green.log`. Existing malformed-JSON, permissions and I/O paths are unchanged.

Delta audit 2026-11-29: session-verify warnings give debug-log guidance only, no upstream issue-tracker link (d22454ad5). Proof: `warning_message_gives_debug_log_guidance_without_an_issue_tracker_link`.

Delta audit 2026-11-29: provider account selection rejects an account whose credential file holds no usable login (no reset time) and serves the next account, logging the frozen debug line (3464428b0). Proof: `claude_bridge_selection_skips_an_account_whose_login_was_cleared`.

Bug hunt 2026-11-29: stream output and usage clock use integer `Date.now()` milliseconds.

At `0da55c1d3`, `claude-usage.ts::createUsageRuntime` defaults to `globalThis.fetch`.
Rust's `UsageRuntime::default` uses the [shared request-time dispatcher](http-dispatcher.md#bundled-extension-requests)
for usage reports and subscription capacity checks.
