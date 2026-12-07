# TUI width errors

Frozen `tui.ts:2193–2220` writes its crash log, calls stop, then throws its exact width Error. A stop failure wins and is preserved unchanged.

Renderer/frame-commit and synchronous/queued render APIs return `Result<_, CallbackError>`. Errors propagate to the outer application render-loop boundary, which uses the shared uncaught authority. The width condition is frozen runtime behavior, not a Rust panic invariant. Flow-region partial commits preserve the same Result carrier.

`tui_render::crash_logs_use_iso_timestamps` checks the width error and crash-log timestamp.
No native test checks exact remaining log bytes, log presence when stop runs, or raw lone-surrogate
stop rejection precedence; the oracle test was deleted in 5885d8c56. The log must exist when stop
runs. No fallback, suppression or catch-unwind transport.
