# coding-agent timings traceability

Pinned source: `packages/coding-agent/src/core/timings.ts` (51 lines) at `258073c32`.

Proof: focused child-process tests in `crates/pi-coding-agent/tests/timings.rs` capture the real stderr of a probe process with `PI_TIMING` set and unset. Differential testing is not applicable: output embeds wall-clock milliseconds.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `ENABLED` | `PI_TIMING === "1"`, read once at module load | `enabled()` reads the variable once via `OnceLock` |
| `TimingLabel` | `main \| extensions` | `enum TimingLabel` with `as_str` |
| `resetTimings` | No-op unless enabled; replaces the namespace and sets `lastTime` | `reset_timings`; `reset_namespace` |
| `time` | No-op unless enabled; lazily resets a missing namespace, records `now - lastTime`, updates `lastTime` | `time`; probe asserts the first label is `0ms` and the second measures the sleep |
| `printTimingGroup` | Skips non-positive deltas, prints header, per-label lines, total, and a `-` rule of `title.length + 8` | `format_timing_group`; regex asserts the full block including both rules (35 and 29 dashes) |
| `printTimings` | No-op unless enabled; iterates namespaces in insertion order | `print_timings` over an insertion-ordered `Vec`; probe asserts extensions precede main |

## Re-pin 258073c32 audit

The pinned `time` function now constructs a missing namespace directly rather than calling `resetTimings`. It still reads the current time first and then sets the missing namespace's `lastTime` from a second clock read. Rust already follows that sequence. The focused timing target passes 2/2, with its child-probe entry ignored because the parent tests drive it.

## Exclusions

- Namespaces live in one `Mutex<Vec<...>>` instead of a `Map`; iteration order matches JavaScript `Map` insertion order.
- Timestamps use `SystemTime` milliseconds since the epoch instead of `Date.now()`.

## Discrepancies

None.

## Q18 native UTF-16 continuation (2026-10-22)

`time` and stored labels use `JsString`; group formatting remains native, including
UTF-16 title length. Only `print_timings` encodes at the stderr write boundary.
`timing_labels_keep_units_until_stderr_encoding` asserts an unpaired label in the
complete formatted output. Written but unexecuted: coding-library compilation is
blocked by cross-lane diagnostics (extensions-red.log, 1877 errors). No Q18 PASS
or renewed frozen-source parity claim. Existing scalar main/test call sites now
construct native literals; no alternate scalar API.

Bug hunt 2026-11-30: added the frozen timing checkpoints `firstTimeSetup`, `interactiveMode.init` (startup benchmark) and sdk `resourceLoader.reload`. Proof: `sdk_default_resource_loader_reload_is_timed`; the two main.rs labels are TTY-only and follow the same call.
