# Resident console command traceability

Pinned source: `packages/coding-agent/src/cli/resident-console-command.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Rust: `crates/pi-coding-agent/src/cli/resident_console_command.rs`.

## Current-pin changes

**VERIFIED (pinned source diff):** The parser now recognizes only `--architect`; `--supervisor` returns no resident-console command. The streamed message renderer no longer displays `toolResult` messages as plain text. Snapshot history still uses its separate generic entry renderer.

Rust already matches both removals: `parse_resident_console_args` accepts only `--architect`, and `ResidentConsoleUi::start_message` adds only user and assistant messages to the streamed transcript.

| TypeScript behavior | Rust proof |
|---|---|
| Other first arguments, including `--supervisor`, are not resident-console commands | `parse_resident_console_args`; `non_console_commands_are_not_handled` |
| `--architect` selects the Architect service; prompt parts join with spaces and trim | `architect_flag_maps_to_its_service`, `prompt_parts_are_joined_and_trimmed` |
| A prompt part beginning with `-` returns the service-specific error | `normal_cli_flags_are_rejected_with_the_service_name` |
| Streamed user/assistant messages render; streamed tool results, including `supervisor_response`, do not render as plain text | `ResidentConsoleUi::handle_event` / `start_message`; `console_ignores_streamed_supervisor_response_tool_results` |
| Snapshot branch, duplicate-turn filtering, and supported wire events | `console_renders_the_header_and_snapshot_branch`, `console_skips_duplicate_turn_guard_messages`, `console_removes_duplicate_turn_assistant_messages`, `console_wire_events_parse_the_session_stream` |
| Runner wiring: TTY requirement, socket, settings, and startup UI | `run_resident_console_command`; no focused runner lifecycle test |

**VERIFIED (source test inventory):** `test/resident-console-command.test.ts` covers `--supervisor` removal, Architect parsing, duplicate-turn output, and flag conflicts. It does not directly test streamed tool-result rendering.

## Test status

**VERIFIED (pinned Node v26.11.1 + Rust):** `test/resident-console-command.test.ts` passes 4/4 and `cargo test -p pi-coding-agent --test suite_core_4 resident_console_command:: -- --nocapture` passes 10/10. The new Rust test sends a streamed `toolResult` named `supervisor_response` and asserts its text is absent (`/tmp/pi-rust-repin2/cli/logs/resident-console-source-node-26.11.1.log`, `/tmp/pi-rust-repin2/cli-console/resident-ten.log`).

## Approved recorded runtime gap

**VERIFIED (git history):** The 5 ms event-pump / inline-prompt lifecycle difference was recorded in the initial resident-console port `3136088f6` (2026-10-19) and carried into the re-pin trace by `473644dff` (2026-11-25).

approved: Per the lane instruction for differences approved or recorded before this task, the coverage row is `gap`. The TypeScript runner uses the TUI render loop and waits for UI close events; Rust pumps TUI events every 5 ms and awaits prompt submission inline. The two removal tests prove the current-pin delta, not runner lifecycle parity.
