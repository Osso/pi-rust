# Read-only terminal export

`--export-terminal <session-file-or-id> --export-columns <1-10000>` writes LF-terminated ANSI history to stdout without starting a terminal, agent, extensions, settings writer or control DB. Only `--session-dir` and `--offline` can accompany it. Invalid arguments, including a width above 10000 (`--export-columns must be between 1 and 10000`; Supervisor-approved limit, 2026-12-07), exit 1; an unmatched session ID exits 4. An external session alias fails only when its resolved path does not exist; an existing path takes normal file-path precedence.

Render the loaded compaction-aware session view with normal collapsed components, disabled images and no bash elapsed label. Remove saved terminal control protocols (DCS, SOS, PM, APC and OSC strings with their payloads, in 7-bit and C1 forms) and binary controls before rendering; preserve only renderer SGR styles in output, reset every line and end with LF. Use global settings read-only for theme/session directory, preserving CLI/environment/settings precedence. Load `keybindings.json` read-only so collapsed rows name the user's expand key.

- [x] Widths above 10000 exit 1 with `--export-columns must be between 1 and 10000`; 10000 renders (`export_terminal::terminal_export_accepts_widths_up_to_ten_thousand_columns`).
- [x] An ID that matches no transcript file is looked up among archived sessions through a read-only control DB connection (exact ID first, then prefix, within `--session-dir` when given). The archive is exported in place: it is not restored, and the control DB is not created or changed (Supervisor-approved 2026-12-08; `export_terminal::terminal_export_finds_an_archived_session_by_id_without_restoring_it`).
- [x] Saved DCS, SOS, PM, APC and C1 OSC strings are removed with their payloads; the surrounding text is kept (`export_terminal::terminal_export_removes_saved_control_strings_with_their_payload`).

The Rust renderer lives in `pi-coding-agent-ui::export_terminal` to use existing widgets without introducing a crate dependency cycle. `pi-coding-agent-interactive` re-exports it for CLI startup. [Traceability](../porting/traceability/export-terminal.md).
