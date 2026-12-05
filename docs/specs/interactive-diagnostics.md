# Interactive diagnostics

Match frozen `interactive-mode.ts:5511–5521` error/warning rendering. [Proof and caller audit](../porting/traceability/interactive-mode.md#diagnostic-helper-correction-2026-10-23).

## What it must do

- [x] Insert one Spacer before every error/warning Text, including the first message.
- [x] Prefix errors with `Error: ` and warnings with `Warning: `, preserving raw UTF-16 and already-prefixed input literally.
- [x] Preserve frozen width-dependent Text wrapping and full ANSI/UTF-16 output.
- [x] Use real frozen diagnostic/status helpers in every affected non-login frame oracle; retain all native assertions against their literal frames.
- [x] Reconcile login frame fixtures/oracles: both login oracles (`interactive-login-oracle.mts`, `interactive-login-callback-oracle.mts`) render complete chat frames through the real frozen notification helpers ([Q15 checkpoint](../porting/traceability/interactive-mode.md#q15-login-options-command-checkpoint-2026-10-23)).

## How it works

- [Interactive traceability](../porting/traceability/interactive-mode.md#diagnostic-helper-correction-2026-10-23)

## Implementation inventory

- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — shared error/warning rendering authority.

## Tests asserting this spec

- `ui_tests::diagnostic_helpers_match_frozen_prefix_spacing_and_exact_utf16_frames` and `oracle/interactive-diagnostics-oracle.mts` — actual frozen helpers versus native frames, five widths and three cumulative messages.
- Login frames: `ui_tests::{login_command_requires_exact_oauth_id_and_preserves_unknown_text, login_options_*, oauth_*, authentication_completion_*, anthropic_subscription_warning_branches_match_frozen}` (9/9 pass, 2026-12-04).

## Known gaps (current cycle)

None. Whole-mode branch coverage is the approved capture-terminal/pty proof (AGENTS.md, 2026-10-20).

## Out of scope

Caller diagnostic arguments, exception classification and other helper behavior are unchanged.
