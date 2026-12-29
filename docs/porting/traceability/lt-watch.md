# `lt-watch.ts` → `native_user_extensions::lt_watch`

Source: local user extension, not part of the common TS pin. The fixture `crates/pi-coding-agent-extensions/src/native_user_extensions/lt_watch/fixtures/lt-watch.ts` is the unmodified source (SHA-256 `b35a6d6310f23768cc6420d9005d32d10a0cdd3550ea81ad32b2c09a57dc8aa9`). [Contract](../../specs/lt-watch.md).

| Source behavior | Evidence (`lt_watch::tests`) |
|---|---|
| `readWatchConfig`, session-specific activation before reading the token | `only_configured_session_reads_token_and_starts_polling`: absent file, another session, matching session without token |
| GET, auth, cursor, `describeEvent`, `formatWake`, `sendMessage` | `frozen_and_native_share_cursor_and_send_identical_capped_followups`: TS writes `7\n`; Rust requests `after=7`, writes `29\n`; TS requests `after=29`, writes `51\n`. Complete messages and options compare equal; own actor, comment, field/value, 20-line cap and overflow included. Rust runs without a UI. |
| First run, own-only batch, `polling` guard, timer and shutdown | `timer_skips_busy_ticks_shutdown_leaves_current_poll_alive`: no historical wake, no own wake, one held HTTP request over several periods, completion after shutdown, no subsequent request |
| `AbortSignal.timeout(15_000)` | `stalled_initial_request_times_out_after_fifteen_seconds_without_seeding_cursor`: held socket, still pending at 14 seconds, timeout warning at 15, no cursor |
| `lastError`, first poll before info, empty batch | `warn_once_per_error_until_success_then_warn_again`: repeated 503, different 403, success writes zero, repeat 403 warns again |

The defaults are `https://tasks.localdomain` and 60 seconds. The watcher uses the [same scoped root as Supervisor requests](../../specs/supervisor-session.md#task-tracker-tls). The tests use only `127.0.0.1`, a disposable token, in-memory auth and sessions, and private directories inside the repository test sandbox. No production query or real model turn is part of this proof.

The source updates its in-memory cursor before sending and writes the file after sending, not transactionally. The port keeps this order. Malformed event/config types, extreme timer inputs, and OS fault details are outside the normal-input contract.

Run after declaring the module: `cargo test --locked --offline -p pi-coding-agent-extensions --lib lt_watch::tests`. Main owns the central module declaration, hidden registration call (`lt_watch::register`), and path mapping to `<native:lt-watch>`.
