# Common-pin re-pin proof inventory: `11413358f`

VERIFIED (Git and bytes, 2026-12-02): `11413358f6163979877c5a3484796c2823553c84` directly follows `7c6278248f5a997c54d8743adc965a7bd2f542af`. Its tree is `009fe94f803a8599de110336d6d43c23f7d8e5a7`; all 2,358 tracked blobs and modes match (2,356 raw, two with declared CRLF conversion). The checkout `/home/osso/.worktrees/pi-rust-source-11413358f` is clean. Root and `packages/{agent-core,ai,coding-agent}/node_modules` are real directories in that checkout; `tsgo`, `tsx` and `vitest` resolve within it. The retired type patch still fails `git apply --check` for both providers; no source patch is used.

VERIFIED (classification): the three modified paths are one source module, one test and one changelog. There are no additions, renames or deletions. [Inventory](inventory.md) and [coverage](coverage.md) use the closed `7c6278248` matrix at Rust `88c1442fd`; the new total remains 903 source rows and 210,566 lines.

## Historical proofs carried forward

The [7c6278248 integrated module closure](repin-7c6278248-proof.md#integrated-module-closure-2026-12-02) records the inspected implementation, fixture and test evidence for input, Markdown and overflow. Their source and corresponding test scopes are byte-identical in the new pin. All three rows remain `done`; no claim of new-pin test execution follows from this historical evidence. Existing [delta locks](delta-lock.json) and explicit historical selectors are unchanged.

## Integrated module closure (2026-12-02)

| Source (under `packages/`) | VERIFIED source change | Integrated native proof |
|---|---|---|
| `ai/src/api/google-shared.ts` | Allows URL-safe Base64 characters (`-`/`_`) as well as the standard alphabet; rejects the skip-validation sentinel as a stored signature. The upstream test adds unchanged `-_8A` replay on Google and Vertex, and sentinel omission on Vertex. Same-model/provider and length guards remain. | `crates/pi-ai/src/api/google_shared.rs` at `24ba31e5d52a40bfb1171fa6efa9047091e332e8`; 78 frozen/native complete request-body comparisons across Studio Gemini 3, Vertex Gemini 3 and non-thinking Studio. [Traceability](traceability/google-shared.md#re-pin-11413358f--thought-signature-replay). |

VERIFIED on canonical master: `24ba31e5d` is an ancestor of the integrated HEAD; the `pi-ai` sources, tests and source lock are unchanged from that commit. Primary logs inspected in the product worktree (`/home/osso/.worktrees/pi-rust-port-google-signature/target/`):

| Log | Result |
|---|---|
| `google-signature-red.log` | All three replay tests fail on the first `-_8A` request before the fix. |
| `google-signature-green.log` | Google differential suite: 36 passed, 0 failed, 2 isolated child entries ignored. All three replay tests pass; 24 signature cases and two cross-provider/model cases per model compare complete request strings and assert replayed parts. |
| `google-signature-native.log` | Google native suite: 41 passed, 0 failed, 0 ignored. |
| `google-signature-clippy.log` | Targeted `pi-ai` Clippy completed successfully. |

The single changed row is closed as `done`. The other 902 rows retain their prior status and evidence: 903 rows, 210,566 lines, 874 done, 29 gap, 0 partial, 0 todo. No live provider call or new workspace gate is claimed.

## Infrastructure verification

VERIFIED at Rust `c9a1fb11e` (protected runs via `scripts/test-sandbox.py`; regeneration and formatting run outside it):

| Scope | Result |
|---|---|
| `source-inventory.py --write`, protected and unguarded validation; `cargo fmt --check` | 903 rows, 210,566 lines; 873 done, 29 gap, 0 partial, 1 todo. Formatting passes. |
| `typecheck-reference.mjs check`, `session-name-reference.mjs`, all five `oracle/*.test.mjs` files | Both preflights resolve the new checkout; 25/25 Node tests pass. Includes the strict public-index compilation without the retired patch, exact TS2322 negative case, source type-import resolution, lock validation and RPC lifecycle. The tracked model catalog matches the previous pin byte-for-byte. |
| `test_source_inventory.py`, `test_test_sandbox.py` | 3/3 and 16/16 pass. Protected executions verify all locked historical HEADs and module hashes. |
| Explicit reference selection | Protected selector probe passes: default/common, required opt-in, unknown reference rejection, module-only startup precedence, and exact historical selections for all 13 entries and 88 module/path hashes. The delta lock, sandbox and oracle selectors are byte-identical to the pre-repin Rust checkout. |

These are infrastructure results only. No provider replay proof or workspace gate was run in this slice.
