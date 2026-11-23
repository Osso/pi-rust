# Find tool

Match the 258073c32 re-pin of `coding-agent/src/core/tools/find.ts` from 4f9e6f8a4. [Traceability](../porting/traceability/find.md).

## What it must do

### Numeric custom operations

- [ ] Publish `limit.minimum: 1` in the tool schema.
- [ ] Normalize `limit` as `Math.max(1, Math.floor(limit ?? 1000))`.
- [ ] Pass the normalized limit plus one to custom glob operations; retain at most the normalized limit of results.
- [ ] Report a limit notice only when an extra result exists; use the normalized limit in details and notices. Preserve JavaScript slice/comparison and nonfinite JSON projection behavior.

### Paths and processes

- [ ] Keep custom relative result paths unchanged; convert absolute results with `path.relative(searchPath, result)`.
- [ ] Exclude `.git` from fd results and pass `effectiveLimit + 1` to fd. Anchor path-containing patterns at the escaped search root, remove repeated leading `./`, and add `--ignore-case` for lowercase relative patterns.
- [ ] Convert fd output paths with `path.relative`; remove only one trailing CR and preserve filename spaces. Keep native argument validation, CR/LF/CRLF and malformed UTF-8 handling at the [shared readline buffer](node-readline.md), with the frozen EOF-driven capture lifetime.

### Cancellation

- [x] Abort settles through the shared first-winner observer without dropping a running custom exists/glob operation. Preserve the frozen explicit checks that prevent later calls after cancellation.
- [x] Send the frozen POSIX SIGTERM while the child remains alive, including after both stdio streams close; continue draining/reaping instead of dropping or force-killing the producer.
- [ ] If abort occurs during asynchronous git discovery, reject the call and do not start fd after discovery settles.
- [x] Preserve missing/throw/empty custom-operation boundaries, exact raw messages, actual exec disappearance, missing PATH, deleted ambient cwd rejection and combined byte/entry caps.

### Rendering

- [x] Reuse the prior Text in call/result slots and preserve collapsed hint spacing, expanded output, images and lossless text.
- [ ] Show a result-limit warning only when an extra result exists; render the normalized limit and its doubled refinement hint, then append byte-limit warnings in source order.
- [x] Incompatible prior components fail with frozen TypeError name/message and retained native error source; subsequent ordinary rendering reuses uncorrupted prior state.

## How it works

- [Module map and proof](../porting/traceability/find.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/find.rs`: native find API, custom/fd execution and rendering.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/index.rs`: direct custom-glob consumer forwards the same numeric value in its existing payload.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_find_numbers.rs`:17 actual-frozen custom glob cases; exact callback inputs/content/details.
- `crates/pi-coding-agent/tests/differential_find_paths.rs`:8 actual-frozen custom path cases, with the same controlled process cwd on both sides.
- `crates/pi-coding-agent/tests/differential_find_process.rs`:46 actual-process cases, including signals, inherited late descendant pipe output, combined caps, numeric/pattern/stream/encoding/validation; full argv/results/errors.
- `crates/pi-coding-agent/tests/differential_find_failures.rs`:11 actual frozen operation/OS failure and cap cases.

### Abort and ordinary controls

- `crates/pi-coding-agent/tests/differential_find_abort.rs`:5 frozen gated custom-operation success/rejection/preabort histories.
- `crates/pi-coding-agent/tests/differential_find_child_abort.rs`:2 real-child SIGTERM marker cases with stdio open/closed, plus a deterministic held-git-IO late-start/natural-exit case.
- `crates/pi-coding-agent/tests/find_tool.rs`: schema minimum, exact/over-limit results, `.git` exclusion, ordinary custom glob and real fd controls.

### Rendering

- `crates/pi-coding-agent/tests/differential_find_render_sequence.rs`:19 frozen frames, component identity reuse, exact text/warnings/images, incompatible-component errors and subsequent state reuse; LS/shared raw-path regressions retained.

## Known gaps (current cycle)

None beyond the classified runtime/Windows/typed-input exclusions in the module map. Current merged code has package all-target0 errors/0 warnings and zero find/ls/new-setter clippy findings. The pre-existing render-utils hyperlink borrow and package-global lint debt remain parent-owned; no package-ready claim.

## Out of scope

Unrelated tool modules, network/deployment, Node/V8/libuv oddity emulation and invalid JavaScript runtime input types, under the approved project policy.
