# Build-performance round

Contract: [crate layers](../specs/coding-agent-crate-layers.md). Parent: `09f10e9c`. Artifacts: `/tmp/pi-build-perf-proof/` on the development host. Measurements use Cargo's own Finished lines and `-j4`; uptime is recorded per touch. Main reassigned linker and test-consolidation work to parallel lanes and replaced the full baseline with representative before/after probes.

## Warm integration-test edit at `641b9cabf`

With warm incremental caches, `-j4`, and no dependency rebuilds, a one-literal edit in `pi-tui`'s `suite_core` took 3.417 s with `cargo test --no-run`. The GCC → LLD link driver took 0.228 s of that time (6.7%). The other time inside `rustc` was not broken down by phase. `cargo check -p pi-tui --test suite_core` took 0.874 s for the same edit after separately warming its cache (13.77 s). Host load was 42.6–47.3 on 32 logical CPUs.

Use the targeted check for repeated type-only feedback. When a behavior test is needed, run it directly instead of checking first. This single warm edit does not establish a cold-build speedup or justify a linker change.

## Cargo cache cleanup

`scripts/prune-stale-build-dirs.py` keeps all builds tied for the newest modification time for each variant. The variant is defined by fingerprint name, source path, target, profile, feature set, compilation kind and Rust flags. An older build with the same variant is eligible for removal after 60 idle minutes. The script keeps unidentified builds, including build-script outputs with a zero target.

After selecting a stale hash directory, the pruner renames it within its crate before deleting it recursively. If the rename fails, the pruner does not delete the directory. Later runs never use a partially deleted directory as a newer replacement and do not attempt automatic recovery.

On a traversal or removal error, the pruner reports the affected path and exits with a nonzero status. Only on success does it print the normal summary, with the apparent size of removed files separate from the actual free space on `/`. To test without pruning a live cache, run `python3 -B -m unittest discover -s scripts -p 'test_prune*.py'`.

## Incremental compilation

**Disabled again (user decision 2026-12-04).** `.cargo/config.toml` sets `incremental = false`. On 2026-12-04 `target/debug` held 275 GiB (29 GiB incremental, 239 GiB stale test binaries), and free disk fell to 139 GiB. The trade-off is slower edit loops, as the table below shows. Set `CARGO_INCREMENTAL=1` for one command when a hot loop needs it.

The cache stays between tasks up to 15 GB (2026-12-30). Between 2026-12-27 and 2026-12-30, agents deleted it 90 times; the first `CARGO_INCREMENTAL=1` test build after a deletion had a median of 63 s (20 builds with a shown time), the others 24 s (78 builds).

Historical: checkpoint `b5d47697a` changes only `.cargo/config.toml`, enabling incremental compilation for both development and tests. Test consolidation in the parallel lane bounds test cache duplication; this checkpoint does not change test discovery or the runner.

| Touch | Disabled check | Enabled check | Disabled pi build | Enabled pi build |
|---|---:|---:|---:|---:|
| Runtime: `core/agent_session.rs` | 28.19s | 5.30s | 1m11s | 8.57s |
| Tools: `core/tools/read.rs` | 49.42s | 9.46s | 1m10s | 11.55s |

Disabled touch loads were approximately 45–53; enabled loads approximately 41–51. Initial incremental warm-up cost: 2m19s check and 2m27s build. Target size grew from 67G to 71G; incremental state after workspace all-target check was 5.5G. The 67G starting size includes an aborted full workspace no-run: main explicitly stopped that baseline after work became parallel. No full-suite baseline or full-suite equivalence claim is made by this lane.

Proof at `b5d47697a`: formatting PASS; workspace all-target check PASS, zero warnings/errors, 1m59s; source inventory PASS, 686 rows / 186,679 locked lines.

## Independent interactive UI crate

The 45 files under `components/`, `model_search.rs` and `login_options.rs` move unchanged (15,397 lines) from interactive to `pi-coding-agent-ui`. The new crate depends on core, not bundled extensions. Interactive re-exports the old module paths and retains `InteractiveMode`; the facade's integration tests and runner are untouched. A root `ParsedSkillBlock` alias preserves an existing component import. No visibility or algorithm changes occur inside moved modules. Existing external versions/features remain unchanged.

Pure-move commit: `67b86fd5`; wiring: `d2556a1d1`, `0ffde3a86`, `5cfabf6dd`. The pure-move checkpoint intentionally precedes module wiring, so its formatting traversal cannot resolve the moved modules; final wiring formatting passes. All 45 source files compare byte-identical against `b5d47697a`.

Preliminary widget touch: check 16.47→2.79s, pi build 1m00s→6.04s. Mode touch: check 24.22→2.77s, pi build 29.90→5.52s. Host load fell substantially between these samples; these are observations, not controlled split speedup claims.

### Proof ledger

Code snapshot: `5cfabf6dd`; the lockfile records only the new local package and interactive-to-UI edge.

| Proof | Result | Log |
|---|---|---|
| Workspace all-target check | PASS, 0 errors / 0 warnings, 1m45s | `ui-workspace-check.log` |
| Facade components/status/tree differential tests | Before/after both 9 passed, 1 ignored, 0 failed | `ui-{baseline,after}-tests.log` |
| Relocated UI unit tests | 4/4 PASS | `ui-unit-tests.log` |
| Clippy, interactive/UI all targets including lower dependencies | 576 warnings before and after; normalized multiset has zero added/removed diagnostics | `ui-{baseline,after}-clippy.log` |
| CLI version/help | Captured output byte-identical | `baseline-{version,help}.txt`, `ui-{version,help}.txt` |
| Frozen inventory | PASS; 686 rows / 186,679 locked lines | `scripts/source-inventory.py` |
| Readability/content audit | Moved implementations unchanged; new root has only exports/module declarations | Git diff and `ui-move-files.json` |

