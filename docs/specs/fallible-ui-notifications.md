# Fallible UI notifications and event listeners

Frozen `core/extensions/types.ts`, `core/event-bus.ts:19-23`, and their callers at `4f9e6f8a4` govern these boundaries.

## What it must do

- [x] Return `Result<(), CallbackError>` from native UI notifications. Preserve native Error branding/properties and arbitrary JSON throws through callers.
- [x] Event and request listeners retain `CallbackError`; event dispatch logs the original throw and continues later listeners. Native failure diagnostics retain the original error, not only its message.
- [ ] Ordinary callers propagate notification failures. Keep each local catch boundary: read-log retries its notice after read or first-notice failure; DOOM formats String(error) inside its catch; background-dispatch notice failure escapes its unhandled continuation.
- [ ] Queued question notification failures reach the outer delivery catch without creating a failure mailbox record after that throw.

## How it works

- [Event bus map](../porting/traceability/event-bus.md).
- [Question tool map](../porting/traceability/ask-questions.md).
- [Compaction callback prerequisite](extension-compact-callbacks.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: UI result contract.
- `crates/pi-coding-agent-data/src/core/event_bus.rs`: callback error transport and catch logging.
- `crates/pi-coding-agent-data/src/core/desktop_notification.rs`: shared original-throw console reporter.
- Native bundled extensions, examples, host UI adapters and test hosts implement the same result boundary.

## Tests asserting this spec

- `tests/fallible_notifications.rs`: Error/code/raw/null UI rejection retention.
- `crates/pi-coding-agent/tests/event_bus.rs`: `event_bus_retains_original_error_brand_and_raw_rejections`, listener delivery, recovery, request claims and errors.
- `crates/pi-coding-agent/tests/differential_question_queue.rs`: surviving native RPC question delivery and FIFO tests; the former notification-throw process probe was removed.

## Known gaps (current cycle)

- [ ] No surviving native process test asserts that a queued notification rejection reaches the outer catch, logs the raw error and creates no failure mailbox record.
- [ ] Local read-log, DOOM and background-dispatch rejection boundaries lack injected native tests.

- [Checkpoint proofs](../porting/ui-notify-proof.md) record clean workspace compilation, scoped lint, strict fixtures, inventory and retained consumer regressions. Local catch positions are source-audited; those retained tests do not inject every notification rejection. Whole questions remains open for its separate approved custom() rejection prerequisite. This is not a whole-question-tool completion claim.

## Out of scope

- Other UI API migrations, provider calls, live desktop state, and independent background-dispatch promise rejection behavior.
