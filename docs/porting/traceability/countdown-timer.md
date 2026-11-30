# countdown-timer.ts

Frozen `4f9e6f8a4`, `packages/coding-agent/src/modes/interactive/components/countdown-timer.ts:1–38`.
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/countdown_timer.rs`.

| Frozen behavior | Rust | Proof |
|---|---|---|
| Constructor uses `Math.ceil(timeoutMs / 1000)` and calls `onTick` immediately, lines 14–19 | f64 timeout and initial tick | `suite_core_2::differential_countdown_numbers::countdown_and_retry_preserve_all_javascript_number_values` |
| Each 1000 ms tick decrements, calls `onTick`, requests render, and expires at `<= 0`, lines 21–30 | Driver-owned `next_deadline` and `poll` preserve callback order | Same differential: nine delays and numeric values, exact tick strings, expiry count, and rendered retry-loader frames |
| `dispose` clears the interval, lines 34–38 | Clears the next deadline | Same differential: active and retired timer state |

`interactive-mode.ts:3967–3989` composes `Loader` with `CountdownTimer` for retry status. The differential compares that composition against the pinned TUI `Loader` and `CountdownTimer`; it drives interval callbacks deterministically and does not sleep.

Bug hunt 2026-11-30: the interactive timer driver polls every open extension select/confirm/input countdown (including covered dialogs), updates titles and cancels expired dialogs; `timed_extension_dialogs_count_down_and_expire_without_input` covers the countdown, cancellation results, and editor restoration.