The later rapid A/B touch and behavior-preserving body-edit comparisons do not demonstrate a hot-loop split benefit. With incremental disabled, the mode touch check improved 9.22→7.95s and pi build 16.96→16.62s at comparable load. Main accepted retaining the UI split for this modest cold-check win and independent widget dependency graph. [All final measurements and acceptance](crate-split-3.md).

## Rejected or deferred profile changes

- `profile.dev.debug=0` was measured, not kept: initial build 5m03s, runtime/tools touches 1m13s/1m17s, at load approximately 87–96. Different host load prevents a causal comparison; there is no evidence to justify removing existing line-table diagnostics.
- No external package/version upgrades, linker changes, test-layout changes or product behavior changes are included in this lane.

## Dev-profile optimization (2026-11-30)

`[profile.dev.package."*"]` and `pi-js-compat` build at `opt-level = 2`. The unoptimized JS string/JSON layer made MB-sized payload tests exceed their timeouts (daemon `repin5_server_attach…`: 132 s timeout → 9.6 s). Workspace crates other than `pi-js-compat` stay unoptimized for build speed. The workspace suite runs under `cargo nextest`.

## Pin-only rebuild: `example_hello` (2026-12-02)

VERIFIED on Rust base `24ab36bc7`: with each version of `tests/support/oracle.rs`, run `cargo test --locked --offline -j6 -p pi-coding-agent --test example_hello` at pin A, replace only `docs/porting/source-lock.json` with pin B, and run again. A and B are the committed lock bytes from `8198fce8a` (TS `b7678e082`) and `e1f9d7281` (TS `40fe130be`), respectively. All four sandboxed runs passed the greeting and schema comparison. One local target directory was used throughout.

| Lock source | Lock in rustc `.d` inputs? | Binary mtime, A → B (Unix ns) | Binary SHA-256 prefix, A → B | Cargo `Finished` time at B |
|---|---|---|---|---:|
| Embedded contents | Yes | `1796242686120666276` → `1796242711320322118` | `ff25a45f63e9` → `e473d116ae78` | 2.67 s |
| Runtime read | No | `1796242747032185027` → unchanged | `5eabe99b371f` → unchanged | 0.15 s |

VERIFIED: with the runtime read, B's lock mtime (`1796242749777281061`) was newer than the executable. Its full SHA-256, inode and dep-info mtime did not change. This measures one warm pin switch for one target, not suite wall time.

- **Path and HEAD:** From `/tmp` with a decoy runtime `CARGO_MANIFEST_DIR`, the same binary passed at both pins. Git Trace2 recorded `git -C <lock.worktree> rev-parse HEAD` at the respective paths. Pairing B's path with A's commit failed at the exact HEAD assertion without recompiling.
- **Missing lock:** Hiding the lock directory with a read-only mount *inside* the test sandbox made the executable fail with the expected manifest-relative path and `No such file or directory`. No alternate source was selected.
- **Historical fixture:** At both common pins, `selectSessionSource` returned the common path by default, rejected `historical` without approval, and selected the `0da55c1d3` session runtime with approval. Neither the selector nor the delta lock changed.
- **Rust input control:** Changing the expected greeting rebuilt the binary and failed the assertion. Restoring the test and pin A passed and reproduced the runtime-read binary's full SHA-256.

## Git example oracle reuse (2026-12-04)

VERIFIED on `agent-server`, Rust base `a163eb928`, TypeScript pin `57306b4d8`, Node `v26.11.1`: both targets passed before and after via the canonical Cargo sandbox, in the default test profile (`target/debug`). The table uses one libtest elapsed sample per target and excludes compilation and runner startup. Host load varied between runs, so these are targeted observations, not a whole-suite estimate.

```text
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=8 \
PI_TEST_NODE_DIR=/home/osso/.local/opt/node-v26.11.1-linux-x64 \
cargo test --locked --offline -p pi-coding-agent \
  --test example_auto_commit_on_exit --test example_git_merge_and_resolve
```

| Target | `tsx` starts (from call sites) | Test time before → after | Tests passed |
|---|---:|---:|---:|
| `example_auto_commit_on_exit` | 12 → 2 | 37.84 s → 12.46 s | 3 / 3 |
| `example_git_merge_and_resolve` | 11 → 2 | 90.02 s → 11.57 s | 1 / 1 |

VERIFIED before reuse: each real oracle returned the same ordered results for three requests in one process as for the same requests in three fresh processes. The auto-commit probe alternated a titled commit and a fallback commit; the merge probe alternated a clean repo with a local tracking remote and a non-repo. Both oracle scripts create the runtime, extension registration, session manager, runner, and output trace per request. The E script also creates and removes its own Git fixture per request. The A script uses the supplied cwd and restores its temporary process-level overrides in `finally`.

The loops still send one request per case and keep separate Git fixtures and all equality checks. Each differential auto-commit test owns its oracle. Merge keeps its extra one-shot non-repo comparison and uses one oracle for the ten paired scenarios. No process is shared across tests. `example_git_checkpoint` keeps the existing one-shot helper.
