# Find tool

Match the 258073c32 re-pin of `coding-agent/src/core/tools/find.ts` from 4f9e6f8a4. [Traceability](../porting/traceability/find.md).

## What it must do

### Numeric custom operations

- [x] Publish `limit.minimum: 1` in the tool schema.
- [x] Report a limit notice only when an extra result exists; report the limit in details and notices.

### Paths and processes

- [x] Exclude `.git` from fd results. Report the missing search path when custom exists returns false.

- [x] Keep custom relative result paths unchanged; convert absolute results with `path.relative(searchPath, result)`.

### Cancellation

### Rendering

## How it works

- [Module map and proof](../porting/traceability/find.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/find.rs`: native find API, custom/fd execution and rendering.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/bwrap/index.rs`: direct custom-glob consumer forwards the same numeric value in its existing payload.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/find_tool.rs`: schema minimum, exact/over-limit results, `.git` exclusion, ordinary custom glob and real fd controls.

## Known gaps (current cycle)

- [ ] Normalize `limit` as `Math.max(1, Math.floor(limit ?? 1000))`: no automated test since the TS oracle removal.
- [ ] Pass the normalized limit plus one to custom glob operations; retain at most the normalized limit of results: no automated test since the TS oracle removal.
- [ ] Preserve JavaScript slice/comparison and nonfinite JSON projection behavior: no automated test since the TS oracle removal.
- [ ] Pass `effectiveLimit + 1` to fd. Anchor path-containing patterns at the escaped search root, remove repeated leading `./`, and add `--ignore-case` for lowercase relative patterns: no automated test since the TS oracle removal.
- [ ] Convert fd output paths with `path.relative`; remove only one trailing CR and preserve filename spaces. Keep native argument validation, CR/LF/CRLF and malformed UTF-8 handling at the [shared readline buffer](node-readline.md), with the EOF-driven capture lifetime: no automated test since the TS oracle removal.
- [ ] Abort settles through the shared first-winner observer without dropping a running custom exists/glob operation. Preserve the explicit checks that prevent later calls after cancellation: no automated test since the TS oracle removal.
- [ ] Send POSIX SIGTERM while the child remains alive, including after both stdio streams close; continue draining/reaping instead of dropping or force-killing the producer: no automated test since the TS oracle removal.
- [ ] If abort occurs during asynchronous git discovery, reject the call and do not start fd after discovery settles: no automated test since the TS oracle removal.
- [ ] Preserve throwing and empty custom-operation boundaries, exact raw messages, actual exec disappearance, missing PATH, deleted ambient cwd rejection and combined byte/entry caps: no automated test since the TS oracle removal.
- [ ] Reuse the prior Text in call/result slots and preserve collapsed hint spacing, expanded output, images and lossless text: no automated test since the TS oracle removal.
- [ ] Show a result-limit warning only when an extra result exists; render the normalized limit and its doubled refinement hint, then append byte-limit warnings in source order: no automated test since the TS oracle removal.
- [ ] Incompatible prior components fail with TypeError name/message and retained native error source; subsequent ordinary rendering reuses uncorrupted prior state: no automated test since the TS oracle removal.
- [ ] Preserve custom relative paths unchanged (native tests cover conversion of absolute results): no automated test since the TS oracle removal.

## Out of scope

Unrelated tool modules, network/deployment, Node/V8/libuv oddity emulation and invalid JavaScript runtime input types, under the approved project policy.
