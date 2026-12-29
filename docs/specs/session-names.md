# Metadata-authoritative session names

Session display names follow the authorized [common source pin](../porting/source-lock.json) (former c248b0067 approval to re-validate against 4f9e6f8a4), replacing the pinned v14 duplicate store. Behavioral mappings live in the [control DB](../porting/traceability/session-control-db.md), [manager](../porting/traceability/session-manager.md), and [autoname](../porting/traceability/session-autoname.md) traceability docs.

## What it must do

- [x] Migrate v14 names under lifecycle quiescence; normalize line breaks, prefer matching legacy names over metadata, discard orphan names, drop the duplicate table, and finish at schema15 without rerunning lifecycle14 on existing v15 DBs.
- [x] Make metadata authoritative: NULL means never named, empty means explicitly cleared, and generic metadata updates preserve both dedicated names and explicit clears.
- [x] Ignore historical JSONL names; reset/rehydrate names on switching and do not inherit names into forks or copied imports.
- [x] Persist CLI/RPC name changes without appending JSONL session-info entries.
- [x] Register the `set_session_name` tool for persisted main sessions, with the documented refusal ordering and returned content/details.
- [x] On each prompt, add one hidden `session-name-reminder` only for a persisted main session with no stored name state and an active `set_session_name` tool (2026-12-12). Keep earlier reminders in history. An explicit clear counts as stored state. [Supervisor](supervisor-session.md) chat and `supervisor_request` turns do not expose the tool, so neither gets a reminder.
- [x] Tell the model to name the session automatically only when the current user prompt has a fresh `session-name-reminder`. Tell it to ignore earlier reminders and follow explicit user instructions to name the session or leave it unnamed instead.
- [x] Collapse whitespace and cap generated names at 80 Unicode code points without removing formatting or splitting valid surrogate pairs; preserve manual names and explicit clears, and propagate write failures without claiming success.
- [x] Let persisted name writes take an optional expected revision. An omitted revision writes unconditionally; `null` writes only when no name is stored; a number writes only when it matches the current revision. Return `{name, hasStoredValue, written, revision}`. Metadata snapshots with no name preserve the stored name and revision.
- [x] Emit `session_info_changed` only after a write succeeds. A stale write adopts the current stored name and emits no event.
- [x] Track the autoname tool's last successful revision per session. Refuse stale writes after an external rename, clear, or same-title write.
- [x] An open session shows a name that another process stored in the control DB (for example a rename from the session picker) at its next runtime mailbox poll, and emits `session_info_changed` once. The control DB is the source of truth; the transcript gets no entry. A rename by the session itself is not announced again (user decision 2026-12-11, QA r145 EED F2; `main_process::part_4::an_open_session_adopts_a_rename_from_another_process_on_its_mailbox_poll`).
- [x] Store names as given, but show each C0, DEL and C1 control character as a space wherever the TUI displays a name (terminal title, both footers, `/name`, `/session`, the session selector), so a name cannot emit a terminal control sequence (`ui_tests::terminal_text::session_name_control_characters_are_blanked_on_screen`, `default_footer_extension::footer_blanks_control_characters_in_the_session_name`).

## How it works

- [Control DB traceability](../porting/traceability/session-control-db.md)
- [Manager traceability](../porting/traceability/session-manager.md)
- [Naming tool traceability and historical helper gap](../porting/traceability/session-autoname.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_control_db/` — schema migration and authoritative name storage.
- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — cached name state and lifecycle resets.
- `crates/pi-coding-agent-core/src/core/agent_session{,_runtime}.rs` — name events and imported-session metadata removal.
- `crates/pi-coding-agent/src/{main.rs,cli/session_picker.rs}`, `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — startup/selector name paths.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/session_autoname.rs` — model-invoked naming tool and revision-aware writes.

## Tests asserting this spec

- Reminder coverage: `rpc_mode_wire_a::part_1::rpc_name_reminder_persists_once_per_unnamed_prompt`, `supervisor_session::part_1::supervisor_chat_does_not_repeat_unavailable_naming_requests` and `supervisor_session::part_1::configured_session_serves_a_request_and_gates_supervisor_response`.

`crates/pi-coding-agent/tests/{session_control_db,repin_control_schema,repin_control_sessions,session_manager,agent_session,agent_session_runtime,session_autoname,startup_session_name,main_process}.rs`; `crates/pi-js-compat/tests/string_utf16.rs`.

## Known gaps (current cycle)

No outstanding behavior gap in this scope; the approved intermediate-string representation difference is listed below.

## Out of scope

Exact in-memory representation of JS lone-surrogate helper strings: user approved UTF-8 U+FFFD representation on October 20, 2026 (“Match DB; record gap”), but not a storage discrepancy. General source pin and telemetry behavior remain unchanged.
