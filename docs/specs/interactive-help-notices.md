# Interactive help, changelog and install notices

Display keybinding help, changelogs and startup notices, and report fresh installs when enabled.

## What it must do

- [x] `/hotkeys` renders the complete navigation/editing/other tables and current extension shortcuts, using effective key-display formatting and configured Markdown indentation.
- [x] `/changelog` reads the complete installed changelog on each call, reverses parsed entries, normalizes links and renders the bordered What's New layout. It does not use the cached startup excerpt; an empty file shows `No changelog entries found.`
- [x] Startup selection skips resumed sessions, treats missing/empty last versions as fresh installs and records the current version only for fresh/new entries. Notices run once; absent/empty markdown renders nothing, while full/collapsed and fallback-version output remain exact.
- [x] Install telemetry follows JS truthiness for PI_OFFLINE and the shared telemetry setting/env authority, encodes the version, sends a five-second abort signal and ignores request failures. The approved native `rust` User-Agent runtime token remains explicit.

## Tests asserting this spec

`crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests_commands.rs` uses isolated native processes with a private package, changelog and injected fetch (`tests/support/interactive_help_notices.rs`):

- `hotkeys_and_full_changelog_render` — help sections, configured F6 key, extension descriptions, all changelog entries in reverse order, and empty-file warning.
- `hotkeys_render_every_row_at_wide_and_narrow_widths` — complete visible Linux key tables with default and custom settings at 25 and 120 columns; expected text is in `command_frames/` beside the parent tests.
- `hotkeys_use_configured_markdown_code_indentation` — exact configured indentation of a code block in an extension shortcut description at both widths.
- `changelog_command_rereads_file_and_normalizes_rendered_links` — two command calls with an intervening file change, ignored startup cache, and exact tag-pinned link targets in the rendered frames.
- `changelog_selection_and_notice_guards` — fresh, empty, current, resumed and upgraded versions; empty and fallback-version notices; once-only rendering.
- `install_telemetry_private_requests_and_guards` — offline/disabled guards, empty offline variable, escaped URL, GET, Rust User-Agent token, network rejection, and five-second abort signal (millisecond timer resolution).

Existing `ui_tests.rs` tests `changelog_display_returns_only_entries_newer_than_the_seen_version`, `startup_changelog_skips_sessions_with_agent_messages`, `startup_notices_render_new_changelog_entries`, and `install_telemetry_reports_the_version_through_the_configured_fetch` cover version selection, full/collapsed notices and private fetch settings.

## Known gaps

- Exact terminal frame parity with the retired implementation is obsolete (5885d8c56).

## Boundaries

No live telemetry is sent. Windows-specific key text is out of scope for the Linux tests.
