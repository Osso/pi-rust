# resident-console-command traceability

Pinned source: `packages/coding-agent/src/cli/resident-console-command.ts` at `258073c32c31095f6c887f64585f3820893aa130`. Rust: `crates/pi-coding-agent/src/cli/resident_console_command.rs`.

The pinned parser accepts only `--architect`. The old Rust `--supervisor` branch and its tool-result special case are retired with the detached Supervisor resident. Architect dispatch and shared console rendering remain.

| Source behavior | Rust mapping | Behavioral proof |
|---|---|---|
| Other first arguments, including `--supervisor`, are not resident-console commands | `parse_resident_console_args` returns `None` | `non_console_commands_are_not_handled` |
| `--architect` selects the Architect service | `parse_resident_console_args` | `architect_flag_maps_to_its_service` |
| Remaining prompt parts join with spaces and trim | `initial_prompt` construction | `prompt_parts_are_joined_and_trimmed` |
| A remaining part beginning with `-` returns the service-specific error | parser conflict check | `normal_cli_flags_are_rejected_with_the_service_name` |
| Non-TTY input/output, socket path, settings, and startup UI | `run_resident_console_command` | runner guard and wiring |
| Snapshot branch and event transcript/status rendering | `ResidentConsoleUi::{new,handle_event,append_entry}` | `console_renders_the_header_and_snapshot_branch`, `console_wire_events_parse_the_session_stream` |
| Duplicate user guards and assistant turns are hidden | runtime message marker handling | `console_skips_duplicate_turn_guard_messages`, `console_removes_duplicate_turn_assistant_messages` |
| Input submit, close, disconnect, and TUI pumping | `pump_console`, `submit`, `ResidentConsoleUi` | implementation mapping; focused runner tests |

The source starts streamed messages only for user and assistant roles. It does not special-case `supervisor_response` tool results. Snapshot entries use the generic session-entry renderer.

## Differences

- Rust deserializes the wire event subset rendered by this UI and maps unknown events to `Other`.
- The Rust runner pumps TUI events every 5 ms and awaits prompt completion inline.
- Rust returns `Result<Option<ResidentConsoleCommand>, JsString>` to distinguish an unhandled argument from a flag-conflict error.

Focused test results and source-inventory status are recorded after the retirement commit.
