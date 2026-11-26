# Loop extension traceability

Source: `packages/coding-agent/extensions/loop/src/index.ts`, common pin `4f9e6f8a4`, re-pin `258073c32`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/loop/mod.rs`.

| Frozen symbol / branch | Rust | Proof |
|---|---|---|
| default command/tool metadata/schema, validation and notifications | `loop_extension`, `loop_tool_definition`, `execute_loop_tool`, `handle_loop_command` | existing `differential_loop_handlers` (14 cases), `bundled_commands::loop_*` |
| interval parse/default units/floor/minimum/Node maximum, format h/m/s/ms, command aliases | `parse_interval_ms`, `format_interval`, `parse_loop_command` | `loop::lossless_tests::interval_is_limited_to_node_timer_range`; max timer differential/behavior tests |
| start stops previous timer, generation increments, captures session id; start after shutdown throws | `LoopController::start`, `shutdown` | `suite_extensions::loop_runtime::loop_runtime_matches_frozen_deferral_generation_and_session_guards` replacement/shutdown cases |
| stop/status, timer lifecycle | `stop`, `status`, `spawn_interval` | behavioral timer tests plus runtime differential |
| interval current generation/session guard; ignore in-flight | `handle_interval` | runtime differential: repeated ticks, replaced loop, changed/restored session |
| busy or pending interval defers rather than injecting | `handle_interval` | runtime differential: busy/pending cases |
| `message_end` marks a matching loop prompt as started; `agent_settled` settles it after automatic retries and queued continuations, even when abort omits it from the event messages | registered `message_end` and `agent_settled` hooks, `handle_message_end`, `is_loop_prompt`, `handle_agent_settled`, `ActiveLoop.started` | runtime differential: explicit message-end, intermediate `agent_end`, and final settled event |
| deferred settled-event checks pending/in-flight, not idle | `handle_agent_settled` | runtime differential: busy-settled and pending-settled cases |
| custom loop message with generation/session details; visible, followUp, triggerTurn | `prepare_loop_prompt`, `send_loop_prompt` | full frozen message/options equality; existing native timer assertions updated to the frozen output contract |
| raw UTF-16 prompt in custom messages | native JsString/JsValue | raw-unit runtime differential; existing unit test |

The frozen runtime oracle calls the real default extension with controlled timers and explicit user-observable lifecycle events, without rewriting source. Native tests advance paused Tokio timers and use actual extension contexts/session managers. Eleven scenarios compare output after every operation and all emitted messages/options; prompt cases include repeated spaces, leading newlines, indentation, trailing whitespace, and lone UTF-16 units.

## Re-pin to `e731bb033` (2026-11-26)

**VERIFIED (frozen source diff + runtime differential):** `/loop` now settles an in-flight prompt on `agent_settled`, not `agent_end`, because `agent_end` runs before automatic retries and queued continuations. The Rust extension uses `on_agent_settled`; the runtime oracle sends intermediate `agent_end` events only for continuation and sends `agent_settled` at completion.

## Proof ledger

- RED `/tmp/bundled-loop-red.log`: prior Rust implementation emits repeated user messages, not the frozen guarded custom messages.
- Timer callback failures use the shared uncaught authority, not an alternate stderr-and-stop behavior.
- Re-pin at `6230c3990`: `suite_extensions::bundled_commands::loop_*` (9 tests), `suite_extensions::loop_runtime::loop_runtime_matches_frozen_deferral_generation_and_session_guards` (11 differential scenarios), and the interval-limit unit test pass; logs: `/tmp/pi-rust-repin2/ext-b/loop-*.log`.
- The runtime differential dispatches actual Rust `message_end` and `agent_settled` events through `ExtensionRunner`; an intermediate `agent_end` after continuation does not settle the loop prompt. The TS oracle simulates the same event order. It does not run a full headless process lifecycle.
- Remaining gap: platform-specific timer scheduling races and extreme numeric conversions outside the tested maximum are not reproduced. Ordinary timer, deferral, shutdown, whitespace, and aborted-turn behavior is mapped above.
- Common-pin GREEN at `770ac1955`: eight focused tests pass (`/tmp/bundled-loop-green.log`), including eight frozen runtime scenarios and 14 command/tool cases. The older registration oracle retained real timers after each case; it calls the registered shutdown handler and exposes `sendMessage`, removing its post-response TypeError without changing asserted results. Strict no-emit for the runtime oracle passed (`/tmp/bundled-loop-oracle-types.log`).
