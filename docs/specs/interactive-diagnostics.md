# Interactive diagnostics

Render errors and warnings in the interactive transcript. [Proof and caller audit](../porting/traceability/interactive-mode.md#diagnostic-helper-correction-2026-10-23).

## What it must do

- [x] Insert one Spacer before every error/warning Text, including the first message.
- [x] Prefix errors with `Error: ` and warnings with `Warning: `, preserving raw UTF-16 and already-prefixed input literally.
- [x] Preserve width-dependent Text wrapping and ANSI/UTF-16 output.
- [x] Render diagnostic and status frames; retain native assertions against literal frames.
- [x] Render complete login notification frames.

## How it works

- [Interactive traceability](../porting/traceability/interactive-mode.md#diagnostic-helper-correction-2026-10-23)

## Implementation inventory

- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — shared error/warning rendering authority.

## Tests asserting this spec

- `ui_tests::renderer_and_footer::diagnostic_frames_preserve_padding_prefix_and_raw_utf16` — exact ANSI/UTF-16 frames for errors and warnings at width 120, and exact ANSI wrapping at width 10.
- Login frames: `ui_tests::{login_command_requires_exact_oauth_id_and_preserves_unknown_text, login_options_*, oauth_*, authentication_completion_*, anthropic_subscription_warning_branches_match_frozen}` (9/9 pass, 2026-12-04).

## Known gaps (current cycle)

None. Whole-mode branch coverage is the approved capture-terminal/pty proof (AGENTS.md, 2026-10-20).

## Out of scope

Caller diagnostic arguments, exception classification and other helper behavior are unchanged.
