# Desktop notifications

Pi sends Linux desktop notifications through `notify-send`. See the [desktop-notification system wiki](../wiki/systems/desktop-notifications.md).

## What it must do

- [x] Keep the original title when no session is available.
- [x] Prefix a trimmed session name and `: ` when a named session is available.
- [x] For an unnamed session, prefix the cwd basename and first eight session-ID characters.
- [x] Use the current runtime session for notifications without explicit session context.
- [x] Use explicit session context for `ask_questions` notifications, including SDK sessions. Apply the same preferences to inline and RPC question toasts. Suppression must not change answers.
- [x] Before each local question or TUI turn notification, read `$XDG_CONFIG_HOME/pi-desktop/notifications.json` (default `~/.config/pi-desktop/notifications.json`). A missing file uses defaults. The optional booleans `enabled`, `questions`, `completed`, and `errors` default to `true`. A false `enabled` or category flag suppresses the toast.
- [x] Ignore retrying `AgentEnd` events. Use `errors` if the final assistant stop reason is `Error`; otherwise use `completed`.
- [x] Omit the sound hint when `sound` is absent. For `false`, pass `--hint=boolean:suppress-sound:true`. For `true`, request `--hint=string:sound-name:message-new-instant`.

## How it works

- [Desktop-notification system wiki](../wiki/systems/desktop-notifications.md)
- [Desktop-notification traceability](../porting/traceability/desktop-notification.md)

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/desktop_notification.rs` — notification data, title derivation, runtime session provider, and notifier process.
- `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs` — binds the current session provider to the runtime.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions.rs` — supplies explicit session context for question notifications.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions/queue.rs` — notifies for both inline and RPC dialogs.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/event_display.rs` — classifies final turn notifications.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/runtime.rs` — sends multi-agent notifications through the runtime provider.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/desktop_notification.rs` — explicit session/title and no-session behavior at the notifier argv boundary.
- `crates/pi-coding-agent/tests/agent_session_runtime.rs::desktop_notification_provider_reads_the_live_runtime_session` — live rename and unnamed fallback through the runtime provider.
- `crates/pi-coding-agent/tests/ask_questions_tool/part_1.rs::ask_questions_notification_uses_explicit_sdk_session` — SDK session, RPC question preferences, hot reload, and sound arguments (`suite_tools`).
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests/activity_timers.rs::turn_notifications_reload_preferences_on_final_agent_end` — retry, completion, error, and master settings.

## Known gaps (current cycle)

None. Focused tests pass; see the traceability logs.

## Out of scope

- RPC turns do not send completion or error toasts. The local preferences do not control approval, grant, subagent, or background notifications.
- Dynamic JavaScript shape validation for notification handles; Rust uses typed handle traits.
