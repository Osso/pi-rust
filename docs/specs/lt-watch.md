# Local tracker wakeups

The native port of `~/.config/pi/agent/extensions/lt-watch.ts` wakes the session selected by `~/.config/llm-tasks/watch.json`. It does not use the tracker CLI or start a separate agent.

## What it must do

- [x] If there is no entry for the current session ID, do not read the token or start a poll. Otherwise, trim the token and send it as a bearer credential with `User-Agent: lt-watch`.
- [x] Read `watch-cursor-<session-id>` before the first GET. A successful first poll without a saved cursor records history without sending a wake. An empty first batch writes `0\n`.
- [x] Advance to the last event ID, including own-actor events. Send at most one visible `lt-watch` custom message per poll, with `triggerTurn: true` and `deliverAs: followUp`. List only foreign events, in order, with at most 20 lines plus an overflow count. A wake does not require a UI.
- [x] Await the initial poll. Poll at the configured interval without overlapping requests. Abort a request after 15 seconds. Session shutdown (for example a session switch) stops future ticks but does not cancel an active request; when the process itself exits, an active request ends with it and its events are fetched again by the next poll from the saved cursor.
- [x] In a UI, announce the watch after the initial poll. Warn on a changed poll error; a successful poll permits the same warning to appear again.

## How it works

- [Source, defaults, and proof boundaries](../porting/traceability/lt-watch.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/native_user_extensions/lt_watch/mod.rs` — session hooks, HTTP, cursor storage, and message delivery.

## Tests asserting this spec

- `crates/pi-coding-agent-extensions/src/native_user_extensions/lt_watch/tests.rs` — session hooks, loopback tracker, private cursor files, UI notifications, and TypeScript interoperability.

## Known gaps (current cycle)

- Application-level extension selection and one-session cutover are separate integration checks.

## Out of scope

- Production tracker access, credential migration, a tracker database schema, and changes to live configuration. The extension uses HTTP and a cursor file; it does not open a tracker database.
