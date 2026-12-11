# Default footer

The `default-footer` extension renders the session path, branch, pull request, session name, usage, reply speed, model, and extension status lines. The frozen source is `packages/coding-agent/extensions/default-footer/src/`; the Rust proof map is [traceability](../porting/traceability/default-footer.md).

## What it must do

### Stats line

- [x] Show cost and context usage, but do not show input or output token totals.
- [x] When the extension is enabled, a session switch never shows the core footer in between (QA r115). Test: `resume_never_renders_core_stats_between_default_footers`.
- [x] In RPC publish `pull-request` status as `<url> <state> ✓ <passed> ○ <running> ✗ <failed>`. Refresh on branch change; stop on session shutdown.
- [x] Show the latest successful reply speed over the full provider request (including time to first token) in rounded `tok/s` when known. Hide it for an overridden session and retain the last good speed after failed or aborted replies.
- [x] Measure from the provider request start to the assistant end event. Do not report replies without a provider request start, or failed, aborted, zero-duration, or zero-output replies.
- [x] If the line does not fit, remove the provider prefix before truncating the left-side stats.
- [x] Left-side stats are dropped whole from the end until the rest fits; a stat is never cut to a fragment such as `ctx 0....`. The model label keeps its own truncation, and the line is never wider than the terminal (QA r146 EEF-4, `default_footer_extension::part_1::narrow_footer_drops_stats_that_do_not_fit_whole`).
- [x] Sum assistant costs across the session. Keep totals current after appends and branch moves, including replies on other branches.

### Multi-agent selection

- [x] Number an unpinned selected agent by active-agent order, so completed agents do not occupy a slot. Preserve explicit pinned slot indices.

### Pull request display

- [x] Show a validated GitHub pull request between the branch and session name. Do not show it for no branch, detached HEAD, or an overridden session.
- [x] Accept only safe integer numbers and check counts, the states `open`, `closed`, and `merged`, and a GitHub pull URL whose number matches the response.
- [x] Link and color the pull request number by state. Show only nonzero check groups in passed, running, failed order.
- [x] Run `github pr branch <branch> --json` in the session directory with a 10-second timeout and a 1 MiB output limit.
- [x] Poll every five minutes. Clear stale data on branch change, ignore a read for an old branch, retain the last display after read failure, notify only on display changes, and stop polling on disposal.

## How it works

- [Native footer architecture notes](../wiki/systems/default-footer.md)
- [Source-to-Rust proof map](../porting/traceability/default-footer.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/mod.rs` — extension registration, stats and footer-line rendering.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/pull_request.rs` — pull request validation and formatting.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/pull_request_status.rs` — bounded GitHub CLI reads, polling, stale-branch handling, and disposal.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/reply_speed.rs` — provider request wall-time timing and speed state.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/default_footer_extension.rs` — footer rendering, lifecycle events, branch behavior, reply speed, and session-cost updates.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/pull_request.rs` — response validation.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/pull_request_status.rs` — polling, branch races, process limits, errors, and disposal.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/reply_speed.rs` — measurement boundaries and failed replies.

## Verification note

Targeted Rust behavior tests use a temporary fake GitHub executable; they do not make live GitHub calls.

## Out of scope

- Live GitHub calls or reads from the user's repositories during tests. Tests use temporary directories and a fake `github` executable.
- Persisting reply speed across process restarts. The source stores no reply duration history.
