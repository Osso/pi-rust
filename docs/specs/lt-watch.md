# Local tracker wakeups

The extension wakes the session selected by `~/.config/llm-tasks/watch.json`. It reads events with `/usr/local/bin/lt`, which gets the tracker address and token from the Secrets Broker, so Pi never holds them (user decision 2026-12-30). It does not start a separate agent.

## What it must do

- [x] If there is no entry for the current session ID, do not start a poll. Otherwise, run `lt --json events --after <cursor>`, without `LT_DB` in its environment. A `url` in `watch.json` has no effect.
- [x] Read `watch-cursor-<session-id>` before the first call. A successful first poll without a saved cursor records history without sending a wake. An empty first batch writes `0\n`.
- [x] Advance to the last event ID, including own-actor events. Send at most one visible `lt-watch` custom message per poll, with `triggerTurn: true` and `deliverAs: followUp`. List only foreign events, in order, with at most 20 lines plus an overflow count. A wake does not require a UI.
- [x] Await the initial poll. Poll at the configured interval without overlapping calls. Stop `lt` after 15 seconds. Session shutdown (for example a session switch) stops future ticks but does not cancel an active call; when the process itself exits, the result of an active call is lost and its events are fetched again by the next poll from the saved cursor.
- [x] In a UI, announce the watch after the initial poll. Warn on a changed poll error; a successful poll permits the same warning to appear again.

## How it works

- [Source, defaults, and proof boundaries](../porting/traceability/lt-watch.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/native_user_extensions/lt_watch/mod.rs` — session hooks, cursor storage, and message delivery.
- `crates/pi-coding-agent-extensions/src/lt_cli.rs` — runs `lt` with a time limit; also used for Supervisor reminders.

## Tests asserting this spec

- `crates/pi-coding-agent-extensions/src/native_user_extensions/lt_watch/tests.rs` — session hooks, answered `lt` calls, private cursor files, and UI notifications.
- `crates/pi-coding-agent-extensions/src/lt_cli.rs` — exit code, outputs, time limit, and missing program with real processes.

## Known gaps (current cycle)

- Application-level extension selection and one-session cutover are separate integration checks.

## Out of scope

- Production tracker access, credential migration, a tracker database schema, and changes to live configuration. The extension uses `lt` and a cursor file; it does not open a tracker database.
