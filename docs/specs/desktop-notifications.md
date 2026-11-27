# Desktop notifications

Desktop notifications send user-visible messages through the host notifier. The pinned source is `packages/coding-agent/src/core/desktop-notification.ts`; see the [desktop-notification system wiki](../wiki/systems/desktop-notifications.md) for design details and [desktop-notification traceability](../porting/traceability/desktop-notification.md) for the Rust mapping.

## What it must do

- [x] Keep the original title when no session is available.
- [x] Prefix a trimmed session name and `: ` when a named session is available.
- [x] For an unnamed session, prefix the cwd basename and first eight session-ID characters.
- [x] Use the current runtime session for notifications without explicit session context.
- [x] Use explicit session context for ask-questions notifications, including SDK sessions.

## How it works

- [Desktop-notification system wiki](../wiki/systems/desktop-notifications.md)
- [Desktop-notification traceability](../porting/traceability/desktop-notification.md)

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/desktop_notification.rs` — notification data, title derivation, runtime session provider, and notifier process.
- `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs` — binds the current session provider to the runtime.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions.rs` — supplies explicit session context for question notifications.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — sends response-complete notifications through the runtime provider.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/runtime.rs` — sends multi-agent notifications through the runtime provider.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/desktop_notification.rs` — explicit session/title and no-session behavior at the notifier argv boundary.
- `crates/pi-coding-agent/tests/agent_session_runtime.rs::desktop_notification_provider_reads_the_live_runtime_session` — live rename and unnamed fallback through the runtime provider.
- `crates/pi-coding-agent/tests/ask_questions_tool.rs::ask_questions_notification_uses_explicit_sdk_session` — explicit SDK context without a runtime provider (run via `suite_tools`).

## Known gaps (current cycle)

None. Focused tests pass; see the traceability logs.

## Out of scope

- Dynamic JavaScript shape validation for notification handles; Rust uses typed handle traits.
