# Frozen oracle and typecheck gate

## Active reference (2026-12-02)

[Source lock](source-lock.json): `57306b4d8442e673e1ec8020da9bf534002983ef`, tree `f4367fab76bb3cc9b9f799e126fd2ad0a1606ad2`, read-only `/home/osso/.worktrees/pi-rust-source-57306b4d8`. Common runtime and type fixtures use this unmodified source and its own root and package-local dependency directories. The workspace lock is unchanged from `057ff305b`; the [dependency integrity record](repin-57306b4d8-proof.md#dependency-verification) verifies version and local workspace link resolution. For a changed workspace lock, provision from the pinned lock using `npm ci --ignore-scripts --no-audit --no-fund`, not a copied tree. The catalog is tracked at `packages/ai/src/models.generated.ts`; no supplement or network refresh is part of preflight. The [active re-pin proof inventory](repin-57306b4d8-proof.md) distinguishes historical proof from current work.

VERIFIED (pinned commit `0da55c1d3a5d58f978f4f185bf70775ba9f84a61`, `/home/osso/.worktrees/pi-rust-source-0da55c1d3/packages/coding-agent/src/core/tools/edit-diff.ts:63,306-310`): `AppliedEditsResult` has required `affectedLineGroups: AffectedLineGroup[]`, whose elements have `startLine: number`, `endLine: number` and `editedContent: string`; `/home/osso/.worktrees/pi-rust-repin2-oracle-gate/oracle/edit-record-typecheck.mjs` asserts this exact shape.

`oracle/typecheck-reference.mjs` verifies frozen HEAD, clean source, compiler/tsconfig availability, tracked catalog identity and exact catalog bytes. `setup` only validates; it never clones, patches, installs or mutates source. Missing or mismatched inputs fail without alternate-source fallback. Runtime fixture preparation verifies that type and runtime selections are identical and leaves the fixture unchanged. No source transformation exists, so emitted-JavaScript identity is trivial: type/runtime import the same files. Historical patched-source transpile comparisons are no longer applicable.

## Retired patch and need assessment

The active re-pin's read-only `git apply --check` of the retired two-file type-only [patch](patches/oracle-typecheck-532f7d12.patch) still returned exit 1:

```text
error: patch failed: packages/ai/src/providers/cloudflare-ai-gateway.ts:6
error: packages/ai/src/providers/cloudflare-ai-gateway.ts: patch does not apply
error: patch failed: packages/ai/src/providers/opencode-go.ts:2
error: packages/ai/src/providers/opencode-go.ts: patch does not apply
```

No replacement patch or semantic source edit was attempted. The current strict no-emit public-index regression passes with `buildSourceTsconfig`; its invalid fixture still reports exactly TS2322. An equivalent patched reference is not needed for this compiler boundary. In the historical re-pin the first index-only probe exposed TS7016 because its temporary config omitted the source's ambient declaration; the shared builder now includes source `packages/*/src/**/*.d.ts`, without suppressing diagnostics or changing declarations.

Historical probe commands/file sets and full outputs: `/tmp/pi-rust-repin-infra/typecheck-new-pin-{probe,with-declarations}.log`; detailed command ledger: `/tmp/pi-rust-repin-infra/ledger.md`. Reproducible regression: `oracle/typecheck-reference.test.mjs` compiles the public index with the same builder, then proves a concrete invalid fixture still yields exactly TS2322. Fixture mutation tests reject wrong HEAD, dirty catalog and absent compiler. `oracle/repin-infra.test.mjs` proves lock-selected type-import resolution with a real compiler and rejects a string-to-number mutation.

## Frozen /v target discrepancy (2026-10-24)

At the common pin, `packages/tui/src/utils.ts:40–42` uses RegExp `/v`, but `tsconfig.base.json` and the TUI/coding-agent build configs select ES2022. Including these unchanged TUI sources in the strict no-emit gate produces TS1501. Runtime selector probes pass. Parent approval: the model-registry/model-selector fixture's temporary no-emit config may select target/lib ES2024; use the same pinned compiler and source bytes. Do not patch source or change the shared builder/default gate. Other fixtures must cite this note when requesting the same scoped adjustment.

## Protected invocation

From the Rust checkout:

```text
python3 scripts/test-sandbox.py -- node oracle/typecheck-reference.mjs check
python3 scripts/test-sandbox.py -- node --test oracle/typecheck-reference.test.mjs oracle/repin-infra.test.mjs oracle/session-name-reference.test.mjs
python3 scripts/test-sandbox.py -- ./run-tests.sh oracle
```

The last command is a gate, not part of this slice's focused proof. Existing public API, diagnostic-count/span, negative fixture and runtime-value assertions remain unchanged; source API differences must fail discovery, not be weakened. `run-tests.sh oracle` validates source selection before compiler checks. All generated fixture/config files stay in private `TMPDIR`; repository source is read-only. Compiler options inherit the frozen source, use no-emit, preserve strictness and existing `skipLibCheck`, and resolve absent package `dist` exports through source mappings. `@pi-oracle-source/*` is a type-only import mapping into the selected tree; missing source modules remain failures.

Cargo runs outside the runtime namespace; compiled tests enter the mandatory runner guard. Never put Cargo itself inside the read-only guard. The guard hides host HOME/config/state/providers, supplies private state and loopback-only networking, and mounts only this checkout, common source, explicitly locked delta checkouts and required runtime inputs. It does not inject `PI_OFFLINE`; offline proofs set it explicitly. Existing private-devpts, capability-drop, parent-watchdog and nested-guard behavior is unchanged.

Use each worktree’s own `target/` for candidate proofs. Do not point `CARGO_TARGET_DIR` at the development checkout: that path is outside the candidate’s runtime mount, and the candidate build can overwrite development artifacts before test discovery.

## Active re-pin proof boundary

The [active proof inventory](repin-57306b4d8-proof.md) closes the five CLI, prompt and TUI rows. The [mapped worker launch comparison](repin-057ff305b-proof.md#mapped-launch-discrepancy) carries forward. The [previous `args.ts` and `prompt-templates.ts` closure](repin-367d0b41a-proof.md#implementation-closure) carries forward. The [prior filename-warning proof](repin-6610f7afd-proof.md#implementation-closure) covers the previous pin. The [orchestrator closure](repin-440651182-proof.md#implementation-closure) carries forward. The [TUI padding closure](repin-59bd7eefb-proof.md#implementation-closure) carries forward. The [CLI resource path closure](repin-f4a27ac19-proof.md#classification) carries forward. Main owns the integrated gate. The [b7678e082 classifier closure](repin-b7678e082-proof.md#changed-paths), [40fe130be module closure](repin-40fe130be-proof.md#integrated-changed-module-closure), [6490d9fac module closure](repin-6490d9fac-proof.md#integrated-changed-module-closure), [d13323338 module closure](repin-d13323338-proof.md#integrated-changed-module-closure), [bf0730a4e module closure](repin-bf0730a4e-proof.md#integrated-changed-module-closure), [73438708a module closure](repin-73438708a-proof.md#integrated-changed-module-2026-12-02), [11413358f module closure](repin-11413358f-proof.md#integrated-module-closure-2026-12-02), [7c6278248 module closure](repin-7c6278248-proof.md#integrated-module-closure-2026-12-02), [ca9ba92c4 gate](repin-ca9ba92c4-proof.md#final-integration-gate), and [Phase 0 infrastructure](repin-infra.md) are historical records.


## Locked delta and historical references

[delta-lock.json](delta-lock.json) lists explicit references, not replacements
for [source-lock.json](source-lock.json). Each `deltas` entry records
an immutable checkout path, exact commit, approval/base provenance and a `modules`
map of source-relative module paths to SHA256. Additional approved commits can
be appended as separate entries; no filesystem discovery or latest-branch selection occurs.

Before mounting reference inputs, `scripts/test-sandbox.py` verifies every locked
checkout's actual HEAD and every listed module's bytes. Missing checkout/module,
wrong HEAD/hash or Git failure aborts the guard: no skip, fallback or alternate
source. Verified checkouts and linked-worktree Git metadata are exposed read-only
at their actual paths, exactly as the common reference. Parent/nested guards
validate the same lock; writable fixture state stays private. Required
`node_modules` setup may reuse the frozen dependency directory by read-only symlink. If a locked checkout links its root `node_modules` elsewhere, the sandbox also mounts only that resolved dependency directory read-only.

The user-approved Mermaid reference at `532f7d12` is a separate historical lineage, not a descendant of the common pin. Its `base` is the introducing commit `66534fbdc`; the locked module hashes also cover the installed `grok-mermaid` 0.2.2 JavaScript oracle. It does not repin other modules.

The `ebf931b92` reopened-session reference is a detached checkout at the exact historical delta commit. Its root `node_modules` and package-local dependency directories (`packages/{coding-agent,agent-core,ai}/node_modules`) link to the corresponding read-only `0da55c1d3` directories. The reopened-session fixture still selects it explicitly for its approved control; sibling imports use the same checkout. The persisted-restart fixture now selects the common pin and `0da55c1d3` for its old result. The [delta proof](deltas/reopen-session-cwd.json) records the earlier evidence.

The `b9f0a260e` startup-session reference is another immutable checkout. The startup oracle selects its unique `cli/open-session.ts` entry and uses the sibling manager/control-store modules there, not the session-manager entry of another delta. The original picker-selection test also runs from this checkout under the mandatory runner without changing source or writing its config/result cache. [Startup delta proof](deltas/startup-session-reuse.json).

The `fd5a8c9aa` indexed-restore reference locks the implementation from `74e6bea00` and its legacy-cwd test. Historical selection used its exact commit because multiple locks contain `core/session-manager.ts`; that selection remains available. The indexed-restore fixture now uses the common checkout for the manager and its sibling modules. [Historical indexed restore proof](deltas/indexed-session-restore.json).

The former common source `0da55c1d3` is available for explicit historical comparisons of startup/reopen behavior and Rio detection. Select its exact commit; do not apply it as a default. The entry is last to preserve existing module-only selections. Delta checkouts that link to its `node_modules` continue to use those dependencies, not the new common checkout.

Exposure is not selection. Individual differential tests may select a locked
module; other oracles import the common `source-lock.json` source. Resident-session
proof now uses the common re-pin only; its former separate 8f8 module selector
and frozen discrepancy comparison are superseded. See
[resident traceability](traceability/resident-session.md).

Tests see their own cgroup as `/`, even when the test runner starts in a systemd user service. This keeps detached-runner fixtures from requesting a scope on the host user bus, which is not mounted in the sandbox.

Focused infrastructure regression: `python3 scripts/test-sandbox.py -- python3
scripts/test_test_sandbox.py`. Tests exercise actual Git repositories and changed/
missing module bytes, read-only delta visibility, private state/network isolation,
required search/Python tools and nested device entropy. This is not the workspace
acceptance gate. The prior ad-hoc resident `/opt` alias wrapper is retired.

The archive-list, summary-model, turn-activity, grant-admin, and grant-roundtrip fixtures select the active [common pin](source-lock.json). The mock oracles import the command, worker, and DB modules from that checkout. These module bytes have not changed since `ca9ba92c4`; the recorded runs at earlier pins remain historical. The mixed tests launch the common TS CLI on one side and the native binary on the other, in both directions. The turn test checks both live owners in one hub list, including JSON key order, and checks omission after stop.

The [archive-list](deltas/archive-list.json), [summary-model](deltas/session-summary-model.json), [turn-activity](deltas/turn-activity.json), and [grant-admin](deltas/remote-grant-admin.json) manifests record the previous proof at `06688e713`, `ee7af85b0`, `4f65f9034`, and `77cc3aa79` respectively. The historical lock entries remain unchanged.

The `d3e64b6bf` Rio reference is selected by exact commit for the `terminal_image_detect_rio_delta` request in `tui-leaves-oracle.ts`. Ordinary terminal detection and other image operations still use the common pin. The sandbox also verifies the hash of the upstream test file. [Delta proof](deltas/rio-capabilities.json).
