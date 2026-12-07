# Print mode

Authority: frozen `modes/print-mode.ts`,258073c32,186 lines.

- Register the signals from shared `shutdownSignals()` before binding: SIGINT/SIGTERM/SIGHUP on POSIX and SIGINT/SIGTERM on Windows. Bind the current session with print/json mode, control DB and the frozen runtime command actions; preserve action options and callback rejections across rebinds.
- Reload awaits the runtime lifecycle FIFO and returns the original rejection to its extension command caller, without mode-local logging. A pending or failed resource reload does not invalidate the old command context. **DISCREPANCY:** frozen successful reload also leaves that old context active (`isIdle()` remains callable), despite its stale-context diagnostic mentioning reload; reproduce the literal lifetime.
- JSON writes the optional session header before initial binding, then complete print-shaped events. Each rebind writes unreported runtime diagnostics to stderr and subscribes before extension binding; keep that session observer active through disposal so `session_shutdown` events are emitted, then unsubscribe. Approved2026-10-24: natively constructed AssistantMessages use the fixed Rust key order; all parsed values and every other key order remain exact.
- Prompt a nonempty initialMessage with its initialImages, then each additional message in order. **DISCREPANCY:** frozen drops initialImages when initialMessage is absent/empty; reproduce this literal guard, without trimming whitespace.
- Final-result selection scans current session messages backward. Skip end_turn results, successful or failed (a failed `end_turn` does not hide the text the model wrote before it), and custom messages; end_turn-only assistants are skipped, while other roles, failed tool results and empty assistants are barriers (`print_mode_wire::print_text_respects_final_message_barriers`). Error, aborted and length messages are printable even without visible text. Error/aborted messages print the frozen error fallback and return1 in either mode. Text mode prints each public text/narration block independently, including empty blocks once the message is selected; length also prints the truncation error and returns1. JSON length does not set a nonzero status.
- Body failures print Error.message or String(rejection) and return1. If String(rejection) itself throws, run finally and preserve that rejection unless cleanup overrides it. Finally dispose once while signal handlers and the session observer remain active; then unsubscribe, flush stdout, and remove signal handlers. Rejections from cleanup remain original rejections and override a pending return; they are not panic carriers.
- The first shutdown signal kills tracked detached children, starts the shared dispose-and-flush operation, then exits with `signalExitCode(signal)` even if disposal rejects. Repeated signals exit immediately with their own code. Listener removal never cancels an already-started shutdown.

Approved boundary: JS closure retention after return is excluded by the2026-10-22 owned-values rule; only frozen built-in consumer is main's one-shot exit (parent confirmation2026-10-24). Windows execution remains the project-wide Rust gap. Proof uses bounded private processes; no live providers or host state changes.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/print_mode_wire.rs::print_json_sends_initial_images_with_the_initial_message`: initial message includes its image.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::print_text_skips_empty_initial_message_even_with_images`: empty initial message does not start a prompt.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::print_json_streams_every_event_and_the_session_header`: JSON events and session header match expected output.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::print_json_streams_session_start_and_shutdown_entries`: start and shutdown events remain visible.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::print_json_returns_nonzero_for_an_aborted_assistant_message`: aborted assistant output gives a nonzero exit.
